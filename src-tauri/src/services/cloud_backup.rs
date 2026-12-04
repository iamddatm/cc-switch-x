//! 云备份的远端状态、连接测试与运行状态文件。
//!
//! 网络请求统一持有 `cloud_ops` 串行锁；请求期间不持有 settings / secrets 锁。

use crate::domain::AssetType;
use crate::error::AppError;
use crate::index::sha256_hex;
use crate::net::archive::{extract_archive, ArchiveLimits};
use crate::net::oss::{OssClient, OssConfig};
use crate::net::webdav::{
    RemoteObject, WebDavClient, WebDavConfig, MANIFEST_OBJECT, MAX_CLOUD_BYTES, MAX_MANIFEST_BYTES,
    OBJECTS_DIR,
};
use crate::net::ProxyConfig;
use crate::services::backup::{self, ManagedAssetKind};
use crate::services::git_sync;
use crate::services::settings::{
    cloud_secret_ref, oss_secret_ref, webdav_secret_ref, CloudSettingsInput,
};
use crate::settings::{
    active_webdav_account, flatten_active_webdav_account, CloudBackupSettings, CloudProvider,
};
use crate::state::AppState;
use crate::store::atomic::write_atomic;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// 云端清单格式：schema 3 起改为「按资产索引 + 内容寻址对象」。
/// 旧版整包 manifest 不再兼容，读取时直接报错要求重新上传。
const CLOUD_MANIFEST_FORMAT: &str = "ccswitchx-cloud";
const CLOUD_MANIFEST_SCHEMA: u32 = 3;

/// 一次远端元数据观测：只记录对象本身，不涉及包内容。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedRemote {
    pub exists: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub etag: Option<String>,
    /// 观测时间，毫秒时间戳。
    pub checked_at: i64,
}

impl CachedRemote {
    pub fn from_remote(remote: &RemoteObject, checked_at: i64) -> Self {
        Self {
            exists: remote.exists,
            size_bytes: remote.size_bytes,
            modified_at: remote.modified_at,
            etag: remote.etag.clone(),
            checked_at,
        }
    }

    /// 与一次新探测结果比对；`checked_at` 不参与，它只说明这份缓存有多旧。
    fn matches_remote(&self, remote: &RemoteObject) -> bool {
        self.exists == remote.exists
            && self.size_bytes == remote.size_bytes
            && self.modified_at == remote.modified_at
            && self.etag == remote.etag
    }
}

/// 运行状态文件分两组字段，写入边界不同：
/// - `synced_*`：只在同步动作成功后写，自动任务据此判断「是否已同步」；
/// - `observed_*`：实时状态探测可写，只用于展示与省一次 manifest 请求。
///
/// 硬规则：实时状态探测绝不能写 `synced_*`，否则一次开面板就会让自动下载误以为云端已同步。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRuntimeStatus {
    // ── 同步基线 ──
    /// 云端那份包当前的内容指纹（见 `backup::content_fingerprint`）。
    /// 旧状态文件没这个字段按未知处理，退化成多传一次覆盖，不会丢数据。
    #[serde(default)]
    pub synced_fingerprint: Option<String>,
    /// 云端包的 sha256（来自 manifest 或下载结果）。
    #[serde(default)]
    pub synced_sha256: Option<String>,
    /// 同步成功时云端的元数据，供自动下载判断「云端是否变了」。
    #[serde(default)]
    pub synced_meta: Option<CachedRemote>,
    #[serde(default)]
    pub last_upload_at: Option<i64>,
    #[serde(default)]
    pub last_download_at: Option<i64>,
    /// 自动上传的最近错误。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 自动下载的最近错误。
    #[serde(default)]
    pub last_download_error: Option<String>,
    // ── 观测缓存 ──
    #[serde(default)]
    pub observed_remote: Option<CachedRemote>,
    #[serde(default)]
    pub observed_manifest: Option<CloudManifestInfo>,
    #[serde(default)]
    pub observed_manifest_error: Option<String>,
    // ── 运行控制与统计 ──
    #[serde(default)]
    pub auth_paused_until: Option<i64>,
    /// 统计月份，如 `2026-11`；月份变化后上传量从 0 重新累加。
    #[serde(default)]
    pub upload_month: Option<String>,
    #[serde(default)]
    pub uploaded_bytes_month: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub exists: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub etag: Option<String>,
}

/// 云端 manifest 的前端视图：只带展示需要的字段，哈希留在后端校验用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudManifestInfo {
    pub app_version: String,
    pub device_name: String,
    /// 上传时间，毫秒时间戳。
    pub created_at: i64,
    /// 全部资产的文件数。
    pub files: u64,
    /// 全部资产对象的字节数之和，面板上显示为远端大小。
    #[serde(default)]
    pub total_bytes: u64,
    pub schema: u32,
    /// format 与 schema 与本机一致时才为真；不兼容的包不能恢复。
    pub compatible: bool,
}

/// 一个云端资产的索引：内容哈希用于判断是否需要重传，对象哈希就是远端文件名。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloudAsset {
    /// 相对 store 根的路径：skill 是目录，其余是单个文件。
    path: String,
    kind: ManagedAssetKind,
    /// 内容哈希（skill 为目录内文件「路径 + sha256」的聚合）。
    content_sha256: String,
    /// 对象字节的 sha256，远端路径为 `objects/<object_sha256>`。
    object_sha256: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloudManifest {
    format: String,
    schema: u32,
    app_version: String,
    device_name: String,
    created_at: i64,
    /// 全部资产的文件数。
    files: u64,
    /// 上传时源设备真源的内容指纹，供接收端判断内容是否已一致。
    content_fingerprint: String,
    /// 完整资产清单；恢复端以它为准，清单里没有的受管资产会从本地删除。
    assets: Vec<CloudAsset>,
}

impl CloudManifest {
    fn compatible(&self) -> bool {
        self.format == CLOUD_MANIFEST_FORMAT && self.schema == CLOUD_MANIFEST_SCHEMA
    }

    /// 恢复前的兼容闸：格式、协议版本、内容指纹任一对不上都不动本地数据。
    fn ensure_restorable(&self) -> Result<(), AppError> {
        if self.format != CLOUD_MANIFEST_FORMAT {
            return Err(AppError::Cloud(format!(
                "云端 manifest 不是本应用写的（format: {}）",
                self.format
            )));
        }
        if self.schema != CLOUD_MANIFEST_SCHEMA {
            return Err(AppError::Cloud(format!(
                "云端备份由不兼容的版本上传（manifest schema {}，本机要求 {CLOUD_MANIFEST_SCHEMA}），请从源设备重新上传",
                self.schema
            )));
        }
        if self.content_fingerprint.trim().is_empty() {
            return Err(AppError::Cloud(missing_fingerprint_error()));
        }
        if self.assets.is_empty() {
            return Err(AppError::Cloud("云端 manifest 没有资产".into()));
        }
        let mut seen = HashSet::new();
        for asset in &self.assets {
            validate_cloud_asset(asset)?;
            if !seen.insert(asset.path.as_str()) {
                return Err(AppError::Cloud(format!("云端 manifest 资产重复：{}", asset.path)));
            }
        }
        Ok(())
    }

    fn info(&self) -> CloudManifestInfo {
        CloudManifestInfo {
            app_version: self.app_version.clone(),
            device_name: self.device_name.clone(),
            created_at: self.created_at,
            files: self.files,
            total_bytes: self.total_bytes(),
            schema: self.schema,
            compatible: self.compatible(),
        }
    }

    fn total_bytes(&self) -> u64 {
        self.assets.iter().map(|asset| asset.size_bytes).sum()
    }

    fn object_hashes(&self) -> HashSet<String> {
        self.assets
            .iter()
            .map(|asset| asset.object_sha256.to_ascii_lowercase())
            .collect()
    }
}

/// 恢复白名单与快照真源收集口径一致：七类资产目录、`agents/` 与 `.gitignore`。
fn is_managed_relative_path(path: &str) -> bool {
    path == ".gitignore"
        || path.starts_with("agents/")
        || AssetType::ALL
            .iter()
            .any(|asset| path.starts_with(&format!("assets/{}/", asset.dir_name())))
}

/// 远端 manifest 是外部数据：路径与对象哈希都要先过白名单，防止写出 store 根目录。
fn validate_cloud_asset(asset: &CloudAsset) -> Result<(), AppError> {
    let path = asset.path.as_str();
    if !is_managed_relative_path(path)
        || path.starts_with('/')
        || path.contains('\\')
        || path.split('/').any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(AppError::Cloud(format!("云端资产路径非法：{path}")));
    }
    if asset.kind == ManagedAssetKind::Skill && !path.starts_with("assets/skills/") {
        return Err(AppError::Cloud(format!("云端 skill 路径非法：{path}")));
    }
    if !is_sha256_hex(&asset.object_sha256) || !is_sha256_hex(&asset.content_sha256) {
        return Err(AppError::Cloud(format!("云端资产哈希非法：{path}")));
    }
    Ok(())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_manifest(bytes: &[u8]) -> Result<CloudManifest, AppError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| AppError::Cloud(format!("云端 manifest 无法解析：{error}")))?;
    let format = value
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if format != CLOUD_MANIFEST_FORMAT {
        return Err(AppError::Cloud(format!(
            "云端 manifest 不是本应用写的（format: {format}）"
        )));
    }
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as u32;
    if schema != CLOUD_MANIFEST_SCHEMA {
        return Err(AppError::Cloud(format!(
            "云端备份是旧版格式（manifest schema {schema}），本版不再兼容，请从源设备重新上传"
        )));
    }
    serde_json::from_value(value)
        .map_err(|error| AppError::Cloud(format!("云端 manifest 无法解析：{error}")))
}

/// 没有 manifest 的裸包一律视为不兼容：新版上传必须先写 manifest 才算完成。
fn missing_manifest_error() -> String {
    "云端备份缺少 manifest，请从源设备重新上传".to_string()
}

fn missing_fingerprint_error() -> String {
    "云端 manifest 缺少内容指纹（旧版或残缺），请从源设备重新上传".to_string()
}

fn object_name(sha256: &str) -> String {
    format!("{OBJECTS_DIR}/{sha256}")
}

/// 上传设备名：只用于让人分清是哪台机器传的包，取不到就写 Unknown Device。
fn device_name() -> String {
    ["CC_SWITCH_X_DEVICE_NAME", "COMPUTERNAME", "HOSTNAME"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
        .map(|value| value.chars().take(64).collect())
        .unwrap_or_else(|| "Unknown Device".to_string())
}

/// 分块算哈希：备份包可以到 512 MB，不能整个读进内存。
fn sha256_file(path: &Path) -> Result<String, AppError> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStatus {
    pub configured: bool,
    pub has_password: bool,
    /// 当前启用（或待启用）的云备份通道。
    pub provider: CloudProvider,
    pub auto_upload: bool,
    pub auto_download: bool,
    pub upload_delay_hours: u32,
    pub remote: Option<RemoteStatus>,
    pub remote_error: Option<String>,
    /// 远端 manifest 视图；远端没有 manifest 或解析失败时这里为 None。
    pub manifest: Option<CloudManifestInfo>,
    /// manifest 缺失或解析失败的原因；不影响远端包本身的可用性判断。
    pub manifest_error: Option<String>,
    pub last_upload_at: Option<i64>,
    pub last_download_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_download_error: Option<String>,
    /// 本机本自然月累计上传字节；月份变了从头计。
    pub uploaded_bytes_month: u64,
    /// true 表示这份状态来自本地运行状态文件，没有联网探测。
    pub from_cache: bool,
}

impl From<&CachedRemote> for RemoteStatus {
    fn from(cached: &CachedRemote) -> Self {
        Self {
            exists: cached.exists,
            size_bytes: cached.size_bytes,
            modified_at: cached.modified_at,
            etag: cached.etag.clone(),
        }
    }
}

pub fn status_path(store: &Store) -> PathBuf {
    store.root().join("state").join("cloud-backup.json")
}

/// 状态文件只是运行记录：读不到或损坏都按「从未上传」处理，不影响主流程。
pub fn load_runtime_status(store: &Store) -> CloudRuntimeStatus {
    match std::fs::read(status_path(store)) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(status) => status,
            Err(error) => {
                eprintln!("读取云备份状态失败：{error}");
                CloudRuntimeStatus::default()
            }
        },
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                eprintln!("读取云备份状态失败：{error}");
            }
            CloudRuntimeStatus::default()
        }
    }
}

pub fn save_runtime_status(store: &Store, status: &CloudRuntimeStatus) -> Result<(), AppError> {
    let bytes = serde_json::to_vec_pretty(status)?;
    write_atomic(&status_path(store), &bytes)?;
    Ok(())
}

