//! WebDAV 地址校验与基础传输。
//!
//! 传输保持同步（`reqwest::blocking`），由调用方放进 `spawn_blocking`。
//! 密码只进 Basic Auth 头，不写进 URL；请求不跟随重定向。

use crate::error::AppError;
use crate::net::ProxyConfig;
use reqwest::blocking::{Body, Client, RequestBuilder};
use reqwest::header::{
    HeaderMap, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED, RANGE,
};
use reqwest::{Method, StatusCode, Url};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

pub const BACKUP_OBJECT: &str = "ccswitchx-backup.zip";
/// 备份包旁边的描述文件：记录上传设备、版本与包的哈希，供换机时先看不用先下载。
pub const MANIFEST_OBJECT: &str = "manifest.json";
/// 按内容寻址的资产对象统一放在这个子目录下，对象名就是内容 sha256。
pub const OBJECTS_DIR: &str = "objects";
pub const MAX_CLOUD_BYTES: u64 = 512 * 1024 * 1024;
/// manifest 只描述一个包，正常只有几百字节；上限防止被别的应用塞进大文件。
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const DEFAULT_REMOTE_DIR: &str = "ccswitchx";
/// PROPFIND 应答只用来取几个属性，正常几百字节；超长说明响应异常，截断后按解析失败处理。
const MAX_PROPINFO_BYTES: u64 = 64 * 1024;
/// 控制类请求（PROPFIND / HEAD / MKCOL / MOVE / DELETE / manifest）的上限。
/// 云备份任务是串行的，一个卡死的控制请求会把界面和自动上传一起拖住。
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// 传输类请求的保底预算：300 秒起步，再按 16 KiB/s 的保底带宽随包大小增长。
/// 固定总时长会在慢网下截断健康的整包下载（换机恢复大包时最容易撞上）。
const TRANSFER_BASE_TIMEOUT_SECS: u64 = 300;
const TRANSFER_MIN_BYTES_PER_SEC: u64 = 16 * 1024;
/// 同一次下载内允许的续传重试次数；用尽后把最后一次错误报给用户。
const MAX_DOWNLOAD_ATTEMPTS: usize = 3;
/// 进度回调的最小跨度，避免每读一小块就跨线程发一次事件。
const PROGRESS_STEP_BYTES: u64 = 256 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// 传输类请求的整体超时预算。
pub(crate) fn transfer_timeout(bytes: u64) -> Duration {
    Duration::from_secs(
        TRANSFER_BASE_TIMEOUT_SECS.saturating_add(bytes / TRANSFER_MIN_BYTES_PER_SEC),
    )
}
/// 只问 PROPFIND 要用到的属性，避免服务器回整份死属性集。
const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>"#;

#[derive(Clone)]
pub struct WebDavConfig {
    pub base_url: String,
    pub username: String,
    pub password: String,
    pub remote_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteObject {
    pub exists: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub etag: Option<String>,
}

impl RemoteObject {
    pub(crate) fn missing() -> Self {
        Self {
            exists: false,
            size_bytes: None,
            modified_at: None,
            etag: None,
        }
    }
}

/// 下载结果：远端元数据 + 与写入字节同步算出的整包 sha256。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub remote: RemoteObject,
    /// 下载内容的 sha256（小写十六进制）。
    pub sha256: String,
}

pub struct WebDavClient {
    client: Client,
    config: WebDavConfig,
    base: Url,
}

