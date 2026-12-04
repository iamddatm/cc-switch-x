//! Claude Code 插件与市场。
//!
//! 插件状态归 Claude Code 自己管：安装记录在 `~/.claude/plugins/installed_plugins.json`，
//! 启停在 `~/.claude/settings.json` 的 `enabledPlugins`。这里只通过
//! `claude plugin ... --json` 读写，不复制、不另存第二份状态，也不碰 `assets/skills/`。
//!
//! 输出不是 JSON 或 CLI 不存在时必须报错，不能静默返回空列表：空列表会被用户
//! 理解成「一个插件都没装」。
//!
//! 写操作故意不传 `-y`：市场声明的安装命令可能执行任意代码，需要用户亲自确认；
//! CLI 的 stdin 不是 TTY 时这类插件会立刻失败，错误会原样显示，不会代用户同意。

use crate::error::AppError;
use crate::net::ProxyConfig;
use crate::process::hidden_command;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Mutex;

/// 同一时刻只跑一个写操作，避免两个安装/切换交错改插件目录。
static ACTION_LOCK: Mutex<()> = Mutex::new(());

/// Claude Code 把个人 skills 目录当作隐式市场（`skills-dir`）暴露给 `plugin list`。
/// 这些条目是 Skills 页管理的资产，不是市场里的插件；混在插件列表里会让人误以为
/// 要在这里启停或卸载，所以读取时直接过滤，交给 Skills 页处理。
const SKILLS_DIR_MARKETPLACE: &str = "skills-dir";

fn is_skills_dir_id(id: &str) -> bool {
    id.split_once('@')
        .is_some_and(|(_, marketplace)| marketplace == SKILLS_DIR_MARKETPLACE)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntry {
    /// `name@marketplace`，交给 CLI 的完整 id。
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub enabled: bool,
    /// user / project / local；None 表示 CLI 没给。
    pub scope: Option<String>,
    pub project_path: Option<String>,
    pub install_path: Option<String>,
    /// 只有 user 范围的插件由我们管理；project/local 跟随项目，只读展示。
    pub manageable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMarketplace {
    pub name: String,
    /// 市场来源类型：github / url / path 等。
    pub source: String,
    pub repo: Option<String>,
    pub install_location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionOutcome {
    /// 操作确实改了东西；更新时已经是最新版为 false。
    pub changed: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateInfo {
    pub id: String,
    pub name: String,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCheckReport {
    pub checked_at: i64,
    /// 市场目录版本高于已安装版本的插件。
    pub updates: Vec<PluginUpdateInfo>,
    /// 已安装且已是最新。
    pub up_to_date: Vec<String>,
    /// 查不到目录版本或版本号不可比较，不能判断。
    pub unknown: Vec<PluginUpdateInfo>,
}

pub fn list_plugins() -> Result<Vec<PluginEntry>, AppError> {
    let value = run_claude_json(&["plugin", "list", "--json"])?;
    parse_plugins(&value)
}

pub fn list_marketplaces() -> Result<Vec<PluginMarketplace>, AppError> {
    let value = run_claude_json(&["plugin", "marketplace", "list", "--json"])?;
    parse_marketplaces(&value)
}

/// 只读检查更新：CLI 没有独立的检查命令，`list --available` 也不列已安装插件、
/// 不带版本，所以读各市场本地的 `.claude-plugin/marketplace.json` 与已安装版本比对。
/// 该文件由市场刷新更新；检查本身不应用任何更新，联网刷新由调用方先做。
pub fn check_updates() -> Result<PluginCheckReport, AppError> {
    let installed = list_plugins()?;
    let markets = list_marketplaces()?;
    let mut latest: HashMap<String, String> = HashMap::new();
    let mut unreadable_markets: HashSet<String> = HashSet::new();
    for market in &markets {
        let Some(location) = market.install_location.as_deref() else {
            unreadable_markets.insert(market.name.clone());
            continue;
        };
        match read_marketplace_versions(Path::new(location)) {
            Ok(versions) => {
                for (name, version) in versions {
                    latest.insert(format!("{name}@{}", market.name), version);
                }
            }
            Err(_) => {
                unreadable_markets.insert(market.name.clone());
            }
        }
    }
    Ok(build_check_report(installed, &latest, &unreadable_markets))
}

/// 读一个市场清单里的插件版本；清单缺失或格式不对都算这个市场不可用。
fn read_marketplace_versions(dir: &Path) -> Result<Vec<(String, String)>, AppError> {
    let manifest = dir.join(".claude-plugin").join("marketplace.json");
    let text = std::fs::read_to_string(&manifest)?;
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        AppError::Plugin(format!("无法解析市场清单 {}：{error}", manifest.display()))
    })?;
    let plugins = value
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AppError::Plugin(format!("市场清单缺少 plugins：{}", manifest.display()))
        })?;
    Ok(plugins
        .iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?;
            let version = item.get("version").and_then(Value::as_str)?;
            Some((name.to_string(), version.to_string()))
        })
        .collect())
}

