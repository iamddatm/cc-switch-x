use crate::services::reconcile::ReconcileReport;
use crate::state::AppState;
use tauri::State;

/// 最近一次跨机同步对账的结果；还没跑过时返回 `None`。
#[tauri::command]
pub fn get_reconcile_report(state: State<'_, AppState>) -> Option<ReconcileReport> {
    state.last_reconcile()
}
