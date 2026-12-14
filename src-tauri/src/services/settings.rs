use crate::domain::agent::builtin_agents;
use crate::domain::secret::SecretRef;
use crate::error::AppError;
use crate::net::{parse_github_input, webdav, ProxyConfig};
use crate::services::skill_discovery::{installed_metas, suggested_repos};
use crate::settings::{
    self, active_webdav_account, effective_skill_repos, effective_webdav_accounts,
    validate_webdav_account_id, AppSettings, BackupSettings, CloudProvider, SkillRepo, Theme,
    WebDavAccount,
};
use crate::store::secrets::Secrets;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// 代理密码与 MCP 等资产用同一套本地密钥文件分开存放。
pub const PROXY_SECRET_SCOPE: &str = "proxy";
pub const PROXY_SECRET_KEY: &str = "password";
/// WebDAV 密码。
pub const CLOUD_SECRET_SCOPE: &str = "cloud.webdav";
pub const CLOUD_SECRET_KEY: &str = "password";
/// 阿里云 OSS AccessKey Secret；与 WebDAV 密码分开存，切换通道时不互相覆盖。
pub const OSS_SECRET_SCOPE: &str = "cloud.oss";
pub const OSS_SECRET_KEY: &str = "access_key_secret";
pub const MAX_SKILL_REPOS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySettingsView {
    pub url: Option<String>,
    pub username: Option<String>,
    pub has_password: bool,
    /// 实际生效的开关；没填地址时恒为 false。
    pub enabled: bool,
    /// 云端备份（WebDAV / OSS）是否也用这个代理。
    pub webdav_uses_proxy: bool,
}

pub fn proxy_secret_ref() -> SecretRef {
    SecretRef {
        scope: PROXY_SECRET_SCOPE.into(),
        key: PROXY_SECRET_KEY.into(),
    }
}

pub fn proxy_view(settings: &AppSettings, secrets: &Secrets) -> ProxySettingsView {
    let url = settings
        .proxy
        .url
        .clone()
        .filter(|value| !value.trim().is_empty());
    let username = settings
        .proxy
        .username
        .clone()
        .filter(|value| !value.trim().is_empty());
    let has_password = url.is_some()
        && username.is_some()
        && secrets
            .get(&proxy_secret_ref())
            .is_some_and(|value| !value.is_empty());
    ProxySettingsView {
        url: url.clone(),
        username,
        has_password,
        enabled: url.is_some() && settings.proxy.enabled,
        webdav_uses_proxy: settings.proxy.webdav_uses_proxy,
    }
}

/// 密码语义：None = 保留旧密码，Some("") = 清除，Some(v) = 覆盖。
/// `enabled = false` 保留地址与凭据但按直连处理；清空地址则连同凭据一起清除。
pub fn set_proxy_at(
    config_path: &std::path::Path,
    secrets_path: &std::path::Path,
    url: String,
    username: String,
    password: Option<String>,
    enabled: bool,
    webdav_uses_proxy: bool,
) -> Result<(AppSettings, Secrets), AppError> {
    let mut current = settings::load_from(config_path)?;
    let mut secrets = Secrets::load(secrets_path)?;
    let url = url.trim();
    let username = username.trim();
    // 与地址存不存在无关：清空地址时保留用户对 WebDAV 的选择，重新填地址后不用再勾一次。
    current.proxy.webdav_uses_proxy = webdav_uses_proxy;

    if url.is_empty() {
        // 清空地址就是回到直连，认证信息一并清掉，避免留下无法使用的残留。
        current.proxy.url = None;
        current.proxy.username = None;
        current.proxy.enabled = false;
        secrets.remove(&proxy_secret_ref());
    } else {
        // 密码必须进 secrets 文件；地址里带 userinfo 会被原样写进 settings.json。
        if let Ok(parsed) = reqwest::Url::parse(url) {
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(AppError::InvalidInput(
                    "请把代理用户名和密码填在下方输入框，不要写进代理地址".into(),
                ));
            }
        }
        let username = (!username.is_empty()).then(|| username.to_string());
        let next_password = if username.is_none() {
            match password {
                Some(value) if !value.is_empty() => {
                    return Err(AppError::InvalidInput(
                        "填写代理密码前，请先填写代理用户名".into(),
                    ));
                }
                _ => {
                    // 没有用户名时认证信息没有意义，清掉旧密码避免留下无法使用的残留。
                    secrets.remove(&proxy_secret_ref());
                    None
                }
            }
        } else {
            match password {
                Some(value) if value.is_empty() => {
                    secrets.remove(&proxy_secret_ref());
                    None
                }
                Some(value) => Some(value),
                None => secrets.get(&proxy_secret_ref()).map(str::to_string),
            }
        };
        let config = ProxyConfig::new(
            Some(url.to_string()),
            username.clone(),
            next_password.clone(),
            enabled,
        );
        config.validate()?;
        current.proxy.url = Some(url.to_string());
        current.proxy.username = username;
        current.proxy.enabled = enabled;
        if let Some(value) = next_password {
            secrets.insert(&proxy_secret_ref(), &value);
        }
    }

    secrets.save(secrets_path)?;
    settings::save_to(config_path, &current)?;
    Ok((current, secrets))
}

/// 单个 WebDAV 账号的前端视图：密码不返回，只告诉界面是否已保存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavAccountView {
    pub id: String,
    pub base_url: String,
    pub username: String,
    pub remote_dir: String,
    pub has_password: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSettingsView {
    /// 通道是否启用（参与「远端备份方式」单选）。
    pub enabled: bool,
    /// 变化后是否自动上传；`enabled` 为假时恒为假。
    pub auto_upload: bool,
    /// 启动或变化检测后是否自动下载；`enabled` 为假时恒为假。
    pub auto_download: bool,
    /// 上传防抖窗口（小时），1–24。
    pub upload_delay_hours: u32,
    /// 当前启用的通道。
    pub provider: CloudProvider,
    /// WebDAV 全部账号。
    pub webdav_accounts: Vec<WebDavAccountView>,
    /// 当前使用的 WebDAV 账号 id。
    pub active_webdav: Option<String>,
    // 当前账号的摊平字段：保留给只读单个连接的调用方。
    pub base_url: String,
    pub username: String,
    pub remote_dir: String,
    pub has_password: bool,
    pub oss_region: String,
    pub oss_bucket: String,
    pub oss_access_key_id: String,
    pub oss_prefix: String,
    pub has_oss_secret: bool,
}

/// 保存时提交的单个 WebDAV 账号。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavAccountInput {
    pub id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub remote_dir: String,
    /// None = 保留该账号已保存的密码；空串 = 清除；Some(v) = 覆盖。
    #[serde(default)]
    pub password: Option<String>,
}

/// 云备份保存 / 测试连接的输入：两个通道的配置一起传，切换标签页不会丢掉另一边的已存配置。
/// `webdav_accounts` 非空时按整表保存；为空时回退到旧版单账号字段（兼容旧调用方与测试）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSettingsInput {
    #[serde(default)]
    pub provider: CloudProvider,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub auto_upload: bool,
    #[serde(default)]
    pub auto_download: bool,
    #[serde(default = "default_upload_delay_hours")]
    pub upload_delay_hours: u32,
    /// WebDAV 完整账号列表；每个账号的密码语义见 [`WebDavAccountInput`]。
    #[serde(default)]
    pub webdav_accounts: Vec<WebDavAccountInput>,
    /// 当前要使用的账号 id；为空或无效时取列表第一个。
    #[serde(default)]
    pub active_webdav: Option<String>,
    /// 旧版单账号字段；仅在 `webdav_accounts` 为空时使用。
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: String,
    /// 旧版单账号密码；None = 保留；空串 = 清除。
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub remote_dir: String,
    /// 测试连接时告诉后端去哪个账号取已保存密码；保存时忽略。
    #[serde(default)]
    pub webdav_account_id: Option<String>,
    #[serde(default)]
    pub oss_region: String,
    #[serde(default)]
    pub oss_bucket: String,
    #[serde(default)]
    pub oss_access_key_id: String,
    /// None = 保留已保存的 AccessKey Secret；空串 = 清除。
    #[serde(default)]
    pub oss_access_key_secret: Option<String>,
    #[serde(default)]
    pub oss_prefix: String,
}