fn build_check_report(
    installed: Vec<PluginEntry>,
    latest: &HashMap<String, String>,
    unreadable_markets: &HashSet<String>,
) -> PluginCheckReport {
    let mut report = PluginCheckReport {
        checked_at: chrono::Utc::now().timestamp_millis(),
        updates: Vec::new(),
        up_to_date: Vec::new(),
        unknown: Vec::new(),
    };
    // 同一个插件可能同时装在多个 scope，按 id 只检查一次，避免重复更新。
    let mut seen = HashSet::new();
    for plugin in installed {
        let id = plugin.id.as_str();
        if is_skills_dir_id(id) || !seen.insert(plugin.id.clone()) {
            continue;
        }
        let marketplace = id.split_once('@').map(|(_, market)| market).unwrap_or("");
        let Some(current) = plugin.version.as_deref() else {
            report.unknown.push(update_info(
                id,
                &plugin.name,
                plugin.version.clone(),
                latest.get(id).cloned(),
                false,
                Some("安装记录没有版本号"),
            ));
            continue;
        };
        let Some(latest_version) = latest.get(id) else {
            report.unknown.push(update_info(
                id,
                &plugin.name,
                plugin.version.clone(),
                None,
                false,
                Some(if unreadable_markets.contains(marketplace) {
                    "市场清单读取失败，无法判断"
                } else {
                    "市场清单里没有可用版本（可能已下架或未声明版本）"
                }),
            ));
            continue;
        };
        match compare_versions(latest_version, current) {
            Some(Ordering::Greater) => report.updates.push(update_info(
                id,
                &plugin.name,
                plugin.version.clone(),
                Some(latest_version.clone()),
                true,
                None,
            )),
            Some(_) => report.up_to_date.push(plugin.id.clone()),
            None => report.unknown.push(update_info(
                id,
                &plugin.name,
                plugin.version.clone(),
                Some(latest_version.clone()),
                false,
                Some("版本号不是点分数字，无法比较"),
            )),
        }
    }

    // CLI 输出顺序不稳定；按 id 排序，界面里的条目次序才稳定。
    report.updates.sort_by(|left, right| left.id.cmp(&right.id));
    report.unknown.sort_by(|left, right| left.id.cmp(&right.id));
    report.up_to_date.sort();
    report
}

fn update_info(
    id: &str,
    name: &str,
    installed_version: Option<String>,
    latest_version: Option<String>,
    update_available: bool,
    note: Option<&str>,
) -> PluginUpdateInfo {
    PluginUpdateInfo {
        id: id.to_string(),
        name: name.to_string(),
        installed_version,
        latest_version,
        update_available,
        note: note.map(str::to_string),
    }
}

/// 只按点分数字比较（`17.2.10` > `17.2.2`）；带预发布/构建后缀的版本返回 None，
/// 由调用方标成「无法判断」，不做猜测。
fn compare_versions(left: &str, right: &str) -> Option<Ordering> {
    fn parse(text: &str) -> Option<Vec<u64>> {
        let text = text
            .trim()
            .trim_start_matches(|ch| ch == 'v' || ch == 'V');
        let mut parts = Vec::new();
        for part in text.split('.') {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            parts.push(part.parse().ok()?);
        }
        (!parts.is_empty()).then_some(parts)
    }

    let left = parse(left)?;
    let right = parse(right)?;
    for index in 0..left.len().max(right.len()) {
        let left = left.get(index).copied().unwrap_or(0);
        let right = right.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            Ordering::Equal => {}
            other => return Some(other),
        }
    }
    Some(Ordering::Equal)
}

