//! 上游 Skill 仓库的获取：GitHub 输入解析与归档下载。
//!
//! 网络层刻意保持同步（`reqwest::blocking`），由调用方放进 `spawn_blocking`；
//! 测试通过 `RepoFetcher` trait 注入本地 fixture，不依赖真实网络。

pub mod archive;
pub mod git_ref;
pub mod oss;
pub mod webdav;

use crate::error::AppError;
use std::io::{Read, Write};
use std::time::Duration;
use tempfile::TempDir;

/// 单个仓库归档的下载上限（与原版 cc-switch 一致）。
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

/// 探测只读几 KB；超时设短一些，慢速代理不应拖住整个发现流程。
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// 全局出站代理。密码由调用方从 secrets 取出，不进设置文件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// 关闭时保留配置（地址、凭据）但按直连处理，方便随时切回。
    pub enabled: bool,
}

impl ProxyConfig {
    pub fn new(
        url: Option<String>,
        username: Option<String>,
        password: Option<String>,
        enabled: bool,
    ) -> Self {
        Self {
            url,
            username,
            password,
            enabled,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
            && self
                .url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty())
    }

    fn has_url(&self) -> bool {
        self.url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
    }

    /// 校验用户输入；密码可以只在 secrets 里，因此不要求出现在这里。
    /// 停用状态也要校验已保存的地址，避免把无法启用的配置写进设置文件。
    pub fn validate(&self) -> Result<(), AppError> {
        if !self.has_url() {
            if self
                .username
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty())
                || self.password.as_deref().is_some_and(|v| !v.is_empty())
            {
                return Err(AppError::InvalidInput(
                    "填写代理用户名或密码前，请先填写代理地址".into(),
                ));
            }
            return Ok(());
        }
        let url = self.url_with_auth()?;
        reqwest::Proxy::all(url.as_str())
            .map_err(|error| AppError::InvalidInput(format!("代理地址不可用：{error}")))?;
        Ok(())
    }

    /// 把认证信息并进 URL。用户名或密码为空时不写入 userinfo。
    pub fn url_with_auth(&self) -> Result<reqwest::Url, AppError> {
        let raw = self
            .url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| AppError::InvalidInput("代理地址不能为空".into()))?;
        let mut parsed = reqwest::Url::parse(raw)
            .map_err(|error| AppError::InvalidInput(format!("代理地址格式错误：{error}")))?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
            return Err(AppError::InvalidInput(
                "代理只支持 http / https / socks5 / socks5h".into(),
            ));
        }
        if parsed.host_str().is_none() {
            return Err(AppError::InvalidInput("代理地址缺少主机名".into()));
        }
        let username = self.username.as_deref().unwrap_or_default().trim();
        let password = self.password.as_deref().unwrap_or_default();
        if !username.is_empty() {
            parsed
                .set_username(username)
                .map_err(|_| AppError::InvalidInput("代理用户名无法写入地址".into()))?;
            if !password.is_empty() {
                parsed
                    .set_password(Some(password))
                    .map_err(|_| AppError::InvalidInput("代理密码无法写入地址".into()))?;
            }
        } else if !password.is_empty() {
            return Err(AppError::InvalidInput(
                "填写代理密码前，请先填写代理用户名".into(),
            ));
        }
        Ok(parsed)
    }

    /// 供外部命令（git / gh / CLI 子进程）使用的代理环境变量；未启用时返回空，
    /// 沿用它自己的环境，不强行清空用户已有的代理配置。
    pub fn env_pairs(&self) -> Result<Vec<(&'static str, String)>, AppError> {
        if !self.is_enabled() {
            return Ok(Vec::new());
        }
        let url = self.url_with_auth()?.to_string();
        // 大小写都写：curl / git 在不同平台读取的变量名不完全一致。
        Ok(vec![
            ("HTTPS_PROXY", url.clone()),
            ("https_proxy", url.clone()),
            ("HTTP_PROXY", url.clone()),
            ("http_proxy", url.clone()),
            ("ALL_PROXY", url.clone()),
            ("all_proxy", url),
        ])
    }

    /// 返回可直接挂到 reqwest 客户端上的代理；直连时为 None。
    pub fn proxy(&self) -> Result<Option<reqwest::Proxy>, AppError> {
        if !self.is_enabled() {
            return Ok(None);
        }
        let url = self.url_with_auth()?;
        let proxy = reqwest::Proxy::all(url.as_str())
            .map_err(|error| AppError::InvalidInput(format!("代理地址不可用：{error}")))?;
        Ok(Some(proxy))
    }

    /// 把配置应用到阻塞客户端。留空时显式关闭系统代理，保证「留空 = 直连」。
    pub fn apply_blocking(
        &self,
        mut builder: reqwest::blocking::ClientBuilder,
    ) -> Result<reqwest::blocking::ClientBuilder, AppError> {
        match self.proxy()? {
            Some(proxy) => builder = builder.proxy(proxy),
            None => builder = builder.no_proxy(),
        }
        Ok(builder)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoRef {
    pub owner: String,
    pub name: String,
    /// None 表示按 main → master 探测。
    pub branch: Option<String>,
}

impl RepoRef {
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// 接受 `owner/repo` 或 `https://github.com/owner/repo[.git]`。
/// 分支单独输入；带路径的 tree URL 暂不支持，避免猜错 skill 子目录。
pub fn parse_github_input(input: &str, branch: Option<String>) -> Result<RepoRef, AppError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AppError::Source("仓库不能为空".into()));
    }
    let path = if let Some(rest) = trimmed.strip_prefix("https://github.com/") {
        rest
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Err(AppError::Source(
            "只支持 https://github.com/<owner>/<repo>".into(),
        ));
    } else {
        trimmed
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.contains(['?', '#', '%', '\\']) {
        return Err(AppError::Source("仓库地址里不能带查询串或转义字符".into()));
    }
    let mut parts = path.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return Err(AppError::Source(
            "仓库格式应为 owner/repo 或 https://github.com/owner/repo".into(),
        ));
    }
    validate_owner(owner)?;
    validate_repo_name(name)?;
    let branch = branch
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = branch.as_deref() {
        validate_branch(value)?;
    }
    Ok(RepoRef {
        owner: owner.to_string(),
        name: name.to_string(),
        branch,
    })
}