fn default_upload_delay_hours() -> u32 {
    settings::default_upload_delay_hours()
}

/// 旧版单账号密码的位置；迁移后的 `default` 账号继续沿用，避免升级后要求重输密码。
pub fn cloud_secret_ref() -> SecretRef {
    SecretRef {
        scope: CLOUD_SECRET_SCOPE.into(),
        key: CLOUD_SECRET_KEY.into(),
    }
}

/// 每个 WebDAV 账号的密码位置：`cloud.webdav.<账号 id>` -> `password`。
pub fn webdav_secret_ref(account_id: &str) -> SecretRef {
    if account_id == settings::LEGACY_WEBDAV_ACCOUNT_ID {
        return cloud_secret_ref();
    }
    SecretRef {
        scope: format!("{CLOUD_SECRET_SCOPE}.{account_id}"),
        key: CLOUD_SECRET_KEY.into(),
    }
}

pub fn oss_secret_ref() -> SecretRef {
    SecretRef {
        scope: OSS_SECRET_SCOPE.into(),
        key: OSS_SECRET_KEY.into(),
    }
}

pub fn cloud_view(settings: &AppSettings, secrets: &Secrets) -> CloudSettingsView {
    let accounts: Vec<WebDavAccountView> = effective_webdav_accounts(&settings.cloud)
        .into_iter()
        .map(|account| WebDavAccountView {
            has_password: secrets
                .get(&webdav_secret_ref(&account.id))
                .is_some_and(|value| !value.is_empty()),
            id: account.id,
            base_url: account.base_url,
            username: account.username,
            remote_dir: account.remote_dir,
        })
        .collect();
    let active = active_webdav_account(&settings.cloud);
    let active_id = active.as_ref().map(|account| account.id.clone());
    let has_password = active_id
        .as_deref()
        .and_then(|id| secrets.get(&webdav_secret_ref(id)))
        .is_some_and(|value| !value.is_empty());
    CloudSettingsView {
        enabled: settings.cloud.enabled,
        auto_upload: settings.cloud.auto_upload,
        auto_download: settings.cloud.auto_download,
        upload_delay_hours: settings.cloud.upload_delay_hours,
        provider: settings.cloud.provider,
        webdav_accounts: accounts,
        active_webdav: active_id,
        base_url: active.as_ref().map(|account| account.base_url.clone()).unwrap_or_default(),
        username: active.as_ref().map(|account| account.username.clone()).unwrap_or_default(),
        remote_dir: active
            .as_ref()
            .map(|account| account.remote_dir.clone())
            .unwrap_or_else(|| settings.cloud.remote_dir.clone()),
        has_password,
        oss_region: settings.cloud.oss_region.clone(),
        oss_bucket: settings.cloud.oss_bucket.clone(),
        oss_access_key_id: settings.cloud.oss_access_key_id.clone(),
        oss_prefix: settings.cloud.oss_prefix.clone(),
        has_oss_secret: secrets
            .get(&oss_secret_ref())
            .is_some_and(|value| !value.is_empty()),
    }
}

/// 每个账号的连接指纹（不含显示名），用于判断当前通道的远端是否变化。
fn webdav_connection_key(
    account: Option<&WebDavAccount>,
    password: Option<&str>,
) -> Option<(String, String, String, String, Option<String>)> {
    account.map(|account| {
        (
            account.id.clone(),
            account.base_url.clone(),
            account.username.clone(),
            account.remote_dir.clone(),
            password.map(str::to_string),
        )
    })
}

/// 把表单提交的账号校验成可落盘的 canonical 账号，并解析密码的最终值。
fn prepare_webdav_account(
    input: WebDavAccountInput,
    secrets: &Secrets,
) -> Result<(WebDavAccount, Option<String>), AppError> {
    let id = input.id.trim().to_string();
    validate_webdav_account_id(&id)?;
    let base_url = webdav::normalize_base_url(&input.base_url)?;
    if base_url.is_empty() {
        return Err(AppError::InvalidInput("WebDAV 地址不能为空".into()));
    }
    let username = input.username.trim().to_string();
    if username.is_empty() {
        return Err(AppError::InvalidInput("请填写 WebDAV 用户名".into()));
    }
    let remote_dir = webdav::validate_remote_dir(&input.remote_dir)?;
    let password = match input.password {
        Some(value) if value.is_empty() => None,
        Some(value) => Some(value),
        None => secrets.get(&webdav_secret_ref(&id)).map(str::to_string),
    };
    Ok((
        WebDavAccount {
            id,
            base_url,
            username,
            remote_dir,
        },
        password,
    ))
}