impl WebDavClient {
    pub fn new(config: WebDavConfig, proxy: Option<&ProxyConfig>) -> Result<Self, AppError> {
        let base_url = normalize_base_url(&config.base_url)?;
        if base_url.is_empty() {
            return Err(AppError::InvalidInput("WebDAV 地址不能为空".into()));
        }
        let remote_dir = validate_remote_dir(&config.remote_dir)?;
        let base = Url::parse(&base_url)
            .map_err(|error| AppError::InvalidInput(format!("WebDAV 地址无效：{error}")))?;
        let config = WebDavConfig {
            base_url,
            remote_dir,
            ..config
        };

        // 默认按控制类超时兜底；整包传输在发起处用 `transfer_timeout` 覆盖成更大的预算。
        let mut builder = Client::builder()
            .user_agent(concat!("cc-switch-x/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONTROL_TIMEOUT)
            .timeout(CONTROL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = proxy {
            builder = proxy.apply_blocking(builder)?;
        }
        let client = builder
            .build()
            .map_err(|error| AppError::Cloud(format!("创建 WebDAV 客户端失败：{error}")))?;
        Ok(Self {
            client,
            config,
            base,
        })
    }

    /// 逐级创建远端目录；405 表示目录已存在。
    pub fn ensure_dir(&self) -> Result<(), AppError> {
        self.ensure_dirs(&[])
    }

    /// 确保云备份根目录与内容对象目录都存在。WebDAV 不会为 PUT 隐式建目录，
    /// 首次上传前必须显式创建，否则 RFC 4918 服务器会回 409。
    pub fn ensure_object_dir(&self) -> Result<(), AppError> {
        self.ensure_dirs(&[OBJECTS_DIR])
    }

    /// 创建 `remote_dir` 及其后的 `extra` 子目录；任一层已存在时 405 视为成功。
    fn ensure_dirs(&self, extra: &[&str]) -> Result<(), AppError> {
        let mut segments: Vec<&str> = self.config.remote_dir.split('/').collect();
        segments.extend_from_slice(extra);
        for count in 1..=segments.len() {
            let url = self.dir_url(&segments[..count])?;
            let response = self
                .request(mkcol_method(), url)
                .send()
                .map_err(transport_error("MKCOL"))?;
            let status = response.status();
            match status.as_u16() {
                200 | 201 | 204 | 405 => {}
                409 => {
                    return Err(AppError::Cloud(
                        "WebDAV 远端目录的父目录不存在（HTTP 409）".into(),
                    ))
                }
                401 | 403 => return Err(auth_error(status)),
                _ => return Err(status_error("MKCOL", status)),
            }
        }
        Ok(())
    }

    pub fn head(&self) -> Result<RemoteObject, AppError> {
        self.head_object(BACKUP_OBJECT)
    }

    /// 读对象元数据：先 PROPFIND，服务器不支持时退回 HEAD。
    ///
    /// 坚果云对 HEAD 一律回 `Content-Length: 0`（哪怕对象有 13 MB），拿 HEAD 判大小
    /// 会把正常上传误判成失败；`getcontentlength` 才是 WebDAV 规定的元数据来源。
    fn head_object(&self, name: &str) -> Result<RemoteObject, AppError> {
        match self.propfind_object(name)? {
            Some(remote) => Ok(remote),
            None => self.head_object_via_head(name),
        }
    }

    /// PROPFIND `Depth: 0`；`Ok(None)` 表示服务器不支持或应答无法解析，调用方回退 HEAD。
    fn propfind_object(&self, name: &str) -> Result<Option<RemoteObject>, AppError> {
        let response = self
            .request(propfind_method(), self.remote_url(name)?)
            .header("Depth", "0")
            .header(CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(PROPFIND_BODY)
            .send()
            .map_err(transport_error("PROPFIND"))?;
        let status = response.status();
        match status.as_u16() {
            // 个别实现用 200 代替 207 返回单条 response，解析逻辑一致。
            200 | 207 => {}
            404 | 409 => return Ok(Some(RemoteObject::missing())),
            405 | 501 => return Ok(None),
            401 | 403 => return Err(auth_error(status)),
            _ => return Err(status_error("PROPFIND", status)),
        }
        let mut body = String::new();
        response
            .take(MAX_PROPINFO_BYTES)
            .read_to_string(&mut body)
            .map_err(|error| AppError::Cloud(format!("读取 PROPFIND 应答失败：{error}")))?;
        Ok(remote_from_propfind(&body))
    }

    fn head_object_via_head(&self, name: &str) -> Result<RemoteObject, AppError> {
        let response = self
            .request(Method::HEAD, self.remote_url(name)?)
            .send()
            .map_err(transport_error("HEAD"))?;
        let status = response.status();
        match status.as_u16() {
            200 => Ok(remote_from_headers(response.headers(), None, true)),
            404 => Ok(RemoteObject::missing()),
            401 | 403 => Err(auth_error(status)),
            _ => Err(status_error("HEAD", status)),
        }
    }

    /// 写描述文件。包先落地、manifest 最后写：远端读到 manifest 就说明它描述的包是完整的。
    pub fn put_manifest(&self, bytes: &[u8]) -> Result<RemoteObject, AppError> {
        let length = bytes.len() as u64;
        if length > MAX_MANIFEST_BYTES {
            return Err(AppError::Cloud(format!(
                "manifest 超过上限（{MAX_MANIFEST_BYTES} 字节）"
            )));
        }
        let response = self
            .request(Method::PUT, self.remote_url(MANIFEST_OBJECT)?)
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_LENGTH, length)
            .body(Body::from(bytes.to_vec()))
            .send()
            .map_err(transport_error("PUT"))?;
        let status = response.status();
        if !status.is_success() {
            if status.as_u16() == 403 {
                return Err(write_refused("PUT", status));
            }
            if status.as_u16() == 401 {
                return Err(auth_error(status));
            }
            return Err(status_error("PUT", status));
        }

        // 回读确认：manifest 是恢复端判断远端版本的唯一依据，写残缺比写失败更难排查。
        let remote = self.head_object(MANIFEST_OBJECT)?;
        if !remote.exists {
            return Err(AppError::Cloud("上传后远端 manifest 不存在".into()));
        }
        if let Some(size) = remote.size_bytes {
            if size != length {
                return Err(AppError::Cloud(format!(
                    "上传后远端 manifest 大小不一致：本地 {length} 字节，远端 {size} 字节"
                )));
            }
        }
        Ok(remote)
    }

    /// 读描述文件；远端没有（旧版上传的裸包）时返回 None。
    pub fn get_manifest(&self) -> Result<Option<Vec<u8>>, AppError> {
        let response = self
            .request(Method::GET, self.remote_url(MANIFEST_OBJECT)?)
            .send()
            .map_err(transport_error("GET"))?;
        let status = response.status();
        match status.as_u16() {
            200 => {}
            // 坚果云在父目录不存在时用 409 代替标准 404；这里只探测「有没有 manifest」，
            // 两种状态都按没有处理（真正缺包由 HEAD 备份对象判定）。
            404 | 409 => return Ok(None),
            401 | 403 => return Err(auth_error(status)),
            _ => return Err(status_error("GET", status)),
        }
        if let Some(length) = header_u64(response.headers(), CONTENT_LENGTH) {
            if length > MAX_MANIFEST_BYTES {
                return Err(AppError::Cloud(format!(
                    "远端 manifest 超过上限（{MAX_MANIFEST_BYTES} 字节）"
                )));
            }
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(AppError::Cloud(format!(
                "远端 manifest 超过上限（{MAX_MANIFEST_BYTES} 字节）"
            )));
        }
        Ok(Some(bytes))
    }

    /// 下载备份包到 `dest`（见 [`download_to_file`]）。
    pub fn get_to_file(
        &self,
        dest: &Path,
        max_bytes: u64,
        on_progress: Option<&dyn Fn(u64, u64)>,
    ) -> Result<DownloadOutcome, AppError> {
        self.get_object_to_file(BACKUP_OBJECT, dest, max_bytes, on_progress)
    }

    /// 按对象名下载（manifest / `objects/<sha>`），逻辑同备份包下载。
    pub fn get_object_to_file(
        &self,
        name: &str,
        dest: &Path,
        max_bytes: u64,
        on_progress: Option<&dyn Fn(u64, u64)>,
    ) -> Result<DownloadOutcome, AppError> {
        let url = self.remote_url(name)?;
        let username = self.config.username.clone();
        let password = self.config.password.clone();
        download_to_file(
            &self.client,
            url,
            dest,
            max_bytes,
            on_progress,
            move |request, _written| request.basic_auth(username.as_str(), Some(password.as_str())),
        )
    }

    /// 读任意对象的元数据（manifest、资产对象）。
    pub fn head_object_named(&self, name: &str) -> Result<RemoteObject, AppError> {
        self.head_object(name)
    }

    /// 直接写一个内容寻址对象。对象名由内容哈希决定，不会覆盖别的版本；
    /// 写完 HEAD 回读大小，避免把截断的对象写进 manifest。
    pub fn put_object(
        &self,
        name: &str,
        source: &Path,
        content_type: &str,
    ) -> Result<RemoteObject, AppError> {
        let metadata = fs::metadata(source)?;
        if !metadata.is_file() {
            return Err(AppError::InvalidInput("上传源不是文件".into()));
        }
        let length = metadata.len();
        if length > MAX_CLOUD_BYTES {
            return Err(AppError::Cloud(format!(
                "云端对象超过上传上限（{MAX_CLOUD_BYTES} 字节）"
            )));
        }
        let url = self.remote_url(name)?;
        self.put_file(source, length, url, content_type)?;
        let remote = self.head_object(name)?;
        if !remote.exists {
            return Err(AppError::Cloud("上传后远端对象不存在".into()));
        }
        if let Some(size) = remote.size_bytes {
            if size != length {
                return Err(AppError::Cloud(format!(
                    "上传后远端大小不一致：本地 {length} 字节，远端 {size} 字节"
                )));
            }
        }
        Ok(remote)
    }

    /// 删除一个对象；对象不存在按成功处理。
    pub fn delete_object(&self, name: &str) -> Result<(), AppError> {
        self.delete_url(self.remote_url(name)?)
    }

    /// 连接测试：目录可创建 / 已存在，对象可读，并写入一个临时小对象确认写权限。
    ///
    /// 只做 MKCOL / PROPFIND 的测试在「读正常、写被拒」时仍会通过：坚果云免费版
    /// 上传流量用尽后对所有 PUT 回 403，而列目录与下载不受影响。用户不该等到
    /// 上传整包才发现写不了。
    pub fn test(&self) -> Result<(), AppError> {
        self.ensure_dir()?;
        let _ = self.head()?;
        self.probe_write()?;
        Ok(())
    }

    /// 写两个字节再删除，验证远端确实可写；不留下探测文件。
    fn probe_write(&self) -> Result<(), AppError> {
        let name = format!(
            "write-probe-{}.txt",
            chrono::Utc::now().timestamp_millis()
        );
        let url = self.remote_url(&name)?;
        let response = self
            .request(Method::PUT, url.clone())
            .header(CONTENT_TYPE, "text/plain")
            .header(CONTENT_LENGTH, 2)
            .body(Body::from(b"ok".to_vec()))
            .send()
            .map_err(transport_error("PUT"))?;
        let status = response.status();
        if status.as_u16() == 403 {
            return Err(write_refused("PUT", status));
        }
        if !status.is_success() {
            return Err(status_error("PUT", status));
        }
        // 删除失败不判测试失败：写权限已证实，残留两个字节不值得让用户重测。
        let _ = self.delete_url(url);
        Ok(())
    }

    /// 上传到临时对象后 MOVE 覆盖最终对象；MOVE 不支持时回退直接 PUT。
    pub fn put(&self, source: &Path) -> Result<RemoteObject, AppError> {
        self.ensure_dir()?;
        let metadata = fs::metadata(source)?;
        if !metadata.is_file() {
            return Err(AppError::InvalidInput("上传源不是文件".into()));
        }
        let length = metadata.len();
        if length > MAX_CLOUD_BYTES {
            return Err(AppError::Cloud(format!(
                "备份包超过上传上限（{MAX_CLOUD_BYTES} 字节）"
            )));
        }

        let temp_name = format!(
            "{BACKUP_OBJECT}.tmp-{}",
            chrono::Utc::now().timestamp_millis()
        );
        let temp_url = self.temp_url(&temp_name)?;
        let final_url = self.object_url()?;

        if let Err(error) = self.put_file(source, length, temp_url.clone(), "application/zip") {
            let _ = self.delete_url(temp_url.clone());
            return Err(error);
        }

        let move_status = self
            .request(move_method(), temp_url.clone())
            .header("Destination", final_url.as_str())
            .header("Overwrite", "T")
            .send()
            .map_err(transport_error("MOVE"))?
            .status();
        if matches!(move_status.as_u16(), 405 | 409 | 501) {
            // 405/501：服务器不支持 MOVE；409：坚果云这类服务拒绝覆盖式 MOVE（目标已存在）。
            // 两者都退回直写最终对象；直写成功前不动临时对象，失败时它是唯一的完整副本。
            if let Err(error) = self.put_file(source, length, final_url, "application/zip") {
                return Err(AppError::Cloud(format!(
                    "WebDAV MOVE 被拒绝（HTTP {move_status}），直写最终对象也失败：{error}"
                )));
            }
            let _ = self.delete_url(temp_url);
        } else if !move_status.is_success() {
            let _ = self.delete_url(temp_url);
            if move_status.as_u16() == 403 {
                return Err(write_refused("MOVE", move_status));
            }
            return Err(status_error("MOVE", move_status));
        }

        match self.head() {
            Ok(remote) => {
                if !remote.exists {
                    return Err(AppError::Cloud("上传后远端对象不存在".into()));
                }
                if let Some(size) = remote.size_bytes {
                    if size != length {
                        return Err(AppError::Cloud(format!(
                            "上传后远端大小不一致：本地 {length} 字节，远端 {size} 字节"
                        )));
                    }
                }
                Ok(remote)
            }
            Err(error) => {
                eprintln!("上传后检查远端大小失败：{error}");
                Ok(RemoteObject {
                    exists: true,
                    size_bytes: Some(length),
                    modified_at: None,
                    etag: None,
                })
            }
        }
    }

    fn put_file(
        &self,
        source: &Path,
        length: u64,
        url: Url,
        content_type: &str,
    ) -> Result<(), AppError> {
        let file = fs::File::open(source)?;
        let response = self
            .request(Method::PUT, url)
            .timeout(transfer_timeout(length))
            .header(CONTENT_TYPE, content_type)
            .header(CONTENT_LENGTH, length)
            .body(Body::sized(file, length))
            .send()
            .map_err(transport_error("PUT"))?;
        let status = response.status();
        if !status.is_success() {
            if status.as_u16() == 403 {
                return Err(write_refused("PUT", status));
            }
            return Err(status_error("PUT", status));
        }
        Ok(())
    }

    fn delete_url(&self, url: Url) -> Result<(), AppError> {
        let response = self
            .request(Method::DELETE, url)
            .send()
            .map_err(transport_error("DELETE"))?;
        let status = response.status();
        if status.is_success() || status.as_u16() == 404 {
            Ok(())
        } else {
            Err(status_error("DELETE", status))
        }
    }

    fn temp_url(&self, name: &str) -> Result<Url, AppError> {
        self.remote_url(name)
    }

    fn request(&self, method: Method, url: Url) -> reqwest::blocking::RequestBuilder {
        self.client
            .request(method, url)
            .basic_auth(self.config.username.as_str(), Some(self.config.password.as_str()))
    }

    fn dir_url(&self, segments: &[&str]) -> Result<Url, AppError> {
        let mut url = self.base.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| AppError::InvalidInput("WebDAV 地址格式不支持追加路径".into()))?;
            path.pop_if_empty();
            for segment in segments {
                path.push(segment);
            }
            path.push("");
        }
        Ok(url)
    }

    fn object_url(&self) -> Result<Url, AppError> {
        self.remote_url(BACKUP_OBJECT)
    }

    fn remote_url(&self, name: &str) -> Result<Url, AppError> {
        let segments: Vec<&str> = self.config.remote_dir.split('/').collect();
        let dir = self.dir_url(&segments)?;
        dir.join(name)
            .map_err(|error| AppError::Cloud(format!("拼接远端对象地址失败：{error}")))
    }
}

/// 把远端对象流式下载到 `dest`：WebDAV 与 OSS 共用同一套续传、限长与哈希逻辑。
///
/// `authenticate` 负责按当前偏移构造带认证信息的 GET 请求（SigV4 每次续传都要重新签名）。
///
/// 与普通 GET 的差别：
/// - 整体超时按包大小缩放（见 [`transfer_timeout`]），慢网不会被固定预算截断；
/// - 连接中途断开时用 `Range` 续传，最多 [`MAX_DOWNLOAD_ATTEMPTS`] 次；
/// - 边写边算整包 sha256，调用方不必再读一遍文件；
/// - `on_progress(已收到字节, 总字节)`，总字节未知时传 0。
pub(crate) fn download_to_file<F>(
    client: &Client,
    url: Url,
    dest: &Path,
    max_bytes: u64,
    on_progress: Option<&dyn Fn(u64, u64)>,
    mut authenticate: F,
) -> Result<DownloadOutcome, AppError>
where
    F: FnMut(RequestBuilder, u64) -> RequestBuilder,
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut written = 0u64;
    let mut total: Option<u64> = None;
    let mut hasher = Sha256::new();
    let mut headers = HeaderMap::new();
    let mut last_error: Option<AppError> = None;
    let mut completed = false;

