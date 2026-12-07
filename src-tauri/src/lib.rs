pub mod adapters;
pub mod auto_launch;
pub mod change_signal;
pub mod commands;
pub mod domain;
pub mod error;
pub mod import;
pub mod index;
pub mod net;
pub mod process;
pub mod services;
pub mod sessions;
pub mod settings;
pub mod state;
pub mod store;
pub mod tray;
pub mod window;

#[tauri::command]
fn ping() -> &'static str {
    "pong"
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 设置文件损坏时不静默覆盖：先告警再用默认值启动，用户可立即看到原因。
    let settings = match settings::load() {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("读取本机设置失败，本次以默认设置启动：{e}");
            settings::AppSettings::default()
        }
    };
    let state = state::AppState::init(settings).expect("初始化应用状态失败");
    // 已安装 Skill 的来源仓库自动并入发现列表（跳过用户删过的）；失败只提示，不拦启动。
    match services::settings::auto_register_installed_repos(&state.store) {
        Ok(Some(updated)) => {
            if let Ok(mut current) = state.settings.lock() {
                *current = updated;
            }
        }
        Ok(None) => {}
        Err(error) => eprintln!("自动登记已安装 Skill 来源仓库失败：{error}"),
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        // 启动后先扫一遍落盘（spec 5.4 的触发时机之一）。扫描失败不拦启动：
        // 把原因打到标准错误，面板上的「重新检查」还能手动触发。
        .setup(|app| {
            use tauri::{Emitter, Manager};
            tray::setup(app)?;
            // 登录项现在会带 --autostart；旧版本写入的没有，启动时补写一次。
            tauri::async_runtime::spawn_blocking(|| {
                if let Err(error) = auto_launch::refresh_if_enabled() {
                    eprintln!("刷新开机自启登录项失败：{error}");
                }
            });
            // 窗口在配置里默认不可见，避免开机自启时闪一下；正常启动在这里显示。
            let launched_at_login = auto_launch::launched_at_login();
            if let Some(main_window) = app.get_webview_window("main") {
                // 配置里的 "center": true 只按工作区摆，这里再按整屏修正一次；摆位失败不拦启动。
                if let Err(e) = window::center_on_screen(&main_window) {
                    eprintln!("主窗口未能按整屏居中，沿用 Tauri 的摆放：{e}");
                }
                if !launched_at_login {
                    if let Err(e) = main_window.show() {
                        eprintln!("显示主窗口失败：{e}");
                    }
                }
            }
            let app_state = app.state::<state::AppState>();
            // 后台线程只做事后备份/同步，不阻塞启动；索引被污染也不影响它们启动。
            if let Some(rx) = app_state.take_git_rx() {
                services::git_sync::spawn_worker(app.handle().clone(), rx);
            }
            services::backup::spawn_periodic(app.handle().clone());
            services::backup::spawn_change_worker(app.handle().clone());
            let Ok(mut index) = app_state.index.lock() else {
                eprintln!("跳过漂移检查：index 锁已被 panic 污染，请用面板上的「重新检查」");
                return Ok(());
            };
            match services::drift::rescan(&app_state.store, &mut index) {
                Ok(records) if !records.is_empty() => eprintln!(
                    "检测到 {} 处落盘漂移，请在面板里逐条选择「采纳磁盘」或「重刷真源」",
                    records.len()
                ),
                Ok(_) => {}
                Err(error) => eprintln!("启动时的漂移检查失败：{error}"),
            }
            // 同步只搬真源与启用矩阵；这里按矩阵把本机缺失的落点补齐，
            // 让「A 机勾选过」在 B 机落地。失败只提示，不拦启动。
            match services::reconcile::reconcile_and_store(&app_state, &mut index) {
                Ok(report) => {
                    if report.has_work() {
                        eprintln!(
                            "跨机同步对账：补齐 {} 项，待处理 {} 项",
                            report.deployed.len(),
                            report.blocked.len() + report.failed.len()
                        );
                        let _ = app.emit("reconcile-finished", report);
                    }
                }
                Err(error) => eprintln!("启动时的跨机同步对账失败：{error}"),
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ping,
            commands::agents::activate_prompt,
            commands::agents::check_agent_versions,
            commands::agents::deactivate_prompt,
            commands::agents::list_agents,
            commands::agents::open_prompt_target,
            commands::agents::read_prompt_target,
            commands::agents::set_mcp_enabled,
            commands::agents::set_skill_enabled,
            commands::assets::list_assets,
            commands::assets::read_asset,
            commands::assets::write_asset,
            commands::assets::delete_asset,
            commands::assets::import_skill_dir,
            commands::backup::create_backup_snapshot,
            commands::backup::delete_backup_category,
            commands::backup::delete_backup_snapshot,
            commands::backup::get_backup_settings,
            commands::backup::get_backup_usage,
            commands::backup::list_backup_snapshots,
            commands::backup::rename_backup_snapshot,
            commands::backup::restore_backup_snapshot,
            commands::backup::reveal_backup_location,
            commands::backup::set_backup_settings,
            commands::cloud::cloud_restore_latest,
            commands::cloud::cloud_upload_now,
            commands::cloud::export_webdav_accounts,
            commands::cloud::get_cloud_settings,
            commands::cloud::get_cloud_status,
            commands::cloud::get_cloud_status_cached,
            commands::cloud::import_webdav_accounts,
            commands::cloud::preview_webdav_accounts_import,
            commands::cloud::set_active_webdav_account,
            commands::cloud::set_cloud_settings,
            commands::cloud::test_cloud_connection,
            commands::commands::scan_commands,
            commands::commands::scan_unmanaged_commands,
            commands::commands::import_unmanaged_commands,
            commands::commands::set_command_enabled,
            commands::drift::list_drifts,
            commands::drift::rescan_drift,
            commands::drift::resolve_drift,
            commands::hooks::foreign_hook_count,
            commands::hooks::hooks_gate_status,
            commands::pi::delete_pi_prompt_file,
            commands::pi::delete_pi_prompt_template,
            commands::pi::list_pi_prompt_templates,
            commands::pi::read_pi_prompt_file,
            commands::pi::replace_pi_prompt_file,
            commands::reconcile::get_reconcile_report,
            commands::pi::save_pi_prompt_template,
            commands::hooks::set_hook_enabled,
            commands::git::get_git_status,
            commands::git::git_commit_now,
            commands::git::git_init,
            commands::git::git_list_commits,
            commands::git::git_pull_now,
            commands::git::git_push_now,
            commands::git::git_resolve_conflict,
            commands::git::git_restore_commit,
            commands::git::git_set_remote,
            commands::git::git_verify_remote,
            commands::import::import_apply,
            commands::import::import_preview,
            commands::import::revert_last,
            commands::rules::scan_rules,
            commands::rules::set_rule_enabled,
            commands::sessions::export_session_markdown,
            commands::sessions::get_session,
            commands::sessions::list_sessions,
            commands::sessions::scan_sessions,
            commands::sessions::search_in_session,
            commands::sessions::search_sessions,
            commands::sessions::session_providers,
            commands::sessions::session_resume,
            commands::skills::check_skill_updates,
            commands::skills::discard_unmanaged_skills,
            commands::skills::discover_available_skills,
            commands::skills::get_skill_repos,
            commands::skills::install_discovered_skill,
            commands::skills::install_skill,
            commands::skills::import_unmanaged_skills,
            commands::skills::list_skills_sh_trending,
            commands::skills::open_external_url,
            commands::skills::preview_skill_source,
            commands::skills::repair_skill_deployments,
            commands::skills::scan_unmanaged_skills,
            commands::skills::search_skills_sh,
            commands::skills::set_skill_repos,
            commands::skills::set_skills_enabled,
            commands::skills::skill_usage_stats,
            commands::skills::uninstall_skills,
            commands::skills::update_skills,
            commands::skills::verify_skill_deployments,
            commands::projects::add_project,
            commands::projects::adopt_project_skill,
            commands::projects::check_project_skill_updates,
            commands::projects::create_project_skill,
            commands::projects::import_project_skill_dir,
            commands::projects::install_discovered_project_skill,
            commands::projects::install_project_skill,
            commands::projects::list_project_skills,
            commands::projects::list_projects,
            commands::projects::migrate_project_skills,
            commands::projects::read_project_skill_body,
            commands::projects::remove_project,
            commands::projects::remove_project_skill_copy,
            commands::projects::resolve_project_layout,
            commands::projects::reveal_project_folder,
            commands::projects::set_project_auto_sync,
            commands::projects::set_project_skill_targets,
            commands::projects::sync_project_skills,
            commands::projects::uninstall_project_skill,
            commands::projects::update_project_skills,
            commands::projects::touch_project,
            commands::projects::write_project_skill_body,
            commands::subagents::scan_subagents,
            commands::subagents::set_subagent_enabled,
            commands::plugins::add_claude_plugin_marketplace,
            commands::plugins::check_claude_plugin_updates,
            commands::plugins::install_claude_plugin,
            commands::plugins::list_claude_plugin_marketplaces,
            commands::plugins::list_claude_plugins,
            commands::plugins::refresh_claude_plugin_marketplaces,
            commands::plugins::remove_claude_plugin_marketplace,
            commands::plugins::reveal_claude_marketplace_location,
            commands::plugins::reveal_claude_plugin_location,
            commands::plugins::set_claude_plugin_enabled,
            commands::plugins::uninstall_claude_plugin,
            commands::plugins::update_claude_plugin,
            commands::settings::get_settings,
            commands::settings::get_autostart,
            commands::settings::get_proxy_settings,
            commands::settings::scan_local_proxies,
            commands::settings::set_agent_order,
            commands::settings::set_autostart,
            commands::settings::set_auto_update,
            commands::settings::set_close_to_tray,
            commands::settings::set_enabled_agents,
            commands::settings::set_proxy_settings,
            commands::settings::set_store_root,
            commands::settings::set_theme,
            commands::settings::test_proxy_settings,
            commands::updater::check_app_update,
            commands::updater::install_app_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    #[test]
    fn ping_returns_pong() {
        assert_eq!(super::ping(), "pong");
    }
}