fn validate_owner(owner: &str) -> Result<(), AppError> {
    if owner.len() > 39
        || !owner
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(AppError::Source(format!("非法的仓库 owner：{owner}")));
    }
    Ok(())
}

fn validate_repo_name(name: &str) -> Result<(), AppError> {
    if name.len() > 100
        || name == "."
        || name == ".."
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(AppError::Source(format!("非法的仓库名：{name}")));
    }
    Ok(())
}

fn validate_branch(branch: &str) -> Result<(), AppError> {
    if branch.len() > 255 || branch.starts_with('/') || branch.ends_with('/') {
        return Err(AppError::Source(format!("非法的分支名：{branch}")));
    }
    for segment in branch.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(AppError::Source(format!("非法的分支名：{branch}")));
        }
        if !segment
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            return Err(AppError::Source(format!("非法的分支名：{branch}")));
        }
    }
    Ok(())
}

pub struct FetchedRepo {
    pub dir: TempDir,
    pub branch: String,
    /// 按 commit 下载时记录的内容版本；按分支下载时为 None。
    pub commit_sha: Option<String>,
}

/// 仓库目标分支的最新 commit，用于在下载整包前判断内容是否变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedRef {
    pub branch: String,
    pub commit_sha: String,
}

pub trait RepoFetcher {
    /// 下载并解压仓库归档；返回的临时目录必须活到比对/安装结束。
    fn fetch(&self, repo: &RepoRef) -> Result<FetchedRepo, AppError>;

    /// 探测分支最新 commit。默认不探测，调用方回退到完整下载。
    fn probe(&self, _repo: &RepoRef) -> Option<ProbedRef> {
        None
    }