/// 插件安装目录：每次现问 CLI 要列表，前端只传 id，不接受任意路径。
pub fn plugin_install_path(id: &str) -> Result<PathBuf, AppError> {
    validate_plugin_id(id)?;
    let path = list_plugins()?
        .into_iter()
        .filter(|plugin| plugin.id == id)
        .find_map(|plugin| plugin.install_path)
        .ok_or_else(|| AppError::NotFound(format!("插件没有安装目录：{id}")))?;
    existing_dir(PathBuf::from(path))
}

/// 市场本地副本目录（`claude plugin marketplace list` 的 `installLocation`）。
pub fn marketplace_install_path(name: &str) -> Result<PathBuf, AppError> {
    validate_marketplace_name(name)?;
    let path = list_marketplaces()?
        .into_iter()
        .filter(|marketplace| marketplace.name == name)
        .find_map(|marketplace| marketplace.install_location)
        .ok_or_else(|| AppError::NotFound(format!("市场没有本地目录：{name}")))?;
    existing_dir(PathBuf::from(path))
}

/// CLI 给的路径可能已被清理；不存在的目录直接报错，别让 explorer 静默失败。
fn existing_dir(path: PathBuf) -> Result<PathBuf, AppError> {
    if path.is_dir() {
        Ok(path)
    } else {
        Err(AppError::NotFound(format!(
            "目录不存在：{}",
            path.display()
        )))
    }
}

/// 安装到 user scope。不传 `-y`：市场声明的安装命令必须由用户亲自确认；
/// 由 CLI 失败并返回原因，本应用不代为同意。
pub fn install_plugin(id: &str, proxy: &ProxyConfig) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    run_user_action(
        &["plugin", "install", id, "--scope", "user", "--json"],
        Some(proxy),
    )
}

/// 只从 user scope 卸载；`--keep-data` 保留插件持久化目录，便于重装恢复。
pub fn uninstall_plugin(id: &str) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    run_user_action(
        &[
            "plugin",
            "uninstall",
            id,
            "--scope",
            "user",
            "--keep-data",
            "--json",
        ],
        None,
    )
}

pub fn set_plugin_enabled(id: &str, enabled: bool) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    let verb = if enabled { "enable" } else { "disable" };
    run_user_action(&["plugin", verb, id, "--scope", "user", "--json"], None)
}

pub fn update_plugin(id: &str, proxy: &ProxyConfig) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    let _guard = action_guard()?;
    let value = run_claude_action(
        &["plugin", "update", id, "--scope", "user", "--json"],
        Some(proxy),
    )?;
    let up_to_date = value.get("updateOutcome").and_then(Value::as_str) == Some("up_to_date");
    Ok(action_outcome(&value, !up_to_date))
}

/// 添加市场到 user scope。来源会被 Claude Code clone 到本地，必须由用户确认后再调用。
pub fn add_marketplace(source: &str, proxy: &ProxyConfig) -> Result<PluginActionOutcome, AppError> {
    let source = validate_marketplace_source(source)?;
    run_user_action(
        &[
            "plugin",
            "marketplace",
            "add",
            &source,
            "--scope",
            "user",
            "--json",
        ],
        Some(proxy),
    )
}

/// 只移除 user scope 的声明；已安装的插件不会被卸载。
pub fn remove_marketplace(name: &str) -> Result<PluginActionOutcome, AppError> {
    validate_marketplace_name(name)?;
    run_user_action(
        &[
            "plugin",
            "marketplace",
            "remove",
            name,
            "--scope",
            "user",
            "--json",
        ],
        None,
    )
}

/// 写操作的公共外壳：加锁 → 执行 → 统一 outcome。
/// 锁是并发安全不变量，不能靠每个动作各抄一份来维持。
/// `proxy` 只给会联网的动作（安装/更新/添加市场）；其余动作不读代理配置。
fn run_user_action(
    args: &[&str],
    proxy: Option<&ProxyConfig>,
) -> Result<PluginActionOutcome, AppError> {
    let _guard = action_guard()?;
    let value = run_claude_action(args, proxy)?;
    Ok(action_outcome(&value, true))
}

