//! 跨机同步后的本机对账（目标状态收敛）。
//!
//! 同步只搬运真源与启用矩阵；`~/.claude/...` 这些落点是每台机器本地的副作用。
//! 对账读矩阵里已启用的整文件资产（Command / Rule / Subagent），在本机落点缺失时
//! 补写，让「A 机勾选过」在 B 机落地。纪律：
//! - 只补缺失，不覆盖已有内容（不同内容只报告，交给漂移裁决）；
//! - 只动 `switchable()` 且已检测的 agent；不创建工具目录；
//! - 不自动取消勾选、不删除任何文件。

use crate::adapters::{commands, rules, subagents, Deployed};
use crate::domain::agent::{builtin_agents, AgentDescriptor, AssetKind};
use crate::domain::AssetType;
use crate::error::AppError;
use crate::index::Index;
use crate::services::{agents, drift};
use crate::store::Store;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// 对账补写成功的一条落盘。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileItem {
    pub agent_id: String,
    pub asset_type: AssetType,
    pub asset_id: String,
    pub path: PathBuf,
}

/// 没动的一条，附原因。blocked / skipped / failed 共用同一形状。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileNote {
    pub agent_id: String,
    pub asset_type: AssetType,
    pub asset_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    /// 按同步来的启用矩阵补齐的落点。
    pub deployed: Vec<ReconcileItem>,
    /// 落点已有内容（或外来内容）：只报告，不自动覆盖。
    pub blocked: Vec<ReconcileNote>,
    /// 没检查：agent 未检测、能力未实测、真源已删除。
    pub skipped: Vec<ReconcileNote>,
    /// 写入失败，原因原样带出。
    pub failed: Vec<ReconcileNote>,
    pub checked_at: i64,
}

impl ReconcileReport {
    /// 有需要告诉用户的结果（被跳过的不算：用户没装那个工具时提示只会添乱）。
    pub fn has_work(&self) -> bool {
        !self.deployed.is_empty() || !self.blocked.is_empty() || !self.failed.is_empty()
    }
}

fn asset_type_of(kind: AssetKind) -> AssetType {
    match kind {
        AssetKind::Command => AssetType::Command,
        AssetKind::Rule => AssetType::Rule,
        AssetKind::Subagent => AssetType::Subagent,
        _ => AssetType::Command,
    }
}

fn note(agent_id: &str, asset_type: AssetType, asset_id: &str, reason: &str) -> ReconcileNote {
    ReconcileNote {
        agent_id: agent_id.to_string(),
        asset_type,
        asset_id: asset_id.to_string(),
        reason: reason.to_string(),
    }
}

fn read_canonical(
    store: &Store,
    asset_type: AssetType,
    id: &str,
) -> Result<Option<String>, AppError> {
    match store.read(asset_type, id) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes).map_err(|_| {
            AppError::InvalidInput(format!("真源里的 {id} 不是 UTF-8"))
        })?)),
        Err(crate::store::StoreError::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(None)
        }
        Err(other) => Err(other.into()),
    }
}

fn target_path(
    agent: &AgentDescriptor,
    kind: AssetKind,
    id: &str,
    home: &Path,
    base_override: Option<&Path>,
) -> Result<PathBuf, AppError> {
    match kind {
        AssetKind::Command => commands::target_path(agent, id, home, base_override),
        AssetKind::Rule => rules::target_path(agent, id, home, base_override),
        AssetKind::Subagent => subagents::target_path(agent, id, home, base_override),
        _ => Err(AppError::Unsupported(format!(
            "{} 不支持同步后自动补齐",
            kind.snake_name()
        ))),
    }
}

fn deploy(
    store: &Store,
    index: &mut Index,
    agent: &AgentDescriptor,
    kind: AssetKind,
    id: &str,
    home: &Path,
    base_override: Option<&Path>,
) -> Result<Deployed, AppError> {
    match kind {
        AssetKind::Command => commands::deploy(store, index, agent, id, home, base_override),
        AssetKind::Rule => rules::deploy(store, index, agent, id, home, base_override),
        AssetKind::Subagent => subagents::deploy(store, index, agent, id, home, base_override),
        _ => Err(AppError::Unsupported(format!(
            "{} 不支持同步后自动补齐",
            kind.snake_name()
        ))),
    }
}