    /// 按探测到的 commit 下载；默认实现忽略 commit，回退到 `fetch`。
    fn fetch_at(&self, repo: &RepoRef, _probed: &ProbedRef) -> Result<FetchedRepo, AppError> {
        self.fetch(repo)
    }
}

pub struct HttpFetcher {
    client: reqwest::blocking::Client,
}

impl HttpFetcher {
    pub fn new(proxy: Option<&ProxyConfig>) -> Result<Self, AppError> {
        let mut builder = reqwest::blocking::Client::builder()
            .user_agent(concat!("cc-switch-x/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(60));
        if let Some(proxy) = proxy {
            builder = proxy.apply_blocking(builder)?;
        }
        let client = builder
            .build()
            .map_err(|error| AppError::Network(format!("创建 HTTP 客户端失败：{error}")))?;
        Ok(Self { client })
    }
}

impl RepoFetcher for HttpFetcher {
    fn fetch(&self, repo: &RepoRef) -> Result<FetchedRepo, AppError> {
        let branches = branch_candidates(repo);
        for branch in &branches {
            match self.fetch_branch(repo, branch) {
                Ok(dir) => {
                    return Ok(FetchedRepo {
                        dir,
                        branch: branch.clone(),
                        commit_sha: None,
                    })
                }
                Err(FetchFailure::NotFound) => continue,
                Err(FetchFailure::Fatal(error)) => return Err(error),
            }
        }
        Err(AppError::Network(format!(
            "{} 在分支 {} 上都没有归档",
            repo.slug(),
            branches.join(" / ")
        )))
    }

    /// 用 Git Smart HTTP 的 `info/refs` 探测分支最新 commit：
    /// 一次请求只有几 KB，避免为了判断「有没有变」而下载整个归档。
    /// 任何失败都返回 None，由调用方无感回退到完整下载。
    fn probe(&self, repo: &RepoRef) -> Option<ProbedRef> {
        for branch in branch_candidates(repo) {
            if let Some(commit_sha) = self.probe_branch(repo, &branch) {
                return Some(ProbedRef { branch, commit_sha });
            }
        }
        None
    }

    /// 按探测到的 commit 下载不可变归档，保证内容与探测结果一致；
    /// 失败（仓库被删、网络中断）时回退到按分支下载。
    fn fetch_at(&self, repo: &RepoRef, probed: &ProbedRef) -> Result<FetchedRepo, AppError> {
        let url = format!(
            "https://github.com/{}/{}/archive/{}.zip",
            repo.owner, repo.name, probed.commit_sha
        );
        match self.download_archive(repo, &url, &probed.commit_sha) {
            Ok(dir) => Ok(FetchedRepo {
                dir,
                branch: probed.branch.clone(),
                commit_sha: Some(probed.commit_sha.clone()),
            }),
            Err(FetchFailure::NotFound) | Err(FetchFailure::Fatal(_)) => self.fetch(repo),
        }
    }
}

enum FetchFailure {
    NotFound,
    Fatal(AppError),
}

fn branch_candidates(repo: &RepoRef) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(branch) = repo.branch.as_deref() {
        out.push(branch.to_string());
    }
    for fallback in ["main", "master"] {
        if !out.iter().any(|existing| existing == fallback) {
            out.push(fallback.to_string());
        }
    }
    out
}

fn archive_url(repo: &RepoRef, branch: &str) -> String {
    format!(
        "https://github.com/{}/{}/archive/refs/heads/{branch}.zip",
        repo.owner, repo.name
    )
}

impl HttpFetcher {
    fn fetch_branch(&self, repo: &RepoRef, branch: &str) -> Result<TempDir, FetchFailure> {
        let url = archive_url(repo, branch);
        self.download_archive(repo, &url, branch)
    }

