use crate::error::AppError;
use crate::index::Index;
use crate::net::ProxyConfig;
use crate::services::git_sync::GitEvent;
use crate::services::reconcile::ReconcileReport;
use crate::services::settings::proxy_secret_ref;
use crate::settings::AppSettings;
use crate::store::secrets::{secrets_path, Secrets};
use crate::store::Store;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub struct AppState {
    pub store: Store,
    pub index: Mutex<Index>,
    pub settings: Mutex<AppSettings>,
    pub secrets: Mutex<Secrets>,
    /// 真实家目录：适配器落点里的 `~` 展开到它（被 `local/agents` 的覆盖优先）。
    pub home: PathBuf,
    /// 网络/批量 Skill 任务互斥；重复触发直接报错，避免两个更新同时改真源。
    skill_busy: Arc<AtomicBool>,
    /// 真源写操作（读锁）与快照恢复/拉取（写锁）互斥。
    pub maintenance: Arc<RwLock<()>>,
    /// Git 命令串行；git 自己也会抢 index.lock，应用侧先排好队减少失败。
    pub git_ops: Arc<Mutex<()>>,
    /// 项目级扫描/同步串行；自动与手动同步共用。
    pub project_ops: Arc<Mutex<()>>,
    /// 会话扫描串行；两次扫描交错解析与写库会让增量快照失真。
    pub session_scan_ops: Arc<Mutex<()>>,
    /// 云备份上传 / 下载 / 状态探测串行，避免两个任务同时替换远端对象。
    pub cloud_ops: Arc<Mutex<()>>,
    /// 云备份连接代次：连接参数变化时自增，旧任务据此放弃回写运行状态。
    cloud_connection_epoch: AtomicU64,
    git_tx: Sender<GitEvent>,
    git_rx: Mutex<Option<Receiver<GitEvent>>>,
    /// 最近一次跨机同步对账的结果；前端启动时查询，事件到达时刷新。
    reconcile: Mutex<Option<ReconcileReport>>,
}

/// 持有期间占用 Skill 任务槽；Drop 时释放，panic 也不会留下永久锁。
pub struct SkillJobGuard {
    busy: Arc<AtomicBool>,
}

impl Drop for SkillJobGuard {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::SeqCst);
    }
}

impl AppState {
    /// 网络任务启动前取一份代理快照；密码只从 secrets 读，不进设置文件。
    pub fn proxy_config(&self) -> Result<ProxyConfig, AppError> {
        let settings = self
            .settings
            .lock()
            .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?;
        let secrets = self
            .secrets
            .lock()
            .map_err(|_| AppError::InvalidInput("secrets 锁失败".into()))?;
        let password = secrets.get(&proxy_secret_ref()).map(str::to_string);
        Ok(ProxyConfig::new(
            settings.proxy.url.clone(),
            settings.proxy.username.clone(),
            password,
            settings.proxy.enabled,
        ))
    }

    /// WebDAV 专用：设置里关掉「云备份走代理」时返回 None，客户端按直连建。
    pub fn webdav_proxy_config(&self) -> Result<Option<ProxyConfig>, AppError> {
        let uses_proxy = self
            .settings
            .lock()
            .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?
            .proxy
            .webdav_uses_proxy;
        if !uses_proxy {
            return Ok(None);
        }
        self.proxy_config().map(Some)
    }

    /// 托盘尚未建好时也按「关闭到托盘」处理，避免窗口被误关。
    pub fn close_to_tray(&self) -> bool {
        self.settings
            .lock()
            .map(|settings| settings.close_to_tray)
            .unwrap_or(true)
    }

    pub fn begin_skill_job(&self) -> Result<SkillJobGuard, AppError> {
        self.skill_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| AppError::InvalidInput("已有 Skill 检查/更新/批量启停任务在进行".into()))?;
        Ok(SkillJobGuard {
            busy: self.skill_busy.clone(),
        })
    }

    /// 普通写命令持读锁：多个写操作可并行，但会被恢复/拉取整体挡住。
    pub fn enter_write(&self) -> Result<RwLockReadGuard<'_, ()>, AppError> {
        self.maintenance
            .read()
            .map_err(|_| AppError::InvalidInput("maintenance 锁失败".into()))
    }

    /// 快照、恢复、rebase/reset 等需要一致视图的操作持写锁。
    pub fn enter_maintenance(&self) -> Result<RwLockWriteGuard<'_, ()>, AppError> {
        self.maintenance
            .write()
            .map_err(|_| AppError::InvalidInput("maintenance 锁失败".into()))
    }

    /// 写成功后通知 Git worker；是否真正提交由 worker 读当前设置决定。
    pub fn notify_git(&self, message: impl Into<String>) {
        let _ = self.git_tx.send(GitEvent::Changed(message.into()));
    }

    pub fn take_git_rx(&self) -> Option<Receiver<GitEvent>> {
        self.git_rx.lock().ok().and_then(|mut slot| slot.take())
    }

    /// 当前云备份连接代次；网络任务在读取连接时捕获，写运行状态前比对。
    pub fn cloud_connection_epoch(&self) -> u64 {
        self.cloud_connection_epoch.load(Ordering::SeqCst)
    }

    /// 连接参数变化时递增代次，让进行中的旧任务停止回写运行状态。
    pub fn bump_cloud_connection_epoch(&self) -> u64 {
        self.cloud_connection_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 记下最近一次同步对账的结果；读取失败（锁被 panic 污染）时静默忽略。
    pub fn record_reconcile(&self, report: ReconcileReport) {
        if let Ok(mut slot) = self.reconcile.lock() {
            *slot = Some(report);
        }
    }

    pub fn last_reconcile(&self) -> Option<ReconcileReport> {
        self.reconcile.lock().ok().and_then(|slot| slot.clone())
    }
}

impl AppState {
    /// 启动即以文件真源重建索引：index.db 只是缓存，可以随时删除。
    pub fn init(settings: AppSettings) -> Result<Self, AppError> {
        let home =
            dirs::home_dir().ok_or_else(|| AppError::InvalidInput("找不到用户主目录".into()))?;
        let store = Store::init(settings.store_root.clone())?;
        let mut index = Index::open(&settings.store_root.join("index.db"))?;
        index.rebuild(&store)?;
        let secrets = Secrets::load(&secrets_path(store.root()))?;
        // 上次异常退出可能留下预览暂存；超过一天的直接清掉。
        if let Err(error) = store.cleanup_staging(std::time::Duration::from_secs(24 * 3600)) {
            eprintln!("清理 Skill 暂存目录失败：{error}");
        }
        let (git_tx, git_rx) = mpsc::channel();
        Ok(Self {
            store,
            index: Mutex::new(index),
            settings: Mutex::new(settings),
            secrets: Mutex::new(secrets),
            home,
            skill_busy: Arc::new(AtomicBool::new(false)),
            maintenance: Arc::new(RwLock::new(())),
            git_ops: Arc::new(Mutex::new(())),
            project_ops: Arc::new(Mutex::new(())),
            session_scan_ops: Arc::new(Mutex::new(())),
            cloud_ops: Arc::new(Mutex::new(())),
            cloud_connection_epoch: AtomicU64::new(0),
            git_tx,
            git_rx: Mutex::new(Some(git_rx)),
            reconcile: Mutex::new(None),
        })
    }
}