/// 逐个刷新市场目录；一个失败不影响其余，最后把失败汇总成错误。
pub fn refresh_marketplaces(proxy: &ProxyConfig) -> Result<PluginActionOutcome, AppError> {
    let _guard = action_guard()?;
    let markets = list_marketplaces()?;
    if markets.is_empty() {
        return Ok(PluginActionOutcome {
            changed: false,
            message: Some("没有已注册的市场".into()),
        });
    }

    let mut failures = Vec::new();
    for market in &markets {
        if let Err(error) = run_claude_action(
            &["plugin", "marketplace", "update", &market.name, "--json"],
            Some(proxy),
        ) {
            failures.push(format!("{}：{error}", market.name));
        }
    }
    if failures.is_empty() {
        Ok(PluginActionOutcome {
            changed: true,
            message: Some(format!("已刷新 {} 个市场", markets.len())),
        })
    } else {
        Err(AppError::Plugin(failures.join("；")))
    }
}

fn action_guard() -> Result<std::sync::MutexGuard<'static, ()>, AppError> {
    ACTION_LOCK
        .lock()
        .map_err(|_| AppError::Plugin("插件操作锁失败".into()))
}

/// 插件 id 必须写全 `name@marketplace`，两段都只允许文件名安全字符。
/// 只写名字时 CLI 会在所有市场里挑，可能装错插件。
fn validate_plugin_id(id: &str) -> Result<(), AppError> {
    let Some((name, marketplace)) = id.split_once('@') else {
        return Err(AppError::InvalidInput(
            "插件 id 必须写成 name@marketplace".into(),
        ));
    };
    if !is_safe_segment(name) || !is_safe_segment(marketplace) {
        return Err(AppError::InvalidInput(format!("插件 id 含非法字符：{id}")));
    }
    Ok(())
}

/// 插件名、市场名都直接进 CLI 参数并参与目录名。
/// 字符集与 `.` / `..` 规则复用 `store::is_safe_id`，这里只叠加 CLI 特有的
/// 「不能以 `-` 开头」——否则该值会被当成命令行选项。
fn is_safe_segment(part: &str) -> bool {
    crate::store::is_safe_id(part) && !part.starts_with('-')
}

fn validate_marketplace_name(name: &str) -> Result<(), AppError> {
    if is_safe_segment(name) {
        Ok(())
    } else {
        Err(AppError::InvalidInput(format!("市场名含非法字符：{name}")))
    }
}

/// 市场来源可以是 `owner/repo`、`owner/repo@ref`、https URL、`git@host:repo` 或本地路径。
/// 不能以 `-` 开头（会被 CLI 当成选项），也不能带空白、控制字符或反斜杠。
fn validate_marketplace_source(source: &str) -> Result<String, AppError> {
    let source = source.trim();
    if source.is_empty() || source.len() > 512 || source.starts_with('-') {
        return Err(AppError::InvalidInput(
            "市场来源不能为空、不能超过 512 字符，也不能以 - 开头".into(),
        ));
    }
    if source
        .chars()
        .any(|ch| ch.is_control() || ch == '\\' || ch.is_whitespace())
    {
        return Err(AppError::InvalidInput(
            "市场来源不能包含空白、控制字符或反斜杠".into(),
        ));
    }
    Ok(source.to_string())
}

fn action_outcome(value: &Value, changed: bool) -> PluginActionOutcome {
    PluginActionOutcome {
        changed,
        message: str_field(value, "message"),
    }
}

/// 执行 `claude ... --json` 并返回原始输出。参数走数组，不拼 shell。
/// 联网的动作把应用设置里的代理导出给子进程：CLI 用 git 拉市场，只认环境变量。
fn run_claude(args: &[&str], proxy: Option<&ProxyConfig>) -> Result<Output, AppError> {
    let mut command = hidden_command("claude");
    command.args(args);
    if let Some(proxy) = proxy {
        for (key, value) in proxy.env_pairs()? {
            command.env(key, value);
        }
    }
    let output = command
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                AppError::Unsupported("没找到 claude 命令，请先安装 Claude Code CLI".into())
            }
            _ => AppError::Plugin(format!("启动 claude 失败：{error}")),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let code = output
            .status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "信号终止".into());
        return Err(AppError::Plugin(if detail.is_empty() {
            format!("claude {} 失败（退出码 {code}）", args.join(" "))
        } else {
            format!("claude {} 失败：{detail}", args.join(" "))
        }));
    }
    Ok(output)
}