    /// 下载并解压归档；`label` 只用于错误信息（分支名或 commit SHA）。
    fn download_archive(
        &self,
        repo: &RepoRef,
        url: &str,
        label: &str,
    ) -> Result<TempDir, FetchFailure> {
        let response = self
            .client
            .get(url)
            .send()
            .map_err(|error| FetchFailure::Fatal(network_error(repo, label, &error)))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(FetchFailure::NotFound);
        }
        if !status.is_success() {
            return Err(FetchFailure::Fatal(AppError::Network(format!(
                "{}@{label} 返回 HTTP {status}",
                repo.slug()
            ))));
        }
        if let Some(length) = response.content_length() {
            if length > MAX_ARCHIVE_BYTES {
                return Err(FetchFailure::Fatal(AppError::Archive(format!(
                    "{}@{label} 归档大小 {length} 字节，超过上限 {MAX_ARCHIVE_BYTES}",
                    repo.slug()
                ))));
            }
        }

        let mut archive = tempfile::Builder::new()
            .prefix("repo-")
            .suffix(".zip")
            .tempfile()
            .map_err(|error| FetchFailure::Fatal(AppError::Io(error)))?;
        let mut limited = response.take(MAX_ARCHIVE_BYTES + 1);
        let mut buffer = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let read = limited.read(&mut buffer).map_err(|error| {
                FetchFailure::Fatal(AppError::Network(format!(
                    "{}@{label} 下载中断：{error}",
                    repo.slug()
                )))
            })?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > MAX_ARCHIVE_BYTES {
                return Err(FetchFailure::Fatal(AppError::Archive(format!(
                    "{}@{label} 归档超过上限 {MAX_ARCHIVE_BYTES} 字节",
                    repo.slug()
                ))));
            }
            archive
                .write_all(&buffer[..read])
                .map_err(|error| FetchFailure::Fatal(AppError::Io(error)))?;
        }
        archive
            .flush()
            .map_err(|error| FetchFailure::Fatal(AppError::Io(error)))?;

        let dir = tempfile::Builder::new()
            .prefix("repo-")
            .tempdir()
            .map_err(|error| FetchFailure::Fatal(AppError::Io(error)))?;
        archive::extract_archive(
            archive.path(),
            dir.path(),
            &archive::ArchiveLimits::default(),
        )
        .map_err(FetchFailure::Fatal)?;
        Ok(dir)
    }

    /// 读取 `info/refs` 并找出目标分支的 SHA；任何异常都当作「探测失败」。
    fn probe_branch(&self, repo: &RepoRef, branch: &str) -> Option<String> {
        let url = format!(
            "https://github.com/{}/{}.git/info/refs?service=git-upload-pack",
            repo.owner, repo.name
        );
        let mut response = self
            .client
            .get(&url)
            .timeout(PROBE_TIMEOUT)
            .send()
            .ok()?;
        if !response.status().is_success() {
            return None;
        }

        let mut buf = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let read = response.read(&mut chunk).ok()?;
            if read == 0 {
                return match git_ref::parse_branch_sha(&buf, branch, true) {
                    git_ref::RefParse::Complete(sha) => Some(sha),
                    _ => None,
                };
            }
            let remaining = git_ref::MAX_REFS_BYTES.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..read.min(remaining)]);
            match git_ref::parse_branch_sha(&buf, branch, false) {
                git_ref::RefParse::Complete(sha) => return Some(sha),
                git_ref::RefParse::Invalid => return None,
                git_ref::RefParse::NeedMore if buf.len() >= git_ref::MAX_REFS_BYTES => {
                    return None;
                }
                git_ref::RefParse::NeedMore => {}
            }
        }
    }
}

