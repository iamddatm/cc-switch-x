use crate::error::AppError;
use crate::store::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 本机应用设置：只存路径与偏好，不含资产内容，也不参与任何同步。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// 缺该字段时取默认根：设置文件被外部改坏（只留下部分键）时，启动与保存都得继续可用，
    /// 不能因为一个键把整机设置写入全部锁死。
    #[serde(default = "default_store_root")]
    pub store_root: PathBuf,
    #[serde(default = "default_theme")]
    pub theme: Theme,
    /// 全局启用的 agent；None = 全部启用（兼容旧设置文件）。
    #[serde(default)]
    pub enabled_agents: Option<Vec<String>>,
    /// Agents 页的显示顺序；None = 按内置注册表顺序。未列出的 agent 排在已列出的之后。
    #[serde(default)]
    pub agent_order: Option<Vec<String>>,
    /// 关闭主窗口时隐藏到托盘，而不是退出应用。
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    /// 发现新版本后自动下载、安装并重启；无人值守的机器默认开启，可在设置里取消勾选。
    #[serde(default = "default_true")]
    pub auto_update: bool,
    /// 全局出站代理；密码不进设置文件，单独放在 secrets.local.json。
    #[serde(default)]
    pub proxy: ProxySettings,
    /// Skill 发现用的仓库；None = 内置默认仓库。
    #[serde(default)]
    pub skill_repos: Option<Vec<SkillRepo>>,
    /// 用户从仓库列表里删掉过的仓库（小写 `owner/name`）。已安装 Skill 的来源仓库
    /// 自动并入列表时跳过它们，避免删掉的仓库下次启动又被加回来。
    #[serde(default)]
    pub skill_repos_ignored: Option<Vec<String>>,
    /// 备份策略与 Git 备份；旧设置文件缺少该字段时整套取默认值。
    #[serde(default)]
    pub backup: BackupSettings,
    /// WebDAV 云备份；密码单独放在 secrets.local.json。
    #[serde(default)]
    pub cloud: CloudBackupSettings,
}

/// 备份策略：间隔 0 表示关闭自动快照；保留份数只作用于 `backups/snapshots`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSettings {
    #[serde(default = "default_backup_interval")]
    pub interval_hours: u32,
    #[serde(default = "default_backup_retain")]
    pub retain_count: u32,
    #[serde(default)]
    pub git: GitBackupSettings,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            interval_hours: default_backup_interval(),
            retain_count: default_backup_retain(),
            git: GitBackupSettings::default(),
        }
    }
}

/// Git 备份：enabled 仅在远端验证通过后由用户开启；关闭只停自动同步，不删仓库。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitBackupSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_commit: bool,
    #[serde(default = "default_true")]
    pub auto_pull: bool,
    /// 远端地址只接受 https/ssh/git@；凭据交给系统 git。
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default = "default_branch")]
    pub branch: String,
}

impl Default for GitBackupSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_commit: true,
            auto_pull: true,
            remote: None,
            branch: default_branch(),
        }
    }
}

/// 云备份通道类型：两种通道共用同一套同步策略与运行状态，连接参数各自保存。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudProvider {
    #[default]
    Webdav,
    Oss,
}

/// 一个 WebDAV 账号：连接参数存设置文件，密码只存 secrets.local.json。
/// `id` 是稳定标识，同时用作该账号的密钥键名，只允许 `[A-Za-z0-9._-]`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavAccount {
    pub id: String,
    /// 显示名；为空时界面用「用户名 @ 主机」兜底。
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default = "default_cloud_remote_dir")]
    pub remote_dir: String,
}