/// 落点已存在时的结论：`None` 表示与真源一致、无需动作；`Some(原因)` 是只报告不覆盖。
fn existing_verdict(
    agent: &AgentDescriptor,
    kind: AssetKind,
    id: &str,
    disk: &[u8],
    canonical: &str,
) -> Option<&'static str> {
    let Ok(disk_text) = std::str::from_utf8(disk) else {
        return Some("落点内容不是 UTF-8，未自动覆盖");
    };
    match drift::matches_canonical(agent, kind, id, disk_text, canonical) {
        Ok(true) => None,
        Ok(false) => Some("落点已存在且内容与真源不同，未自动覆盖"),
        Err(_) => Some("落点内容无法解析，未自动覆盖"),
    }
}

/// 执行对账并把结果记到 `AppState`；调用方负责在持有 index 锁时调用并广播结果。
pub fn reconcile_and_store(
    state: &crate::state::AppState,
    index: &mut Index,
) -> Result<ReconcileReport, AppError> {
    let report = reconcile(&state.store, index, &state.home)?;
    state.record_reconcile(report.clone());
    Ok(report)
}

/// 对账全量：按启用矩阵逐项检查，缺失的补写，其余只报告。**不删任何文件**。
pub fn reconcile(
    store: &Store,
    index: &mut Index,
    home: &Path,
) -> Result<ReconcileReport, AppError> {
    let mut report = ReconcileReport {
        checked_at: chrono::Utc::now().timestamp_millis(),
        ..ReconcileReport::default()
    };
    for agent in builtin_agents() {
        // 单个 agent 的矩阵/本机状态读坏了只跳过它：别让一处坏 JSON 挡住其他 agent 的对账。
        let Ok(matrix) = agents::read_matrix(store, &agent.id) else {
            eprintln!("跳过 {} 的同步对账：启用矩阵读取失败", agent.id);
            continue;
        };
        let Ok(local) = agents::load_state(store, &agent.id) else {
            eprintln!("跳过 {} 的同步对账：本机覆盖状态读取失败", agent.id);
            continue;
        };
        let base = local.base_override;
        let detected = agents::ensure_agent_detected(store, home, &agent.id).is_ok();

        for kind in [AssetKind::Command, AssetKind::Rule, AssetKind::Subagent] {
            if !agent.supported(kind) {
                continue;
            }
            let asset_type = asset_type_of(kind);
            let ids = matrix.enabled_for(asset_type);
            if ids.is_empty() {
                continue;
            }
            if !agent.switchable(kind) {
                for id in ids {
                    report.skipped.push(note(
                        &agent.id,
                        asset_type,
                        &id,
                        "落点未实测，不能自动写入",
                    ));
                }
                continue;
            }
            if !detected {
                for id in ids {
                    report.skipped.push(note(
                        &agent.id,
                        asset_type,
                        &id,
                        "配置目录不存在，未自动创建",
                    ));
                }
                continue;
            }

            for id in ids {
                let canonical = match read_canonical(store, asset_type, &id) {
                    Ok(Some(text)) => text,
                    Ok(None) => {
                        report.skipped.push(note(
                            &agent.id,
                            asset_type,
                            &id,
                            "真源里已没有这条资产",
                        ));
                        continue;
                    }
                    Err(error) => {
                        report
                            .failed
                            .push(note(&agent.id, asset_type, &id, &error.to_string()));
                        continue;
                    }
                };
                let path = match target_path(&agent, kind, &id, home, base.as_deref()) {
                    Ok(path) => path,
                    Err(error) => {
                        report
                            .failed
                            .push(note(&agent.id, asset_type, &id, &error.to_string()));
                        continue;
                    }
                };

                match std::fs::read(&path) {
                    Ok(disk) => {
                        if let Some(reason) = existing_verdict(&agent, kind, &id, &disk, &canonical)
                        {
                            report
                                .blocked
                                .push(note(&agent.id, asset_type, &id, reason));
                        }
                        continue;
                    }
                    // 读的瞬间被别人删掉：按缺失处理，交给 deploy 重写。
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        report
                            .failed
                            .push(note(&agent.id, asset_type, &id, &error.to_string()));
                        continue;
                    }
                }

                match deploy(store, index, &agent, kind, &id, home, base.as_deref()) {
                    Ok(Deployed::Written(applied)) => {
                        if applied.written > 0 {
                            report.deployed.push(ReconcileItem {
                                agent_id: agent.id.clone(),
                                asset_type,
                                asset_id: id,
                                path,
                            });
                        }
                    }
                    Ok(Deployed::Foreign) => report.blocked.push(note(
                        &agent.id,
                        asset_type,
                        &id,
                        "落点已有不是本工具写入的内容，未自动覆盖",
                    )),
                    Err(error) => {
                        report
                            .failed
                            .push(note(&agent.id, asset_type, &id, &error.to_string()))
                    }
                }
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::enablement::AgentEnablement;
    use tempfile::TempDir;

    struct Fixture {
        _dir: TempDir,
        store: Store,
        index: Index,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::init(dir.path().join("store")).unwrap();
        let index = Index::open(&dir.path().join("index.db")).unwrap();
        let home = dir.path().join("home");
        // Claude 的命令落点与配置根都在这里；检测门禁看配置根存在。
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        Fixture {
            _dir: dir,
            store,
            index,
            home,
        }
    }

    impl Fixture {
        fn enable(&self, asset_type: AssetType, id: &str) {
            let mut matrix = agents::read_matrix(&self.store, "claude").unwrap();
            matrix.enable(asset_type, id);
            std::fs::write(
                self.store.agent_config_path("claude"),
                serde_json::to_vec_pretty(&matrix).unwrap(),
            )
            .unwrap();
        }

        fn run(&mut self) -> ReconcileReport {
            reconcile(&self.store, &mut self.index, &self.home).unwrap()
        }

        fn command_path(&self, id: &str) -> PathBuf {
            self.home.join(".claude/commands").join(format!("{id}.md"))
        }
    }

    #[test]
    fn a_synced_enablement_fills_a_missing_landing() {
        let mut fx = fixture();
        let text = "---\ndescription: 审查\n---\n\n正文\n";
        fx.store
            .write(AssetType::Command, "review", text.as_bytes())
            .unwrap();
        fx.enable(AssetType::Command, "review");

        let report = fx.run();
        assert_eq!(report.deployed.len(), 1, "{report:?}");
        assert_eq!(
            std::fs::read_to_string(fx.command_path("review")).unwrap(),
            text,
            "落点内容必须与真源逐字一致"
        );

        // 再对一次账：已经落好，不再重复写。
        let again = fx.run();
        assert!(again.deployed.is_empty(), "{again:?}");
    }

    #[test]
    fn an_existing_different_landing_is_reported_not_overwritten() {
        let mut fx = fixture();
        fx.store
            .write(AssetType::Command, "review", "真源正文\n".as_bytes())
            .unwrap();
        fx.enable(AssetType::Command, "review");
        std::fs::create_dir_all(fx.command_path("review").parent().unwrap()).unwrap();
        std::fs::write(fx.command_path("review"), "用户手写\n").unwrap();

        let report = fx.run();
        assert!(report.deployed.is_empty(), "{report:?}");
        assert_eq!(report.blocked.len(), 1, "{report:?}");
        assert!(
            report.blocked[0].reason.contains("未自动覆盖"),
            "{:?}",
            report.blocked
        );
        assert_eq!(
            std::fs::read_to_string(fx.command_path("review")).unwrap(),
            "用户手写\n",
            "对账绝不覆盖已有内容"
        );
    }

    #[test]
    fn an_undetected_agent_is_skipped_and_its_config_root_is_not_created() {
        let mut fx = fixture();
        fx.store
            .write(AssetType::Command, "review", "正文\n".as_bytes())
            .unwrap();
        fx.enable(AssetType::Command, "review");
        std::fs::remove_dir_all(fx.home.join(".claude")).unwrap();

        let report = fx.run();
        assert!(report.deployed.is_empty(), "{report:?}");
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert!(
            !fx.home.join(".claude").exists(),
            "检测门禁：不能替用户创建工具目录"
        );
    }

    #[test]
    fn a_missing_canonical_asset_is_skipped() {
        let mut fx = fixture();
        fx.enable(AssetType::Command, "gone");

        let report = fx.run();
        assert!(report.deployed.is_empty(), "{report:?}");
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert!(report.skipped[0].reason.contains("真源"));
    }

    #[test]
    fn an_agent_without_the_landing_is_not_touched() {
        let mut fx = fixture();
        fx.store
            .write(AssetType::Command, "review", "正文\n".as_bytes())
            .unwrap();
        // Qoder CN 注册表里没有命令落点：不该出现任何记录。
        let mut matrix = AgentEnablement::default();
        matrix.enable(AssetType::Command, "review");
        std::fs::write(
            fx.store.agent_config_path("qoder-cn"),
            serde_json::to_vec_pretty(&matrix).unwrap(),
        )
        .unwrap();

        let report = fx.run();
        assert!(report.deployed.is_empty(), "{report:?}");
        assert!(report.blocked.is_empty(), "{report:?}");
        assert!(report.failed.is_empty(), "{report:?}");
        assert!(report.skipped.is_empty(), "{report:?}");
    }
}