fn network_error(repo: &RepoRef, branch: &str, error: &reqwest::Error) -> AppError {
    AppError::Network(format!("{}@{branch} 下载失败：{error}", repo.slug()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_owner_repo_and_https_forms() {
        let repo = parse_github_input("acme/demo", None).unwrap();
        assert_eq!(repo.owner, "acme");
        assert_eq!(repo.name, "demo");
        assert_eq!(repo.branch, None);

        let repo =
            parse_github_input("https://github.com/acme/demo.git/", Some(" dev ".into())).unwrap();
        assert_eq!(repo.slug(), "acme/demo");
        assert_eq!(repo.branch.as_deref(), Some("dev"));
    }

    #[test]
    fn rejects_non_github_and_path_traversal() {
        for input in [
            "http://github.com/acme/demo",
            "https://gitlab.com/acme/demo",
            "https://github.com/acme/demo/tree/main/skills",
            "acme/../demo",
            "acme",
            "acme/demo?x=1",
        ] {
            assert!(parse_github_input(input, None).is_err(), "{input}");
        }
        for branch in ["../main", "a//b", "a b", "main#x"] {
            assert!(
                parse_github_input("acme/demo", Some(branch.into())).is_err(),
                "{branch}"
            );
        }
    }

    #[test]
    fn proxy_config_exports_env_for_child_processes() {
        let direct = ProxyConfig::default();
        assert!(direct.env_pairs().unwrap().is_empty());

        let auth = ProxyConfig::new(
            Some("http://127.0.0.1:7890".into()),
            Some("me".into()),
            Some("p@ss".into()),
            true,
        );
        let pairs = auth.env_pairs().unwrap();
        let https = pairs
            .iter()
            .find(|(key, _)| *key == "HTTPS_PROXY")
            .expect("必须导出 HTTPS_PROXY");
        assert_eq!(https.1, "http://me:p%40ss@127.0.0.1:7890/");
    }

    #[test]
    fn proxy_config_rejects_bad_schemes_and_orphan_credentials() {
        let direct = ProxyConfig::default();
        assert!(!direct.is_enabled());
        assert!(direct.validate().is_ok());

        let auth = ProxyConfig::new(
            Some("http://127.0.0.1:7890".into()),
            Some("me".into()),
            Some("p@ss".into()),
            true,
        );
        assert!(auth.validate().is_ok());
        let url = auth.url_with_auth().unwrap();
        assert_eq!(url.username(), "me");
        // Url 保存的是 percent-encoded userinfo，reqwest 解析代理时会还原。
        assert_eq!(url.password(), Some("p%40ss"));
        assert_eq!(url.host_str(), Some("127.0.0.1"));

        for bad in [
            ProxyConfig::new(Some("ftp://127.0.0.1:21".into()), None, None, true),
            ProxyConfig::new(Some("not a url".into()), None, None, true),
            ProxyConfig::new(
                Some("http://127.0.0.1:7890".into()),
                None,
                Some("pw".into()),
                true,
            ),
            ProxyConfig::new(None, Some("me".into()), None, true),
        ] {
            assert!(bad.validate().is_err());
        }

        // 停用只影响是否走代理，配置本身仍需合法、可随时重新启用。
        let disabled = ProxyConfig::new(
            Some("http://127.0.0.1:7890".into()),
            Some("me".into()),
            Some("p@ss".into()),
            false,
        );
        assert!(!disabled.is_enabled());
        assert!(disabled.proxy().unwrap().is_none());
        assert!(disabled.validate().is_ok());
    }

    #[test]
    fn branch_candidates_put_the_requested_branch_first() {
        let repo = RepoRef {
            owner: "a".into(),
            name: "b".into(),
            branch: Some("dev".into()),
        };
        assert_eq!(branch_candidates(&repo), vec!["dev", "main", "master"]);

        let repo = RepoRef {
            owner: "a".into(),
            name: "b".into(),
            branch: None,
        };
        assert_eq!(branch_candidates(&repo), vec!["main", "master"]);
        assert_eq!(
            archive_url(&repo, "main"),
            "https://github.com/a/b/archive/refs/heads/main.zip"
        );
    }

    /// 真实网络验证：需要能访问 github.com，默认不跑。
    #[test]
    #[ignore = "需要访问 github.com"]
    fn probes_real_repository_commit() {
        let fetcher = HttpFetcher::new(None).unwrap();
        let repo = parse_github_input("farion1231/cc-switch", Some("main".into())).unwrap();
        let probed = fetcher.probe(&repo).expect("探测仓库最新 commit 失败");
        assert_eq!(probed.branch, "main");
        assert_eq!(probed.commit_sha.len(), 40);
        assert!(probed.commit_sha.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}
