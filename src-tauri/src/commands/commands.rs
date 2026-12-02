use crate::adapters::commands;
use crate::adapters::{Deployed, Removed};
use crate::commands::agents::{descriptor_for, override_base};
use crate::domain::{AssetKind, AssetType};
use crate::error::AppError;
use crate::import::update_matrix;
use crate::services::agents::ensure_agent_detected;
use crate::services::drift;
use crate::services::scan::{self as scan_service, ScanReport};
use crate::state::AppState;
use tauri::State;

/// 返回实测结果标签（`written` / `foreign` / `removed` / `absent`），
/// 与 rules、subagents 同一口径：UI 看到的必须是「到底动没动」。
#[tauri::command]
pub fn set_command_enabled(
    state: State<'_, AppState>,
    id: String,
    agent_id: String,
    enabled: bool,
) -> Result<String, AppError> {
    let _guard = state.enter_write()?;
    let descriptor = descriptor_for(&agent_id, AssetKind::Command)?;
    let base = override_base(&state, &agent_id)?;
    let label = {
        let mut index = state
            .index
            .lock()
            .map_err(|_| AppError::InvalidInput("index 锁失败".into()))?;
        // 有未解决的漂移时不许直接覆盖；取消落盘不拦（remove 自己会拒绝动不认识的内容）
        if enabled {
            ensure_agent_detected(&state.store, &state.home, &agent_id)?;
            drift::ensure_no_open_drift(&index, AssetKind::Command, &id, &agent_id)?;
            match commands::deploy(
                &state.store,
                &mut index,
                &descriptor,
                &id,
                &state.home,
                base.as_deref(),
            )? {
                Deployed::Written(_) => "written".to_string(),
                Deployed::Foreign => {
                    return Err(AppError::InvalidInput(format!(
                        "{agent_id} 的 commands/{id} 是不认识的内容，未做任何改动；要先采纳它请用扫描"
                    )))
                }
            }
        } else {
            match commands::remove(
                &state.store,
                &mut index,
                &descriptor,
                &id,
                &state.home,
                base.as_deref(),
            )? {
                Removed::Ours => "removed".to_string(),
                Removed::Absent => "absent".to_string(),
                Removed::Foreign => {
                    return Err(AppError::InvalidInput(format!(
                        "{agent_id} 的 commands/{id} 不是我们落的文件，拒绝删除"
                    )))
                }
            }
        }
    };
    update_matrix(&state.store, &agent_id, |matrix| {
        if enabled {
            matrix.enable(AssetType::Command, &id);
        } else {
            matrix.disable(AssetType::Command, &id);
        }
    })?;
    state.notify_git(format!(
        "{}: commands/{id} on {agent_id}",
        if enabled { "enable" } else { "disable" }
    ));
    Ok(label)
}

/// 把该 agent 命令目录里已有的 markdown 读成真源资产（「采纳磁盘」）。
#[tauri::command]
pub fn scan_commands(state: State<'_, AppState>, agent_id: String) -> Result<ScanReport, AppError> {
    let _guard = state.enter_write()?;
    let descriptor = descriptor_for(&agent_id, AssetKind::Command)?;
    let base = override_base(&state, &agent_id)?;
    let mut index = state
        .index
        .lock()
        .map_err(|_| AppError::InvalidInput("index 锁失败".into()))?;
    let report = scan_service::commands(
        &state.store,
        &mut index,
        &descriptor,
        &state.home,
        base.as_deref(),
    )?;
    drop(index);
    state.notify_git(format!("scan: commands on {agent_id}"));
    Ok(report)
}

/// 只读发现 agent 命令目录里、真源还没有的命令。进面板时自动调用，不写任何字节。
#[tauri::command]
pub fn scan_unmanaged_commands(
    state: State<'_, AppState>,
) -> Result<scan_service::UnmanagedCommandReport, AppError> {
    scan_service::unmanaged_commands(&state.store, &state.home)
}

/// 把用户确认过的未纳管命令收进真源；只写新条目，已有同名的一律跳过。
#[tauri::command]
pub fn import_unmanaged_commands(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<ScanReport, AppError> {
    let _guard = state.enter_write()?;
    let mut index = state
        .index
        .lock()
        .map_err(|_| AppError::InvalidInput("index 锁失败".into()))?;
    let report =
        scan_service::import_unmanaged_commands(&state.store, &mut index, &state.home, &ids)?;
    drop(index);
    state.notify_git("import: unmanaged commands".to_string());
    Ok(report)
}