/// 云备份：远端只保留一份最新状态包；与 Git 自动同步互斥，密码单独放在 secrets.local.json。
/// WebDAV 与阿里云 OSS 的配置并存保存，`provider` 决定当前启用哪一种。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBackupSettings {
    /// 通道是否启用：决定它参与「远端备份方式」单选，与 Git 互斥。
    /// 关闭只停自动上传，不影响手动「立即上传」。
    #[serde(default)]
    pub enabled: bool,
    /// 真源变化后是否自动上传；必须先启用通道。
    #[serde(default)]
    pub auto_upload: bool,
    /// 启动或变化检测后是否自动下载；必须先启用通道。与自动上传互不绑定。
    #[serde(default)]
    pub auto_download: bool,
    /// 上传防抖窗口（小时），只接受 1–24。
    #[serde(default = "default_upload_delay_hours")]
    pub upload_delay_hours: u32,
    /// 当前启用的通道；换通道会作废旧远端的同步基线。
    #[serde(default)]
    pub provider: CloudProvider,
    // ── WebDAV ──
    /// WebDAV 全套账号；密码按账号 id 存在 secrets.local.json。
    #[serde(default)]
    pub webdav_accounts: Vec<WebDavAccount>,
    /// 当前使用的 WebDAV 账号 id；为空或找不到时回退到第一个账号。
    #[serde(default)]
    pub active_webdav: Option<String>,
    // 旧版单账号字段：只在 `webdav_accounts` 为空时回退使用（见 effective_webdav_accounts）。
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default = "default_cloud_remote_dir")]
    pub remote_dir: String,
    // ── 阿里云 OSS（S3 兼容接口）──
    #[serde(default)]
    pub oss_region: String,
    #[serde(default)]
    pub oss_bucket: String,
    #[serde(default)]
    pub oss_access_key_id: String,
    #[serde(default = "default_cloud_remote_dir")]
    pub oss_prefix: String,
}

impl Default for CloudBackupSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_upload: false,
            auto_download: false,
            upload_delay_hours: default_upload_delay_hours(),
            provider: CloudProvider::default(),
            webdav_accounts: Vec::new(),
            active_webdav: None,
            base_url: String::new(),
            username: String::new(),
            remote_dir: default_cloud_remote_dir(),
            oss_region: String::new(),
            oss_bucket: String::new(),
            oss_access_key_id: String::new(),
            oss_prefix: default_cloud_remote_dir(),
        }
    }
}

pub(crate) fn default_cloud_remote_dir() -> String {
    "ccswitchx".to_string()
}

/// 旧版单账号配置迁移后的账号 id。使用它时密码仍读旧密钥位置，升级后无需重新输入。
pub const LEGACY_WEBDAV_ACCOUNT_ID: &str = "default";
/// WebDAV 账号数量上限：下拉与导入都要有界，防止异常文件把界面撑爆。
pub const MAX_WEBDAV_ACCOUNTS: usize = 50;

/// 有效 WebDAV 账号列表：新字段非空时直接使用；否则把旧单账号字段摊成一个账号。
/// 旧设置文件没有 `webdavAccounts`，读设置时不能丢配置，所以迁移放在读取侧而不是落盘时。
pub fn effective_webdav_accounts(cloud: &CloudBackupSettings) -> Vec<WebDavAccount> {
    if !cloud.webdav_accounts.is_empty() {
        return cloud.webdav_accounts.clone();
    }
    if cloud.base_url.trim().is_empty() {
        return Vec::new();
    }
    vec![WebDavAccount {
        id: LEGACY_WEBDAV_ACCOUNT_ID.to_string(),
        name: "默认账号".to_string(),
        base_url: cloud.base_url.clone(),
        username: cloud.username.clone(),
        remote_dir: cloud.remote_dir.clone(),
    }]
}

/// 当前账号：`active_webdav` 命中就用它，否则回退到第一个账号。
pub fn active_webdav_account(cloud: &CloudBackupSettings) -> Option<WebDavAccount> {
    let accounts = effective_webdav_accounts(cloud);
    cloud
        .active_webdav
        .as_ref()
        .and_then(|id| accounts.iter().find(|account| &account.id == id).cloned())
        .or_else(|| accounts.first().cloned())
}