/// 两个通道的配置分别校验并保存；只有当前通道需要「启用时完整」。
/// 密码语义：None = 保留旧值，Some("") = 清除，Some(v) = 覆盖。
/// 返回的第三项表示连接参数（通道 / 当前账号 / 凭据）是否变化，调用方据此作废旧远端的同步基线。
pub fn set_cloud_settings_at(
    config_path: &std::path::Path,
    secrets_path: &std::path::Path,
    input: CloudSettingsInput,
) -> Result<(AppSettings, Secrets, bool), AppError> {
    if !(1..=24).contains(&input.upload_delay_hours) {
        return Err(AppError::InvalidInput("上传延迟需在 1–24 小时之间".into()));
    }
    let mut current = settings::load_from(config_path)?;
    let mut secrets = Secrets::load(secrets_path)?;
    // 连接参数以保存前的值为基线：任何一项变化都要让旧远端的同步状态作废。
    let previous_cloud = current.cloud.clone();
    let previous_accounts = effective_webdav_accounts(&previous_cloud);
    let previous_account = active_webdav_account(&previous_cloud);
    let previous_password = previous_account
        .as_ref()
        .and_then(|account| secrets.get(&webdav_secret_ref(&account.id)).map(str::to_string));
    let previous_oss_secret = secrets.get(&oss_secret_ref()).map(str::to_string);

    let provider = input.provider;
    let oss_region = settings::validate_oss_region(&input.oss_region)?;
    let oss_bucket = settings::validate_oss_bucket(&input.oss_bucket)?;
    let oss_access_key_id = input.oss_access_key_id.trim().to_string();
    let oss_prefix = webdav::validate_remote_dir(&input.oss_prefix)?;

    // ── WebDAV：整表保存；空列表 + 空旧地址表示清除这一通道 ──
    let mut next_accounts: Vec<WebDavAccount> = Vec::new();
    if !input.webdav_accounts.is_empty() {
        if input.webdav_accounts.len() > settings::MAX_WEBDAV_ACCOUNTS {
            return Err(AppError::InvalidInput(format!(
                "最多只能配置 {} 个 WebDAV 账号",
                settings::MAX_WEBDAV_ACCOUNTS
            )));
        }
        let mut seen = HashSet::new();
        // 同一地址 + 用户名视为同一账号（与导入合并的去重口径一致），列表里只能留一个。
        let mut seen_endpoints: HashSet<(String, String)> = HashSet::new();
        // 第三项记录「密码被显式清空」：None 既可能是保留旧值，也可能是清空，落盘动作不同。
        let mut prepared = Vec::with_capacity(input.webdav_accounts.len());
        for raw in input.webdav_accounts {
            let cleared = matches!(raw.password.as_deref(), Some(""));
            let (account, password) = prepare_webdav_account(raw, &secrets)?;
            if !seen.insert(account.id.clone()) {
                return Err(AppError::InvalidInput(format!(
                    "WebDAV 账号 id 重复：{}",
                    account.id
                )));
            }
            if !seen_endpoints.insert((account.base_url.clone(), account.username.clone())) {
                return Err(AppError::InvalidInput(format!(
                    "WebDAV 账号重复：{} @ {} 只能保留一个",
                    account.username, account.base_url
                )));
            }
            prepared.push((account, password, cleared));
        }
        // 先删掉已从列表移除账号的密码，再写入新值；避免旧密码残留。
        let next_ids: HashSet<&str> = prepared
            .iter()
            .map(|(account, _, _)| account.id.as_str())
            .collect();
        for old in &previous_accounts {
            if !next_ids.contains(old.id.as_str()) {
                secrets.remove(&webdav_secret_ref(&old.id));
            }
        }
        for (account, password, cleared) in &prepared {
            match (password, cleared) {
                (Some(password), _) => {
                    secrets.insert(&webdav_secret_ref(&account.id), password);
                }
                (None, true) => {
                    secrets.remove(&webdav_secret_ref(&account.id));
                }
                (None, false) => {}
            }
        }
        next_accounts = prepared
            .into_iter()
            .map(|(account, _, _)| account)
            .collect();
    } else if !input.base_url.trim().is_empty() {
        // 兼容旧的单账号请求：等价于只提交一个账号。
        let id = settings::LEGACY_WEBDAV_ACCOUNT_ID.to_string();
        let (account, password) = prepare_webdav_account(
            WebDavAccountInput {
                id: id.clone(),
                base_url: input.base_url,
                username: input.username,
                remote_dir: input.remote_dir,
                password: input.password,
            },
            &secrets,
        )?;
        let Some(password) = password else {
            return Err(AppError::InvalidInput("请填写 WebDAV 密码".into()));
        };
        for old in &previous_accounts {
            if old.id != id {
                secrets.remove(&webdav_secret_ref(&old.id));
            }
        }
        secrets.insert(&webdav_secret_ref(&id), &password);
        next_accounts.push(account);
    } else {
        // 新旧字段都为空：清空 WebDAV 通道及其全部密码。
        for old in &previous_accounts {
            secrets.remove(&webdav_secret_ref(&old.id));
        }
    }

    // 选当前账号：表单指定 > 原当前账号 > 第一个；都无效时清空。
    let requested_active = input.active_webdav.clone();
    let active_id = requested_active
        .filter(|id| next_accounts.iter().any(|account| &account.id == id))
        .or_else(|| {
            // 旧设置文件没有 activeWebdav 时，按「有效当前账号」回退，而不是直接取第一个。
            previous_account
                .as_ref()
                .map(|account| account.id.clone())
                .filter(|id| next_accounts.iter().any(|account| &account.id == id))
        })
        .or_else(|| next_accounts.first().map(|account| account.id.clone()));
    current.cloud.webdav_accounts = next_accounts;
    current.cloud.active_webdav = active_id;
    // 旧单账号字段不再承载数据；读取侧会用当前账号回填。
    current.cloud.base_url.clear();
    current.cloud.username.clear();
    current.cloud.remote_dir = active_webdav_account(&current.cloud)
        .map(|account| account.remote_dir.clone())
        .unwrap_or_else(settings::default_cloud_remote_dir);

    // ── 阿里云 OSS 配置：Region / Bucket / AccessKey ID 全空表示清除这一通道 ──
    let oss_present =
        !oss_region.is_empty() || !oss_bucket.is_empty() || !oss_access_key_id.is_empty();
    if !oss_present {
        current.cloud.oss_region.clear();
        current.cloud.oss_bucket.clear();
        current.cloud.oss_access_key_id.clear();
        secrets.remove(&oss_secret_ref());
    } else {
        if oss_region.is_empty() || oss_bucket.is_empty() || oss_access_key_id.is_empty() {
            return Err(AppError::InvalidInput(
                "请填写完整的阿里云 OSS 地域、Bucket 与 AccessKey ID".into(),
            ));
        }
        let next_secret = match input.oss_access_key_secret {
            Some(value) if value.is_empty() => {
                secrets.remove(&oss_secret_ref());
                None
            }
            Some(value) => Some(value),
            None => secrets.get(&oss_secret_ref()).map(str::to_string),
        };
        let Some(next_secret) = next_secret else {
            return Err(AppError::InvalidInput("请填写阿里云 AccessKey Secret".into()));
        };
        current.cloud.oss_region = oss_region;
        current.cloud.oss_bucket = oss_bucket;
        current.cloud.oss_access_key_id = oss_access_key_id;
        current.cloud.oss_prefix = oss_prefix;
        secrets.insert(&oss_secret_ref(), &next_secret);
    }

    // 当前通道没有任何配置时，启用请求退化为「不启用」——清空地址本来就是在关通道。
    let channel_present = match provider {
        CloudProvider::Webdav => active_webdav_account(&current.cloud).is_some(),
        CloudProvider::Oss => oss_present,
    };
    let enabled = input.enabled && channel_present;
    // 启用前必须确认当前账号的配置完整，避免自动任务拿着半截配置反复失败。
    if enabled {
        let ready = match provider {
            CloudProvider::Webdav => active_webdav_account(&current.cloud).is_some_and(|account| {
                !account.base_url.is_empty()
                    && !account.username.is_empty()
                    && secrets
                        .get(&webdav_secret_ref(&account.id))
                        .is_some_and(|value| !value.is_empty())
            }),
            CloudProvider::Oss => {
                !current.cloud.oss_region.is_empty()
                    && !current.cloud.oss_bucket.is_empty()
                    && !current.cloud.oss_access_key_id.is_empty()
                    && secrets
                        .get(&oss_secret_ref())
                        .is_some_and(|value| !value.is_empty())
            }
        };
        if !ready {
            return Err(AppError::InvalidInput(match provider {
                CloudProvider::Webdav => "请先保存完整的 WebDAV 连接配置".into(),
                CloudProvider::Oss => "请先保存完整的阿里云 OSS 连接配置".into(),
            }));
        }
    }

    current.cloud.provider = provider;
    current.cloud.enabled = enabled;
    current.cloud.auto_upload = enabled && input.auto_upload;
    current.cloud.auto_download = enabled && input.auto_download;
    current.cloud.upload_delay_hours = input.upload_delay_hours;
    if current.cloud.enabled {
        // 远端备份只能选一种：启用云备份通道时停用 Git 自动同步。
        current.backup.git.enabled = false;
    }

    secrets.save(secrets_path)?;
    settings::save_to(config_path, &current)?;
    let next_account = active_webdav_account(&current.cloud);
    let next_password = next_account
        .as_ref()
        .and_then(|account| secrets.get(&webdav_secret_ref(&account.id)).map(str::to_string));
    let next_oss_secret = secrets.get(&oss_secret_ref()).map(str::to_string);
    // 只比较当前启用的通道：保存另一个通道的配置不应作废当前通道的同步基线。
    let connection_changed = previous_cloud.provider != current.cloud.provider
        || match current.cloud.provider {
            CloudProvider::Webdav => {
                webdav_connection_key(previous_account.as_ref(), previous_password.as_deref())
                    != webdav_connection_key(next_account.as_ref(), next_password.as_deref())
            }
            CloudProvider::Oss => {
                previous_cloud.oss_region != current.cloud.oss_region
                    || previous_cloud.oss_bucket != current.cloud.oss_bucket
                    || previous_cloud.oss_access_key_id != current.cloud.oss_access_key_id
                    || previous_cloud.oss_prefix != current.cloud.oss_prefix
                    || previous_oss_secret != next_oss_secret
            }
        };
    Ok((current, secrets, connection_changed))
}

/// 切换当前 WebDAV 账号：只改选择，不动账号本身；返回第三项表示远端是否随之变化。
pub fn set_active_webdav_account_at(
    config_path: &std::path::Path,
    secrets_path: &std::path::Path,
    account_id: &str,
) -> Result<(AppSettings, Secrets, bool), AppError> {
    let mut current = settings::load_from(config_path)?;
    let secrets = Secrets::load(secrets_path)?;
    if !effective_webdav_accounts(&current.cloud)
        .iter()
        .any(|account| account.id == account_id)
    {
        return Err(AppError::NotFound(format!("WebDAV 账号不存在：{account_id}")));
    }
    // 旧设置文件没有 activeWebdav 时，按有效账号判断，避免把「切到第一个」误当成换远端。
    let current_active = active_webdav_account(&current.cloud).map(|account| account.id);
    let changed = current_active.as_deref() != Some(account_id)
        && current.cloud.provider == CloudProvider::Webdav;
    if current_active.as_deref() != Some(account_id) {
        current.cloud.active_webdav = Some(account_id.to_string());
        settings::save_to(config_path, &current)?;
    }
    Ok((current, secrets, changed))
}