/// 连接参数变化后作废旧远端的所有同步基线与观测缓存。
pub fn reset_runtime_status(store: &Store) -> Result<(), AppError> {
    match fs::remove_file(status_path(store)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// 当前通道是否具备完整连接参数；两个通道各查各的凭据。
fn is_configured(cloud: &CloudBackupSettings, has_password: bool, has_oss_secret: bool) -> bool {
    match cloud.provider {
        CloudProvider::Webdav => {
            !cloud.base_url.trim().is_empty()
                && !cloud.username.trim().is_empty()
                && has_password
        }
        CloudProvider::Oss => {
            !cloud.oss_region.trim().is_empty()
                && !cloud.oss_bucket.trim().is_empty()
                && !cloud.oss_access_key_id.trim().is_empty()
                && has_oss_secret
        }
    }
}

/// 一次性读出云备份设置与两把凭据；锁顺序固定 settings → secrets。
/// 返回的 `cloud` 已把当前 WebDAV 账号摊平到旧单账号字段，调用方不必关心多账号。
fn read_cloud_settings(
    state: &AppState,
) -> Result<(CloudBackupSettings, Option<String>, Option<String>), AppError> {
    let mut cloud = {
        let settings = state
            .settings
            .lock()
            .map_err(|_| AppError::Cloud("读取云备份设置失败".into()))?;
        settings.cloud.clone()
    };
    let active = active_webdav_account(&cloud);
    let (password, oss_secret) = {
        let secrets = state
            .secrets
            .lock()
            .map_err(|_| AppError::Cloud("读取云备份密钥失败".into()))?;
        (
            active
                .as_ref()
                .and_then(|account| secrets.get(&webdav_secret_ref(&account.id)).map(str::to_string)),
            secrets.get(&oss_secret_ref()).map(str::to_string),
        )
    };
    flatten_active_webdav_account(&mut cloud);
    Ok((cloud, password, oss_secret))
}

/// 读设置与密钥但不联网，组装一份可用于「秒开面板」的状态。
pub fn status_cached(state: &AppState) -> Result<CloudStatus, AppError> {
    let (cloud, password, oss_secret) = read_cloud_settings(state)?;
    let has_password = password
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let has_oss_secret = oss_secret
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let configured = is_configured(&cloud, has_password, has_oss_secret);
    let runtime = load_runtime_status(&state.store);
    Ok(CloudStatus {
        configured,
        has_password,
        provider: cloud.provider,
        auto_upload: cloud.auto_upload,
        auto_download: cloud.auto_download,
        upload_delay_hours: cloud.upload_delay_hours,
        remote: if configured {
            runtime.observed_remote.as_ref().map(|cached| {
                let mut remote = RemoteStatus::from(cached);
                // 缓存里的 size 是 manifest 文件本身；面板展示的是全部资产字节数。
                if let Some(info) = runtime.observed_manifest.as_ref() {
                    remote.size_bytes = Some(info.total_bytes);
                }
                remote
            })
        } else {
            None
        },
        remote_error: None,
        manifest: if configured {
            runtime.observed_manifest.clone()
        } else {
            None
        },
        manifest_error: if configured {
            runtime.observed_manifest_error.clone()
        } else {
            None
        },
        last_upload_at: runtime.last_upload_at,
        last_download_at: runtime.last_download_at,
        last_error: runtime.last_error,
        last_download_error: runtime.last_download_error,
        uploaded_bytes_month: runtime.uploaded_bytes_month,
        from_cache: true,
    })
}

pub fn status(state: &AppState) -> Result<CloudStatus, AppError> {
    let (cloud, password, oss_secret) = read_cloud_settings(state)?;
    let has_password = password
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let has_oss_secret = oss_secret
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let configured = is_configured(&cloud, has_password, has_oss_secret);
    // 与连接快照同时捕获代次：等待 cloud_ops 期间连接若被换掉，探测结果不再回写。
    let epoch = state.cloud_connection_epoch();
    let runtime = load_runtime_status(&state.store);
    if !configured {
        return Ok(CloudStatus {
            configured: false,
            has_password,
            provider: cloud.provider,
            auto_upload: cloud.auto_upload,
            auto_download: cloud.auto_download,
            upload_delay_hours: cloud.upload_delay_hours,
            remote: None,
            remote_error: None,
            manifest: None,
            manifest_error: None,
            last_upload_at: runtime.last_upload_at,
            last_download_at: runtime.last_download_at,
            last_error: runtime.last_error,
            last_download_error: runtime.last_download_error,
            uploaded_bytes_month: runtime.uploaded_bytes_month,
            from_cache: false,
        });
    }

    let proxy = state.webdav_proxy_config()?;
    let _guard = state
        .cloud_ops
        .lock()
        .map_err(|_| AppError::Cloud("云备份任务锁失败".into()))?;
    // 锁要等网络任务结束才能拿到；等待期间上传/恢复可能刚写完新的同步基线，
    // 必须重新读一次，绝不能用锁前的旧快照把 synced_* 覆盖回去。
    let mut runtime = load_runtime_status(&state.store);
    let connection = CloudConnection {
        cloud: cloud.clone(),
        webdav_password: password.unwrap_or_default(),
        oss_secret: oss_secret.unwrap_or_default(),
    };
    let client = client_for(&connection, proxy.as_ref())?;
    let remote = match client.head_object(MANIFEST_OBJECT) {
        Ok(remote) => remote,
        Err(error) => {
            // 探测失败不是观测结果：保留上一次缓存，只把错误报给界面。
            return Ok(CloudStatus {
                configured,
                has_password,
                provider: cloud.provider,
                auto_upload: cloud.auto_upload,
                auto_download: cloud.auto_download,
                upload_delay_hours: cloud.upload_delay_hours,
                remote: None,
                remote_error: Some(error.to_string()),
                manifest: None,
                manifest_error: None,
                last_upload_at: runtime.last_upload_at,
                last_download_at: runtime.last_download_at,
                last_error: runtime.last_error,
                last_download_error: runtime.last_download_error,
                uploaded_bytes_month: runtime.uploaded_bytes_month,
                from_cache: false,
            });
        }
    };

    // manifest 只影响展示与兼容提示：读不到就报 manifest_error，不能连累远端状态。
    // 元数据与上次观测一致时直接复用缓存，省一次 GET；只有确认远端有包才需要 manifest。
    // 复用缓存的前提是上次观测已经拿到了 manifest 结论（成功或失败）；
    // 旧状态文件只缓存了远端元数据时仍要补一次 GET，否则缺 manifest 会被静默当成正常。
    // 缓存的 manifest 视图必须与当前协议版本一致：升级后旧 schema 的视图不能当成兼容结果复用。
    let cached_manifest_current = runtime
        .observed_manifest
        .as_ref()
        .is_some_and(|info| info.schema == CLOUD_MANIFEST_SCHEMA);
    let metadata_unchanged = remote.exists
        && (cached_manifest_current || runtime.observed_manifest_error.is_some())
        && runtime
            .observed_remote
            .as_ref()
            .is_some_and(|cached| cached.matches_remote(&remote));
    let (manifest, manifest_error) = if !remote.exists {
        (None, None)
    } else if metadata_unchanged {
        (
            runtime.observed_manifest.clone(),
            runtime.observed_manifest_error.clone(),
        )
    } else {
        match client.get_manifest() {
            Ok(Some(bytes)) => match parse_manifest(&bytes) {
                // 能解析但内容不完整/不合法时仍不可恢复，要在面板上说清原因。
                Ok(manifest) => {
                    let error = manifest.ensure_restorable().err().map(|error| error.to_string());
                    (Some(manifest.info()), error)
                }
                Err(error) => (None, Some(error.to_string())),
            },
            Ok(None) => (None, Some(missing_manifest_error())),
            Err(error) => (None, Some(error.to_string())),
        }
    };
    // 成功探测只刷新观测缓存，并解除认证暂停；同步基线一概不动。
    let cached_remote = CachedRemote::from_remote(&remote, chrono::Utc::now().timestamp_millis());
    let remote_status = RemoteStatus {
        exists: remote.exists,
        // 缓存的是 manifest 的大小；展示大小用资产对象字节数之和。
        size_bytes: manifest.as_ref().map(|info| info.total_bytes),
        modified_at: remote.modified_at,
        etag: remote.etag.clone(),
    };
    runtime.observed_remote = Some(cached_remote);
    runtime.observed_manifest = manifest.clone();
    runtime.observed_manifest_error = manifest_error.clone();
    runtime.auth_paused_until = None;
    // 连接代次变了说明探测用的是旧连接，结果只返回给调用方，不落盘。
    if runtime_write_allowed(state, epoch) {
        if let Err(error) = save_runtime_status(&state.store, &runtime) {
            eprintln!("保存云备份状态失败：{error}");
        }
    }
    Ok(CloudStatus {
        configured,
        has_password,
        provider: cloud.provider,
        auto_upload: cloud.auto_upload,
        auto_download: cloud.auto_download,
        upload_delay_hours: cloud.upload_delay_hours,
        remote: Some(remote_status),
        remote_error: None,
        manifest,
        manifest_error,
        last_upload_at: runtime.last_upload_at,
        last_download_at: runtime.last_download_at,
        last_error: runtime.last_error,
        last_download_error: runtime.last_download_error,
        uploaded_bytes_month: runtime.uploaded_bytes_month,
        from_cache: false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRestoreReport {
    pub safety_backup: String,
    pub restored_files: u64,
    pub removed_files: u64,
    pub downloaded_snapshot: String,
    pub remote_size_bytes: u64,
    pub remote_modified_at: Option<i64>,
}

/// 用表单里的候选连接参数测一次远端；密码 / Secret 为 `None` 时沿用已保存的密钥。
pub fn test_connection(
    state: &AppState,
    input: &CloudSettingsInput,
) -> Result<u64, AppError> {
    let proxy = state.webdav_proxy_config()?;
    let _guard = state
        .cloud_ops
        .lock()
        .map_err(|_| AppError::Cloud("云备份任务锁失败".into()))?;
    let started = Instant::now();
    match input.provider {
        CloudProvider::Webdav => {
            let password = match input.password.as_deref() {
                Some(value) if !value.is_empty() => value.to_string(),
                _ => {
                    // 表单留空表示沿用已保存密码：按账号 id 取；没有 id 时回退旧单账号位置。
                    let secret_ref = input
                        .webdav_account_id
                        .as_deref()
                        .map(webdav_secret_ref)
                        .unwrap_or_else(cloud_secret_ref);
                    let secrets = state
                        .secrets
                        .lock()
                        .map_err(|_| AppError::Cloud("读取云备份密钥失败".into()))?;
                    secrets
                        .get(&secret_ref)
                        .map(str::to_string)
                        .unwrap_or_default()
                }
            };
            if password.trim().is_empty() {
                return Err(AppError::InvalidInput("请填写 WebDAV 密码".into()));
            }
            let client = WebDavClient::new(
                WebDavConfig {
                    base_url: input.base_url.trim().to_string(),
                    username: input.username.trim().to_string(),
                    password,
                    remote_dir: input.remote_dir.trim().to_string(),
                },
                proxy.as_ref(),
            )?;
            client.test()?;
        }
        CloudProvider::Oss => {
            let secret = match input.oss_access_key_secret.as_deref() {
                Some(value) if !value.is_empty() => value.to_string(),
                _ => {
                    let secrets = state
                        .secrets
                        .lock()
                        .map_err(|_| AppError::Cloud("读取云备份密钥失败".into()))?;
                    secrets
                        .get(&oss_secret_ref())
                        .map(str::to_string)
                        .unwrap_or_default()
                }
            };
            if secret.trim().is_empty() {
                return Err(AppError::InvalidInput(
                    "请填写阿里云 AccessKey Secret".into(),
                ));
            }
            let client = OssClient::new(
                OssConfig {
                    region: input.oss_region.trim().to_string(),
                    bucket: input.oss_bucket.trim().to_string(),
                    access_key_id: input.oss_access_key_id.trim().to_string(),
                    access_key_secret: secret,
                    prefix: input.oss_prefix.trim().to_string(),
                    endpoint: None,
                },
                proxy.as_ref(),
            )?;
            client.test()?;
        }
    }
    clear_auth_pause(state);
    Ok(started.elapsed().as_millis() as u64)
}

struct CloudConnection {
    cloud: CloudBackupSettings,
    webdav_password: String,
    oss_secret: String,
}

fn read_connection(state: &AppState) -> Result<CloudConnection, AppError> {
    let (cloud, password, oss_secret) = read_cloud_settings(state)?;
    let webdav_password = password.unwrap_or_default();
    let oss_secret = oss_secret.unwrap_or_default();
    let ready = match cloud.provider {
        CloudProvider::Webdav => {
            !cloud.base_url.trim().is_empty()
                && !cloud.username.trim().is_empty()
                && !webdav_password.trim().is_empty()
        }
        CloudProvider::Oss => {
            !cloud.oss_region.trim().is_empty()
                && !cloud.oss_bucket.trim().is_empty()
                && !cloud.oss_access_key_id.trim().is_empty()
                && !oss_secret.trim().is_empty()
        }
    };
    if !ready {
        return Err(AppError::InvalidInput(match cloud.provider {
            CloudProvider::Webdav => "请先配置完整的 WebDAV 云备份".into(),
            CloudProvider::Oss => "请先配置完整的阿里云 OSS 云备份".into(),
        }));
    }
    Ok(CloudConnection {
        cloud,
        webdav_password,
        oss_secret,
    })
}

/// 云备份客户端：两种通道暴露同一组操作，同步流水线不关心具体协议。
enum CloudClient {
    WebDav(WebDavClient),
    Oss(OssClient),
}

impl CloudClient {
    fn head_object(&self, name: &str) -> Result<RemoteObject, AppError> {
        match self {
            Self::WebDav(client) => client.head_object_named(name),
            Self::Oss(client) => client.head_object_named(name),
        }
    }

    fn put_object(
        &self,
        name: &str,
        source: &Path,
        content_type: &str,
    ) -> Result<RemoteObject, AppError> {
        match self {
            Self::WebDav(client) => client.put_object(name, source, content_type),
            Self::Oss(client) => client.put_object(name, source, content_type),
        }
    }

    fn get_object_to_file(
        &self,
        name: &str,
        dest: &Path,
        max_bytes: u64,
        on_progress: Option<&dyn Fn(u64, u64)>,
    ) -> Result<crate::net::webdav::DownloadOutcome, AppError> {
        match self {
            Self::WebDav(client) => client.get_object_to_file(name, dest, max_bytes, on_progress),
            Self::Oss(client) => client.get_object_to_file(name, dest, max_bytes, on_progress),
        }
    }

    fn delete_object(&self, name: &str) -> Result<(), AppError> {
        match self {
            Self::WebDav(client) => client.delete_object(name),
            Self::Oss(client) => client.delete_object(name),
        }
    }

    /// WebDAV 需要显式创建对象目录；OSS 的对象键没有目录概念。
    fn ensure_object_dir(&self) -> Result<(), AppError> {
        match self {
            Self::WebDav(client) => client.ensure_object_dir(),
            Self::Oss(_) => Ok(()),
        }
    }

    fn get_manifest(&self) -> Result<Option<Vec<u8>>, AppError> {
        match self {
            Self::WebDav(client) => client.get_manifest(),
            Self::Oss(client) => client.get_manifest(),
        }
    }

    fn put_manifest(&self, bytes: &[u8]) -> Result<RemoteObject, AppError> {
        match self {
            Self::WebDav(client) => client.put_manifest(bytes),
            Self::Oss(client) => client.put_manifest(bytes),
        }
    }

}

fn client_for(
    connection: &CloudConnection,
    proxy: Option<&ProxyConfig>,
) -> Result<CloudClient, AppError> {
    match connection.cloud.provider {
        CloudProvider::Webdav => Ok(CloudClient::WebDav(WebDavClient::new(
            WebDavConfig {
                base_url: connection.cloud.base_url.clone(),
                username: connection.cloud.username.clone(),
                password: connection.webdav_password.clone(),
                remote_dir: connection.cloud.remote_dir.clone(),
            },
            proxy,
        )?)),
        CloudProvider::Oss => Ok(CloudClient::Oss(OssClient::new(
            OssConfig {
                region: connection.cloud.oss_region.clone(),
                bucket: connection.cloud.oss_bucket.clone(),
                access_key_id: connection.cloud.oss_access_key_id.clone(),
                access_key_secret: connection.oss_secret.clone(),
                prefix: connection.cloud.oss_prefix.clone(),
                endpoint: None,
            },
            proxy,
        )?)),
    }
}

/// 连接代次未变才允许回写运行状态：连接参数一旦变化，旧任务的同步与观测结果都不再可信。
fn runtime_write_allowed(state: &AppState, epoch: u64) -> bool {
    state.cloud_connection_epoch() == epoch
}

/// 成功路径统一走这里保存：代次已变就静默放弃，任务本身仍按成功返回。
fn save_runtime_if_allowed(state: &AppState, epoch: u64, runtime: &CloudRuntimeStatus) {
    if !runtime_write_allowed(state, epoch) {
        return;
    }
    if let Err(error) = save_runtime_status(&state.store, runtime) {
        eprintln!("保存云备份状态失败：{error}");
    }
}

fn record_failure(state: &AppState, error: &AppError) {
    let mut runtime = load_runtime_status(&state.store);
    runtime.last_error = Some(error.to_string());
    apply_auth_pause(&mut runtime, error);
    if let Err(save_error) = save_runtime_status(&state.store, &runtime) {
        eprintln!("保存云备份状态失败：{save_error}");
    }
}

/// 记录自动下载失败；401/403 同样暂停自动任务。
fn record_download_failure(state: &AppState, error: &AppError) {
    let mut runtime = load_runtime_status(&state.store);
    runtime.last_download_error = Some(error.to_string());
    apply_auth_pause(&mut runtime, error);
    if let Err(save_error) = save_runtime_status(&state.store, &runtime) {
        eprintln!("保存云备份状态失败：{save_error}");
    }
}

/// 认证被拒时暂停自动任务一小时。坚果云免费版每 30 分钟限 600 次请求，
/// 凭据坏了还按原节奏重试会让账号被临时封禁；暂停不拦手动操作，成功探测会提前解除。
fn apply_auth_pause(runtime: &mut CloudRuntimeStatus, error: &AppError) {
    if matches!(error, AppError::CloudAuth(_)) {
        runtime.auth_paused_until = Some(chrono::Utc::now().timestamp_millis() + 3_600_000);
    }
}

/// 一次成功的探测/测试连接/手动同步说明凭据已恢复，提前解除自动任务暂停。
fn clear_auth_pause(state: &AppState) {
    let mut runtime = load_runtime_status(&state.store);
    if runtime.auth_paused_until.take().is_none() {
        return;
    }
    if let Err(error) = save_runtime_status(&state.store, &runtime) {
        eprintln!("保存云备份状态失败：{error}");
    }
}

fn status_from_remote(
    connection: &CloudConnection,
    runtime: &CloudRuntimeStatus,
    remote: RemoteObject,
    manifest: Option<CloudManifestInfo>,
) -> CloudStatus {
    CloudStatus {
        configured: true,
        has_password: true,
        provider: connection.cloud.provider,
        auto_upload: connection.cloud.auto_upload,
        auto_download: connection.cloud.auto_download,
        upload_delay_hours: connection.cloud.upload_delay_hours,
        remote: Some(RemoteStatus {
            exists: remote.exists,
            // remote 是 manifest 对象本身；展示大小用资产对象字节数之和。
            size_bytes: manifest
                .as_ref()
                .map(|info| info.total_bytes)
                .or(remote.size_bytes),
            modified_at: remote.modified_at,
            etag: remote.etag,
        }),
        remote_error: None,
        manifest,
        manifest_error: None,
        last_upload_at: runtime.last_upload_at,
        last_download_at: runtime.last_download_at,
        last_error: runtime.last_error.clone(),
        last_download_error: runtime.last_download_error.clone(),
        uploaded_bytes_month: runtime.uploaded_bytes_month,
        from_cache: false,
    }
}

/// 手动上传：只传改动过的资产，不新建本地快照。
pub fn upload_now(state: &AppState) -> Result<CloudStatus, AppError> {
    upload_current(state)
}

/// 把「当前真源」按资产增量上传；调用方无需持有 `cloud_ops`。
/// 云端是一份完整资产清单 + 内容寻址对象，改哪个资产只传哪个对象。
pub fn upload_current(state: &AppState) -> Result<CloudStatus, AppError> {
    let connection = read_connection(state)?;
    // 连接快照与代次一起取：等待锁期间设置若改了连接，旧任务不得回写基线。
    let epoch = state.cloud_connection_epoch();
    let proxy = state.webdav_proxy_config()?;
    let _guard = state
        .cloud_ops
        .lock()
        .map_err(|_| AppError::Cloud("云备份任务锁失败".into()))?;
    let result = upload_assets(state, &connection, proxy.as_ref(), epoch);
    if let Err(error) = &result {
        record_failure(state, error);
    }
    result
}

/// 待上传的对象：内容寻址，文件名就是 sha256。
struct StagedObject {
    sha256: String,
    path: PathBuf,
    size_bytes: u64,
}

struct PreparedUpload {
    assets: Vec<CloudAsset>,
    objects: Vec<StagedObject>,
    files: u64,
    fingerprint: String,
}

fn upload_assets(
    state: &AppState,
    connection: &CloudConnection,
    proxy: Option<&ProxyConfig>,
    epoch: u64,
) -> Result<CloudStatus, AppError> {
    let client = client_for(connection, proxy)?;
    // 远端现状：读不到 manifest 就当空远端；旧格式解析失败也按空远端处理，下一次上传覆盖。
    let remote_manifest = match client.get_manifest() {
        Ok(Some(bytes)) => parse_manifest(&bytes).ok(),
        Ok(None) => None,
        Err(error) => return Err(error),
    };

    let staging = state.store.staging_dir().join(format!(
        "cloud-upload-{}",
        chrono::Utc::now().timestamp_millis()
    ));
    fs::create_dir_all(&staging)?;
    let result = (|| -> Result<(RemoteObject, CloudManifest, Vec<u8>, u64), AppError> {
        // 打包阶段持有 maintenance：读到的资产是同一时刻的真源；联网前释放。
        let prepared = {
            let _maintenance = state.enter_maintenance()?;
            let inventory = backup::managed_inventory(&state.store)?;
            backup::validate_inventory_for_restore(&inventory)?;
            prepare_upload(&state.store, &inventory, remote_manifest.as_ref(), &staging)?
        };

        // WebDAV 不会为 PUT 隐式建目录：有对象要传时先确保根目录与 objects/ 存在，否则首次上传会 409。
        if !prepared.objects.is_empty() {
            client.ensure_object_dir()?;
        }

        let mut uploaded_bytes = 0u64;
        for object in &prepared.objects {
            // 上次可能在清单落盘前失败：对象已在远端就不要再传一遍，配额很贵。
            let exists = client
                .head_object(&object_name(&object.sha256))
                .map(|remote| remote.exists && remote.size_bytes == Some(object.size_bytes))
                .unwrap_or(false);
            if exists {
                continue;
            }
            client.put_object(
                &object_name(&object.sha256),
                &object.path,
                "application/octet-stream",
            )?;
            uploaded_bytes += object.size_bytes;
        }

        // 对象全部落地后再写清单：远端读到新清单就说明它引用的对象都已完整。
        let manifest = CloudManifest {
            format: CLOUD_MANIFEST_FORMAT.into(),
            schema: CLOUD_MANIFEST_SCHEMA,
            app_version: env!("CARGO_PKG_VERSION").into(),
            device_name: device_name(),
            created_at: chrono::Utc::now().timestamp_millis(),
            files: prepared.files,
            content_fingerprint: prepared.fingerprint.clone(),
            assets: prepared.assets,
        };
        let bytes = serde_json::to_vec_pretty(&manifest)?;
        let remote = client.put_manifest(&bytes)?;
        Ok((remote, manifest, bytes, uploaded_bytes))
    })();
    let _ = fs::remove_dir_all(&staging);

    let (remote, manifest, bytes, uploaded_bytes) = match result {
        Ok(value) => value,
        Err(error) => return Err(error),
    };

    // 旧版本对象不再被新清单引用时删掉；失败不影响力图，留在远端也无害。
    if let Some(previous) = remote_manifest.as_ref() {
        let keep = manifest.object_hashes();
        for sha in previous.object_hashes() {
            if !keep.contains(&sha) {
                let _ = client.delete_object(&object_name(&sha));
            }
        }
    }

    let now = chrono::Utc::now().timestamp_millis();
    let mut runtime = load_runtime_status(&state.store);
    runtime.last_upload_at = Some(now);
    runtime.last_error = None;
    runtime.auth_paused_until = None;
    // 上传成功是「同步动作」：同步基线与观测缓存此刻一致，一起写。
    runtime.synced_fingerprint = Some(manifest.content_fingerprint.clone());
    runtime.synced_sha256 = Some(sha256_hex(&bytes));
    let cached_remote = CachedRemote::from_remote(&remote, now);
    runtime.synced_meta = Some(cached_remote.clone());
    runtime.observed_remote = Some(cached_remote);
    runtime.observed_manifest = Some(manifest.info());
    runtime.observed_manifest_error = None;
    // 本月上传量按自然月累计；跨月第一笔从 0 开始。
    let month = chrono::Local::now().format("%Y-%m").to_string();
    if runtime.upload_month.as_deref() != Some(month.as_str()) {
        runtime.upload_month = Some(month);
        runtime.uploaded_bytes_month = 0;
    }
    runtime.uploaded_bytes_month = runtime
        .uploaded_bytes_month
        .saturating_add(uploaded_bytes.saturating_add(bytes.len() as u64));
    save_runtime_if_allowed(state, epoch, &runtime);
    Ok(status_from_remote(
        connection,
        &runtime,
        remote,
        Some(manifest.info()),
    ))
}

/// 对比远端清单与本地资产：内容没变的直接复用旧条目，变化的才打包。
fn prepare_upload(
    store: &Store,
    inventory: &backup::ManagedInventory,
    remote: Option<&CloudManifest>,
    staging: &Path,
) -> Result<PreparedUpload, AppError> {
    let mut remote_by_path: BTreeMap<&str, &CloudAsset> = BTreeMap::new();
    if let Some(manifest) = remote {
        for asset in &manifest.assets {
            remote_by_path.insert(asset.path.as_str(), asset);
        }
    }
    let mut remote_objects = remote.map(CloudManifest::object_hashes).unwrap_or_default();

    let mut assets = Vec::with_capacity(inventory.assets.len());
    let mut objects = Vec::new();
    for asset in &inventory.assets {
        if let Some(previous) = remote_by_path.get(asset.path.as_str()) {
            if previous.content_sha256 == asset.content_sha256 {
                assets.push((*previous).clone());
                continue;
            }
        }
        let target = staging.join(format!("object-{}", assets.len()));
        backup::package_asset(store, asset, &target)?;
        let size_bytes = fs::metadata(&target)?.len();
        let object_sha256 = sha256_file(&target)?;
        assets.push(CloudAsset {
            path: asset.path.clone(),
            kind: asset.kind,
            content_sha256: asset.content_sha256.clone(),
            object_sha256: object_sha256.clone(),
            size_bytes,
        });
        if remote_objects.insert(object_sha256.clone()) {
            objects.push(StagedObject {
                sha256: object_sha256,
                path: target,
                size_bytes,
            });
        }
    }
    Ok(PreparedUpload {
        assets,
        objects,
        files: inventory.files,
        fingerprint: inventory.fingerprint.clone(),
    })
}

fn unique_restore_name(store: &Store) -> String {
    let base = format!(
        "cloud_restore_{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S")
    );
    let dir = backup::snapshots_dir(store);
    let mut candidate = base.clone();
    let mut suffix = 1;
    while dir.join(format!("{candidate}.zip")).exists() {
        suffix += 1;
        candidate = format!("{base}_{suffix}");
    }
    candidate
}

struct ManifestRestore {
    report: backup::RestoreBackupReport,
    manifest: CloudManifest,
    manifest_sha256: String,
    remote: RemoteObject,
    snapshot_name: String,
}

/// 按 manifest 增量恢复：只下载本地内容对不上的资产，合并到临时目录后走现有快照恢复。
///
/// 下载阶段不持 maintenance 锁；复制本地真源、应用资产与恢复本身都在锁内完成。
fn restore_manifest(
    state: &AppState,
    client: &CloudClient,
    on_progress: Option<&dyn Fn(u64, u64)>,
    keep_snapshot: bool,
) -> Result<ManifestRestore, AppError> {
    let remote = client.head_object(MANIFEST_OBJECT)?;
    if !remote.exists {
        return Err(AppError::Cloud("云端还没有备份，请先上传".into()));
    }
    let bytes = client
        .get_manifest()?
        .ok_or_else(|| AppError::Cloud(missing_manifest_error()))?;
    restore_manifest_from(state, client, remote, &bytes, on_progress, keep_snapshot)
}

/// 已拿到 manifest 的恢复入口：自动下载在判断「云端变了」时已经读过一次，
/// 不在这里重复 HEAD 与 GET。
fn restore_manifest_from(
    state: &AppState,
    client: &CloudClient,
    remote: RemoteObject,
    bytes: &[u8],
    on_progress: Option<&dyn Fn(u64, u64)>,
    keep_snapshot: bool,
) -> Result<ManifestRestore, AppError> {
    let manifest = parse_manifest(bytes)?;
    manifest.ensure_restorable()?;
    let manifest_sha256 = sha256_hex(bytes);

    let staging = state.store.staging_dir().join(format!(
        "cloud-restore-{}",
        chrono::Utc::now().timestamp_millis()
    ));
    fs::create_dir_all(&staging)?;
    let result = (|| -> Result<ManifestRestore, AppError> {
        let local = backup::managed_inventory(&state.store)?;
        let local_by_path: BTreeMap<&str, &str> = local
            .assets
            .iter()
            .map(|asset| (asset.path.as_str(), asset.content_sha256.as_str()))
            .collect();

        // 只下载内容对不上的资产；同一对象被多个资产引用时只下一次。
        let mut downloads = Vec::new();
        // 进度总量按对象去重：同一对象只下一次，重复对象不能重复计费，否则永远到不了 100%。
        let mut pending_objects: BTreeMap<String, u64> = BTreeMap::new();
        for asset in &manifest.assets {
            let unchanged = local_by_path
                .get(asset.path.as_str())
                .is_some_and(|sha| *sha == asset.content_sha256.as_str());
            if unchanged {
                continue;
            }
            pending_objects
                .entry(asset.object_sha256.to_ascii_lowercase())
                .or_insert(asset.size_bytes);
            downloads.push(asset);
        }
        let total_download: u64 = pending_objects.values().copied().sum();
        let mut cache: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut received = 0u64;
        for asset in &downloads {
            let object = asset.object_sha256.to_ascii_lowercase();
            if cache.contains_key(&object) {
                continue;
            }
            let file = staging.join(format!("object-{}", cache.len()));
            let outcome = client.get_object_to_file(
                &object_name(&object),
                &file,
                MAX_CLOUD_BYTES,
                None,
            )?;
            if !outcome.sha256.eq_ignore_ascii_case(&asset.object_sha256) {
                return Err(AppError::Cloud(format!(
                    "云端资产内容哈希不一致：{}",
                    asset.path
                )));
            }
            if outcome
                .remote
                .size_bytes
                .is_some_and(|size| size != asset.size_bytes)
            {
                return Err(AppError::Cloud(format!(
                    "云端资产大小不一致：{}",
                    asset.path
                )));
            }
            received = received.saturating_add(asset.size_bytes);
            if let Some(callback) = on_progress {
                callback(received, total_download);
            }
            cache.insert(object, file);
        }

        // 恢复期间不触发自动上传：批量覆盖只是中间状态。
        let _quiet = crate::change_signal::SuppressionGuard::new();
        let _maintenance = state.enter_maintenance()?;
        let mut index = state
            .index
            .lock()
            .map_err(|_| AppError::Cloud("索引锁失败".into()))?;

        let tree = staging.join("tree");
        backup::copy_managed_tree(&state.store, &tree)?;
        let tree_inventory = backup::managed_inventory_from_root(&tree)?;
        let manifest_paths: HashSet<&str> =
            manifest.assets.iter().map(|asset| asset.path.as_str()).collect();
        // 清单里没有的受管资产一律删除，与快照恢复的 allowlist 语义一致。
        for asset in &tree_inventory.assets {
            if manifest_paths.contains(asset.path.as_str()) {
                continue;
            }
            backup::remove_path(&tree.join(&asset.path))?;
        }
        // 没下载的资产必须和清单一致；本地在复制前后被改动就中止，避免静默混入旧内容。
        let downloaded_paths: HashSet<&str> =
            downloads.iter().map(|asset| asset.path.as_str()).collect();
        for asset in &manifest.assets {
            if downloaded_paths.contains(asset.path.as_str()) {
                continue;
            }
            let kept = tree_inventory
                .assets
                .iter()
                .find(|candidate| candidate.path == asset.path);
            if kept.map(|candidate| candidate.content_sha256.as_str())
                != Some(asset.content_sha256.as_str())
            {
                return Err(AppError::Cloud(
                    "本地内容在恢复期间发生变化，请重试".into(),
                ));
            }
        }
        // 应用下载好的资产：skill 解压替换整个目录，单文件直接覆盖。
        for asset in &manifest.assets {
            if !downloaded_paths.contains(asset.path.as_str()) {
                continue;
            }
            let file = cache
                .get(&asset.object_sha256.to_ascii_lowercase())
                .ok_or_else(|| AppError::Cloud(format!("缺少已下载资产：{}", asset.path)))?;
            let dest = tree.join(&asset.path);
            match asset.kind {
                ManagedAssetKind::Skill => {
                    if dest.exists() {
                        backup::remove_path(&dest)?;
                    }
                    fs::create_dir_all(&dest)?;
                    extract_archive(file, &dest, &ArchiveLimits::default())?;
                }
                ManagedAssetKind::File => {
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(file, &dest)?;
                }
            }
        }

        let final_inventory = backup::managed_inventory_from_root(&tree)?;
        if final_inventory.fingerprint != manifest.content_fingerprint
            || final_inventory.files != manifest.files
        {
            return Err(AppError::Cloud(
                "云端资产合并后与 manifest 指纹不一致，已中止恢复".into(),
            ));
        }

        let temp_zip = staging.join("restore.zip");
        backup::write_tree_snapshot(&tree, &temp_zip)?;
        let (report, snapshot_name) = if keep_snapshot {
            let name = unique_restore_name(&state.store);
            let target = backup::snapshots_dir(&state.store).join(format!("{name}.zip"));
            fs::create_dir_all(backup::snapshots_dir(&state.store))?;
            if let Err(error) = fs::rename(&temp_zip, &target) {
                let _ = fs::remove_file(&temp_zip);
                return Err(AppError::Cloud(format!("保存云端备份失败：{error}")));
            }
            (backup::restore(&state.store, &mut index, &name)?, name)
        } else {
            (
                backup::restore_zip(&state.store, &mut index, &temp_zip)?,
                String::new(),
            )
        };
        state.notify_git("restore: cloud");
        Ok(ManifestRestore {
            report,
            manifest,
            manifest_sha256,
            remote,
            snapshot_name,
        })
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

/// 下载云端最新资产清单并恢复；不做自动保留清理。
///
/// `on_progress(已下载字节, 待下载总字节)` 用于把下载进度交给 UI。
pub fn restore_latest(
    state: &AppState,
    on_progress: Option<&dyn Fn(u64, u64)>,
) -> Result<CloudRestoreReport, AppError> {
    let connection = read_connection(state)?;
    // 与连接快照同时捕获代次：恢复可能持续几分钟，期间用户可能换了远端。
    let epoch = state.cloud_connection_epoch();
    let proxy = state.webdav_proxy_config()?;
    let _guard = state
        .cloud_ops
        .lock()
        .map_err(|_| AppError::Cloud("云备份任务锁失败".into()))?;
    let client = client_for(&connection, proxy.as_ref())?;

    let restored = restore_manifest(state, &client, on_progress, true)?;
    let now = chrono::Utc::now().timestamp_millis();
    let mut runtime = load_runtime_status(&state.store);
    // 恢复成功也等于一次同步：本地内容从此与云端一致。
    runtime.synced_fingerprint = Some(restored.manifest.content_fingerprint.clone());
    runtime.synced_sha256 = Some(restored.manifest_sha256.clone());
    runtime.auth_paused_until = None;
    let cached_remote = CachedRemote::from_remote(&restored.remote, now);
    runtime.synced_meta = Some(cached_remote.clone());
    runtime.observed_remote = Some(cached_remote);
    runtime.observed_manifest = Some(restored.manifest.info());
    runtime.observed_manifest_error = None;
    // 恢复本身已完成；连接代次若变了，只返回报告，不把旧连接的基线写回新状态。
    save_runtime_if_allowed(state, epoch, &runtime);
    Ok(CloudRestoreReport {
        safety_backup: restored.report.safety_backup,
        restored_files: restored.report.restored_files,
        removed_files: restored.report.removed_files,
        downloaded_snapshot: restored.snapshot_name,
        remote_size_bytes: restored.manifest.total_bytes(),
        remote_modified_at: restored.remote.modified_at,
    })
}

/// 判定「云端变了」：只在确信内容不同时才返回 true，省掉一次 manifest GET。
/// 谓词按 §7.2：两边都有 ETag → 比 ETag；否则两边都有修改时间 → 比修改时间与大小
/// （大小未知时不比）；都没有 → 视为已变。
fn remote_changed(prev: Option<&CachedRemote>, now: &RemoteObject) -> bool {
    let Some(prev) = prev else {
        return true;
    };
    if let (Some(prev_etag), Some(now_etag)) = (prev.etag.as_deref(), now.etag.as_deref()) {
        return prev_etag != now_etag;
    }
    if let (Some(prev_modified), Some(now_modified)) = (prev.modified_at, now.modified_at) {
        if prev_modified != now_modified {
            return true;
        }
        if let (Some(prev_size), Some(now_size)) = (prev.size_bytes, now.size_bytes) {
            return prev_size != now_size;
        }
        return false;
    }
    true
}

/// 写「本地内容已与云端一致」的同步基线与观测缓存；`downloaded_at` 为真时记录下载时间。
/// 只在成功恢复或确认内容一致后调用，失败路径绝不能写 `synced_*`。
fn record_synced(
    state: &AppState,
    epoch: u64,
    runtime: &mut CloudRuntimeStatus,
    fingerprint: String,
    manifest_sha256: String,
    remote: &RemoteObject,
    manifest: &CloudManifest,
    downloaded_at: bool,
) {
    // 连接已换：这份基线与观测描述的是旧远端，写回去会污染新连接的判断。
    if !runtime_write_allowed(state, epoch) {
        return;
    }
    let now = chrono::Utc::now().timestamp_millis();
    runtime.synced_fingerprint = Some(fingerprint);
    runtime.synced_sha256 = Some(manifest_sha256);
    let cached = CachedRemote::from_remote(remote, now);
    runtime.synced_meta = Some(cached.clone());
    runtime.observed_remote = Some(cached);
    runtime.observed_manifest = Some(manifest.info());
    runtime.observed_manifest_error = None;
    runtime.last_download_error = None;
    runtime.auth_paused_until = None;
    if downloaded_at {
        runtime.last_download_at = Some(now);
    }
    save_runtime_if_allowed(state, epoch, runtime);
}

/// 自动下载：云端包有更新就覆盖本机，恢复走与本地快照相同的安全流水线。
/// 纯下载机以云端为准；编辑机（`auto_upload` 开启）有未上传改动时本轮跳过，让上传先落定。
/// 返回 `Ok(None)` 表示本轮无需下载（未配置 / 云端未变 / 暂停中 / 编辑机待上传）。
pub fn auto_download_if_needed(state: &AppState) -> Result<Option<CloudRestoreReport>, AppError> {
    // 通道未启用或没开自动下载时不发任何请求。
    let (enabled, auto_download, git) = {
        let settings = state
            .settings
            .lock()
            .map_err(|_| AppError::Cloud("读取云备份设置失败".into()))?;
        (
            settings.cloud.enabled,
            settings.cloud.auto_download,
            settings.backup.git.clone(),
        )
    };
    if !enabled || !auto_download {
        return Ok(None);
    }
    // 远端备份只能选一种：Git 自动同步生效时不再从 WebDAV 下载。
    let git_active =
        git.enabled && git_sync::is_remote_verified(&state.store, git.remote.as_deref());
    if git_active {
        return Ok(None);
    }
    // 连接参数不完整（例如密码被清掉）不是故障，等用户补齐后再下载。
    let connection = match read_connection(state) {
        Ok(connection) => connection,
        Err(AppError::InvalidInput(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    // 与连接快照同时捕获代次：本轮若用旧连接跑完，结果不回写新连接的运行状态。
    let epoch = state.cloud_connection_epoch();
    let proxy = state.webdav_proxy_config()?;
    // 上传进行中则本轮顺延到下一次，不排队抢锁（§7.4）。
    let _guard = match state.cloud_ops.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
        Err(std::sync::TryLockError::Poisoned(_)) => {
            return Err(AppError::Cloud("云备份任务锁失败".into()))
        }
    };
    // 等锁期间可能刚完成一次上传/恢复：重读运行状态，不能拿锁前的旧快照判断。
    let mut runtime = load_runtime_status(&state.store);
    // 认证被拒后暂停期内不发任何请求，避免触发坚果云更久的封禁。
    if runtime
        .auth_paused_until
        .is_some_and(|until| until > chrono::Utc::now().timestamp_millis())
    {
        return Ok(None);
    }
    let client = client_for(&connection, proxy.as_ref())?;

    let remote = match client.head_object(MANIFEST_OBJECT) {
        Ok(remote) => remote,
        Err(error) => {
            record_download_failure(state, &error);
            return Err(error);
        }
    };
    let now = chrono::Utc::now().timestamp_millis();
    if !remote.exists {
        // 云端还没有包：只刷新观测缓存，同步基线不动。
        runtime.observed_remote = Some(CachedRemote::from_remote(&remote, now));
        save_runtime_if_allowed(state, epoch, &runtime);
        return Ok(None);
    }
    if remote
        .size_bytes
        .is_some_and(|size| size > MAX_MANIFEST_BYTES)
    {
        let error = AppError::Cloud("云端 manifest 超过大小上限，已拒绝下载".into());
        record_download_failure(state, &error);
        return Err(error);
    }
    if !remote_changed(runtime.synced_meta.as_ref(), &remote) {
        runtime.observed_remote = Some(CachedRemote::from_remote(&remote, now));
        save_runtime_if_allowed(state, epoch, &runtime);
        return Ok(None);
    }

    // 确认有包再读 manifest：缺失或格式/版本不兼容按错误处理，不改本地。
    let (manifest, manifest_sha256, manifest_bytes) = match client.get_manifest() {
        Ok(Some(bytes)) => match parse_manifest(&bytes).and_then(|manifest| {
            manifest.ensure_restorable()?;
            Ok(manifest)
        }) {
            Ok(manifest) => (manifest, sha256_hex(&bytes), bytes),
            Err(error) => {
                record_download_failure(state, &error);
                return Err(error);
            }
        },
        Ok(None) => {
            let error = AppError::Cloud(missing_manifest_error());
            record_download_failure(state, &error);
            return Err(error);
        }
        Err(error) => {
            record_download_failure(state, &error);
            return Err(error);
        }
    };

    // 内容和上次同步一致：只刷新云端元数据，不再下载。
    if runtime.synced_fingerprint.as_deref() == Some(manifest.content_fingerprint.as_str())
        || runtime.synced_sha256.as_deref() == Some(manifest_sha256.as_str())
    {
        let cached = CachedRemote::from_remote(&remote, now);
        runtime.synced_meta = Some(cached.clone());
        runtime.observed_remote = Some(cached);
        save_runtime_if_allowed(state, epoch, &runtime);
        return Ok(None);
    }

    let local_fingerprint = match backup::content_fingerprint(&state.store) {
        Ok(fingerprint) => fingerprint,
        Err(error) => {
            record_download_failure(state, &error);
            return Err(error);
        }
    };

    // 云端内容与本地一致：更新同步基线即可，不用下载。
    if manifest.content_fingerprint == local_fingerprint {
        record_synced(
            state,
            epoch,
            &mut runtime,
            local_fingerprint,
            manifest_sha256,
            &remote,
            &manifest,
            false,
        );
        return Ok(None);
    }

    // 编辑机还有未上传改动：跳过本轮，让上传先把本机内容落定；纯下载机不受影响。
    if connection.cloud.auto_upload
        && runtime.synced_fingerprint.as_deref() != Some(local_fingerprint.as_str())
    {
        runtime.observed_remote = Some(CachedRemote::from_remote(&remote, now));
        save_runtime_if_allowed(state, epoch, &runtime);
        return Ok(None);
    }

    // 只下载本地对不上的资产，再走与快照相同的安全恢复流水线。
    // manifest 刚刚读过，不再重复 HEAD + GET，省下两次请求。
    let restored = match restore_manifest_from(state, &client, remote, &manifest_bytes, None, false)
    {
        Ok(restored) => restored,
        Err(error) => {
            record_download_failure(state, &error);
            return Err(error);
        }
    };

    // 自动下载的 PreRestore 快照会随云端更新增长，按备份设置收口（与自动快照同一策略）。
    let retain = state
        .settings
        .lock()
        .map_err(|_| AppError::Cloud("读取云备份设置失败".into()))?
        .backup
        .retain_count
        .max(1) as usize;
    let _ = backup::prune(&state.store, retain);

    record_synced(
        state,
        epoch,
        &mut runtime,
        restored.manifest.content_fingerprint.clone(),
        restored.manifest_sha256.clone(),
        &restored.remote,
        &restored.manifest,
        true,
    );
    Ok(Some(CloudRestoreReport {
        safety_backup: restored.report.safety_backup,
        restored_files: restored.report.restored_files,
        removed_files: restored.report.removed_files,
        // 自动下载不保留下载包为可见快照，这里没有快照名。
        downloaded_snapshot: String::new(),
        remote_size_bytes: restored.manifest.total_bytes(),
        remote_modified_at: restored.remote.modified_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::webdav::test_support::FakeWebDav;
    use crate::services::backup::SnapshotKind;
    use crate::settings::{AppSettings, CloudBackupSettings};
    use std::sync::{Arc, Mutex};
    use tempfile::{tempdir, TempDir};

    static TEMP_DIRS: Mutex<Vec<TempDir>> = Mutex::new(Vec::new());

    /// 真实旧版 manifest：schema 1，且没有 `contentFingerprint` 字段。
    const LEGACY_MANIFEST: &str = r#"{"format":"ccswitchx-cloud","schema":1,"appVersion":"0.9.0","deviceName":"OldBox","createdAt":1,"files":1,"archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#;
    /// schema 2 但缺内容指纹：属于残缺 manifest，同样不能恢复。
    const SCHEMA_2_WITHOUT_FINGERPRINT: &str = r#"{"format":"ccswitchx-cloud","schema":2,"appVersion":"1.0.0","deviceName":"x","createdAt":1,"files":1,"archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#;

    fn config_for(server: &FakeWebDav) -> CloudBackupSettings {
        CloudBackupSettings {
            enabled: true,
            auto_upload: false,
            auto_download: false,
            upload_delay_hours: 1,
            base_url: server.base_url(),
            username: "me".into(),
            remote_dir: "ccswitchx".into(),
            ..CloudBackupSettings::default()
        }
    }

    /// 测试连接的输入：默认 WebDAV，OSS 字段留空。
    fn webdav_test_input(base_url: &str, password: Option<&str>) -> CloudSettingsInput {
        CloudSettingsInput {
            provider: CloudProvider::Webdav,
            enabled: false,
            auto_upload: false,
            auto_download: false,
            upload_delay_hours: 1,
            webdav_accounts: Vec::new(),
            active_webdav: None,
            base_url: base_url.into(),
            username: "me".into(),
            password: password.map(str::to_string),
            remote_dir: "ccswitchx".into(),
            webdav_account_id: None,
            oss_region: String::new(),
            oss_bucket: String::new(),
            oss_access_key_id: String::new(),
            oss_access_key_secret: None,
            oss_prefix: String::new(),
        }
    }

    fn test_state(settings: CloudBackupSettings, password: Option<&str>) -> AppState {
        let dir = tempdir().unwrap();
        let settings = AppSettings {
            store_root: dir.path().join("store"),
            cloud: settings,
            ..AppSettings::default()
        };
        let state = AppState::init(settings).unwrap();
        if let Some(password) = password {
            state
                .secrets
                .lock()
                .unwrap()
                .insert(&cloud_secret_ref(), password);
        }
        TEMP_DIRS.lock().unwrap().push(dir);
        state
    }

    fn test_state_with_asset(settings: CloudBackupSettings, password: Option<&str>) -> AppState {
        let state = test_state(settings, password);
        state
            .store
            .write(
                crate::domain::AssetType::Mcp,
                "pw",
                br#"{"id":"pw","name":"Playwright","transport":"stdio","command":"npx"}"#,
            )
            .unwrap();
        state
    }

    fn build_named_snapshot(state: &AppState, name: &str) -> std::path::PathBuf {
        backup::create(&state.store, Some(name), SnapshotKind::Manual).unwrap();
        backup::snapshots_dir(&state.store).join(format!("{name}.zip"))
    }

    /// 云端改为按资产上传后，快照文件不再是上传单位；测试里用当前真源代替。
    fn upload_archive(state: &AppState, _archive: &Path) -> Result<CloudStatus, AppError> {
        upload_now(state)
    }

    fn sample_cached_remote() -> CachedRemote {
        CachedRemote {
            exists: true,
            size_bytes: Some(12),
            modified_at: Some(34),
            etag: Some("etag".into()),
            checked_at: 56,
        }
    }

    #[test]
    fn runtime_status_roundtrip_includes_new_fields() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().join("store")).unwrap();
        let status = CloudRuntimeStatus {
            synced_fingerprint: Some("f".repeat(64)),
            synced_sha256: Some("s".repeat(64)),
            synced_meta: Some(sample_cached_remote()),
            last_upload_at: Some(123),
            last_download_at: Some(456),
            last_error: Some("upload boom".into()),
            last_download_error: Some("download boom".into()),
            observed_remote: Some(CachedRemote {
                checked_at: 789,
                ..sample_cached_remote()
            }),
            observed_manifest: Some(CloudManifestInfo {
                app_version: "9.9.9".into(),
                device_name: "Box".into(),
                created_at: 111,
                files: 7,
                total_bytes: 0,
                schema: 1,
                compatible: true,
            }),
            observed_manifest_error: Some("manifest boom".into()),
            auth_paused_until: Some(999),
            upload_month: Some("2026-11".into()),
            uploaded_bytes_month: 1024,
        };
        save_runtime_status(&store, &status).unwrap();
        assert_eq!(load_runtime_status(&store), status);
    }

    #[test]
    fn runtime_status_roundtrip_and_corrupt_file_is_default() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().join("store")).unwrap();
        let status = CloudRuntimeStatus {
            last_upload_at: Some(123),
            last_error: Some("boom".into()),
            synced_fingerprint: Some("f".repeat(64)),
            ..CloudRuntimeStatus::default()
        };
        save_runtime_status(&store, &status).unwrap();
        assert_eq!(load_runtime_status(&store), status);

        std::fs::write(status_path(&store), "{bad json").unwrap();
        assert_eq!(load_runtime_status(&store), CloudRuntimeStatus::default());
    }

    #[test]
    fn reset_runtime_status_removes_file_and_ignores_missing() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().join("store")).unwrap();
        save_runtime_status(
            &store,
            &CloudRuntimeStatus {
                last_upload_at: Some(1),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();
        assert!(status_path(&store).exists());

        reset_runtime_status(&store).unwrap();
        assert!(!status_path(&store).exists());

        // 文件本来就不存在时也算成功。
        reset_runtime_status(&store).unwrap();
    }

    #[test]
    fn runtime_status_without_fingerprint_field_reads_none() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().join("store")).unwrap();
        std::fs::write(
            status_path(&store),
            r#"{"lastUploadAt":5,"lastError":null}"#,
        )
        .unwrap();
        let loaded = load_runtime_status(&store);
        assert_eq!(loaded.last_upload_at, Some(5));
        assert!(
            loaded.synced_fingerprint.is_none(),
            "旧版本状态文件没有该字段时按未知处理，退化成多传一次"
        );
    }

    #[test]
    fn upload_now_records_synced_fingerprint() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        assert_eq!(
            load_runtime_status(&state.store)
                .synced_fingerprint
                .as_deref(),
            Some(backup::content_fingerprint(&state.store).unwrap().as_str())
        );
    }

    #[test]
    fn upload_failure_keeps_synced_fingerprint_unknown() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("wrong"));
        assert!(upload_now(&state).is_err());
        assert!(load_runtime_status(&state.store).synced_fingerprint.is_none());
    }

    #[test]
    fn status_without_config_does_not_probe_network() {
        let state = test_state(CloudBackupSettings::default(), None);
        let status = status(&state).unwrap();
        assert!(!status.configured);
        assert!(status.remote.is_none());
        assert!(status.remote_error.is_none());
    }

    #[test]
    fn status_reports_remote_manifest_and_total_bytes() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&source).unwrap();
        let state = test_state(config_for(&server), Some("pw"));
        let status = status(&state).unwrap();
        assert!(status.configured);
        assert!(status.remote.as_ref().unwrap().exists);
        assert!(status.remote.as_ref().unwrap().size_bytes.unwrap() > 0);
        assert!(status.manifest.as_ref().unwrap().compatible);
    }

    #[test]
    fn status_probe_error_is_reported_without_failing() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("wrong"));
        let status = status(&state).unwrap();
        assert!(status.remote_error.is_some());
        assert!(status.remote.is_none());
    }

    #[test]
    fn cached_status_does_not_probe_network() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                observed_remote: Some(CachedRemote {
                    size_bytes: Some(42),
                    ..sample_cached_remote()
                }),
                observed_manifest: Some(CloudManifestInfo {
                    app_version: "1.0.0".into(),
                    device_name: "Box".into(),
                    created_at: 1,
                    files: 2,
                    total_bytes: 42,
                    schema: 1,
                    compatible: true,
                }),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        let status = status_cached(&state).unwrap();
        assert!(status.from_cache);
        assert_eq!(status.remote.as_ref().unwrap().size_bytes, Some(42));
        assert_eq!(status.manifest.as_ref().unwrap().files, 2);
        assert_eq!(server.request_count("PROPFIND"), 0);
        assert_eq!(server.request_count("GET"), 0);
    }

    #[test]
    fn live_status_never_overwrites_synced_baseline() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&source).unwrap();
        let manifest_len = server.object("/dav/ccswitchx/manifest.json").unwrap().len() as u64;
        let state = test_state(config_for(&server), Some("pw"));
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                synced_fingerprint: Some("a".into()),
                synced_sha256: Some("b".into()),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        let status = status(&state).unwrap();
        assert!(!status.from_cache);

        let runtime = load_runtime_status(&state.store);
        assert_eq!(runtime.synced_fingerprint.as_deref(), Some("a"));
        assert_eq!(runtime.synced_sha256.as_deref(), Some("b"));
        assert!(
            runtime.synced_meta.is_none(),
            "实时探测不能伪造同步基线"
        );
        assert_eq!(
            runtime.observed_remote.as_ref().unwrap().size_bytes,
            Some(manifest_len),
            "实时探测应写入观测缓存"
        );
    }

    #[test]
    fn status_reloads_runtime_after_waiting_for_cloud_ops() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&source).unwrap();
        let manifest_len = server.object("/dav/ccswitchx/manifest.json").unwrap().len() as u64;
        let state = Arc::new(test_state(config_for(&server), Some("pw")));
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                synced_fingerprint: Some("old-fingerprint".into()),
                synced_sha256: Some("old-sha".into()),
                synced_meta: Some(sample_cached_remote()),
                last_upload_at: Some(111),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        // 先占住 cloud_ops，让 status() 载入锁前的旧快照并阻塞在锁上。
        let guard = state.cloud_ops.lock().unwrap();
        let worker = {
            let state = Arc::clone(&state);
            std::thread::spawn(move || status(&state))
        };
        // 给 worker 足够时间读完旧快照并停在锁上。
        std::thread::sleep(std::time::Duration::from_millis(200));

        // 等待期间一次上传/恢复完成，写入了新的同步基线。
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                synced_fingerprint: Some("new-fingerprint".into()),
                synced_sha256: Some("new-sha".into()),
                synced_meta: Some(CachedRemote {
                    size_bytes: Some(9),
                    ..sample_cached_remote()
                }),
                last_upload_at: Some(222),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        drop(guard);
        worker.join().unwrap().unwrap();

        // 探测必须基于锁后的新快照构建：不能把等待期间写好的同步基线覆盖回旧值。
        let runtime = load_runtime_status(&state.store);
        assert_eq!(
            runtime.synced_fingerprint.as_deref(),
            Some("new-fingerprint")
        );
        assert_eq!(runtime.synced_sha256.as_deref(), Some("new-sha"));
        assert_eq!(runtime.last_upload_at, Some(222));
        assert_eq!(runtime.synced_meta.unwrap().size_bytes, Some(9));
        // 观测缓存仍要被这次探测刷新。
        assert_eq!(
            runtime.observed_remote.unwrap().size_bytes,
            Some(manifest_len),
            "实时探测应写入观测缓存"
        );
    }

    #[test]
    fn runtime_write_allowed_follows_connection_epoch() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        let epoch = state.cloud_connection_epoch();

        assert!(runtime_write_allowed(&state, epoch));
        assert_eq!(state.bump_cloud_connection_epoch(), epoch + 1);
        assert!(
            !runtime_write_allowed(&state, epoch),
            "代次变化后旧任务不得回写运行状态"
        );
        assert!(runtime_write_allowed(&state, state.cloud_connection_epoch()));
    }

    #[test]
    fn live_status_reuses_observed_manifest_when_metadata_matches() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        let gets = server.request_count("GET");

        status(&state).unwrap();
        assert_eq!(
            server.request_count("GET"),
            gets,
            "云端元数据没变时不该重新 GET manifest"
        );
        assert!(load_runtime_status(&state.store).observed_manifest.is_some());
    }

    #[test]
    fn test_connection_rejects_wrong_password() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        let error = test_connection(
            &state,
            &webdav_test_input(&server.base_url(), Some("wrong")),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("认证失败"));
        assert!(!error.contains("wrong"));
    }

    #[test]
    fn test_connection_returns_latency() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        let latency =
            test_connection(&state, &webdav_test_input(&server.base_url(), Some("pw"))).unwrap();
        assert!(latency < 5_000);
    }

    #[test]
    fn test_connection_reports_write_refused() {
        let server = FakeWebDav::start("me", "pw");
        server.set_deny_put(true);
        let state = test_state(config_for(&server), Some("pw"));
        let error = test_connection(
            &state,
            &webdav_test_input(&server.base_url(), Some("pw")),
        )
        .unwrap_err();
        assert!(matches!(error, AppError::CloudWrite(_)), "{error}");
        assert!(error.to_string().contains("拒绝写入"), "{error}");
    }

    #[test]
    fn upload_creates_webdav_object_collection() {
        // 模拟按 RFC 4918 拒绝无父集合 PUT 的服务器：首次上传必须自己建出 objects/。
        let server = FakeWebDav::start("me", "pw");
        server.set_require_parent_collections(true);
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        assert!(server
            .paths()
            .iter()
            .any(|path| path.starts_with("/dav/ccswitchx/objects/")));
    }

    #[test]
    fn upload_now_writes_manifest_objects_and_status() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        let status = upload_now(&state).unwrap();
        assert!(server
            .object("/dav/ccswitchx/manifest.json")
            .is_some());
        assert!(server
            .paths()
            .iter()
            .any(|path| path.starts_with("/dav/ccswitchx/objects/")));
        assert!(status.remote.as_ref().unwrap().exists);
        assert!(status.remote.as_ref().unwrap().size_bytes.unwrap() > 0);
        assert!(status.last_upload_at.is_some());
        assert_eq!(load_runtime_status(&state.store).last_error, None);
    }

    #[test]
    fn upload_increments_monthly_bytes_and_resets_on_new_month() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        // 预置上个月的统计：新月份的第一笔上传应从 0 重新累加。
        let last_month = (chrono::Local::now() - chrono::Duration::days(32))
            .format("%Y-%m")
            .to_string();
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                upload_month: Some(last_month.clone()),
                uploaded_bytes_month: 999,
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        let status = upload_now(&state).unwrap();
        let manifest_bytes = server.object("/dav/ccswitchx/manifest.json").unwrap();
        let manifest: CloudManifest = serde_json::from_slice(&manifest_bytes).unwrap();
        let upload_size = manifest.total_bytes() + manifest_bytes.len() as u64;
        let runtime = load_runtime_status(&state.store);
        let this_month = chrono::Local::now().format("%Y-%m").to_string();
        assert_eq!(runtime.upload_month.as_deref(), Some(this_month.as_str()));
        assert_ne!(runtime.upload_month.as_deref(), Some(last_month.as_str()));
        assert_eq!(runtime.uploaded_bytes_month, upload_size);
        assert_eq!(status.uploaded_bytes_month, upload_size);
    }

    #[test]
    fn upload_rejects_empty_store() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/manifest.json", b"existing".to_vec());
        let state = test_state(config_for(&server), Some("pw"));
        let error = upload_now(&state).unwrap_err().to_string();
        assert!(error.contains("没有可备份的资产"));
        assert_eq!(
            server.object("/dav/ccswitchx/manifest.json").unwrap(),
            b"existing"
        );
    }

    #[test]
    fn upload_failure_records_last_error() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("wrong"));
        assert!(upload_now(&state).is_err());
        let runtime = load_runtime_status(&state.store);
        assert!(runtime.last_error.is_some());
        assert!(runtime.last_upload_at.is_none());
    }

    #[test]
    fn auth_failure_pauses_automatic_tasks() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("wrong"));
        let before = chrono::Utc::now().timestamp_millis();

        let error = upload_now(&state).unwrap_err();
        assert!(matches!(&error, AppError::CloudAuth(_)), "{error}");

        let runtime = load_runtime_status(&state.store);
        let paused = runtime
            .auth_paused_until
            .expect("认证失败应写入自动任务暂停时间");
        assert!(
            paused >= before + 3_600_000,
            "暂停时长应为一小时：{paused} vs {before}"
        );
        assert!(runtime.last_error.is_some());
    }

    #[test]
    fn successful_status_probe_clears_auth_pause() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        save_runtime_status(
            &state.store,
            &CloudRuntimeStatus {
                auth_paused_until: Some(chrono::Utc::now().timestamp_millis() + 600_000),
                ..CloudRuntimeStatus::default()
            },
        )
        .unwrap();

        status(&state).unwrap();
        assert!(
            load_runtime_status(&state.store)
                .auth_paused_until
                .is_none(),
            "成功的实时探测应解除认证暂停"
        );
    }

    #[test]
    fn successful_manual_operations_clear_auth_pause() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        let paused = CloudRuntimeStatus {
            auth_paused_until: Some(chrono::Utc::now().timestamp_millis() + 600_000),
            ..CloudRuntimeStatus::default()
        };

        save_runtime_status(&state.store, &paused).unwrap();
        test_connection(&state, &webdav_test_input(&server.base_url(), Some("pw"))).unwrap();
        assert!(
            load_runtime_status(&state.store)
                .auth_paused_until
                .is_none(),
            "测试连接成功应解除认证暂停"
        );

        save_runtime_status(&state.store, &paused).unwrap();
        upload_now(&state).unwrap();
        assert!(
            load_runtime_status(&state.store)
                .auth_paused_until
                .is_none(),
            "手动上传成功应解除认证暂停"
        );
    }

    #[test]
    fn upload_now_cleans_temp_archive() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        let staging = state.store.root().join("state/staging");
        let leftovers = std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("cloud-"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn restore_latest_restores_assets_and_creates_safety_snapshot() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let target = test_state(config_for(&server), Some("pw"));
        std::fs::write(
            target.store.root().join("local/agents/sentinel.json"),
            "keep",
        )
        .unwrap();
        let report = restore_latest(&target, None).unwrap();

        assert!(target
            .store
            .asset_dir(crate::domain::AssetType::Mcp)
            .join("pw.json")
            .is_file());
        assert!(!report.safety_backup.is_empty());
        assert!(report.downloaded_snapshot.starts_with("cloud_restore_"));
        assert_eq!(
            std::fs::read_to_string(target.store.root().join("local/agents/sentinel.json")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn restore_latest_records_synced_baseline() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();
        let fingerprint = backup::content_fingerprint(&source.store).unwrap();
        let manifest_bytes = server.object("/dav/ccswitchx/manifest.json").unwrap();
        let sha256 = crate::index::sha256_hex(&manifest_bytes);

        let target = test_state(config_for(&server), Some("pw"));
        let report = restore_latest(&target, None).unwrap();

        // 恢复完本地内容就等于云端，基线要跟上，否则下一轮会把同样的内容再传回去。
        let runtime = load_runtime_status(&target.store);
        assert_eq!(runtime.synced_fingerprint.as_deref(), Some(fingerprint.as_str()));
        assert_eq!(runtime.synced_sha256.as_deref(), Some(sha256.as_str()));
        let synced_meta = runtime.synced_meta.expect("恢复成功应记录云端元数据");
        assert!(synced_meta.exists);
        assert_eq!(
            runtime.observed_manifest.as_ref().unwrap().total_bytes,
            report.remote_size_bytes
        );
        let observed = runtime.observed_remote.expect("恢复成功应写观测缓存");
        assert_eq!(observed, synced_meta);
        assert_eq!(
            backup::content_fingerprint(&target.store).unwrap(),
            fingerprint,
            "恢复后的真源内容应与云端一致"
        );
        assert!(report.downloaded_snapshot.starts_with("cloud_restore_"));
    }

    #[test]
    fn restore_missing_remote_is_friendly_error() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state(config_for(&server), Some("pw"));
        let error = restore_latest(&state, None).unwrap_err().to_string();
        assert!(error.contains("云端还没有备份"));
    }

    #[test]
    fn restore_rejects_foreign_archive() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"not a zip".to_vec());
        let state = test_state(config_for(&server), Some("pw"));
        assert!(restore_latest(&state, None).is_err());
        assert!(!state.store.root().join("agents").join("claude.json").exists());
    }

    #[test]
    fn restore_rejects_oversize_remote_without_downloading() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"x".to_vec());
        server.set_head_size_override(Some(MAX_CLOUD_BYTES + 1));
        let state = test_state(config_for(&server), Some("pw"));
        let before = server.request_count("GET");
        assert!(restore_latest(&state, None).is_err());
        assert_eq!(server.request_count("GET"), before);
    }

    #[test]
    fn upload_writes_asset_manifest_and_objects() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        let status = upload_now(&state).unwrap();

        let manifest_bytes = server.object("/dav/ccswitchx/manifest.json").unwrap();
        let manifest: CloudManifest = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(manifest.format, CLOUD_MANIFEST_FORMAT);
        assert_eq!(manifest.schema, CLOUD_MANIFEST_SCHEMA);
        assert_eq!(manifest.app_version, env!("CARGO_PKG_VERSION"));
        assert!(manifest.files >= 1);
        let asset = manifest
            .assets
            .iter()
            .find(|asset| asset.path == "assets/mcp/pw.json")
            .expect("应索引 MCP 资产");
        let object = server
            .object(&format!("/dav/ccswitchx/objects/{}", asset.object_sha256))
            .expect("资产对象应已上传");
        assert_eq!(object.len() as u64, asset.size_bytes);
        assert_eq!(asset.content_sha256, crate::index::sha256_hex(&object));

        let info = status.manifest.expect("上传后应带回 manifest 视图");
        assert!(info.compatible);
        assert_eq!(info.files, manifest.files);
        assert_eq!(info.total_bytes, manifest.total_bytes());
    }

    #[test]
    fn upload_writes_schema_3_with_content_fingerprint() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();

        let manifest: serde_json::Value =
            serde_json::from_slice(&server.object("/dav/ccswitchx/manifest.json").unwrap()).unwrap();
        let fingerprint = backup::content_fingerprint(&state.store).unwrap();
        assert_eq!(manifest["schema"], 3);
        assert_eq!(
            manifest["contentFingerprint"].as_str(),
            Some(fingerprint.as_str())
        );
    }

    #[test]
    fn upload_only_pushes_changed_assets() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        let first_puts = server.request_count("PUT");
        let mcp_object = server
            .object("/dav/ccswitchx/manifest.json")
            .and_then(|bytes| serde_json::from_slice::<CloudManifest>(&bytes).ok())
            .and_then(|manifest| {
                manifest
                    .assets
                    .into_iter()
                    .find(|asset| asset.path == "assets/mcp/pw.json")
                    .map(|asset| asset.object_sha256)
            })
            .unwrap();

        // 改一个命令：只新增命令对象 + 清单，MCP 与 .gitignore 的对象不重传。
        state
            .store
            .write(
                crate::domain::AssetType::Command,
                "review",
                b"# review\n",
            )
            .unwrap();
        upload_now(&state).unwrap();
        let second_puts = server.request_count("PUT");
        assert_eq!(
            second_puts - first_puts,
            2,
            "只应上传一个命令对象和一份清单"
        );
        let manifest: CloudManifest = serde_json::from_slice(
            &server.object("/dav/ccswitchx/manifest.json").unwrap(),
        )
        .unwrap();
        let command = manifest
            .assets
            .iter()
            .find(|asset| asset.path == "assets/commands/review.md")
            .expect("新命令应进入清单");
        assert!(server
            .object(&format!("/dav/ccswitchx/objects/{}", command.object_sha256))
            .is_some());
        assert!(manifest
            .assets
            .iter()
            .any(|asset| asset.object_sha256 == mcp_object));
        assert!(server
            .object(&format!("/dav/ccswitchx/objects/{mcp_object}"))
            .is_some());
    }

    #[test]
    fn status_reports_manifest_of_uploaded_backup() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&state).unwrap();
        let status = status(&state).unwrap();
        let manifest = status.manifest.expect("远端应有 manifest");
        assert!(manifest.compatible);
        assert!(!manifest.device_name.is_empty());
        assert!(manifest.created_at > 0);
    }

    #[test]
    fn status_without_manifest_reports_no_remote_backup() {
        let server = FakeWebDav::start("me", "pw");
        // 旧版整包不再识别：只剩旧 zip 时按「云端没有备份」处理。
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"12345".to_vec());
        let state = test_state(config_for(&server), Some("pw"));
        let status = status(&state).unwrap();
        assert!(status.manifest.is_none());
        assert!(status.manifest_error.is_none());
        assert!(!status.remote.unwrap().exists);
        assert!(status.remote_error.is_none());
    }

    #[test]
    fn status_rechecks_manifest_when_cache_has_no_conclusion() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        upload_now(&source).unwrap();
        let state = test_state(config_for(&server), Some("pw"));
        status(&state).unwrap();

        // 模拟旧状态文件：只剩远端元数据，没有 manifest 成功或失败的结论。
        let mut runtime = load_runtime_status(&state.store);
        runtime.observed_manifest = None;
        runtime.observed_manifest_error = None;
        save_runtime_status(&state.store, &runtime).unwrap();
        let gets = server.request_count("GET");

        let status = status(&state).unwrap();
        assert!(server.request_count("GET") > gets, "缺结论时应重新 GET manifest");
        assert!(status.manifest.is_some());
    }

    #[test]
    fn upload_fails_when_manifest_cannot_be_written() {
        let server = FakeWebDav::start("me", "pw");
        let state = test_state_with_asset(config_for(&server), Some("pw"));
        // 第一次 PUT 是备份包，第二次才是 manifest；manifest 写不进去时整次上传算失败。
        server.set_fail_put_after(1);
        let error = upload_now(&state).unwrap_err().to_string();
        assert!(error.contains("PUT"));
        assert!(load_runtime_status(&state.store).last_error.is_some());
        assert!(server.object("/dav/ccswitchx/manifest.json").is_none());
    }

    #[test]
    fn restore_rejects_object_that_does_not_match_manifest() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();
        let manifest: CloudManifest = serde_json::from_slice(
            &server.object("/dav/ccswitchx/manifest.json").unwrap(),
        )
        .unwrap();
        let asset = manifest
            .assets
            .iter()
            .find(|asset| asset.path == "assets/mcp/pw.json")
            .expect("应索引 MCP 资产");

        // 对象被替换，但 manifest 仍描述上传时的哈希：下载校验必须拒绝。
        server.put_object(
            &format!("/dav/ccswitchx/objects/{}", asset.object_sha256),
            b"tampered".to_vec(),
        );

        let target = test_state(config_for(&server), Some("pw"));
        let error = restore_latest(&target, None).unwrap_err().to_string();
        assert!(error.contains("内容哈希不一致"), "{error}");
        assert!(!target
            .store
            .root()
            .join("agents")
            .join("claude.json")
            .exists());
    }

    #[test]
    fn restore_rejects_manifest_size_mismatch() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        // 篡改 manifest 描述的资产大小：对象本身没变，下载校验必须拒绝。
        let mut manifest: CloudManifest = serde_json::from_slice(
            &server.object("/dav/ccswitchx/manifest.json").unwrap(),
        )
        .unwrap();
        manifest
            .assets
            .iter_mut()
            .find(|asset| asset.path == "assets/mcp/pw.json")
            .expect("应索引 MCP 资产")
            .size_bytes += 1;
        server.put_object(
            "/dav/ccswitchx/manifest.json",
            serde_json::to_vec(&manifest).unwrap(),
        );

        let target = test_state(config_for(&server), Some("pw"));
        let error = restore_latest(&target, None).unwrap_err().to_string();
        assert!(error.contains("大小不一致"), "{error}");
        assert!(!target
            .store
            .root()
            .join("agents")
            .join("claude.json")
            .exists());
    }

    #[test]
    fn restore_rejects_manifest_file_count_mismatch() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let mut manifest: CloudManifest = serde_json::from_slice(
            &server.object("/dav/ccswitchx/manifest.json").unwrap(),
        )
        .unwrap();
        manifest.files += 1;
        server.put_object(
            "/dav/ccswitchx/manifest.json",
            serde_json::to_vec(&manifest).unwrap(),
        );

        let target = test_state(config_for(&server), Some("pw"));
        let error = restore_latest(&target, None).unwrap_err().to_string();
        assert!(error.contains("指纹不一致"), "{error}");
    }

    #[test]
    fn restore_reports_download_progress() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();
        let manifest: CloudManifest = serde_json::from_slice(
            &server.object("/dav/ccswitchx/manifest.json").unwrap(),
        )
        .unwrap();
        let size = manifest.total_bytes();

        let target = test_state(config_for(&server), Some("pw"));
        let seen = std::sync::Mutex::new(Vec::new());
        restore_latest(
            &target,
            Some(&|received: u64, total: u64| {
                seen.lock().unwrap().push((received, total));
            }),
        )
        .unwrap();

        let seen = seen.into_inner().unwrap();
        let last = seen.last().copied().expect("应至少上报一次进度");
        assert_eq!(last.0, last.1, "完成时已下载字节应等于待下载总字节");
        assert!(last.1 > 0 && last.1 <= size, "{last:?} vs {size}");
    }

    #[test]
    fn restore_rejects_foreign_and_newer_manifests() {
        for (manifest, expected) in [
            (
                r#"{"format":"other-app","schema":1,"appVersion":"1.0.0","deviceName":"x","createdAt":1,"files":1,"contentFingerprint":"00","archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#,
                "不是本应用写的",
            ),
            (
                r#"{"format":"ccswitchx-cloud","schema":99,"appVersion":"9.9.9","deviceName":"x","createdAt":1,"files":1,"contentFingerprint":"00","archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#,
                "重新上传",
            ),
            (
                r#"{"format":"ccswitchx-cloud","schema":1,"appVersion":"1.0.0","deviceName":"x","createdAt":1,"files":1,"contentFingerprint":"00","archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#,
                "重新上传",
            ),
        ] {
            let server = FakeWebDav::start("me", "pw");
            let source = test_state_with_asset(config_for(&server), Some("pw"));
            let snapshot = build_named_snapshot(&source, "cloud-source");
            server.put_object(
                "/dav/ccswitchx/ccswitchx-backup.zip",
                std::fs::read(snapshot).unwrap(),
            );
            server.put_object("/dav/ccswitchx/manifest.json", manifest.as_bytes().to_vec());

            let target = test_state(config_for(&server), Some("pw"));
            let error = restore_latest(&target, None).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn restore_rejects_schema_1_and_missing_manifest() {
        let schema_1 = r#"{"format":"ccswitchx-cloud","schema":1,"appVersion":"1.0.0","deviceName":"x","createdAt":1,"files":1,"contentFingerprint":"00","archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#;
        // schema 1 与没有 manifest 的旧备份都必须拒绝恢复，且不动本地真源。
        for (manifest, expected) in [(Some(schema_1), "重新上传"), (None, "云端还没有备份")] {
            let server = FakeWebDav::start("me", "pw");
            let source = test_state_with_asset(config_for(&server), Some("pw"));
            let snapshot = build_named_snapshot(&source, "cloud-source");
            server.put_object(
                "/dav/ccswitchx/ccswitchx-backup.zip",
                std::fs::read(snapshot).unwrap(),
            );
            if let Some(manifest) = manifest {
                server.put_object("/dav/ccswitchx/manifest.json", manifest.as_bytes().to_vec());
            }

            let target = test_state(config_for(&server), Some("pw"));
            let error = restore_latest(&target, None).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!target
                .store
                .asset_dir(crate::domain::AssetType::Mcp)
                .join("pw.json")
                .exists());
        }
    }

    #[test]
    fn legacy_manifests_are_rejected_as_incompatible_format() {
        // 旧 schema 不再兼容：解析阶段直接给出「重新上传」，不会进入恢复流程。
        for legacy in [LEGACY_MANIFEST, SCHEMA_2_WITHOUT_FINGERPRINT] {
            let error = parse_manifest(legacy.as_bytes()).unwrap_err().to_string();
            assert!(error.contains("旧版格式"), "{error}");
            assert!(error.contains("请从源设备重新上传"), "{error}");
        }
    }

    #[test]
    fn restore_rejects_legacy_manifest_without_content_fingerprint() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        server.put_object(
            "/dav/ccswitchx/ccswitchx-backup.zip",
            std::fs::read(snapshot).unwrap(),
        );
        server.put_object("/dav/ccswitchx/manifest.json", LEGACY_MANIFEST.as_bytes().to_vec());

        let target = test_state(config_for(&server), Some("pw"));
        target
            .store
            .write(
                crate::domain::AssetType::Mcp,
                "keep",
                br#"{"id":"keep","name":"Keep","transport":"stdio","command":"x"}"#,
            )
            .unwrap();

        let error = restore_latest(&target, None).unwrap_err().to_string();
        assert!(error.contains("请从源设备重新上传"), "{error}");
        assert!(
            !error.contains("无法解析"),
            "旧 manifest 不应因缺字段被当成解析失败：{error}"
        );
        // 拒绝恢复时不能动本地真源。
        assert!(target
            .store
            .asset_dir(crate::domain::AssetType::Mcp)
            .join("keep.json")
            .is_file());
        assert!(!target
            .store
            .asset_dir(crate::domain::AssetType::Mcp)
            .join("pw.json")
            .exists());
    }

    #[test]
    fn auto_download_records_error_for_legacy_manifest_without_fingerprint() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        server.put_object(
            "/dav/ccswitchx/ccswitchx-backup.zip",
            std::fs::read(snapshot).unwrap(),
        );
        server.put_object("/dav/ccswitchx/manifest.json", LEGACY_MANIFEST.as_bytes().to_vec());

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        let local_bytes =
            br#"{"id":"keep","name":"Keep","transport":"stdio","command":"x"}"#.to_vec();
        target
            .store
            .write(crate::domain::AssetType::Mcp, "keep", &local_bytes)
            .unwrap();

        let error = auto_download_if_needed(&target).unwrap_err().to_string();
        assert!(error.contains("请从源设备重新上传"), "{error}");
        let runtime = load_runtime_status(&target.store);
        let recorded = runtime
            .last_download_error
            .expect("旧 manifest 应记录自动下载错误");
        assert!(recorded.contains("请从源设备重新上传"), "{recorded}");
        assert!(
            runtime.synced_fingerprint.is_none(),
            "拒绝下载时不得写同步基线"
        );
        // 本地字节原样保留，云端包也不能被恢复。
        assert_eq!(
            std::fs::read(
                target
                    .store
                    .asset_dir(crate::domain::AssetType::Mcp)
                    .join("keep.json")
            )
            .unwrap(),
            local_bytes
        );
        assert!(!target
            .store
            .asset_dir(crate::domain::AssetType::Mcp)
            .join("pw.json")
            .exists());
    }

    #[test]
    fn status_surfaces_legacy_manifest_as_incompatible() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"12345".to_vec());
        server.put_object("/dav/ccswitchx/manifest.json", LEGACY_MANIFEST.as_bytes().to_vec());
        let state = test_state(config_for(&server), Some("pw"));

        let status = status(&state).unwrap();
        let error = status
            .manifest_error
            .expect("旧 manifest 应报不兼容");
        assert!(error.contains("旧版格式"), "{error}");
        assert!(error.contains("请从源设备重新上传"), "{error}");
        assert!(status.manifest.is_none());

        // 观测结果也要落盘，方便缓存面板直接提示。
        let runtime = load_runtime_status(&state.store);
        assert!(runtime
            .observed_manifest_error
            .as_deref()
            .is_some_and(|error| error.contains("请从源设备重新上传")));
    }

    #[test]
    fn auto_download_applies_when_remote_changed() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        let report = auto_download_if_needed(&target).unwrap().expect("应下载并恢复");

        assert!(target
            .store
            .root()
            .join("assets")
            .join("mcp")
            .join("pw.json")
            .is_file());
        assert!(backup::list(&target.store)
            .unwrap()
            .iter()
            .any(|snapshot| snapshot.kind == SnapshotKind::PreRestore));
        assert!(!backup::list(&target.store)
            .unwrap()
            .iter()
            .any(|snapshot| snapshot.name.starts_with("cloud_")));
        let runtime = load_runtime_status(&target.store);
        assert!(runtime.last_download_at.is_some());
        assert!(runtime.synced_sha256.is_some());
        assert_eq!(
            runtime.synced_fingerprint.as_deref(),
            Some(backup::content_fingerprint(&target.store).unwrap().as_str())
        );
        assert!(report.safety_backup.len() > 0);
    }

    #[test]
    fn auto_download_skips_when_remote_metadata_unchanged() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        auto_download_if_needed(&target).unwrap().expect("第一次应下载");

        let gets = server.request_count("GET");
        assert!(auto_download_if_needed(&target).unwrap().is_none());
        assert_eq!(
            server.request_count("GET"),
            gets,
            "元数据未变不该再读 manifest"
        );
    }

    #[test]
    fn auto_download_overwrites_local_edits_when_upload_disabled() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        target
            .store
            .write(
                crate::domain::AssetType::Mcp,
                "local-edit",
                br#"{"id":"local-edit","name":"Local","transport":"stdio","command":"x"}"#,
            )
            .unwrap();

        auto_download_if_needed(&target).unwrap().expect("纯下载机应以云端为准");

        assert!(!target
            .store
            .root()
            .join("assets")
            .join("mcp")
            .join("local-edit.json")
            .exists());
        assert!(target
            .store
            .root()
            .join("assets")
            .join("mcp")
            .join("pw.json")
            .is_file());
    }

    #[test]
    fn auto_download_skips_when_local_has_pending_upload() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let snapshot = build_named_snapshot(&source, "cloud-source");
        upload_archive(&source, &snapshot).unwrap();

        let mut settings = config_for(&server);
        settings.auto_upload = true;
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        let local_bytes =
            br#"{"id":"mine","name":"Mine","transport":"stdio","command":"x"}"#.to_vec();
        target
            .store
            .write(crate::domain::AssetType::Mcp, "mine", &local_bytes)
            .unwrap();

        assert!(auto_download_if_needed(&target).unwrap().is_none());
        assert_eq!(
            std::fs::read(
                target
                    .store
                    .root()
                    .join("assets")
                    .join("mcp")
                    .join("mine.json")
            )
            .unwrap(),
            local_bytes,
            "有未上传改动的编辑机应跳过下载，本地字节不变"
        );
        assert!(!target
            .store
            .root()
            .join("assets")
            .join("mcp")
            .join("pw.json")
            .exists());
    }

    #[test]
    fn auto_download_rejects_incompatible_manifest() {
        let schema_1 = r#"{"format":"ccswitchx-cloud","schema":1,"appVersion":"1.0.0","deviceName":"x","createdAt":1,"files":1,"contentFingerprint":"00","archive":{"name":"ccswitchx-backup.zip","sizeBytes":1,"sha256":"00"}}"#;
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/manifest.json", schema_1.as_bytes().to_vec());

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        target
            .store
            .write(
                crate::domain::AssetType::Mcp,
                "keep",
                br#"{"id":"keep","name":"Keep","transport":"stdio","command":"x"}"#,
            )
            .unwrap();

        let error = auto_download_if_needed(&target).unwrap_err().to_string();
        assert!(
            error.contains("旧版格式") || error.contains("重新上传"),
            "{error}"
        );
        assert!(target
            .store
            .root()
            .join("assets")
            .join("mcp")
            .join("keep.json")
            .exists());
        assert!(load_runtime_status(&target.store).last_download_error.is_some());
    }

    #[test]
    fn auto_download_ignores_missing_manifest() {
        let server = FakeWebDav::start("me", "pw");
        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        assert!(auto_download_if_needed(&target).unwrap().is_none());
    }

    #[test]
    fn auto_download_prunes_snapshots_to_retain_count() {
        let server = FakeWebDav::start("me", "pw");
        let source = test_state_with_asset(config_for(&server), Some("pw"));
        let first = build_named_snapshot(&source, "cloud-v1");
        upload_archive(&source, &first).unwrap();

        let mut settings = config_for(&server);
        settings.auto_download = true;
        let target = test_state(settings, Some("pw"));
        target.settings.lock().unwrap().backup.retain_count = 1;

        auto_download_if_needed(&target).unwrap().expect("第一版应下载");
        assert!(backup::list(&target.store).unwrap().len() <= 1);

        // 源改内容再上传第二版。
        source
            .store
            .write(
                crate::domain::AssetType::Mcp,
                "other",
                br#"{"id":"other","name":"Other","transport":"stdio","command":"x"}"#,
            )
            .unwrap();
        let second = build_named_snapshot(&source, "cloud-v2");
        upload_archive(&source, &second).unwrap();

        auto_download_if_needed(&target).unwrap().expect("第二版应下载");
        let snapshots = backup::list(&target.store).unwrap();
        assert!(snapshots.len() <= 1);
        assert!(snapshots
            .iter()
            .any(|snapshot| snapshot.kind == SnapshotKind::PreRestore));
    }

    #[test]
    fn active_webdav_account_drives_the_cloud_connection() {
        let server_a = FakeWebDav::start("me", "pw-a");
        let server_b = FakeWebDav::start("me", "pw-b");
        let settings = CloudBackupSettings {
            provider: CloudProvider::Webdav,
            webdav_accounts: vec![
                crate::settings::WebDavAccount {
                    id: "a".into(),
                    name: "A".into(),
                    base_url: server_a.base_url(),
                    username: "me".into(),
                    remote_dir: "ccswitchx".into(),
                },
                crate::settings::WebDavAccount {
                    id: "b".into(),
                    name: "B".into(),
                    base_url: server_b.base_url(),
                    username: "me".into(),
                    remote_dir: "ccswitchx".into(),
                },
            ],
            active_webdav: Some("b".into()),
            ..CloudBackupSettings::default()
        };
        let state = test_state(settings, None);
        {
            let mut secrets = state.secrets.lock().unwrap();
            secrets.insert(&webdav_secret_ref("a"), "pw-a");
            secrets.insert(&webdav_secret_ref("b"), "pw-b");
        }

        let connection = read_connection(&state).unwrap();
        assert_eq!(connection.cloud.base_url, server_b.base_url());
        assert_eq!(connection.webdav_password, "pw-b");
    }

    #[test]
    fn connection_test_looks_up_the_password_of_the_selected_account() {
        let server_a = FakeWebDav::start("me", "pw-a");
        let server_b = FakeWebDav::start("me", "pw-b");
        let settings = CloudBackupSettings {
            provider: CloudProvider::Webdav,
            webdav_accounts: vec![
                crate::settings::WebDavAccount {
                    id: "a".into(),
                    name: "A".into(),
                    base_url: server_a.base_url(),
                    username: "me".into(),
                    remote_dir: "ccswitchx".into(),
                },
                crate::settings::WebDavAccount {
                    id: "b".into(),
                    name: "B".into(),
                    base_url: server_b.base_url(),
                    username: "me".into(),
                    remote_dir: "ccswitchx".into(),
                },
            ],
            active_webdav: Some("a".into()),
            ..CloudBackupSettings::default()
        };
        let state = test_state(settings, None);
        {
            let mut secrets = state.secrets.lock().unwrap();
            secrets.insert(&webdav_secret_ref("a"), "pw-a");
            secrets.insert(&webdav_secret_ref("b"), "pw-b");
        }

        let mut input = webdav_test_input(&server_b.base_url(), None);
        input.webdav_account_id = Some("b".into());
        test_connection(&state, &input).unwrap();
        assert!(server_b.request_count("MKCOL") + server_b.request_count("PROPFIND") > 0);
    }
}