/// 把当前账号摊平回旧字段：只认单账号的同步流水线仍通过 `base_url` 等字段取连接参数。
pub fn flatten_active_webdav_account(cloud: &mut CloudBackupSettings) {
    if let Some(account) = active_webdav_account(cloud) {
        cloud.base_url = account.base_url;
        cloud.username = account.username;
        cloud.remote_dir = account.remote_dir;
    }
}

/// 账号 id 直接参与密钥键名，不能含点以外的分隔符；长度与资产 id 保持同一上限。
pub fn validate_webdav_account_id(raw: &str) -> Result<(), AppError> {
    let valid = !raw.is_empty()
        && raw.len() <= 128
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if valid {
        Ok(())
    } else {
        Err(AppError::InvalidInput(format!(
            "WebDAV 账号 id 只能包含字母、数字、`.`、`_`、`-`，且不超过 128 字符：{raw}"
        )))
    }
}

pub(crate) fn default_upload_delay_hours() -> u32 {
    1
}

fn default_backup_interval() -> u32 {
    24
}

fn default_backup_retain() -> u32 {
    10
}

/// Git 分支名：允许常见的 `feature/x`，但拒绝会改变 CLI 语义或以 ref 语法歧义结尾的名字。
pub fn validate_git_branch(branch: &str) -> Result<(), String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err("分支名不能为空".into());
    }
    if branch.len() > 200 {
        return Err("分支名过长".into());
    }
    if branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch == "HEAD"
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
        || branch.contains('\\')
    {
        return Err(format!("非法分支名：{branch}"));
    }
    if !branch
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '/' | '-'))
    {
        return Err(format!("分支名只能包含字母、数字、`.`、`_`、`/`、`-`：{branch}"));
    }
    Ok(())
}

/// 远端地址：凭据交给系统 git，因此这里只拒绝明显会把凭据写进配置/命令的写法。
pub fn validate_git_remote(remote: &str) -> Result<(), String> {
    let remote = remote.trim();
    if remote.is_empty() {
        return Err("远端地址不能为空".into());
    }
    if remote.starts_with('-') || remote.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err("远端地址包含非法字符".into());
    }
    let lower = remote.to_ascii_lowercase();
    if lower.starts_with("https://") {
        let rest = &remote[remote.find("://").map(|i| i + 3).unwrap_or(0)..];
        let host_part = rest.split('/').next().unwrap_or_default();
        if host_part.contains('@') {
            return Err("不要把用户名或令牌写进 https 地址，凭据请交给系统 git 管理".into());
        }
        return Ok(());
    }
    if lower.starts_with("http://") {
        return Err("远端必须使用 https://，不接受明文 http".into());
    }
    if lower.starts_with("ssh://") || lower.starts_with("file://") {
        return Ok(());
    }
    // scp 风格的 `git@host:path`
    if remote.starts_with("git@") && remote.contains(':') {
        return Ok(());
    }
    Err("远端地址只支持 https://、ssh://、file:// 或 git@host:path".into())
}

/// OSS 地域 ID（如 `cn-hangzhou`）。空值表示清除该通道；只允许字母、数字与短横线。
pub fn validate_oss_region(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Ok(raw);
    }
    if raw.len() > 64
        || !raw
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    {
        return Err(AppError::InvalidInput(format!(
            "OSS 地域格式无效（示例：cn-hangzhou）：{raw}"
        )));
    }
    Ok(raw)
}