pub fn set_close_to_tray_at(
    config_path: &std::path::Path,
    enabled: bool,
) -> Result<AppSettings, AppError> {
    let mut current = settings::load_from(config_path)?;
    current.close_to_tray = enabled;
    settings::save_to(config_path, &current)?;
    Ok(current)
}

/// 自动更新开关：只改本机偏好，关掉后仍在启动时检查并提示，只是不再自动安装。
pub fn set_auto_update(enabled: bool) -> Result<AppSettings, AppError> {
    set_auto_update_at(&settings::settings_path()?, enabled)
}

pub fn set_auto_update_at(
    config_path: &Path,
    enabled: bool,
) -> Result<AppSettings, AppError> {
    let mut current = settings::load_from(config_path)?;
    current.auto_update = enabled;
    settings::save_to(config_path, &current)?;
    Ok(current)
}

/// 校验并规范化仓库列表：分支空串按 main，owner/name 必须是合法 GitHub 坐标。
pub fn validate_skill_repos(repos: Vec<SkillRepo>) -> Result<Vec<SkillRepo>, AppError> {
    if repos.len() > MAX_SKILL_REPOS {
        return Err(AppError::InvalidInput(format!(
            "最多只能配置 {MAX_SKILL_REPOS} 个仓库"
        )));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(repos.len());
    for repo in repos {
        let branch = repo.branch.trim();
        let branch = if branch.is_empty() { "main" } else { branch };
        let parsed = parse_github_input(&repo.slug(), Some(branch.to_string()))?;
        let key = (parsed.owner.to_lowercase(), parsed.name.to_lowercase());
        if !seen.insert(key) {
            return Err(AppError::InvalidInput(format!(
                "仓库重复：{}",
                parsed.slug()
            )));
        }
        out.push(SkillRepo {
            owner: parsed.owner,
            name: parsed.name,
            branch: parsed.branch.unwrap_or_else(|| "main".into()),
            enabled: repo.enabled,
        });
    }
    Ok(out)
}

pub fn set_skill_repos(repos: Vec<SkillRepo>) -> Result<AppSettings, AppError> {
    set_skill_repos_at(&settings::settings_path()?, repos)
}

pub fn set_skill_repos_at(
    config_path: &Path,
    repos: Vec<SkillRepo>,
) -> Result<AppSettings, AppError> {
    let normalized = validate_skill_repos(repos)?;
    let mut current = settings::load_from(config_path)?;
    // 从列表里消失的仓库记入忽略名单：否则已安装来源的自动登记会让用户删掉的仓库复活。
    let previous = effective_skill_repos(&current);
    let mut ignored = current.skill_repos_ignored.clone().unwrap_or_default();
    let kept: HashSet<String> = normalized
        .iter()
        .map(|repo| repo.slug().to_lowercase())
        .collect();
    for repo in previous {
        let key = repo.slug().to_lowercase();
        if !kept.contains(&key) && !ignored.iter().any(|item| item == &key) {
            ignored.push(key);
        }
    }
    // 用户手动加回来的仓库不再算「删过」。
    ignored.retain(|key| !kept.contains(key));
    current.skill_repos_ignored = if ignored.is_empty() {
        None
    } else {
        Some(ignored)
    };
    current.skill_repos = Some(normalized);
    settings::save_to(config_path, &current)?;
    Ok(current)
}

/// 把已安装 Skill 的来源仓库并入发现仓库列表（跳过用户删过的与已配置的）。
/// 仅在确有新增时落盘；返回 `None` 表示无需改动。
pub fn auto_register_installed_repos_at(
    config_path: &Path,
    store: &Store,
) -> Result<Option<AppSettings>, AppError> {
    let mut current = settings::load_from(config_path)?;
    let configured = effective_skill_repos(&current);
    let ignored: HashSet<String> = current
        .skill_repos_ignored
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|key| key.to_lowercase())
        .collect();
    let mut repos = configured.clone();
    let mut changed = false;
    for repo in suggested_repos(&installed_metas(store), &configured) {
        if repos.len() >= MAX_SKILL_REPOS {
            break;
        }
        if ignored.contains(&repo.slug().to_lowercase()) {
            continue;
        }
        // 来源元数据来自磁盘、可能被手改；非法坐标跳过，不让整次登记失败。
        if parse_github_input(&repo.slug(), Some(repo.branch.clone())).is_err() {
            continue;
        }
        repos.push(repo);
        changed = true;
    }
    if !changed {
        return Ok(None);
    }
    current.skill_repos = Some(validate_skill_repos(repos)?);
    settings::save_to(config_path, &current)?;
    Ok(Some(current))
}

pub fn auto_register_installed_repos(store: &Store) -> Result<Option<AppSettings>, AppError> {
    auto_register_installed_repos_at(&settings::settings_path()?, store)
}

pub fn get() -> Result<AppSettings, AppError> {
    Ok(settings::load()?)
}

/// 备份策略与 Git 偏好。间隔 0 表示关闭自动快照；保留份数只影响 snapshots。
pub fn set_backup_settings(backup: BackupSettings) -> Result<AppSettings, AppError> {
    set_backup_settings_at(&settings::settings_path()?, backup)
}

pub fn set_backup_settings_at(
    config_path: &std::path::Path,
    mut backup: BackupSettings,
) -> Result<AppSettings, AppError> {
    if backup.interval_hours > 720 {
        return Err(AppError::InvalidInput("自动备份间隔不能超过 720 小时".into()));
    }
    if !(1..=100).contains(&backup.retain_count) {
        return Err(AppError::InvalidInput("保留份数必须在 1 到 100 之间".into()));
    }
    backup.git.branch = backup.git.branch.trim().to_string();
    settings::validate_git_branch(&backup.git.branch).map_err(AppError::InvalidInput)?;
    backup.git.remote = backup
        .git
        .remote
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(remote) = &backup.git.remote {
        settings::validate_git_remote(remote).map_err(AppError::InvalidInput)?;
    }
    // 没有远端就无法验证；开启状态只会误导，直接纠正为停用，避免阻塞其他设置保存。
    if backup.git.enabled && backup.git.remote.is_none() {
        backup.git.enabled = false;
    }
    let mut current = settings::load_from(config_path)?;
    current.backup = backup;
    if current.backup.git.enabled {
        // 远端备份只能选一种：开启 Git 自动同步时停用整条 WebDAV 通道。
        current.cloud.enabled = false;
        current.cloud.auto_upload = false;
        current.cloud.auto_download = false;
    }
    settings::save_to(config_path, &current)?;
    Ok(current)
}

pub fn set_theme(theme: Theme) -> Result<AppSettings, AppError> {
    let mut current = settings::load()?;
    current.theme = theme;
    settings::save(&current)?;
    Ok(current)
}

pub fn set_store_root(store_root: std::path::PathBuf) -> Result<AppSettings, AppError> {
    set_store_root_at(&settings::settings_path()?, store_root)
}

pub fn set_enabled_agents(agent_ids: Vec<String>) -> Result<AppSettings, AppError> {
    set_enabled_agents_at(&settings::settings_path()?, agent_ids)
}

/// 只接受内置 agent，并去重；空数组是合法值（全部禁用）。
pub fn set_enabled_agents_at(
    config_path: &std::path::Path,
    agent_ids: Vec<String>,
) -> Result<AppSettings, AppError> {
    let unique = unique_known_agents(agent_ids)?;
    let mut current = settings::load_from(config_path)?;
    current.enabled_agents = Some(unique);
    settings::save_to(config_path, &current)?;
    Ok(current)
}

pub fn set_agent_order(agent_ids: Vec<String>) -> Result<AppSettings, AppError> {
    set_agent_order_at(&settings::settings_path()?, agent_ids)
}