    for _ in 1..=MAX_DOWNLOAD_ATTEMPTS {
        let mut request = authenticate(client.get(url.clone()), written)
            .timeout(transfer_timeout(total.unwrap_or(max_bytes)));
        if written > 0 {
            request = request.header(RANGE, format!("bytes={written}-"));
        }
        let mut response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(AppError::Cloud(format!("云端 GET 请求失败：{error}")));
                continue;
            }
        };

        let status = response.status();
        match status.as_u16() {
            200 => {
                // 服务器忽略 Range 时只能从头来，已写的进度与哈希一并作废。
                if written > 0 {
                    written = 0;
                    hasher = Sha256::new();
                }
                let declared = header_u64(response.headers(), CONTENT_LENGTH);
                if declared.is_some_and(|size| size > max_bytes) {
                    return Err(oversize_error(max_bytes));
                }
                total = declared.or(total);
            }
            206 => {
                let Some((start, size)) = content_range(response.headers()) else {
                    return Err(AppError::Cloud("云端返回的分段应答无法解析".into()));
                };
                if start != written {
                    // 服务端给的起点和本地半成品对不上，丢弃重来。
                    written = 0;
                    hasher = Sha256::new();
                    total = None;
                    continue;
                }
                if size > max_bytes {
                    return Err(oversize_error(max_bytes));
                }
                total = Some(size);
            }
            404 => return Err(AppError::Cloud("云端还没有备份，请先上传".into())),
            416 => {
                // 两次尝试之间远端内容变了（偏移越界）：丢弃半成品重下。
                written = 0;
                hasher = Sha256::new();
                total = None;
                continue;
            }
            401 | 403 => {
                return Err(AppError::CloudAuth(format!(
                    "云端认证失败（HTTP {status}），请检查连接凭据"
                )))
            }
            _ => return Err(AppError::Cloud(format!("云端 GET 失败：HTTP {status}"))),
        }
        headers = response.headers().clone();

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dest)?;
        file.set_len(written)?;
        file.seek(SeekFrom::Start(written))?;
        let mut buffer = vec![0u8; READ_CHUNK_BYTES];
        let mut reported = written;
        let mut broken: Option<AppError> = None;
        {
            let mut limited = response
                .by_ref()
                .take(max_bytes.saturating_sub(written).saturating_add(1));
            loop {
                match limited.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        file.write_all(&buffer[..read])?;
                        hasher.update(&buffer[..read]);
                        written += read as u64;
                        if written > max_bytes {
                            drop(limited);
                            let _ = fs::remove_file(dest);
                            return Err(oversize_error(max_bytes));
                        }
                        if let Some(callback) = on_progress {
                            if written - reported >= PROGRESS_STEP_BYTES
                                || total.is_some_and(|size| written >= size)
                            {
                                reported = written;
                                callback(written, total.unwrap_or(0));
                            }
                        }
                    }
                    Err(error) => {
                        broken = Some(AppError::Cloud(format!(
                            "下载云端备份中断（已收到 {written} 字节）：{error}"
                        )));
                        break;
                    }
                }
            }
        }
        file.flush()?;

        if let Some(error) = broken {
            last_error = Some(error);
            continue;
        }
        // 声明的总长还没下完就读到 EOF，同样按中断处理，下一轮续传。
        if let Some(size) = total {
            if written < size {
                last_error = Some(AppError::Cloud(format!(
                    "下载云端备份中断（已收到 {written}/{size} 字节）"
                )));
                continue;
            }
        }
        completed = true;
        break;
    }

    if !completed {
        let _ = fs::remove_file(dest);
        return Err(last_error.unwrap_or_else(|| {
            AppError::Cloud("下载云端备份失败：多次尝试后仍未拿到完整内容".into())
        }));
    }
    if let Some(callback) = on_progress {
        callback(written, total.unwrap_or(0));
    }
    let mut remote = remote_from_headers(&headers, Some(written), true);
    // 206 应答的 Content-Length 只是这一段的长度；整包大小以 Content-Range 为准。
    remote.size_bytes = total.or(Some(written));
    Ok(DownloadOutcome {
        remote,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

fn mkcol_method() -> Method {
    Method::from_bytes(b"MKCOL").expect("MKCOL is a valid method")
}

fn move_method() -> Method {
    Method::from_bytes(b"MOVE").expect("MOVE is a valid method")
}

fn propfind_method() -> Method {
    Method::from_bytes(b"PROPFIND").expect("PROPFIND is a valid method")
}

fn transport_error(operation: &'static str) -> impl Fn(reqwest::Error) -> AppError {
    move |error| AppError::Cloud(format!("WebDAV {operation} 请求失败：{error}"))
}

fn status_error(operation: &str, status: StatusCode) -> AppError {
    AppError::Cloud(format!("WebDAV {operation} 失败：HTTP {status}"))
}

fn auth_error(status: StatusCode) -> AppError {
    AppError::CloudAuth(format!(
        "WebDAV 认证失败（HTTP {status}），请检查用户名和应用密码"
    ))
}

/// 写请求的 403：凭据已通过，但服务端拒绝写入。坚果云免费版上传流量用尽时
/// 对 PUT 一律回 403（读操作不受影响）；限流或目录只读也会落到同一状态码。
fn write_refused(operation: &'static str, status: StatusCode) -> AppError {
    AppError::CloudWrite(format!(
        "WebDAV {operation} 被远端拒绝写入（HTTP {status}）：可能是上传流量或存储空间已用尽、目录不可写，或请求被临时限流；请先在服务商处检查配额，确认后重试"
    ))
}

pub(crate) fn oversize_error(max_bytes: u64) -> AppError {
    AppError::Cloud(format!("云端备份超过下载上限（{max_bytes} 字节）"))
}

/// 解析 `Content-Range: bytes <start>-<end>/<total>`，返回（起点，整包大小）。
fn content_range(headers: &HeaderMap) -> Option<(u64, u64)> {
    let value = headers.get(CONTENT_RANGE)?.to_str().ok()?;
    let rest = value.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let start = range.split('-').next()?.trim().parse().ok()?;
    let total = total.trim().parse().ok()?;
    Some((start, total))
}

fn header_u64(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<u64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
}

pub(crate) fn remote_from_headers(
    headers: &HeaderMap,
    size_fallback: Option<u64>,
    exists: bool,
) -> RemoteObject {
    let size_bytes = header_u64(headers, CONTENT_LENGTH).or(size_fallback);
    let modified_at = headers
        .get(LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| chrono::DateTime::parse_from_rfc2822(value).ok())
        .map(|time| time.timestamp_millis());
    let etag = headers
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    RemoteObject {
        exists,
        size_bytes,
        modified_at,
        etag,
    }
}

/// 从 PROPFIND 的 multistatus 应答里取对象元数据；一个字段都取不到时返回 None，
/// 由调用方回退 HEAD（宁可少一次校验，也不能因为解析失败挡住上传）。
fn remote_from_propfind(xml: &str) -> Option<RemoteObject> {
    let size_bytes = element_text(xml, "getcontentlength").and_then(|text| text.parse().ok());
    let modified_at = element_text(xml, "getlastmodified")
        .and_then(|text| chrono::DateTime::parse_from_rfc2822(&text).ok())
        .map(|time| time.timestamp_millis());
    let etag = element_text(xml, "getetag").filter(|text| !text.is_empty());
    if size_bytes.is_none() && modified_at.is_none() && etag.is_none() {
        return None;
    }
    Some(RemoteObject {
        exists: true,
        size_bytes,
        modified_at,
        etag,
    })
}

/// 取元素内部文本（trim 后）。只服务 `Depth: 0` 的扁平属性，不做通用 XML 解析；
/// 命名空间前缀按 `:` 之后的部分比较，兼容 `d:` / `D:` / `lp1:` 等写法。
fn element_text(xml: &str, local: &str) -> Option<String> {
    let (inner, _) = find_element(xml, local)?;
    Some(inner.trim().to_string())
}

/// 找到第一个本地名匹配的元素，返回其内部文本与是否自闭合。
fn find_element<'a>(xml: &'a str, local: &str) -> Option<(&'a str, bool)> {
    let mut search_from = 0;
    while let Some(relative) = xml[search_from..].find('<') {
        let start = search_from + relative;
        let body_start = start + 1;
        let rest = &xml[body_start..];
        // 注释、处理指令与闭合标签都不是起始元素。
        if rest.starts_with('?') || rest.starts_with('!') || rest.starts_with('/') {
            search_from = body_start;
            continue;
        }
        let end = body_start + rest.find('>')?;
        let tag = &xml[body_start..end];
        let after = end + 1;
        let name = tag.split_whitespace().next().unwrap_or_default();
        if name.rsplit(':').next() != Some(local) {
            search_from = after;
            continue;
        }
        if tag.ends_with('/') {
            return Some(("", true));
        }
        let close = find_closing_tag(xml, after, local)?;
        return Some((&xml[after..close], false));
    }
    None
}

fn find_closing_tag(xml: &str, from: usize, local: &str) -> Option<usize> {
    let mut search_from = from;
    while let Some(relative) = xml[search_from..].find("</") {
        let start = search_from + relative;
        let name_start = start + 2;
        let end = name_start + xml[name_start..].find('>')?;
        if xml[name_start..end].trim().rsplit(':').next() == Some(local) {
            return Some(start);
        }
        search_from = end + 1;
    }
    None
}

pub fn normalize_base_url(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let url = Url::parse(raw)
        .map_err(|error| AppError::InvalidInput(format!("WebDAV 地址无效：{error}")))?;
    match url.scheme() {
        "http" | "https" => {}
        _ => {
            return Err(AppError::InvalidInput(
                "WebDAV 地址只支持 http:// 或 https://".into(),
            ))
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::InvalidInput(
            "不要把用户名或密码写进 WebDAV 地址".into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(AppError::InvalidInput(
            "WebDAV 地址不能包含查询串或 fragment".into(),
        ));
    }
    if url.host_str().is_none() {
        return Err(AppError::InvalidInput("WebDAV 地址缺少主机名".into()));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub fn validate_remote_dir(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(DEFAULT_REMOTE_DIR.to_string());
    }
    if raw.len() > 128 {
        return Err(AppError::InvalidInput("远端目录不能超过 128 个字符".into()));
    }
    if raw.starts_with('/') || raw.ends_with('/') || raw.contains('\\') {
        return Err(AppError::InvalidInput(
            "远端目录必须是相对路径，且不能包含反斜杠".into(),
        ));
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(AppError::InvalidInput(
                "远端目录不能包含空段、`.` 或 `..`".into(),
            ));
        }
        if !segment
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            return Err(AppError::InvalidInput(format!(
                "远端目录只能包含字母、数字、`.`、`_`、`-`：{segment}"
            )));
        }
    }
    Ok(raw.to_string())
}

pub fn remote_url(base_url: &str, remote_dir: &str, object: &str) -> Result<Url, AppError> {
    let base_url = normalize_base_url(base_url)?;
    if base_url.is_empty() {
        return Err(AppError::InvalidInput("WebDAV 地址不能为空".into()));
    }
    let remote_dir = validate_remote_dir(remote_dir)?;
    let object = object.trim();
    if object.is_empty() || object.contains('/') || object.contains('\\') || object.contains("..")
    {
        return Err(AppError::InvalidInput("远端对象名非法".into()));
    }

    let mut url = Url::parse(&base_url)
        .map_err(|error| AppError::InvalidInput(format!("WebDAV 地址无效：{error}")))?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| AppError::InvalidInput("WebDAV 地址格式不支持追加路径".into()))?;
        segments.pop_if_empty();
        for segment in remote_dir.split('/') {
            segments.push(segment);
        }
        segments.push(object);
    }
    Ok(url)
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_support {
    use std::collections::{HashMap, HashSet};
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    struct FakeState {
        username: String,
        password: String,
        objects: HashMap<String, Vec<u8>>,
        collections: HashSet<String>,
        methods: HashMap<String, usize>,
        reject_move: bool,
        fail_move: bool,
        conflict_move: bool,
        redirect: bool,
        fail_put: bool,
        fail_put_after: Option<usize>,
        /// 模拟配额用尽的坚果云：所有 PUT 返回 403，读操作不受影响。
        deny_put: bool,
        /// 模拟目标不允许改名/覆盖：MOVE 返回 403。
        deny_move: bool,
        /// 模拟 RFC 4918 服务器：PUT 的父集合不存在时回 409。
        require_parent_collections: bool,
        put_attempts: usize,
        truncate_after_put: bool,
        head_size_override: Option<u64>,
        /// 模拟坚果云：HEAD 一律回 `Content-Length: 0`，真实大小只能靠 PROPFIND。
        head_zero_length: bool,
        /// 模拟不支持 PROPFIND 的服务器：应答 405，客户端应回退 HEAD。
        unsupported_propfind: bool,
        /// 模拟坚果云：GET 不存在的对象时返回 409 而不是 404。
        missing_get_conflict: bool,
        /// 模拟传输中断：第一次 GET 只发这么多字节就断开，客户端应带 Range 续传。
        drop_get_after: Option<usize>,
        drop_get_consumed: bool,
        /// 每次 GET 都只发这么多字节就断开，用于验证重试用尽后的清理。
        drop_get_always: Option<usize>,
    }

    pub(crate) struct FakeWebDav {
        addr: SocketAddr,
        state: Arc<Mutex<FakeState>>,
    }

    impl FakeWebDav {
        pub(crate) fn start(username: &str, password: &str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake webdav");
            let addr = listener.local_addr().expect("fake webdav addr");
            let state = Arc::new(Mutex::new(FakeState {
                username: username.to_string(),
                password: password.to_string(),
                objects: HashMap::new(),
                collections: HashSet::new(),
                methods: HashMap::new(),
                reject_move: false,
                fail_move: false,
                conflict_move: false,
                redirect: false,
                fail_put: false,
                fail_put_after: None,
                deny_put: false,
                deny_move: false,
                require_parent_collections: false,
                put_attempts: 0,
                truncate_after_put: false,
                head_size_override: None,
                head_zero_length: false,
                unsupported_propfind: false,
                missing_get_conflict: false,
                drop_get_after: None,
                drop_get_consumed: false,
                drop_get_always: None,
            }));
            let thread_state = state.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if let Ok(stream) = stream {
                        handle_connection(stream, &thread_state);
                    }
                }
            });
            Self { addr, state }
        }

        pub(crate) fn base_url(&self) -> String {
            format!("http://{}/dav", self.addr)
        }

        pub(crate) fn put_object(&self, path: &str, bytes: Vec<u8>) {
            self.state
                .lock()
                .unwrap()
                .objects
                .insert(normalize_path(path), bytes);
        }

        pub(crate) fn object(&self, path: &str) -> Option<Vec<u8>> {
            self.state
                .lock()
                .unwrap()
                .objects
                .get(&normalize_path(path))
                .cloned()
        }

        pub(crate) fn paths(&self) -> Vec<String> {
            let mut paths = self
                .state
                .lock()
                .unwrap()
                .objects
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            paths.sort();
            paths
        }

        pub(crate) fn request_count(&self, method: &str) -> usize {
            self.state
                .lock()
                .unwrap()
                .methods
                .get(method)
                .copied()
                .unwrap_or(0)
        }

        pub(crate) fn set_reject_move(&self, reject: bool) {
            self.state.lock().unwrap().reject_move = reject;
        }

        pub(crate) fn set_fail_move(&self, fail: bool) {
            self.state.lock().unwrap().fail_move = fail;
        }

        /// 目标已存在时 MOVE 返回 409 —— 坚果云等服务的实际行为。
        pub(crate) fn set_move_conflict(&self, conflict: bool) {
            self.state.lock().unwrap().conflict_move = conflict;
        }

        pub(crate) fn set_redirect(&self, redirect: bool) {
            self.state.lock().unwrap().redirect = redirect;
        }

        pub(crate) fn set_fail_put(&self, fail: bool) {
            self.state.lock().unwrap().fail_put = fail;
        }

        /// 所有 PUT 回 403：模拟上传流量用尽。
        pub(crate) fn set_deny_put(&self, deny: bool) {
            self.state.lock().unwrap().deny_put = deny;
        }

        /// MOVE 回 403：模拟远端拒绝改名/覆盖。
        pub(crate) fn set_deny_move(&self, deny: bool) {
            self.state.lock().unwrap().deny_move = deny;
        }

        /// 要求 PUT 的父集合已存在：模拟 RFC 4918 服务器。
        pub(crate) fn set_require_parent_collections(&self, require: bool) {
            self.state
                .lock()
                .unwrap()
                .require_parent_collections = require;
        }

        /// 前 `n` 次 PUT 成功，之后失败；用于覆盖「临时对象已传、直写最终对象失败」。
        pub(crate) fn set_fail_put_after(&self, attempts: usize) {
            self.state.lock().unwrap().fail_put_after = Some(attempts);
        }

        pub(crate) fn set_truncate_after_put(&self, truncate: bool) {
            self.state.lock().unwrap().truncate_after_put = truncate;
        }

        pub(crate) fn set_head_size_override(&self, size: Option<u64>) {
            self.state.lock().unwrap().head_size_override = size;
        }

        pub(crate) fn set_head_zero_length(&self, zero: bool) {
            self.state.lock().unwrap().head_zero_length = zero;
        }

        pub(crate) fn set_unsupported_propfind(&self, unsupported: bool) {
            self.state.lock().unwrap().unsupported_propfind = unsupported;
        }

        pub(crate) fn set_missing_get_conflict(&self, conflict: bool) {
            self.state.lock().unwrap().missing_get_conflict = conflict;
        }

        /// 第一次 GET 只发 `bytes` 个字节后断开，用于验证 Range 续传。
        pub(crate) fn set_drop_get_after(&self, bytes: Option<usize>) {
            let mut state = self.state.lock().unwrap();
            state.drop_get_after = bytes;
            state.drop_get_consumed = false;
        }

        /// 每次 GET 都只发 `bytes` 个字节后断开，用于验证重试用尽后的清理。
        pub(crate) fn set_drop_get_always(&self, bytes: Option<usize>) {
            self.state.lock().unwrap().drop_get_always = bytes;
        }
    }

    fn normalize_path(path: &str) -> String {
        if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        }
    }

    fn handle_connection(mut stream: TcpStream, state: &Arc<Mutex<FakeState>>) {
        let Some((method, target, headers, body)) = read_request(&mut stream) else {
            return;
        };
        let path = normalize_path(target.split('?').next().unwrap_or("/"));
        let mut state = state.lock().unwrap();
        *state.methods.entry(method.clone()).or_insert(0) += 1;

        let expected = format!(
            "Basic {}",
            base64_encode(format!("{}:{}", state.username, state.password).as_bytes())
        );
        if headers.get("authorization") != Some(&expected) {
            respond(&mut stream, "401 Unauthorized", &[], b"");
            return;
        }
        if state.redirect {
            respond(
                &mut stream,
                "302 Found",
                &[("Location", "/dav/ccswitchx/".to_string())],
                b"",
            );
            return;
        }

        match method.as_str() {
            "MKCOL" => {
                if state.collections.contains(&path) {
                    respond(&mut stream, "405 Method Not Allowed", &[], b"");
                } else {
                    state.collections.insert(path);
                    respond(&mut stream, "201 Created", &[], b"");
                }
            }
            "PUT" => {
                if state.deny_put {
                    respond(&mut stream, "403 Forbidden", &[], b"");
                    return;
                }
                if state.require_parent_collections {
                    let parent = path.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
                    let parent_exists = state
                        .collections
                        .iter()
                        .any(|collection| collection.trim_end_matches('/') == parent);
                    if !parent_exists {
                        respond(&mut stream, "409 Conflict", &[], b"");
                        return;
                    }
                }
                state.put_attempts += 1;
                let should_fail = state.fail_put
                    || state
                        .fail_put_after
                        .is_some_and(|limit| state.put_attempts > limit);
                if should_fail {
                    respond(&mut stream, "500 Internal Server Error", &[], b"");
                } else {
                    let mut body = body;
                    if state.truncate_after_put {
                        body.truncate(3);
                    }
                    state.objects.insert(path, body);
                    respond(&mut stream, "201 Created", &[], b"");
                }
            }
            "MOVE" => {
                if state.deny_move {
                    respond(&mut stream, "403 Forbidden", &[], b"");
                } else if state.reject_move {
                    respond(&mut stream, "405 Method Not Allowed", &[], b"");
                } else if state.fail_move {
                    respond(&mut stream, "500 Internal Server Error", &[], b"");
                } else if state.conflict_move {
                    respond(&mut stream, "409 Conflict", &[], b"");
                } else {
                    let destination = headers
                        .get("destination")
                        .map(|value| destination_path(value))
                        .unwrap_or_else(|| path.clone());
                    match state.objects.remove(&path) {
                        Some(bytes) => {
                            state.objects.insert(destination, bytes);
                            respond(&mut stream, "201 Created", &[], b"");
                        }
                        None => respond(&mut stream, "404 Not Found", &[], b""),
                    }
                }
            }
            "DELETE" => {
                state.objects.remove(&path);
                respond(&mut stream, "204 No Content", &[], b"");
            }
            "GET" => match state.objects.get(&path).cloned() {
                Some(bytes) => {
                    let range_start = headers
                        .get("range")
                        .and_then(|value| value.strip_prefix("bytes="))
                        .and_then(|value| value.split('-').next())
                        .and_then(|value| value.parse::<usize>().ok());
                    let start = range_start.unwrap_or(0);
                    if start > bytes.len() {
                        respond(&mut stream, "416 Range Not Satisfiable", &[], b"");
                        return;
                    }
                    let etag = crate::index::sha256_hex(&bytes);
                    let mut response_headers = object_headers(&etag);
                    let status = if range_start.is_some() {
                        response_headers.push((
                            "Content-Range",
                            format!(
                                "bytes {}-{}/{}",
                                start,
                                bytes.len().saturating_sub(1),
                                bytes.len()
                            ),
                        ));
                        "206 Partial Content"
                    } else {
                        "200 OK"
                    };
                    let body = &bytes[start..];

                    let dropping = state.drop_get_always.is_some()
                        || (state.drop_get_after.is_some() && !state.drop_get_consumed);
                    if dropping {
                        if state.drop_get_always.is_none() {
                            state.drop_get_consumed = true;
                        }
                        let limit = state
                            .drop_get_always
                            .or(state.drop_get_after)
                            .unwrap_or(0);
                        let send = limit.min(body.len());
                        respond_truncated(
                            &mut stream,
                            status,
                            body.len() as u64,
                            &response_headers,
                            &body[..send],
                        );
                        return;
                    }
                    respond(&mut stream, status, &response_headers, body);
                }
                None if state.missing_get_conflict => {
                    respond(&mut stream, "409 Conflict", &[], b"")
                }
                None => respond(&mut stream, "404 Not Found", &[], b""),
            },
            "HEAD" => match state.objects.get(&path) {
                Some(bytes) => {
                    let length = if state.head_zero_length {
                        0
                    } else {
                        state.head_size_override.unwrap_or(bytes.len() as u64)
                    };
                    let etag = crate::index::sha256_hex(bytes);
                    respond_head(&mut stream, "200 OK", length, &object_headers(&etag));
                }
                None => respond_head(&mut stream, "404 Not Found", 0, &[]),
            },
            "PROPFIND" => {
                if state.unsupported_propfind {
                    respond(&mut stream, "405 Method Not Allowed", &[], b"");
                } else {
                    match state.objects.get(&path) {
                        Some(bytes) => {
                            let length = state.head_size_override.unwrap_or(bytes.len() as u64);
                            let etag = crate::index::sha256_hex(bytes);
                            let xml = propfind_document(&path, length, &etag);
                            respond(
                                &mut stream,
                                "207 Multi-Status",
                                &[("Content-Type", "application/xml; charset=utf-8".to_string())],
                                xml.as_bytes(),
                            );
                        }
                        None => respond(&mut stream, "404 Not Found", &[], b""),
                    }
                }
            }
            _ => respond(&mut stream, "405 Method Not Allowed", &[], b""),
        }
    }

    /// 形如真实服务器的单条 multistatus 应答，属性顺序故意与坚果云保持一致。
    /// ETag 由内容哈希派生：真实 WebDAV 服务器（如坚果云）的 ETag 会随内容变化，
    /// 自动下载靠它判断「云端变了」；固定值会让同一台假服务器的两次上传判不出差异。
    fn propfind_document(path: &str, content_length: u64, etag: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{path}</d:href><d:propstat><d:prop><d:getetag>{etag}</d:getetag><d:getcontentlength>{content_length}</d:getcontentlength><d:getlastmodified>Wed, 21 Oct 2015 07:28:00 GMT</d:getlastmodified><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
        )
    }

    fn object_headers(etag: &str) -> Vec<(&'static str, String)> {
        vec![
            ("Last-Modified", "Wed, 21 Oct 2015 07:28:00 GMT".to_string()),
            ("ETag", format!("\"{etag}\"")),
        ]
    }

    fn destination_path(value: &str) -> String {
        reqwest::Url::parse(value)
            .map(|url| url.path().to_string())
            .unwrap_or_else(|_| value.to_string())
    }

    fn read_request(
        stream: &mut TcpStream,
    ) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            if buffer.len() > 128 * 1024 {
                return None;
            }
        };

        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let request_line = lines.next()?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        let length = headers
            .get("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let mut body = buffer[header_end..].to_vec();
        while body.len() < length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(length);
        Some((method, target, headers, body))
    }

    fn respond(
        stream: &mut TcpStream,
        status: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (key, value) in headers {
            response.push_str(&format!("{key}: {value}\r\n"));
        }
        response.push_str("\r\n");
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    /// 按声明的完整长度发头和状态行，只写前一段正文就关连接——模拟传输中途断开。
    fn respond_truncated(
        stream: &mut TcpStream,
        status: &str,
        content_length: u64,
        headers: &[(&str, String)],
        body: &[u8],
    ) {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {content_length}\r\nConnection: close\r\n"
        );
        for (key, value) in headers {
            response.push_str(&format!("{key}: {value}\r\n"));
        }
        response.push_str("\r\n");
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    fn respond_head(
        stream: &mut TcpStream,
        status: &str,
        content_length: u64,
        headers: &[(&str, String)],
    ) {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {content_length}\r\nConnection: close\r\n"
        );
        for (key, value) in headers {
            response.push_str(&format!("{key}: {value}\r\n"));
        }
        response.push_str("\r\n");
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }

    fn base64_encode(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in input.chunks(3) {
            let first = chunk[0] as u32;
            let second = *chunk.get(1).unwrap_or(&0) as u32;
            let third = *chunk.get(2).unwrap_or(&0) as u32;
            let combined = (first << 16) | (second << 8) | third;
            out.push(TABLE[((combined >> 18) & 63) as usize] as char);
            out.push(TABLE[((combined >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((combined >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(combined & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::FakeWebDav;
    use super::*;
    use tempfile::tempdir;

    fn config_for(server: &FakeWebDav) -> WebDavConfig {
        WebDavConfig {
            base_url: server.base_url(),
            username: "me".into(),
            password: "pw".into(),
            remote_dir: "ccswitchx".into(),
        }
    }

    fn client_for(server: &FakeWebDav) -> WebDavClient {
        WebDavClient::new(config_for(server), None).unwrap()
    }

    fn temp_file(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
        file
    }

    #[test]
    fn mkcol_is_ok_when_directory_exists() {
        let server = FakeWebDav::start("me", "pw");
        let client = client_for(&server);
        client.ensure_dir().unwrap();
        client.ensure_dir().unwrap();
        assert!(server.request_count("MKCOL") >= 2);
    }

    #[test]
    fn head_missing_returns_exists_false() {
        let server = FakeWebDav::start("me", "pw");
        let client = client_for(&server);
        let remote = client.head().unwrap();
        assert!(!remote.exists);
    }

    #[test]
    fn get_downloads_object() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object(
            "/dav/ccswitchx/ccswitchx-backup.zip",
            b"zip-bytes".to_vec(),
        );
        let client = client_for(&server);
        let dir = tempdir().unwrap();
        let dest = dir.path().join("download.zip");
        let downloaded = client.get_to_file(&dest, MAX_CLOUD_BYTES, None).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"zip-bytes");
        assert_eq!(downloaded.remote.size_bytes, Some(9));
        assert_eq!(downloaded.sha256, crate::index::sha256_hex(b"zip-bytes"));
    }

    #[test]
    fn get_rejects_oversize_before_writing() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", vec![0; 32]);
        let client = client_for(&server);
        let dir = tempdir().unwrap();
        let dest = dir.path().join("download.zip");
        assert!(client.get_to_file(&dest, 8, None).is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn get_reports_progress_until_complete() {
        let server = FakeWebDav::start("me", "pw");
        let body = vec![7u8; PROGRESS_STEP_BYTES as usize * 2 + 10];
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", body.clone());
        let client = client_for(&server);
        let dir = tempdir().unwrap();
        let dest = dir.path().join("download.zip");
        let seen = std::sync::Mutex::new(Vec::new());
        let callback = |received: u64, total: u64| {
            seen.lock().unwrap().push((received, total));
        };
        let downloaded = client
            .get_to_file(&dest, MAX_CLOUD_BYTES, Some(&callback))
            .unwrap();

        let seen = seen.into_inner().unwrap();
        assert!(seen.len() >= 2, "至少应有中途一次与完成时一次进度");
        assert_eq!(seen.last().copied(), Some((body.len() as u64, body.len() as u64)));
        assert_eq!(downloaded.remote.size_bytes, Some(body.len() as u64));
    }

    #[test]
    fn get_resumes_after_dropped_connection() {
        let server = FakeWebDav::start("me", "pw");
        let body: Vec<u8> = (0..4096u32).map(|value| (value % 251) as u8).collect();
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", body.clone());
        server.set_drop_get_after(Some(1000));
        let client = client_for(&server);
        let dir = tempdir().unwrap();
        let dest = dir.path().join("download.zip");

        let downloaded = client.get_to_file(&dest, MAX_CLOUD_BYTES, None).unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), body, "续传后内容应与远端一致");
        assert_eq!(downloaded.remote.size_bytes, Some(body.len() as u64));
        assert_eq!(downloaded.sha256, crate::index::sha256_hex(&body));
        assert_eq!(server.request_count("GET"), 2, "中断后应带 Range 再请求一次");
    }

    #[test]
    fn get_discards_partial_file_when_every_attempt_breaks() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", vec![3u8; 4096]);
        server.set_drop_get_always(Some(1000));
        let client = client_for(&server);
        let dir = tempdir().unwrap();
        let dest = dir.path().join("download.zip");

        let error = client
            .get_to_file(&dest, MAX_CLOUD_BYTES, None)
            .unwrap_err()
            .to_string();

        assert!(error.contains("中断"), "{error}");
        assert!(!dest.exists(), "重试用尽后不能留下半成品");
        assert_eq!(server.request_count("GET"), MAX_DOWNLOAD_ATTEMPTS);
    }

    #[test]
    fn transfer_timeout_grows_with_payload_size() {
        assert_eq!(transfer_timeout(0), Duration::from_secs(300));
        let large = MAX_CLOUD_BYTES;
        assert!(transfer_timeout(large) > transfer_timeout(0));
        assert!(transfer_timeout(large) > Duration::from_secs(3600));
    }

    #[test]
    fn wrong_password_returns_auth_error() {
        let server = FakeWebDav::start("me", "pw");
        let mut config = config_for(&server);
        config.password = "wrong".into();
        let client = WebDavClient::new(config, None).unwrap();
        let error = client.test().unwrap_err().to_string();
        assert!(error.contains("认证失败"));
        assert!(!error.contains("wrong"));
    }

    #[test]
    fn redirect_not_followed() {
        let server = FakeWebDav::start("me", "pw");
        server.set_redirect(true);
        let client = client_for(&server);
        assert!(client.test().is_err());
    }

    #[test]
    fn test_connection_writes_and_removes_probe_object() {
        let server = FakeWebDav::start("me", "pw");
        let client = client_for(&server);
        client.test().unwrap();
        assert_eq!(server.request_count("PUT"), 1);
        assert_eq!(server.request_count("DELETE"), 1);
        assert!(server.paths().is_empty(), "写入探测不应在远端留下文件");
    }

    #[test]
    fn put_object_creates_missing_object_collection() {
        // RFC 4918 服务器在父集合不存在时对 PUT 回 409：上传前必须先建 objects/。
        let server = FakeWebDav::start("me", "pw");
        server.set_require_parent_collections(true);
        let client = client_for(&server);
        let file = temp_file(b"data");

        client.ensure_object_dir().unwrap();
        client
            .put_object("objects/abc", file.path(), "application/octet-stream")
            .unwrap();

        assert!(server.object("/dav/ccswitchx/objects/abc").is_some());
    }

    #[test]
    fn test_connection_reports_write_refused_without_uploading_archive() {
        let server = FakeWebDav::start("me", "pw");
        server.set_deny_put(true);
        let client = client_for(&server);
        let error = client.test().unwrap_err();
        assert!(matches!(error, AppError::CloudWrite(_)), "{error}");
        assert!(error.to_string().contains("拒绝写入"), "{error}");
    }

    #[test]
    fn put_refused_reports_write_refused_and_cleans_temp() {
        let server = FakeWebDav::start("me", "pw");
        server.set_deny_put(true);
        let client = client_for(&server);
        let file = temp_file(b"data");
        let error = client.put(file.path()).unwrap_err();
        assert!(matches!(error, AppError::CloudWrite(_)), "{error}");
        assert!(error.to_string().contains("拒绝写入"), "{error}");
        assert!(server.paths().iter().all(|path| !path.contains(".tmp-")));
    }

    #[test]
    fn move_refused_reports_write_refused() {
        let server = FakeWebDav::start("me", "pw");
        server.set_deny_move(true);
        let client = client_for(&server);
        let file = temp_file(b"data");
        let error = client.put(file.path()).unwrap_err();
        assert!(matches!(error, AppError::CloudWrite(_)), "{error}");
        assert!(error.to_string().contains("MOVE"), "{error}");
    }

    #[test]
    fn put_replaces_object_via_move() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"old".to_vec());
        let client = client_for(&server);
        let file = temp_file(b"new-zip");
        let remote = client.put(file.path()).unwrap();
        assert_eq!(
            server.object("/dav/ccswitchx/ccswitchx-backup.zip").unwrap(),
            b"new-zip"
        );
        assert_eq!(remote.size_bytes, Some(7));
        assert!(server.paths().iter().all(|path| !path.contains(".tmp-")));
    }

    #[test]
    fn move_unsupported_falls_back_to_put() {
        let server = FakeWebDav::start("me", "pw");
        server.set_reject_move(true);
        let client = client_for(&server);
        let file = temp_file(b"fallback");
        client.put(file.path()).unwrap();
        assert_eq!(
            server.object("/dav/ccswitchx/ccswitchx-backup.zip").unwrap(),
            b"fallback"
        );
        assert!(server.paths().iter().all(|path| !path.contains(".tmp-")));
    }

    #[test]
    fn move_conflict_falls_back_to_put() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"old".to_vec());
        server.set_move_conflict(true);
        let client = client_for(&server);
        let file = temp_file(b"new-zip");
        let remote = client.put(file.path()).unwrap();
        assert_eq!(
            server.object("/dav/ccswitchx/ccswitchx-backup.zip").unwrap(),
            b"new-zip"
        );
        assert_eq!(remote.size_bytes, Some(7));
        assert!(server.paths().iter().all(|path| !path.contains(".tmp-")));
    }

    #[test]
    fn put_and_get_manifest_roundtrip() {
        let server = FakeWebDav::start("me", "pw");
        let client = client_for(&server);
        client.put_manifest(br#"{"format":"ccswitchx-cloud"}"#).unwrap();
        assert_eq!(
            client.get_manifest().unwrap().unwrap(),
            br#"{"format":"ccswitchx-cloud"}"#
        );
    }

    #[test]
    fn missing_manifest_conflict_reads_as_absent() {
        let server = FakeWebDav::start("me", "pw");
        server.set_missing_get_conflict(true);
        let client = client_for(&server);
        assert!(client.get_manifest().unwrap().is_none());
    }

    #[test]
    fn failed_move_cleans_temp_object() {
        let server = FakeWebDav::start("me", "pw");
        server.set_fail_move(true);
        let client = client_for(&server);
        let file = temp_file(b"data");
        assert!(client.put(file.path()).is_err());
        assert!(server.paths().iter().all(|path| !path.contains(".tmp-")));
    }

    #[test]
    fn failed_direct_put_keeps_complete_temp_object() {
        let server = FakeWebDav::start("me", "pw");
        server.put_object("/dav/ccswitchx/ccswitchx-backup.zip", b"old".to_vec());
        server.set_reject_move(true);
        server.set_fail_put_after(1);
        let client = client_for(&server);
        let file = temp_file(b"new-zip");
        assert!(client.put(file.path()).is_err());
        assert_eq!(
            server.object("/dav/ccswitchx/ccswitchx-backup.zip").unwrap(),
            b"old",
            "直写失败不应改动旧副本"
        );
        assert!(
            server.paths().iter().any(|path| path.contains(".tmp-")),
            "回退直写失败时应保留完整临时对象供重试"
        );
    }

    #[test]
    fn put_verifies_remote_size() {
        let server = FakeWebDav::start("me", "pw");
        server.set_truncate_after_put(true);
        let client = client_for(&server);
        let file = temp_file(b"0123456789");
        let error = client.put(file.path()).unwrap_err().to_string();
        assert!(error.contains("大小不一致"));
    }

    #[test]
    fn put_succeeds_when_head_reports_zero_like_jianguoyun() {
        // 坚果云对 HEAD 一律回 Content-Length: 0；真实大小只能从 PROPFIND 拿到。
        let server = FakeWebDav::start("me", "pw");
        server.set_head_zero_length(true);
        let client = client_for(&server);
        let file = temp_file(b"0123456789");
        let remote = client.put(file.path()).unwrap();
        assert_eq!(remote.size_bytes, Some(10));
        assert_eq!(client.head().unwrap().size_bytes, Some(10));
    }

    #[test]
    fn put_still_verifies_size_when_propfind_unsupported() {
        let server = FakeWebDav::start("me", "pw");
        server.set_unsupported_propfind(true);
        server.set_truncate_after_put(true);
        let client = client_for(&server);
        let file = temp_file(b"0123456789");
        let error = client.put(file.path()).unwrap_err().to_string();
        assert!(error.contains("大小不一致"));
    }

    #[test]
    fn propfind_document_from_real_server_is_parsed() {
        // 坚果云 dav.jianguoyun.com 的 Depth: 0 原样应答。
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?><d:multistatus xmlns:d="DAV:" xmlns:s="http://ns.jianguoyun.com"><d:response><d:href>/dav/ccswitchx/ccswitchx-backup.zip</d:href><d:propstat><d:prop><d:getetag>7vnBCItOLq839ZdlmYBpLQ</d:getetag><d:getcontenttype>application/zip</d:getcontenttype><d:displayname>ccswitchx-backup.zip</d:displayname><d:getcontentlength>13676741</d:getcontentlength><d:getlastmodified>Thu, 29 Oct 2026 02:47:32 GMT</d:getlastmodified><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let remote = remote_from_propfind(xml).expect("应解析出元数据");
        assert_eq!(remote.size_bytes, Some(13_676_741));
        assert_eq!(remote.etag.as_deref(), Some("7vnBCItOLq839ZdlmYBpLQ"));
        assert!(remote.modified_at.is_some());
    }

    #[test]
    fn propfind_parsing_tolerates_other_name_prefixes() {
        let xml = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:propstat><D:prop><lp1:getcontentlength xmlns:lp1="DAV:">42</lp1:getcontentlength></D:prop></D:propstat></D:response></D:multistatus>"#;
        assert_eq!(remote_from_propfind(xml).unwrap().size_bytes, Some(42));
    }

    #[test]
    fn propfind_without_known_properties_falls_back_to_head() {
        assert!(remote_from_propfind("<d:multistatus xmlns:d=\"DAV:\"/>").is_none());
    }
}