/// 只读命令要求 stdout 是合法 JSON；空输出说明 CLI 行为异常，必须报错。
fn run_claude_json(args: &[&str]) -> Result<Value, AppError> {
    let output = run_claude(args, None)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if stdout.is_empty() {
        return Err(AppError::Plugin(format!(
            "claude {} 没有输出，无法读取插件状态",
            args.join(" ")
        )));
    }
    serde_json::from_str(stdout).map_err(|error| {
        AppError::Plugin(format!(
            "无法解析 claude {} 的输出：{error}",
            args.join(" ")
        ))
    })
}

/// 写操作成功即可；`--json` 没有输出时按空结果处理。
fn run_claude_action(args: &[&str], proxy: Option<&ProxyConfig>) -> Result<Value, AppError> {
    let output = run_claude(args, proxy)?;
    Ok(parse_json_result(&String::from_utf8_lossy(&output.stdout)))
}

/// 写命令的 `--json` 结果不保证是 stdout 的唯一一行（`marketplace add` 会先打印进度），
/// CLI 约定机器可读结果在最后一行；逐行回退，避免丢掉 `updateOutcome` 等字段。
fn parse_json_result(stdout: &str) -> Value {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Value::Null;
    }
    if let Ok(value) = serde_json::from_str(trimmed) {
        return value;
    }
    trimmed
        .lines()
        .rev()
        .map(str::trim)
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or(Value::Null)
}

/// 兼容两种输出：`plugin list --json` 直接是数组，带 `--available` 时是
/// `{installed, available}`。阶段一只取已安装。
///
/// 其他形状必须报错：静默返回空列表会被用户理解成「一个插件都没装」。
fn parse_plugins(value: &Value) -> Result<Vec<PluginEntry>, AppError> {
    let items = match value {
        Value::Array(items) => items.as_slice(),
        Value::Object(_) => value
            .get("installed")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                AppError::Plugin(
                    "claude plugin list 的输出既不是数组，也没有 installed 列表".into(),
                )
            })?,
        _ => {
            return Err(AppError::Plugin(
                "claude plugin list 的输出不是预期的插件列表".into(),
            ))
        }
    };
    Ok(items.iter().filter_map(parse_plugin_entry).collect())
}

fn parse_plugin_entry(item: &Value) -> Option<PluginEntry> {
    let id = item
        .get("id")
        .or_else(|| item.get("pluginId"))
        .and_then(Value::as_str)?;
    if is_skills_dir_id(id) {
        return None;
    }
    let name = id
        .split_once('@')
        .map(|(name, _)| name)
        .unwrap_or(id)
        .to_string();
    let scope = item
        .get("scope")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(PluginEntry {
        id: id.to_string(),
        name,
        version: str_field(item, "version"),
        enabled: item
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        manageable: scope.as_deref().is_none_or(|scope| scope == "user"),
        scope,
        project_path: str_field(item, "projectPath"),
        install_path: str_field(item, "installPath"),
    })
}