/// 空数组等于「恢复注册表顺序」，存 None，不留一个无意义的空顺序。
pub fn set_agent_order_at(
    config_path: &std::path::Path,
    agent_ids: Vec<String>,
) -> Result<AppSettings, AppError> {
    let unique = unique_known_agents(agent_ids)?;
    let mut current = settings::load_from(config_path)?;
    current.agent_order = if unique.is_empty() { None } else { Some(unique) };
    settings::save_to(config_path, &current)?;
    Ok(current)
}

/// 只接受内置 agent，去重并保持传入顺序。
fn unique_known_agents(agent_ids: Vec<String>) -> Result<Vec<String>, AppError> {
    let known: Vec<String> = builtin_agents().into_iter().map(|agent| agent.id).collect();
    let mut unique = Vec::new();
    for id in agent_ids {
        if !known.contains(&id) {
            return Err(AppError::InvalidInput(format!("未知的 agent：{id}")));
        }
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    Ok(unique)
}

/// 只改写设置文件；store/index 在启动时绑定，因此切换后需要重启才生效。
pub fn set_store_root_at(
    config_path: &std::path::Path,
    store_root: std::path::PathBuf,
) -> Result<AppSettings, AppError> {
    if store_root.as_os_str().is_empty() {
        return Err(AppError::InvalidInput("store root 不能为空".into()));
    }
    std::fs::create_dir_all(&store_root)
        .map_err(|e| AppError::InvalidInput(format!("无法创建目录：{e}")))?;
    let mut current = settings::load_from(config_path)?;
    current.store_root = store_root;
    settings::save_to(config_path, &current)?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::webdav::{normalize_base_url, remote_url, validate_remote_dir};
    use tempfile::tempdir;

    /// 构造 WebDAV 通道的保存输入；OSS 字段留空，不影响这些用例。
    fn cloud_input(
        base_url: &str,
        username: &str,
        password: Option<&str>,
        remote_dir: &str,
        enabled: bool,
        auto_upload: bool,
        auto_download: bool,
        upload_delay_hours: u32,
    ) -> CloudSettingsInput {
        CloudSettingsInput {
            provider: CloudProvider::Webdav,
            enabled,
            auto_upload,
            auto_download,
            upload_delay_hours,
            webdav_accounts: Vec::new(),
            active_webdav: None,
            base_url: base_url.into(),
            username: username.into(),
            password: password.map(str::to_string),
            remote_dir: remote_dir.into(),
            webdav_account_id: None,
            oss_region: String::new(),
            oss_bucket: String::new(),
            oss_access_key_id: String::new(),
            oss_access_key_secret: None,
            oss_prefix: String::new(),
        }
    }


    #[test]
    fn set_enabled_agents_validates_and_deduplicates() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let updated =
            set_enabled_agents_at(&config, vec!["claude".into(), "claude".into()]).unwrap();
        assert_eq!(updated.enabled_agents, Some(vec!["claude".to_string()]));
        assert!(set_enabled_agents_at(&config, vec!["nope".into()]).is_err());
        let empty = set_enabled_agents_at(&config, Vec::new()).unwrap();
        assert_eq!(empty.enabled_agents, Some(Vec::new()), "空数组表示全部禁用");
    }

    #[test]
    fn set_agent_order_validates_and_deduplicates() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let updated =
            set_agent_order_at(&config, vec!["pi".into(), "claude".into(), "pi".into()]).unwrap();
        assert_eq!(
            updated.agent_order,
            Some(vec!["pi".to_string(), "claude".to_string()])
        );
        assert!(set_agent_order_at(&config, vec!["nope".into()]).is_err());

        let cleared = set_agent_order_at(&config, Vec::new()).unwrap();
        assert_eq!(cleared.agent_order, None, "空数组等于恢复注册表顺序");
        assert_eq!(
            cleared.enabled_agents, None,
            "改顺序不该动启用范围；None 仍是「全部启用」"
        );
    }

    #[test]
    fn backup_settings_are_validated_and_persisted() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let backup = BackupSettings {
            interval_hours: 6,
            retain_count: 5,
            git: crate::settings::GitBackupSettings {
                enabled: true,
                auto_commit: true,
                auto_pull: false,
                remote: Some("  https://example.com/assets.git  ".into()),
                branch: " backup/x ".into(),
            },
        };
        let updated = set_backup_settings_at(&config, backup).unwrap();
        assert_eq!(updated.backup.interval_hours, 6);
        assert_eq!(updated.backup.retain_count, 5);
        assert_eq!(
            updated.backup.git.remote.as_deref(),
            Some("https://example.com/assets.git")
        );
        assert_eq!(updated.backup.git.branch, "backup/x");

        let invalid = BackupSettings {
            retain_count: 0,
            ..updated.backup.clone()
        };
        assert!(set_backup_settings_at(&config, invalid).is_err());
        let invalid = BackupSettings {
            interval_hours: 999,
            ..updated.backup.clone()
        };
        assert!(set_backup_settings_at(&config, invalid).is_err());
    }

    #[test]
    fn git_and_webdav_auto_backup_are_mutually_exclusive() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (with_cloud, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("pw"),
                "ccswitchx",
                true,
                true,
                true,
                1,
            ),
        )
        .unwrap();
        assert!(with_cloud.cloud.enabled);
        assert!(with_cloud.cloud.auto_upload);
        assert!(with_cloud.cloud.auto_download);

        let with_git = set_backup_settings_at(
            &config,
            BackupSettings {
                git: crate::settings::GitBackupSettings {
                    enabled: true,
                    remote: Some("https://example.com/assets.git".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        assert!(with_git.backup.git.enabled);
        assert!(
            !with_git.cloud.enabled
                && !with_git.cloud.auto_upload
                && !with_git.cloud.auto_download,
            "启用 Git 自动同步时应停用整条 WebDAV 通道"
        );

        let (with_cloud_again, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                None,
                "ccswitchx",
                true,
                true,
                true,
                1,
            ),
        )
        .unwrap();
        assert!(with_cloud_again.cloud.auto_upload);
        assert!(
            !with_cloud_again.backup.git.enabled,
            "启用 WebDAV 通道时应停用 Git 自动同步"
        );
    }

    #[test]
    fn cloud_auto_upload_requires_enabled_channel() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("pw"),
                "ccswitchx",
                false,
                true,
                false,
                1,
            ),
        )
        .unwrap();
        assert!(!saved.cloud.enabled, "通道未启用时不能打开自动上传");
        assert!(!saved.cloud.auto_upload);

        // 只启用通道、不开自动上传 = 手动上传模式。
        let (manual, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                None,
                "ccswitchx",
                true,
                false,
                false,
                1,
            ),
        )
        .unwrap();
        assert!(manual.cloud.enabled);
        assert!(!manual.cloud.auto_upload);
    }

    #[test]
    fn cloud_auto_download_requires_enabled_channel() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("pw"),
                "ccswitchx",
                false,
                false,
                true,
                1,
            ),
        )
        .unwrap();
        assert!(!saved.cloud.enabled, "通道未启用时不能打开自动下载");
        assert!(!saved.cloud.auto_download);

        let (enabled, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                None,
                "ccswitchx",
                true,
                false,
                true,
                1,
            ),
        )
        .unwrap();
        assert!(enabled.cloud.enabled);
        assert!(enabled.cloud.auto_download);
    }

    #[test]
    fn cloud_upload_delay_must_be_1_to_24() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        for bad in [0u32, 25] {
            let error = set_cloud_settings_at(
                &config,
                &secrets_path,
                cloud_input(
                    "https://dav.example.com/dav",
                    "me",
                    Some("pw"),
                    "ccswitchx",
                    true,
                    false,
                    false,
                    bad,
                ),
            )
            .unwrap_err();
            assert!(
                matches!(&error, AppError::InvalidInput(message) if message == "上传延迟需在 1–24 小时之间"),
                "{bad} 应被拒绝：{error}"
            );
        }

        let (saved, _, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("pw"),
                "ccswitchx",
                true,
                false,
                false,
                24,
            ),
        )
        .unwrap();
        assert_eq!(saved.cloud.upload_delay_hours, 24);
    }

    #[test]
    fn cloud_connection_changed_flag_tracks_endpoint_and_password() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let save = |base_url: &str, username: &str, password: Option<&str>, remote_dir: &str| {
            set_cloud_settings_at(
                &config,
                &secrets_path,
                cloud_input(base_url, username, password, remote_dir, true, false, false, 1),
            )
            .map(|(_, _, changed)| changed)
            .unwrap()
        };

        assert!(
            save("https://dav.example.com/dav", "me", Some("pw"), "ccswitchx"),
            "首次保存连接参数应视为变化"
        );
        assert!(!save(
            "https://dav.example.com/dav",
            "me",
            Some("pw"),
            "ccswitchx"
        ));
        assert!(
            save("https://dav.example.com/dav", "me", Some("pw"), "backups"),
            "改 remote_dir 应视为变化"
        );
        assert!(
            save("https://dav.example.com/dav", "you", Some("pw"), "backups"),
            "改用户名应视为变化"
        );
        assert!(
            save(
                "https://dav2.example.com/dav",
                "you",
                Some("pw"),
                "backups"
            ),
            "改地址应视为变化"
        );
        assert!(
            save(
                "https://dav2.example.com/dav",
                "you",
                Some("new-pw"),
                "backups"
            ),
            "改密码应视为变化"
        );
        assert!(
            !save("https://dav2.example.com/dav", "you", None, "backups"),
            "密码传 None 表示沿用，不算变化"
        );
    }

    #[test]
    fn git_backup_without_remote_is_forced_off() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let backup = BackupSettings {
            git: crate::settings::GitBackupSettings {
                enabled: true,
                remote: None,
                ..Default::default()
            },
            ..Default::default()
        };
        let updated = set_backup_settings_at(&config, backup).unwrap();
        assert!(
            !updated.backup.git.enabled,
            "没有远端就无法验证，开启状态应被纠正"
        );
    }

    #[test]
    fn set_store_root_persists_and_points_to_new_root() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let new_root = dir.path().join("moved-store");
        let updated = set_store_root_at(&config, new_root.clone()).unwrap();
        assert_eq!(updated.store_root, new_root);
        assert_eq!(settings::load_from(&config).unwrap().store_root, new_root);
    }

    #[test]
    fn close_to_tray_is_persisted() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let updated = set_close_to_tray_at(&config, false).unwrap();
        assert!(!updated.close_to_tray);
        assert!(!settings::load_from(&config).unwrap().close_to_tray);
    }

    #[test]
    fn auto_update_is_persisted() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let updated = set_auto_update_at(&config, false).unwrap();
        assert!(!updated.auto_update);
        assert!(!settings::load_from(&config).unwrap().auto_update);

        let restored = set_auto_update_at(&config, true).unwrap();
        assert!(restored.auto_update);
    }

    #[test]
    fn proxy_password_lives_in_secrets_and_can_be_cleared() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (updated, secrets) = set_proxy_at(
            &config,
            &secrets_path,
            " http://127.0.0.1:7890 ".into(),
            " me ".into(),
            Some("p@ss".into()),
            true,
            true,
        )
        .unwrap();
        assert_eq!(updated.proxy.url.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(updated.proxy.username.as_deref(), Some("me"));
        assert!(updated.proxy.enabled);
        let saved = Secrets::load(&secrets_path).unwrap();
        assert_eq!(saved.get(&proxy_secret_ref()), Some("p@ss"));
        assert_eq!(
            proxy_view(&updated, &saved),
            ProxySettingsView {
                url: Some("http://127.0.0.1:7890".into()),
                username: Some("me".into()),
                has_password: true,
                enabled: true,
                webdav_uses_proxy: true,
            }
        );
        assert_eq!(secrets.get(&proxy_secret_ref()), Some("p@ss"));

        // None = 保留密码；空串 = 清除。
        let (kept, kept_secrets) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7891".into(),
            "me".into(),
            None,
            true,
            true,
        )
        .unwrap();
        assert_eq!(kept_secrets.get(&proxy_secret_ref()), Some("p@ss"));
        assert!(proxy_view(&kept, &kept_secrets).has_password);

        let (cleared, cleared_secrets) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7891".into(),
            "me".into(),
            Some(String::new()),
            true,
            true,
        )
        .unwrap();
        assert!(!proxy_view(&cleared, &cleared_secrets).has_password);

        let (empty, empty_secrets) = set_proxy_at(
            &config,
            &secrets_path,
            String::new(),
            String::new(),
            None,
            true,
            true,
        )
        .unwrap();
        assert!(empty.proxy.url.is_none());
        assert!(empty.proxy.username.is_none());
        assert!(!empty.proxy.enabled);
        assert!(!proxy_view(&empty, &empty_secrets).has_password);
    }

    #[test]
    fn webdav_proxy_switch_persists_independently_of_the_proxy_toggle() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (updated, _) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7890".into(),
            "me".into(),
            Some("p@ss".into()),
            true,
            false,
        )
        .unwrap();
        assert!(updated.proxy.enabled, "全局代理仍开着");
        assert!(!updated.proxy.webdav_uses_proxy, "WebDAV 可以单独不走代理");

        let (restored, _) = set_proxy_at(
            &config,
            &secrets_path,
            String::new(),
            String::new(),
            None,
            true,
            true,
        )
        .unwrap();
        assert!(restored.proxy.webdav_uses_proxy, "清空地址也保留这次选择");
    }

    #[test]
    fn disabling_proxy_keeps_address_and_credentials() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7890".into(),
            "me".into(),
            Some("p@ss".into()),
            true,
            true,
        )
        .unwrap();

        let (disabled, secrets) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7890".into(),
            "me".into(),
            None,
            false,
            true,
        )
        .unwrap();
        assert!(!disabled.proxy.enabled);
        assert_eq!(disabled.proxy.url.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(disabled.proxy.username.as_deref(), Some("me"));
        assert_eq!(secrets.get(&proxy_secret_ref()), Some("p@ss"));
        let view = proxy_view(&disabled, &secrets);
        assert!(!view.enabled);
        assert!(view.has_password);

        // 重新启用时地址与密码都还在，不需要重填。
        let (enabled, _) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7890".into(),
            "me".into(),
            None,
            true,
            true,
        )
        .unwrap();
        assert!(enabled.proxy.enabled);
        assert_eq!(enabled.proxy.url.as_deref(), Some("http://127.0.0.1:7890"));
    }

    #[test]
    fn proxy_input_is_validated_before_writing() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        assert!(set_proxy_at(
            &config,
            &secrets_path,
            "ftp://127.0.0.1:21".into(),
            String::new(),
            None,
            true,
            true
        )
        .is_err());
        assert!(
            set_proxy_at(
                &config,
                &secrets_path,
                "http://user:pw@127.0.0.1:7890".into(),
                String::new(),
                None,
                true,
                true
            )
            .is_err(),
            "地址里的凭据不能写进设置文件"
        );
        assert!(!config.exists(), "校验失败不能留下设置文件");
    }

    #[test]
    fn proxy_save_survives_a_partial_settings_file() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        // 外部工具改坏设置文件（只留下 theme）时，网络面板的「保存」不能整体失效。
        std::fs::write(&config, br#"{"theme":"dark"}"#).unwrap();

        let (updated, _) = set_proxy_at(
            &config,
            &secrets_path,
            "http://127.0.0.1:7890".into(),
            String::new(),
            None,
            true,
            true,
        )
        .unwrap();
        assert_eq!(updated.theme, Theme::Dark);
        assert_eq!(updated.proxy.url.as_deref(), Some("http://127.0.0.1:7890"));
        assert!(settings::load_from(&config)
            .unwrap()
            .store_root
            .ends_with(".ccswitchx"));
    }

    #[test]
    fn skill_repos_are_normalized_and_deduplicated() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let updated = set_skill_repos_at(
            &config,
            vec![
                SkillRepo {
                    owner: "acme".into(),
                    name: "skills".into(),
                    branch: "  ".into(),
                    enabled: true,
                },
                SkillRepo {
                    owner: "https://github.com/Other/repo".into(),
                    name: "unused".into(),
                    branch: "dev".into(),
                    enabled: false,
                },
            ],
        );
        // 第二个输入按 owner/name 拼接后不合法，必须整体拒绝。
        assert!(updated.is_err());

        let updated = set_skill_repos_at(
            &config,
            vec![SkillRepo {
                owner: "acme".into(),
                name: "skills".into(),
                branch: "  ".into(),
                enabled: true,
            }],
        )
        .unwrap();
        assert_eq!(
            updated.skill_repos.as_deref(),
            Some(
                [SkillRepo {
                    owner: "acme".into(),
                    name: "skills".into(),
                    branch: "main".into(),
                    enabled: true,
                }]
                .as_slice()
            )
        );
        assert!(validate_skill_repos(vec![
            SkillRepo {
                owner: "acme".into(),
                name: "skills".into(),
                branch: "main".into(),
                enabled: true,
            },
            SkillRepo {
                owner: "ACME".into(),
                name: "Skills".into(),
                branch: "dev".into(),
                enabled: true,
            },
        ])
        .is_err());
    }

    #[test]
    fn skill_repo_deletions_are_remembered() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        // 首次把默认列表改成一个仓库，其余默认仓库就是用户删掉的，必须记住。
        let updated = set_skill_repos_at(
            &config,
            vec![SkillRepo {
                owner: "acme".into(),
                name: "skills".into(),
                branch: "main".into(),
                enabled: true,
            }],
        )
        .unwrap();
        let ignored = updated.skill_repos_ignored.unwrap_or_default();
        assert!(ignored.contains(&"anthropics/skills".to_string()));
        assert!(!ignored.contains(&"acme/skills".to_string()));

        // 手动加回来即解除忽略。
        let updated = set_skill_repos_at(
            &config,
            vec![
                SkillRepo {
                    owner: "acme".into(),
                    name: "skills".into(),
                    branch: "main".into(),
                    enabled: true,
                },
                SkillRepo {
                    owner: "anthropics".into(),
                    name: "skills".into(),
                    branch: "main".into(),
                    enabled: true,
                },
            ],
        )
        .unwrap();
        assert!(
            !updated
                .skill_repos_ignored
                .unwrap_or_default()
                .contains(&"anthropics/skills".to_string())
        );
    }

    #[test]
    fn auto_register_installed_repos_skips_deleted_ones() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let store = Store::init(dir.path().join("store")).unwrap();
        for (id, owner, name) in [("one", "acme", "one"), ("gone", "gone", "repo")] {
            let skill_dir = store.root().join("assets/skills").join(id);
            std::fs::create_dir_all(&skill_dir).unwrap();
            crate::domain::skill_meta::write_meta(
                &skill_dir,
                &crate::domain::skill_meta::SkillMeta {
                    repo_owner: Some(owner.into()),
                    repo_name: Some(name.into()),
                    repo_branch: Some("dev".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let initial = AppSettings {
            store_root: store.root().to_path_buf(),
            skill_repos: Some(Vec::new()),
            skill_repos_ignored: Some(vec!["gone/repo".into()]),
            ..AppSettings::default()
        };
        settings::save_to(&config, &initial).unwrap();

        let updated = auto_register_installed_repos_at(&config, &store)
            .unwrap()
            .expect("应并入新的来源仓库");
        let repos = updated.skill_repos.unwrap_or_default();
        assert!(repos
            .iter()
            .any(|repo| repo.slug() == "acme/one" && repo.branch == "dev"));
        assert!(!repos.iter().any(|repo| repo.slug() == "gone/repo"));
        // 已并入后再次调用不应改写文件。
        assert!(auto_register_installed_repos_at(&config, &store)
            .unwrap()
            .is_none());
    }

    #[test]
    fn cloud_password_semantics() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, secrets, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("app-password"),
                "ccswitchx",
                true,
                true,
                false,
                1,
            ),
        )
        .unwrap();
        assert!(saved.cloud.enabled);
        assert!(saved.cloud.auto_upload);
        assert_eq!(secrets.get(&cloud_secret_ref()), Some("app-password"));
        assert!(!std::fs::read_to_string(&config)
            .unwrap()
            .contains("app-password"));
        assert!(cloud_view(&saved, &secrets).has_password);

        let (kept, kept_secrets, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                None,
                "ccswitchx",
                true,
                false,
                false,
                1,
            ),
        )
        .unwrap();
        assert_eq!(kept_secrets.get(&cloud_secret_ref()), Some("app-password"));
        assert!(kept.cloud.enabled);
        assert!(!kept.cloud.auto_upload);

        let cleared = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "",
                "",
                None,
                "ccswitchx",
                true,
                true,
                true,
                1,
            ),
        )
        .unwrap();
        assert!(cleared.1.get(&cloud_secret_ref()).is_none());
        assert!(!cleared.0.cloud.enabled);
        assert!(!cleared.0.cloud.auto_upload);
        assert!(!cleared.0.cloud.auto_download);

        assert!(set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some(""),
                "ccswitchx",
                false,
                false,
                false,
                1,
            ),
        )
        .is_err());
    }

    fn oss_input() -> CloudSettingsInput {
        CloudSettingsInput {
            provider: CloudProvider::Oss,
            enabled: true,
            auto_upload: true,
            auto_download: false,
            upload_delay_hours: 1,
            webdav_accounts: Vec::new(),
            active_webdav: None,
            base_url: "https://dav.example.com/dav".into(),
            username: "me".into(),
            password: Some("pw".into()),
            remote_dir: "ccswitchx".into(),
            webdav_account_id: None,
            oss_region: "cn-hangzhou".into(),
            oss_bucket: "my-bucket".into(),
            oss_access_key_id: "AKID".into(),
            oss_access_key_secret: Some("SECRET".into()),
            oss_prefix: "backups".into(),
        }
    }

    #[test]
    fn oss_settings_persist_alongside_webdav_and_switch_channel() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, secrets, changed) =
            set_cloud_settings_at(&config, &secrets_path, oss_input()).unwrap();
        assert!(changed);
        assert_eq!(saved.cloud.provider, CloudProvider::Oss);
        assert!(saved.cloud.enabled);
        assert_eq!(saved.cloud.oss_bucket, "my-bucket");
        assert_eq!(saved.cloud.oss_prefix, "backups");
        assert_eq!(secrets.get(&oss_secret_ref()), Some("SECRET"));
        // 两个通道的凭据同时保留。
        assert_eq!(secrets.get(&cloud_secret_ref()), Some("pw"));

        // 同样的连接参数再保存一次不算变化，不能作废同步基线。
        let mut same = oss_input();
        same.oss_access_key_secret = None;
        same.password = None;
        let (kept, kept_secrets, changed) =
            set_cloud_settings_at(&config, &secrets_path, same).unwrap();
        assert!(!changed);
        assert_eq!(kept_secrets.get(&oss_secret_ref()), Some("SECRET"));
        assert_eq!(kept.cloud.provider, CloudProvider::Oss);

        // 切回 WebDAV：OSS 配置与 Secret 仍在，切换本身要作废旧基线。
        let mut webdav = oss_input();
        webdav.provider = CloudProvider::Webdav;
        let (switched, switched_secrets, changed) =
            set_cloud_settings_at(&config, &secrets_path, webdav).unwrap();
        assert!(changed, "换通道必须重置旧基线");
        assert_eq!(switched.cloud.provider, CloudProvider::Webdav);
        assert_eq!(switched.cloud.oss_bucket, "my-bucket");
        assert_eq!(switched_secrets.get(&oss_secret_ref()), Some("SECRET"));
    }

    #[test]
    fn oss_requires_secret_and_clearing_keeps_webdav_password() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let mut missing = oss_input();
        missing.oss_access_key_secret = Some(String::new());
        let error = set_cloud_settings_at(&config, &secrets_path, missing).unwrap_err();
        assert!(
            matches!(&error, AppError::InvalidInput(message) if message.contains("AccessKey Secret")),
            "{error}"
        );

        set_cloud_settings_at(&config, &secrets_path, oss_input()).unwrap();
        // 清空 OSS 三项即清除该通道；WebDAV 凭据不受影响。
        let mut cleared = oss_input();
        cleared.enabled = false;
        cleared.oss_region = String::new();
        cleared.oss_bucket = String::new();
        cleared.oss_access_key_id = String::new();
        let (saved, secrets, _) =
            set_cloud_settings_at(&config, &secrets_path, cleared).unwrap();
        assert!(!saved.cloud.enabled);
        assert_eq!(saved.cloud.oss_bucket, "");
        assert!(secrets.get(&oss_secret_ref()).is_none());
        assert_eq!(secrets.get(&cloud_secret_ref()), Some("pw"));
    }

    #[test]
    fn cloud_url_and_remote_dir_validation() {
        assert_eq!(
            normalize_base_url(" https://dav.example.com/dav/ ").unwrap(),
            "https://dav.example.com/dav"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8099/dav").unwrap(),
            "http://127.0.0.1:8099/dav"
        );
        for bad in [
            "ftp://example.com/dav",
            "https://user:pass@example.com/dav",
            "https://example.com/dav?x=1",
        ] {
            assert!(normalize_base_url(bad).is_err(), "{bad}");
        }
        assert_eq!(validate_remote_dir("").unwrap(), "ccswitchx");
        assert_eq!(
            validate_remote_dir("backups/ccswitchx").unwrap(),
            "backups/ccswitchx"
        );
        for bad in ["../x", "/abs", "a\\b", "a//b", "a/../b", "a b"] {
            assert!(validate_remote_dir(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn remote_url_joins_base_path() {
        let url =
            remote_url("https://dav.example.com/dav", "ccswitchx", "ccswitchx-backup.zip").unwrap();
        assert_eq!(
            url.as_str(),
            "https://dav.example.com/dav/ccswitchx/ccswitchx-backup.zip"
        );
    }

    fn multi_account_input(
        accounts: Vec<WebDavAccountInput>,
        active: Option<&str>,
    ) -> CloudSettingsInput {
        CloudSettingsInput {
            provider: CloudProvider::Webdav,
            enabled: false,
            auto_upload: false,
            auto_download: false,
            upload_delay_hours: 1,
            webdav_accounts: accounts,
            active_webdav: active.map(str::to_string),
            base_url: String::new(),
            username: String::new(),
            password: None,
            remote_dir: String::new(),
            webdav_account_id: None,
            oss_region: String::new(),
            oss_bucket: String::new(),
            oss_access_key_id: String::new(),
            oss_access_key_secret: None,
            oss_prefix: String::new(),
        }
    }

    fn account_input(id: &str, username: &str, password: Option<&str>) -> WebDavAccountInput {
        WebDavAccountInput {
            id: id.into(),
            base_url: format!("https://{id}.example.com/dav"),
            username: username.into(),
            remote_dir: "ccswitchx".into(),
            password: password.map(str::to_string),
        }
    }

    #[test]
    fn saves_multiple_webdav_accounts_with_separate_passwords() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, secrets, changed) = set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me-a", Some("pw-a")),
                    account_input("b", "me-b", Some("pw-b")),
                ],
                Some("b"),
            ),
        )
        .unwrap();

        assert!(changed);
        assert_eq!(saved.cloud.webdav_accounts.len(), 2);
        assert_eq!(saved.cloud.active_webdav.as_deref(), Some("b"));
        assert_eq!(secrets.get(&webdav_secret_ref("a")), Some("pw-a"));
        assert_eq!(secrets.get(&webdav_secret_ref("b")), Some("pw-b"));
        // 旧单账号位置不再被写入。
        assert!(secrets.get(&cloud_secret_ref()).is_none());

        let view = cloud_view(&saved, &secrets);
        assert_eq!(view.webdav_accounts.len(), 2);
        assert_eq!(view.active_webdav.as_deref(), Some("b"));
        assert_eq!(view.base_url, "https://b.example.com/dav");
        assert!(view.has_password);
    }

    #[test]
    fn switching_active_webdav_account_changes_the_connection() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me-a", Some("pw-a")),
                    account_input("b", "me-b", Some("pw-b")),
                ],
                Some("a"),
            ),
        )
        .unwrap();

        let (saved, _, changed) =
            set_active_webdav_account_at(&config, &secrets_path, "b").unwrap();
        assert!(changed);
        assert_eq!(saved.cloud.active_webdav.as_deref(), Some("b"));
        let connection = active_webdav_account(&saved.cloud).unwrap();
        assert_eq!(connection.username, "me-b");

        // 重复切到同一个账号不算连接变化。
        let (_, _, changed) =
            set_active_webdav_account_at(&config, &secrets_path, "b").unwrap();
        assert!(!changed);
        assert!(set_active_webdav_account_at(&config, &secrets_path, "missing").is_err());
    }

    #[test]
    fn clearing_an_account_password_removes_only_that_secret() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me-a", Some("pw-a")),
                    account_input("b", "me-b", Some("pw-b")),
                ],
                Some("a"),
            ),
        )
        .unwrap();

        let (_, secrets, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me-a", Some("")),
                    account_input("b", "me-b", None),
                ],
                Some("b"),
            ),
        )
        .unwrap();
        assert!(secrets.get(&webdav_secret_ref("a")).is_none());
        assert_eq!(secrets.get(&webdav_secret_ref("b")), Some("pw-b"));
    }

    #[test]
    fn removing_an_account_removes_its_secret_and_falls_back_to_first() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me-a", Some("pw-a")),
                    account_input("b", "me-b", Some("pw-b")),
                ],
                Some("b"),
            ),
        )
        .unwrap();

        let (saved, secrets, changed) = set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(vec![account_input("a", "me-a", None)], None),
        )
        .unwrap();
        assert!(changed, "当前账号从 b 回退到 a，必须作废旧基线");
        assert_eq!(saved.cloud.webdav_accounts.len(), 1);
        assert_eq!(saved.cloud.active_webdav.as_deref(), Some("a"));
        assert!(secrets.get(&webdav_secret_ref("b")).is_none());
    }

    #[test]
    fn legacy_single_account_save_migrates_into_the_account_list() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let (saved, secrets, _) = set_cloud_settings_at(
            &config,
            &secrets_path,
            cloud_input(
                "https://dav.example.com/dav",
                "me",
                Some("pw"),
                "ccswitchx",
                true,
                false,
                false,
                1,
            ),
        )
        .unwrap();
        assert_eq!(saved.cloud.webdav_accounts.len(), 1);
        assert_eq!(
            saved.cloud.active_webdav.as_deref(),
            Some(crate::settings::LEGACY_WEBDAV_ACCOUNT_ID)
        );
        assert!(saved.cloud.base_url.is_empty(), "旧字段不再承载数据");
        assert_eq!(secrets.get(&cloud_secret_ref()), Some("pw"));
    }

    #[test]
    fn duplicate_webdav_endpoints_are_rejected() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        // 地址末尾斜杠归一化后与第一个账号相同，用户名也相同：只能保留一个。
        let duplicate = WebDavAccountInput {
            base_url: "https://a.example.com/dav/".into(),
            ..account_input("b", "me-a", Some("pw-b"))
        };
        let error = set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![account_input("a", "me-a", Some("pw-a")), duplicate],
                None,
            ),
        )
        .unwrap_err();
        assert!(error.to_string().contains("只能保留一个"));

        // 不同主机即使用户名相同也是不同账号。
        set_cloud_settings_at(
            &config,
            &secrets_path,
            multi_account_input(
                vec![
                    account_input("a", "me", Some("pw-a")),
                    account_input("b", "me", Some("pw-b")),
                ],
                None,
            ),
        )
        .unwrap();
    }

    #[test]
    fn enabling_requires_the_active_account_to_have_a_password() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");

        let mut input = multi_account_input(
            vec![
                account_input("a", "me-a", Some("pw-a")),
                account_input("b", "me-b", Some("")),
            ],
            Some("b"),
        );
        input.enabled = true;
        let error = set_cloud_settings_at(&config, &secrets_path, input).unwrap_err();
        assert!(error.to_string().contains("WebDAV"));
    }
}
