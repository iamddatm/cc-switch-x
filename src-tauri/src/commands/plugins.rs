//! 插件命令面：读取 Claude Code 插件与市场，并执行 user 范围的写操作。
//!
//! 写操作都放进 `spawn_blocking`：安装/更新要联网，不能让 Tauri 的异步运行时卡住。

use crate::commands::backup::open_directory;
use crate::error::AppError;
use crate::services::plugins::{
    self, PluginActionOutcome, PluginCheckReport, PluginEntry, PluginMarketplace,
};
use crate::state::AppState;
use tauri::State;

#[tauri::command]
pub async fn list_claude_plugins() -> Result<Vec<PluginEntry>, AppError> {
    blocking(plugins::list_plugins).await
}

#[tauri::command]
pub async fn list_claude_plugin_marketplaces() -> Result<Vec<PluginMarketplace>, AppError> {
    blocking(plugins::list_marketplaces).await
}

/// 只读检查更新：比对已安装版本与市场目录版本，不应用任何更新。
#[tauri::command]
pub async fn check_claude_plugin_updates() -> Result<PluginCheckReport, AppError> {
    blocking(plugins::check_updates).await
}

#[tauri::command]
pub async fn install_claude_plugin(
    state: State<'_, AppState>,
    id: String,
) -> Result<PluginActionOutcome, AppError> {
    // 安装会联网拉市场；CLI 走 git，只认环境变量，把应用里的代理导给它。
    let proxy = state.proxy_config()?;
    blocking(move || plugins::install_plugin(&id, &proxy)).await
}

#[tauri::command]
pub async fn uninstall_claude_plugin(id: String) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::uninstall_plugin(&id)).await
}

#[tauri::command]
pub async fn set_claude_plugin_enabled(
    id: String,
    enabled: bool,
) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::set_plugin_enabled(&id, enabled)).await
}

#[tauri::command]
pub async fn update_claude_plugin(
    state: State<'_, AppState>,
    id: String,
) -> Result<PluginActionOutcome, AppError> {
    let proxy = state.proxy_config()?;
    blocking(move || plugins::update_plugin(&id, &proxy)).await
}

#[tauri::command]
pub async fn add_claude_plugin_marketplace(
    state: State<'_, AppState>,
    source: String,
) -> Result<PluginActionOutcome, AppError> {
    let proxy = state.proxy_config()?;
    blocking(move || plugins::add_marketplace(&source, &proxy)).await
}

#[tauri::command]
pub async fn remove_claude_plugin_marketplace(
    name: String,
) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::remove_marketplace(&name)).await
}

#[tauri::command]
pub async fn refresh_claude_plugin_marketplaces(
    state: State<'_, AppState>,
) -> Result<PluginActionOutcome, AppError> {
    let proxy = state.proxy_config()?;
    blocking(move || plugins::refresh_marketplaces(&proxy)).await
}

/// 在资源管理器中打开插件的安装目录；路径由 CLI 现算，前端不传路径。
#[tauri::command]
pub async fn reveal_claude_plugin_location(id: String) -> Result<(), AppError> {
    blocking(move || {
        let path = plugins::plugin_install_path(&id)?;
        open_directory(&path)
    })
    .await
}

/// 在资源管理器中打开市场的本地副本目录。
#[tauri::command]
pub async fn reveal_claude_marketplace_location(name: String) -> Result<(), AppError> {
    blocking(move || {
        let path = plugins::marketplace_install_path(&name)?;
        open_directory(&path)
    })
    .await
}

async fn blocking<T, F>(task: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::Plugin(format!("插件任务失败：{error}")))?
}
