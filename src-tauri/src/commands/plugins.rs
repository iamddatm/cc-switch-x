//! 插件命令面：读取 Claude Code 插件与市场，并执行 user 范围的写操作。
//!
//! 写操作都放进 `spawn_blocking`：安装/更新要联网，不能让 Tauri 的异步运行时卡住。

use crate::error::AppError;
use crate::services::plugins::{self, PluginActionOutcome, PluginEntry, PluginMarketplace};

#[tauri::command]
pub async fn list_claude_plugins() -> Result<Vec<PluginEntry>, AppError> {
    blocking(plugins::list_plugins).await
}

#[tauri::command]
pub async fn list_claude_plugin_marketplaces() -> Result<Vec<PluginMarketplace>, AppError> {
    blocking(plugins::list_marketplaces).await
}

#[tauri::command]
pub async fn install_claude_plugin(id: String) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::install_plugin(&id)).await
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
pub async fn update_claude_plugin(id: String) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::update_plugin(&id)).await
}

#[tauri::command]
pub async fn add_claude_plugin_marketplace(
    source: String,
) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::add_marketplace(&source)).await
}

#[tauri::command]
pub async fn remove_claude_plugin_marketplace(
    name: String,
) -> Result<PluginActionOutcome, AppError> {
    blocking(move || plugins::remove_marketplace(&name)).await
}

#[tauri::command]
pub async fn refresh_claude_plugin_marketplaces() -> Result<PluginActionOutcome, AppError> {
    blocking(plugins::refresh_marketplaces).await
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