/// OSS Bucket 名：3–63 位，小写字母、数字与短横线，不能以短横线开头或结尾。
pub fn validate_oss_bucket(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Ok(raw);
    }
    let valid = (3..=63).contains(&raw.len())
        && raw
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !raw.starts_with('-')
        && !raw.ends_with('-');
    if !valid {
        return Err(AppError::InvalidInput(format!(
            "OSS Bucket 名称无效（3–63 位小写字母、数字或短横线）：{raw}"
        )));
    }
    Ok(raw)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySettings {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    /// 代理开关：关闭时保留地址与凭据，但所有出站请求直连。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 云端备份（WebDAV / OSS）是否也走这个代理；关闭后云备份直连。缺省 true，旧设置文件行为不变。
    #[serde(default = "default_true")]
    pub webdav_uses_proxy: bool,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            url: None,
            username: None,
            enabled: true,
            webdav_uses_proxy: true,
        }
    }
}

/// Skill 发现仓库。owner/name 必须能被解析成 GitHub 坐标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRepo {
    pub owner: String,
    pub name: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl SkillRepo {
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

fn default_branch() -> String {
    "main".to_string()
}

fn default_theme() -> Theme {
    Theme::System
}

fn default_true() -> bool {
    true
}

/// 原版 cc-switch 内置的四个仓库；用户改过仓库列表后不再使用这份。
pub fn default_skill_repos() -> Vec<SkillRepo> {
    [
        ("anthropics", "skills", "main"),
        ("ComposioHQ", "awesome-claude-skills", "master"),
        ("cexll", "myclaude", "master"),
        ("JimLiu", "baoyu-skills", "main"),
    ]
    .into_iter()
    .map(|(owner, name, branch)| SkillRepo {
        owner: owner.to_string(),
        name: name.to_string(),
        branch: branch.to_string(),
        enabled: true,
    })
    .collect()
}

pub fn effective_skill_repos(settings: &AppSettings) -> Vec<SkillRepo> {
    settings
        .skill_repos
        .clone()
        .unwrap_or_else(default_skill_repos)
}

/// 未设置过范围时视为全部启用；显式空数组表示全部禁用。
pub fn is_agent_enabled(settings: &AppSettings, agent_id: &str) -> bool {
    settings
        .enabled_agents
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|id| id == agent_id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
    System,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            store_root: default_store_root(),
            theme: Theme::System,
            enabled_agents: None,
            agent_order: None,
            close_to_tray: true,
            auto_update: true,
            proxy: ProxySettings::default(),
            skill_repos: None,
            skill_repos_ignored: None,
            backup: BackupSettings::default(),
            cloud: CloudBackupSettings::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 解析失败：{0}")]
    Json(#[from] serde_json::Error),
}

pub fn default_store_root() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ccswitchx")
}

pub fn settings_path() -> Result<PathBuf, SettingsError> {
    let base = dirs::config_dir()
        .or_else(dirs::home_dir)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no config dir"))?;
    Ok(base.join("cc-switch-x").join("settings.json"))
}

pub fn load() -> Result<AppSettings, SettingsError> {
    load_or_recover_from(&settings_path()?)
}

/// 启动路径专用：设置文件能读但解析失败时，先把原文件改名保留，再用默认值启动。
/// 读改写路径（导入账号、切换设置）仍用 `load_from`，解析失败就报错，
/// 绝不让默认值覆盖用户文件。
pub fn load_or_recover_from(path: &Path) -> Result<AppSettings, SettingsError> {
    match load_from(path) {
        Ok(settings) => Ok(settings),
        Err(SettingsError::Json(error)) => {
            preserve_unreadable(path, &error)?;
            Ok(AppSettings::default())
        }
        Err(error) => Err(error),
    }
}

/// 把损坏的设置文件改名到同目录的 `.unreadable-<时间戳>`；改名失败时返回错误，
/// 宁可启动失败也不能让后续保存覆盖原文件。
fn preserve_unreadable(path: &Path, error: &serde_json::Error) -> Result<(), SettingsError> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S-%3f");
    let backup = path.with_file_name(format!("{file_name}.unreadable-{stamp}"));
    std::fs::rename(path, &backup)?;
    eprintln!(
        "设置文件解析失败，已保留为 {}，本次使用默认设置：{error}",
        backup.display()
    );
    Ok(())
}

