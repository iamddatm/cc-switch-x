//! 云备份设置与远端操作命令。网络任务放阻塞线程，避免卡住 UI。

use crate::error::AppError;
use crate::services::cloud_accounts::{self, ImportMode, WebDavAccountsPreview};
use crate::services::cloud_backup::{self, CloudRestoreReport, CloudStatus};
use crate::services::settings::{
    cloud_view, set_active_webdav_account_at, set_cloud_settings_at, CloudSettingsInput,
    CloudSettingsView,
};
use crate::settings as settings_file;
use crate::state::AppState;
use crate::store::secrets::secrets_path;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager, State};

/// 恢复下载进度事件名；载荷为 `{ received, total }`（字节，未知时 total 为 0）。
const RESTORE_PROGRESS_EVENT: &str = "cloud-restore-progress";

async fn run_blocking<T, F>(task: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::Cloud(format!("云备份任务执行失败：{error}")))?
}

#[tauri::command]
pub fn get_cloud_settings(state: State<'_, AppState>) -> Result<CloudSettingsView, AppError> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?;
    let secrets = state
        .secrets
        .lock()
        .map_err(|_| AppError::InvalidInput("secrets 锁失败".into()))?;
    Ok(cloud_view(&settings, &secrets))
}

/// 密码 / Secret 为 None 表示沿用已保存的值；空串表示清除。
#[tauri::command]
pub fn set_cloud_settings(
    state: State<'_, AppState>,
    input: CloudSettingsInput,
) -> Result<CloudSettingsView, AppError> {
    let (updated, secrets, connection_changed) = set_cloud_settings_at(
        &settings_file::settings_path()?,
        &secrets_path(state.store.root()),
        input,
    )?;
    // 换了远端或凭据，旧基线与观测缓存都不再可信。先递增连接代次，
    // 让仍在进行的旧任务在回写运行状态前看到代次已变，避免把旧基线写回来。
    if connection_changed {
        state.bump_cloud_connection_epoch();
        cloud_backup::reset_runtime_status(&state.store)?;
    }
    let mut current = state
        .settings
        .lock()
        .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?;
    *current = updated;
    let mut current_secrets = state
        .secrets
        .lock()
        .map_err(|_| AppError::InvalidInput("secrets 锁失败".into()))?;
    *current_secrets = secrets;
    let view = cloud_view(&current, &current_secrets);
    // 唤醒自动同步工作线程，让它按新的开关与延迟重新计时。
    crate::change_signal::notify();
    Ok(view)
}

/// 切换当前 WebDAV 账号；远端变了就作废旧同步基线。
#[tauri::command]
pub fn set_active_webdav_account(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<CloudSettingsView, AppError> {
    let (updated, secrets, connection_changed) = set_active_webdav_account_at(
        &settings_file::settings_path()?,
        &secrets_path(state.store.root()),
        &account_id,
    )?;
    if connection_changed {
        state.bump_cloud_connection_epoch();
        cloud_backup::reset_runtime_status(&state.store)?;
    }
    let mut current = state
        .settings
        .lock()
        .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?;
    *current = updated;
    let mut current_secrets = state
        .secrets
        .lock()
        .map_err(|_| AppError::InvalidInput("secrets 锁失败".into()))?;
    *current_secrets = secrets;
    let view = cloud_view(&current, &current_secrets);
    crate::change_signal::notify();
    Ok(view)
}

/// 把全部 WebDAV 账号（含密码）用口令加密导出到指定文件。
#[tauri::command]
pub async fn export_webdav_accounts(
    app: AppHandle,
    path: String,
    passphrase: String,
) -> Result<usize, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        cloud_accounts::export_to_file(
            &settings_file::settings_path()?,
            &secrets_path(state.store.root()),
            Path::new(&path),
            &passphrase,
        )
    })
    .await
}

/// 解密账号文件并返回预览（不含密码），供界面在合并/替换前确认内容。
#[tauri::command]
pub async fn preview_webdav_accounts_import(
    path: String,
    passphrase: String,
) -> Result<WebDavAccountsPreview, AppError> {
    run_blocking(move || cloud_accounts::preview_import_file(Path::new(&path), &passphrase)).await
}

/// 按用户选择的策略导入账号文件，并落盘设置与密钥。
#[tauri::command]
pub async fn import_webdav_accounts(
    app: AppHandle,
    path: String,
    passphrase: String,
    mode: ImportMode,
) -> Result<CloudSettingsView, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        let (updated, secrets, connection_changed) = cloud_accounts::import_from_file(
            &settings_file::settings_path()?,
            &secrets_path(state.store.root()),
            Path::new(&path),
            &passphrase,
            mode,
        )?;
        if connection_changed {
            state.bump_cloud_connection_epoch();
            cloud_backup::reset_runtime_status(&state.store)?;
        }
        let mut current = state
            .settings
            .lock()
            .map_err(|_| AppError::InvalidInput("settings 锁失败".into()))?;
        *current = updated;
        let mut current_secrets = state
            .secrets
            .lock()
            .map_err(|_| AppError::InvalidInput("secrets 锁失败".into()))?;
        *current_secrets = secrets;
        let view = cloud_view(&current, &current_secrets);
        crate::change_signal::notify();
        Ok(view)
    })
    .await
}

#[tauri::command]
pub async fn test_cloud_connection(
    app: AppHandle,
    input: CloudSettingsInput,
) -> Result<u64, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        cloud_backup::test_connection(&state, &input)
    })
    .await
}

/// 只读本地设置、密钥与运行状态文件，立即返回上次观测到的云端状态。
#[tauri::command]
pub fn get_cloud_status_cached(state: State<'_, AppState>) -> Result<CloudStatus, AppError> {
    cloud_backup::status_cached(&state)
}

#[tauri::command]
pub async fn get_cloud_status(app: AppHandle) -> Result<CloudStatus, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        cloud_backup::status(&state)
    })
    .await
}

#[tauri::command]
pub async fn cloud_upload_now(app: AppHandle) -> Result<CloudStatus, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        cloud_backup::upload_now(&state)
    })
    .await
}

#[tauri::command]
pub async fn cloud_restore_latest(app: AppHandle) -> Result<CloudRestoreReport, AppError> {
    run_blocking(move || {
        let state = app.state::<AppState>();
        // 大包下载可能持续几分钟；把进度推给前端，避免只有一个转圈的按钮。
        let emitter = app.clone();
        let progress = move |received: u64, total: u64| {
            if let Err(error) = emitter.emit(
                RESTORE_PROGRESS_EVENT,
                serde_json::json!({ "received": received, "total": total }),
            ) {
                eprintln!("发送云备份恢复进度失败：{error}");
            }
        };
        let report = cloud_backup::restore_latest(&state, Some(&progress))?;
        // 恢复把云端的启用矩阵带了过来：按它补齐本机缺失落点。
        if let Ok(mut index) = state.index.lock() {
            match crate::services::reconcile::reconcile_and_store(&state, &mut index) {
                Ok(report) if report.has_work() => {
                    let _ = app.emit("reconcile-finished", report);
                }
                Ok(_) => {}
                Err(error) => eprintln!("云恢复后的跨机同步对账失败：{error}"),
            }
        }
        Ok(report)
    })
    .await
}
