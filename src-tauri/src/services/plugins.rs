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
use crate::process::hidden_command;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Output;
use std::sync::Mutex;

/// 同一时刻只跑一个写操作，避免两个安装/切换交错改插件目录。
static ACTION_LOCK: Mutex<()> = Mutex::new(());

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

pub fn list_plugins() -> Result<Vec<PluginEntry>, AppError> {
    let value = run_claude_json(&["plugin", "list", "--json"])?;
    parse_plugins(&value)
}

pub fn list_marketplaces() -> Result<Vec<PluginMarketplace>, AppError> {
    let value = run_claude_json(&["plugin", "marketplace", "list", "--json"])?;
    parse_marketplaces(&value)
}

/// 安装到 user scope。不传 `-y`：市场声明的安装命令必须由用户亲自确认；
/// 由 CLI 失败并返回原因，本应用不代为同意。
pub fn install_plugin(id: &str) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    run_user_action(&["plugin", "install", id, "--scope", "user", "--json"])
}

/// 只从 user scope 卸载；`--keep-data` 保留插件持久化目录，便于重装恢复。
pub fn uninstall_plugin(id: &str) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    run_user_action(&[
        "plugin",
        "uninstall",
        id,
        "--scope",
        "user",
        "--keep-data",
        "--json",
    ])
}

pub fn set_plugin_enabled(id: &str, enabled: bool) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    let verb = if enabled { "enable" } else { "disable" };
    run_user_action(&["plugin", verb, id, "--scope", "user", "--json"])
}

pub fn update_plugin(id: &str) -> Result<PluginActionOutcome, AppError> {
    validate_plugin_id(id)?;
    let _guard = action_guard()?;
    let value = run_claude_action(&["plugin", "update", id, "--scope", "user", "--json"])?;
    let up_to_date = value.get("updateOutcome").and_then(Value::as_str) == Some("up_to_date");
    Ok(action_outcome(&value, !up_to_date))
}

/// 添加市场到 user scope。来源会被 Claude Code clone 到本地，必须由用户确认后再调用。
pub fn add_marketplace(source: &str) -> Result<PluginActionOutcome, AppError> {
    let source = validate_marketplace_source(source)?;
    run_user_action(&[
        "plugin",
        "marketplace",
        "add",
        &source,
        "--scope",
        "user",
        "--json",
    ])
}

/// 只移除 user scope 的声明；已安装的插件不会被卸载。
pub fn remove_marketplace(name: &str) -> Result<PluginActionOutcome, AppError> {
    validate_marketplace_name(name)?;
    run_user_action(&[
        "plugin",
        "marketplace",
        "remove",
        name,
        "--scope",
        "user",
        "--json",
    ])
}

/// 写操作的公共外壳：加锁 → 执行 → 统一 outcome。
/// 锁是并发安全不变量，不能靠每个动作各抄一份来维持。
fn run_user_action(args: &[&str]) -> Result<PluginActionOutcome, AppError> {
    let _guard = action_guard()?;
    let value = run_claude_action(args)?;
    Ok(action_outcome(&value, true))
}

/// 逐个刷新市场目录；一个失败不影响其余，最后把失败汇总成错误。
pub fn refresh_marketplaces() -> Result<PluginActionOutcome, AppError> {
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
        if let Err(error) = run_claude_action(&[
            "plugin",
            "marketplace",
            "update",
            &market.name,
            "--json",
        ]) {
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
fn run_claude(args: &[&str]) -> Result<Output, AppError> {
    let output = hidden_command("claude")
        .args(args)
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
    let output = run_claude(args)?;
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
fn run_claude_action(args: &[&str]) -> Result<Value, AppError> {
    let output = run_claude(args)?;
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
}