pub fn load_from(path: &Path) -> Result<AppSettings, SettingsError> {
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let bytes = std::fs::read(path)?;
    let settings: AppSettings = serde_json::from_slice(&bytes)?;
    Ok(settings)
}

pub fn save(settings: &AppSettings) -> Result<(), SettingsError> {
    save_to(&settings_path()?, settings)
}

pub fn save_to(path: &Path, settings: &AppSettings) -> Result<(), SettingsError> {
    let bytes = serde_json::to_vec_pretty(settings)?;
    write_atomic(path, &bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_file_returns_default() {
        let dir = tempdir().unwrap();
        let settings = load_from(&dir.path().join("settings.json")).unwrap();
        assert_eq!(settings.theme, Theme::System);
        assert!(settings.store_root.ends_with(".ccswitchx"));
        assert!(settings.auto_update, "无人值守的机器默认自动更新");
    }

    #[test]
    fn roundtrip_preserves_values() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let settings = AppSettings {
            store_root: dir.path().join("data"),
            theme: Theme::Dark,
            enabled_agents: Some(vec!["claude".into()]),
            agent_order: Some(vec!["pi".into(), "claude".into()]),
            close_to_tray: false,
            auto_update: false,
            proxy: ProxySettings {
                url: Some("http://127.0.0.1:7890".into()),
                username: Some("me".into()),
                enabled: false,
                webdav_uses_proxy: false,
            },
            skill_repos: Some(vec![SkillRepo {
                owner: "acme".into(),
                name: "skills".into(),
                branch: "dev".into(),
                enabled: false,
            }]),
            skill_repos_ignored: Some(vec!["gone/repo".into()]),
            backup: BackupSettings {
                interval_hours: 12,
                retain_count: 5,
                git: GitBackupSettings {
                    enabled: true,
                    auto_commit: false,
                    auto_pull: false,
                    remote: Some("git@github.com:me/assets.git".into()),
                    branch: "backup".into(),
                },
            },
            cloud: CloudBackupSettings {
                enabled: true,
                auto_upload: true,
                auto_download: false,
                upload_delay_hours: 6,
                base_url: "https://dav.example.com/dav".into(),
                username: "me".into(),
                remote_dir: "backups/ccswitchx".into(),
                ..CloudBackupSettings::default()
            },
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
    }

    #[test]
    fn cloud_settings_default_auto_flags() {
        let cloud = CloudBackupSettings::default();
        assert!(!cloud.enabled);
        assert!(!cloud.auto_upload);
        assert!(!cloud.auto_download);
        assert_eq!(cloud.upload_delay_hours, 1);
    }

    #[test]
    fn cloud_settings_missing_new_fields_read_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{"cloud":{"enabled":true,"autoUpload":true,"baseUrl":"https://dav.example.com/dav","username":"me","remoteDir":"ccswitchx"}}"#,
        )
        .unwrap();
        let loaded = load_from(&path).unwrap();
        assert!(loaded.cloud.enabled);
        assert!(loaded.cloud.auto_upload);
        assert!(!loaded.cloud.auto_download);
        assert_eq!(loaded.cloud.upload_delay_hours, 1);
    }

    #[test]
    fn settings_file_missing_store_root_falls_back_to_default() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"theme":"dark"}"#).unwrap();

        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.theme, Theme::Dark);
        assert!(loaded.store_root.ends_with(".ccswitchx"));

        // 读得出必须写得进：补全后的内容重新落盘，storeRoot 不再是空缺。
        save_to(&path, &loaded).unwrap();
        assert_eq!(load_from(&path).unwrap(), loaded);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("storeRoot"));
    }

    #[test]
    fn settings_file_missing_theme_falls_back_to_system() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({"storeRoot": dir.path().join("data")})).unwrap(),
        )
        .unwrap();

        assert_eq!(load_from(&path).unwrap().theme, Theme::System);
    }

    #[test]
    fn unset_scope_means_every_agent_is_enabled() {
        let settings = AppSettings::default();
        assert!(is_agent_enabled(&settings, "claude"));
        assert!(is_agent_enabled(&settings, "pi"));
    }

    #[test]
    fn explicit_scope_limits_the_visible_agents() {
        let settings = AppSettings {
            enabled_agents: Some(vec!["claude".into()]),
            ..AppSettings::default()
        };
        assert!(is_agent_enabled(&settings, "claude"));
        assert!(!is_agent_enabled(&settings, "pi"));
    }

    #[test]
    fn old_settings_files_get_safe_defaults_for_new_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let old = serde_json::json!({
            "storeRoot": dir.path().join("data"),
            "theme": "light",
            "enabledAgents": null
        });
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let loaded = load_from(&path).unwrap();
        assert!(loaded.close_to_tray, "旧设置应默认关闭到托盘");
        assert_eq!(loaded.proxy, ProxySettings::default());
        assert!(loaded.skill_repos.is_none());
        assert_eq!(effective_skill_repos(&loaded).len(), 4);
        assert_eq!(loaded.backup, BackupSettings::default());
        assert_eq!(loaded.backup.interval_hours, 24);
        assert_eq!(loaded.backup.retain_count, 10);
        assert!(!loaded.backup.git.enabled);
    }

    #[test]
    fn partial_backup_settings_get_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let value = serde_json::json!({
            "storeRoot": dir.path().join("data"),
            "theme": "system",
            "backup": {
                "intervalHours": 6,
                "git": { "enabled": true }
            }
        });
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.backup.interval_hours, 6);
        assert_eq!(loaded.backup.retain_count, 10);
        assert!(loaded.backup.git.enabled);
        assert!(loaded.backup.git.auto_commit);
        assert!(loaded.backup.git.auto_pull);
        assert_eq!(loaded.backup.git.branch, "main");
        assert!(loaded.backup.git.remote.is_none());
    }

    #[test]
    fn explicit_empty_repo_list_is_not_replaced_by_defaults() {
        let settings = AppSettings {
            skill_repos: Some(Vec::new()),
            ..AppSettings::default()
        };
        assert!(effective_skill_repos(&settings).is_empty());
    }

    #[test]
    fn invalid_json_is_an_error() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{not json").unwrap();
        assert!(load_from(&path).is_err());
    }

    #[test]
    fn broken_settings_are_preserved_and_defaults_are_used() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{not json").unwrap();

        let settings = load_or_recover_from(&path).unwrap();

        assert_eq!(settings, AppSettings::default());
        assert!(
            !path.exists(),
            "损坏文件必须改名，否则后续保存会覆盖原内容"
        );
        let preserved: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains(".unreadable-")
            })
            .collect();
        assert_eq!(preserved.len(), 1, "必须保留一份原文件");
        assert_eq!(
            std::fs::read_to_string(preserved[0].path()).unwrap(),
            "{not json"
        );
    }

    #[test]
    fn missing_settings_file_needs_no_recovery_copy() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(load_or_recover_from(&path).unwrap(), AppSettings::default());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn git_branch_and_remote_validation() {
        for ok in ["main", "feature/backup", "v1.2.3", "my_branch"] {
            assert!(validate_git_branch(ok).is_ok(), "{ok} 应当合法");
        }
        for bad in ["", "-x", "a..b", "a//b", "a/", "a.lock", "HEAD", "a b", "refs@{1}"] {
            assert!(validate_git_branch(bad).is_err(), "{bad} 应当被拒绝");
        }

        for ok in [
            "https://github.com/me/assets.git",
            "ssh://git@example.com/me/assets.git",
            "git@github.com:me/assets.git",
            "file:///tmp/assets.git",
        ] {
            assert!(validate_git_remote(ok).is_ok(), "{ok} 应当合法");
        }
        for bad in [
            "",
            "-oProxyCommand=calc",
            "http://example.com/repo.git",
            "https://user:token@example.com/repo.git",
            "ftp://example.com/repo.git",
            "git@host:path with space",
        ] {
            assert!(validate_git_remote(bad).is_err(), "{bad} 应当被拒绝");
        }
    }

    #[test]
    fn old_settings_files_get_default_cloud_settings() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let old = serde_json::json!({
            "storeRoot": dir.path().join("data"),
            "theme": "light",
            "enabledAgents": null
        });
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let loaded = load_from(&path).unwrap();
        assert!(!loaded.cloud.enabled);
        assert!(!loaded.cloud.auto_upload);
        assert_eq!(loaded.cloud.base_url, "");
        assert_eq!(loaded.cloud.username, "");
        assert_eq!(loaded.cloud.remote_dir, "ccswitchx");
    }

    #[test]
    fn legacy_single_webdav_account_is_read_as_a_migrated_account() {
        let cloud = CloudBackupSettings {
            base_url: "https://dav.example.com/dav".into(),
            username: "me".into(),
            remote_dir: "backups".into(),
            ..CloudBackupSettings::default()
        };
        let accounts = effective_webdav_accounts(&cloud);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, LEGACY_WEBDAV_ACCOUNT_ID);
        assert_eq!(accounts[0].remote_dir, "backups");
        assert_eq!(active_webdav_account(&cloud).unwrap().username, "me");
    }

    #[test]
    fn explicit_accounts_win_over_legacy_fields() {
        let cloud = CloudBackupSettings {
            webdav_accounts: vec![WebDavAccount {
                id: "b".into(),
                name: "B".into(),
                base_url: "https://b.example.com/dav".into(),
                username: "b".into(),
                remote_dir: "ccswitchx".into(),
            }],
            active_webdav: Some("b".into()),
            base_url: "https://legacy.example.com/dav".into(),
            username: "legacy".into(),
            ..CloudBackupSettings::default()
        };
        let active = active_webdav_account(&cloud).unwrap();
        assert_eq!(active.id, "b");
        assert_eq!(active.base_url, "https://b.example.com/dav");
    }

    #[test]
    fn unknown_active_account_falls_back_to_the_first_one() {
        let cloud = CloudBackupSettings {
            webdav_accounts: vec![
                WebDavAccount {
                    id: "a".into(),
                    name: String::new(),
                    base_url: "https://a.example.com/dav".into(),
                    username: "a".into(),
                    remote_dir: "ccswitchx".into(),
                },
                WebDavAccount {
                    id: "b".into(),
                    name: String::new(),
                    base_url: "https://b.example.com/dav".into(),
                    username: "b".into(),
                    remote_dir: "ccswitchx".into(),
                },
            ],
            active_webdav: Some("missing".into()),
            ..CloudBackupSettings::default()
        };
        assert_eq!(active_webdav_account(&cloud).unwrap().id, "a");
    }

    #[test]
    fn webdav_account_ids_are_restricted_to_safe_characters() {
        for ok in ["a", "acct-1", "team_a.b"] {
            assert!(validate_webdav_account_id(ok).is_ok(), "{ok} 应当合法");
        }
        for bad in ["", "a b", "a/b", "a\\b", &"x".repeat(129)] {
            assert!(validate_webdav_account_id(bad).is_err(), "{bad} 应当被拒绝");
        }
    }

    #[test]
    fn cloud_settings_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = AppSettings {
            cloud: CloudBackupSettings {
                enabled: true,
                auto_upload: true,
                auto_download: false,
                upload_delay_hours: 1,
                base_url: "https://dav.example.com/dav".into(),
                username: "me".into(),
                remote_dir: "backups/ccswitchx".into(),
                ..CloudBackupSettings::default()
            },
            ..AppSettings::default()
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
    }

}