/// 市场列表必须是数组；其他形状报错，避免把 CLI 异常伪装成「没有市场」。
fn parse_marketplaces(value: &Value) -> Result<Vec<PluginMarketplace>, AppError> {
    let items = value.as_array().ok_or_else(|| {
        AppError::Plugin("claude plugin marketplace list 的输出不是预期的市场列表".into())
    })?;
    Ok(items
        .iter()
        .filter_map(|item| {
            Some(PluginMarketplace {
                name: str_field(item, "name")?,
                source: str_field(item, "source").unwrap_or_default(),
                repo: str_field(item, "repo"),
                install_location: str_field(item, "installLocation"),
            })
        })
        .collect())
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_installed_plugin_list() {
        let value: Value = serde_json::from_str(
            r#"[
                {
                    "id": "claude-mem@thedotmack",
                    "version": "15.6.0",
                    "scope": "user",
                    "enabled": true,
                    "installPath": "C:\\Users\\me\\.claude\\plugins\\cache\\thedotmack\\claude-mem\\15.6.0",
                    "lastUpdated": "2026-10-30T01:54:06.132Z"
                },
                {
                    "id": "local-plugin@some-market",
                    "scope": "project",
                    "enabled": false,
                    "projectPath": "D:/work/app"
                }
            ]"#,
        )
        .unwrap();

        let plugins = parse_plugins(&value).unwrap();
        assert_eq!(plugins.len(), 2);
        assert_eq!(plugins[0].name, "claude-mem");
        assert!(plugins[0].enabled);
        assert!(plugins[0].manageable);
        assert_eq!(plugins[0].version.as_deref(), Some("15.6.0"));

        // project 范围跟随项目目录，只读展示。
        assert_eq!(plugins[1].scope.as_deref(), Some("project"));
        assert!(!plugins[1].manageable);
        assert_eq!(plugins[1].project_path.as_deref(), Some("D:/work/app"));
    }

    #[test]
    fn accepts_the_installed_available_wrapper_shape() {
        let value: Value = serde_json::from_str(
            r#"{
                "installed": [{"id": "a@m", "version": "1.0.0"}],
                "available": [{"pluginId": "b@m", "name": "b"}]
            }"#,
        )
        .unwrap();
        let plugins = parse_plugins(&value).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "a@m");
    }

    #[test]
    fn skips_entries_without_id_instead_of_panicking() {
        let value: Value = serde_json::from_str(r#"[{"version":"1.0.0"}]"#).unwrap();
        assert!(parse_plugins(&value).unwrap().is_empty());
    }

    /// `skills-dir` 是 Claude Code 给个人 skills 目录起的隐式市场：
    /// 带 `.claude-plugin/plugin.json` 的 Skill 会被 CLI 当作插件报出来，这里必须滤掉。
    #[test]
    fn hides_skills_dir_entries_from_the_plugin_list() {
        let value: Value = serde_json::from_str(
            r#"[
                {"id": "claude-mem@thedotmack", "version": "17.2.2"},
                {
                    "id": "video-shotcraft@skills-dir",
                    "version": "1.0.0",
                    "installPath": "C:\\Users\\me\\.claude\\skills\\video-shotcraft"
                }
            ]"#,
        )
        .unwrap();
        let plugins = parse_plugins(&value).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "claude-mem@thedotmack");
    }

    #[test]
    fn unexpected_output_shapes_are_errors_not_empty_lists() {
        let object = serde_json::json!({ "plugins": [] });
        assert!(parse_plugins(&object).is_err());
        assert!(parse_plugins(&Value::Null).is_err());
        assert!(parse_marketplaces(&object).is_err());
        assert!(parse_marketplaces(&Value::Null).is_err());
    }

    #[test]
    fn parses_marketplaces_with_github_source() {
        let value: Value = serde_json::from_str(
            r#"[
                {
                    "name": "claude-plugins-official",
                    "source": "github",
                    "repo": "anthropics/claude-plugins-official",
                    "installLocation": "C:\\Users\\me\\.claude\\plugins\\marketplaces\\claude-plugins-official"
                }
            ]"#,
        )
        .unwrap();
        let markets = parse_marketplaces(&value).unwrap();
        assert_eq!(markets.len(), 1);
        assert_eq!(markets[0].name, "claude-plugins-official");
        assert_eq!(
            markets[0].repo.as_deref(),
            Some("anthropics/claude-plugins-official")
        );
    }

    #[test]
    fn plugin_ids_must_name_a_marketplace_and_stay_safe() {
        for ok in ["eli5@claude-community", "claude-mem@thedotmack", "a.b_c-1@m.2"] {
            assert!(validate_plugin_id(ok).is_ok(), "{ok} 应当合法");
        }
        for bad in [
            "eli5",
            "@market",
            "name@",
            "na me@market",
            "name@mar ket",
            "name@../evil",
            "name@m@rket",
            "..@market",
            ".@market",
            "-x@market",
            "name@..",
            "name@.",
        ] {
            assert!(validate_plugin_id(bad).is_err(), "{bad} 应当被拒绝");
        }
    }

    #[test]
    fn marketplace_sources_and_names_are_validated() {
        for ok in [
            "anthropics/claude-plugins-official",
            "owner/repo@v1",
            "https://github.com/a/b",
            "git@github.com:a/b.git",
            "D:/marketplaces/demo",
        ] {
            assert!(validate_marketplace_source(ok).is_ok(), "{ok} 应当合法");
        }
        for bad in ["", "-x", "a b", "a\\b", "line\nbreak"] {
            assert!(validate_marketplace_source(bad).is_err(), "{bad} 应当被拒绝");
        }
        assert!(validate_marketplace_name("claude-plugins-official").is_ok());
        assert!(validate_marketplace_name("bad name").is_err());
        assert!(validate_marketplace_name("../evil").is_err());
        assert!(validate_marketplace_name(".").is_err());
        assert!(validate_marketplace_name("..").is_err());
    }

    #[test]
    fn compares_dotted_versions_numerically() {
        assert_eq!(compare_versions("17.2.10", "17.2.2"), Some(Ordering::Greater));
        assert_eq!(compare_versions("1.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("v2.0.0", "1.9.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("1.0.0-beta", "1.0.0"), None);
        assert_eq!(compare_versions("1.x", "1.0.0"), None);
    }

    fn plugin_entry(id: &str, version: Option<&str>) -> PluginEntry {
        PluginEntry {
            id: id.to_string(),
            name: id.split_once('@').map_or(id, |(name, _)| name).to_string(),
            version: version.map(str::to_string),
            enabled: true,
            scope: Some("user".into()),
            project_path: None,
            install_path: None,
            manageable: true,
        }
    }

    #[test]
    fn reads_updates_from_the_marketplace_manifests() {
        let installed = vec![
            plugin_entry("claude-mem@thedotmack", Some("17.2.0")),
            // 同一插件装在两个 scope：只检查一次。
            plugin_entry("claude-mem@thedotmack", Some("17.2.0")),
            plugin_entry("rust-analyzer-lsp@claude-plugins-official", Some("1.0.0")),
            plugin_entry("future@market", Some("2.0.0")),
            plugin_entry("video-shotcraft@skills-dir", Some("1.0.0")),
        ];
        let mut latest = HashMap::new();
        latest.insert("claude-mem@thedotmack".to_string(), "17.2.2".to_string());
        latest.insert(
            "rust-analyzer-lsp@claude-plugins-official".to_string(),
            "1.0.0".to_string(),
        );

        let report = build_check_report(installed, &latest, &HashSet::new());
        assert_eq!(report.updates.len(), 1);
        assert_eq!(report.updates[0].id, "claude-mem@thedotmack");
        assert_eq!(
            report.updates[0].latest_version.as_deref(),
            Some("17.2.2")
        );
        assert!(report.updates[0].update_available);
        assert_eq!(
            report.up_to_date,
            vec!["rust-analyzer-lsp@claude-plugins-official"]
        );
        assert_eq!(report.unknown.len(), 1);
        assert_eq!(report.unknown[0].id, "future@market");
        assert!(report.unknown[0].note.is_some());
    }

    #[test]
    fn reads_versions_from_a_marketplace_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join(".claude-plugin");
        std::fs::create_dir_all(&manifest).unwrap();
        std::fs::write(
            manifest.join("marketplace.json"),
            r#"{"plugins":[{"name":"a","version":"1.2.3"},{"name":"b"}]}"#,
        )
        .unwrap();

        let versions = read_marketplace_versions(dir.path()).unwrap();
        assert_eq!(versions, vec![("a".to_string(), "1.2.3".to_string())]);
    }

    #[test]
    fn action_json_is_read_from_the_last_stdout_line() {
        let stdout = "Resolving marketplace...\nCloned repo\n{\"updateOutcome\":\"up_to_date\",\"message\":\"已是最新\"}";
        let value = parse_json_result(stdout);
        assert_eq!(value["updateOutcome"], "up_to_date");

        assert!(parse_json_result("").is_null());
        assert!(parse_json_result("not json at all").is_null());
        assert_eq!(parse_json_result("{\"ok\":true}")["ok"], true);
    }

    /// 真实 CLI 验证：需要本机安装 Claude Code，默认不跑。
    #[test]
    #[ignore = "需要本机安装 claude CLI"]
    fn reads_plugins_from_the_real_cli() {
        let plugins = list_plugins().expect("读取插件列表失败");
        assert!(
            plugins.iter().all(|plugin| plugin.id.contains('@')),
            "插件 id 应带市场名：{plugins:?}"
        );
    }

    #[test]
    #[ignore = "需要本机安装 claude CLI"]
    fn checks_updates_from_the_real_cli() {
        let report = check_updates().expect("检查插件更新失败");
        assert!(report.checked_at > 0);
        // 本机两个已安装插件都在各自市场的清单里；读不到清单会落到 unknown。
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);
        for update in &report.updates {
            assert!(update.update_available);
            assert!(update.latest_version.is_some(), "{update:?}");
        }
    }
}
