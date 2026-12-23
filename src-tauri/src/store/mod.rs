pub mod atomic;
mod file_lock;
pub mod project_checks;
pub mod projects;
pub mod secrets;
pub(crate) mod skill_tree;

use crate::domain::AssetType;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) use file_lock::{retry_file_busy, take_released_apps};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("非法资产 ID：{0}")]
    InvalidId(String),
    #[error("暂不支持该资产类型的文件写入：{0:?}")]
    Unsupported(AssetType),
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

/// Skill 整目录备份保留份数；只清理 `backups/skills` 子树，不碰其他资产备份。
pub const SKILL_BACKUP_KEEP: usize = 20;

impl Store {
    /// 在 root 下补齐真源目录布局，并把不可同步的条目合并进 .gitignore。
    ///
    /// `local/projects/` 是项目级真源与台账的落点，靠 `local/` 这一行保持**不被同步**；
    /// 拉取或恢复带回旧版 .gitignore 时，`git_sync::ensure_layout` 会重新走这个函数补回来。
    pub fn init(root: PathBuf) -> Result<Self, StoreError> {
        for name in [
            "mcp",
            "skills",
            "prompts",
            "rules",
            "subagents",
            "hooks",
            "commands",
        ] {
            fs::create_dir_all(root.join("assets").join(name))?;
        }
        for name in [
            "agents",
            "local/agents",
            "local/projects",
            "state",
            "state/staging",
            "backups",
            "logs",
        ] {
            fs::create_dir_all(root.join(name))?;
        }
        let ignore = root.join(".gitignore");
        let required = [
            "index.db",
            "index.db-*",
            "secrets.local.json",
            "local/",
            "backups/",
            "logs/",
            "state/",
        ];
        let existing = fs::read_to_string(&ignore).unwrap_or_default();
        let mut content = existing.clone();
        for line in required {
            if !existing.lines().any(|l| l.trim() == line) {
                if !content.is_empty() && !content.ends_with('\n') {
                    content.push('\n');
                }
                content.push_str(line);
                content.push('\n');
            }
        }
        fs::write(&ignore, content)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn asset_dir(&self, asset_type: AssetType) -> PathBuf {
        self.root.join("assets").join(asset_type.dir_name())
    }

    /// `agents/<id>.json`（启用矩阵）的路径。id 只来自内置注册表，不是用户输入。
    pub fn agent_config_path(&self, agent_id: &str) -> PathBuf {
        self.root.join("agents").join(format!("{agent_id}.json"))
    }

    /// `<storeRoot>/local/projects/`：各项目真源与台账的公共父目录。
    /// 刻意放在 `local/` 子树下 —— `.gitignore` 必需条目覆盖它，
    /// `backup::collect_files` 又是白名单收集，所以这份真源不参与任何跨设备同步。
    pub fn projects_root(&self) -> PathBuf {
        self.root.join("local").join("projects")
    }

    /// 单个项目的数据目录。项目 ID 由我们自己生成，仍过一遍 ID 安全，
    /// 免得哪天把外部字符串当 id 传进来就变成路径穿越。
    pub fn project_dir(&self, project_id: &str) -> Result<PathBuf, StoreError> {
        if !is_safe_id(project_id) {
            return Err(StoreError::InvalidId(project_id.to_string()));
        }
        Ok(self.projects_root().join(project_id))
    }

    /// `backups/projects/<project-id>/<timestamp>`：一次项目级操作的备份根。
    /// 槽位名由调用方在其下再分（`canonical/`、`ledger/`、`<dir-key>/`、`legacy/`）。
    pub fn project_backup_dir(&self, project_id: &str, timestamp: i64) -> Result<PathBuf, StoreError> {
        Ok(self
            .root
            .join("backups")
            .join("projects")
            .join(project_id)
            .join(timestamp.to_string()))
    }

    pub fn entry_path(&self, asset_type: AssetType, id: &str) -> Result<PathBuf, StoreError> {
        if !is_safe_id(id) {
            return Err(StoreError::InvalidId(id.to_string()));
        }
        let base = self.asset_dir(asset_type);
        Ok(match asset_type.file_extension() {
            Some(ext) => base.join(format!("{id}.{ext}")),
            None => base.join(id),
        })
    }

    pub fn write(&self, asset_type: AssetType, id: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.entry_path(asset_type, id)?;
        // skill 是目录资产：写的是 <id>/SKILL.md，辅助文件保持不动。
        let path = if asset_type == AssetType::Skill {
            fs::create_dir_all(&path)?;
            path.join("SKILL.md")
        } else {
            path
        };
        atomic::write_atomic(&path, bytes)?;
        crate::change_signal::notify();
        Ok(())
    }

    pub fn read(&self, asset_type: AssetType, id: &str) -> Result<Vec<u8>, StoreError> {
        let path = self.entry_path(asset_type, id)?;
        Ok(fs::read(path)?)
    }

    pub fn delete(&self, asset_type: AssetType, id: &str) -> Result<bool, StoreError> {
        let path = self.entry_path(asset_type, id)?;
        if !path.exists() {
            return Ok(false);
        }
        if path.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
        crate::change_signal::notify();
        Ok(true)
    }

    pub fn list_ids(&self, asset_type: AssetType) -> Result<Vec<String>, StoreError> {
        let dir = self.asset_dir(asset_type);
        let mut ids = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().to_string();
            let id = match asset_type.file_extension() {
                Some(ext) => {
                    if !file_type.is_file() {
                        continue;
                    }
                    match name.strip_suffix(&format!(".{ext}")) {
                        Some(stem) => stem.to_string(),
                        None => continue,
                    }
                }
                None => {
                    if !file_type.is_dir() {
                        continue;
                    }
                    name
                }
            };
            ids.push(id);
        }
        ids.sort();
        Ok(ids)
    }

    /// 把当前内容复制到 backups/<时间戳>/<类型>/<文件名>，返回备份路径。
    pub fn backup(&self, asset_type: AssetType, id: &str) -> Result<Option<PathBuf>, StoreError> {
        let source = self.entry_path(asset_type, id)?;
        if !source.exists() {
            return Ok(None);
        }
        let stamp = chrono::Utc::now().timestamp_millis();
        let target = self
            .root
            .join("backups")
            .join(stamp.to_string())
            .join(asset_type.dir_name())
            .join(source.file_name().unwrap_or_default());
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if source.is_dir() {
            copy_dir(&source, &target)?;
        } else {
            fs::copy(&source, &target)?;
        }
        Ok(Some(target))
    }

    /// Skill 的整目录备份，落到 `backups/skills/<毫秒>_<id>/`。
    /// 同一毫秒内重复备份时追加序号，绝不覆盖已有备份。
    pub fn backup_skill(&self, id: &str) -> Result<Option<PathBuf>, StoreError> {
        let source = self.entry_path(AssetType::Skill, id)?;
        if !source.exists() {
            return Ok(None);
        }
        let base = self.root.join("backups").join("skills");
        fs::create_dir_all(&base)?;
        let stamp = chrono::Utc::now().timestamp_millis();
        let mut target = base.join(format!("{stamp}_{id}"));
        let mut suffix = 1;
        while target.exists() {
            suffix += 1;
            target = base.join(format!("{stamp}_{id}_{suffix}"));
        }
        copy_dir(&source, &target)?;
        // 备份成功后尽力清理；清理失败不能把已经成功的备份报成失败。
        let _ = self.prune_skill_backups(SKILL_BACKUP_KEEP);
        Ok(Some(target))
    }

    /// 接管 agent 目录里那份**外来** skill 前的整份留底，落 `backups/skills/<毫秒>_adopt_<agent>_<目录名>/`。
    ///
    /// 与 `backup_skill` 共用一棵树和同一保留策略：接管成功后原字节已经在真源里
    /// 并逐字节核对过，这份只是冗余，被 `SKILL_BACKUP_KEEP` 挤掉可接受；
    /// 接管中途失败走的是原位还原，不依赖这里。
    pub fn backup_adopted(&self, agent_id: &str, source: &Path) -> Result<PathBuf, StoreError> {
        if !is_safe_id(agent_id) {
            return Err(StoreError::InvalidId(agent_id.to_string()));
        }
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| *name != "." && *name != "..")
            .ok_or_else(|| StoreError::InvalidId(source.display().to_string()))?;
        if !source.is_dir() {
            return Err(StoreError::Io(std::io::Error::other(format!(
                "要留底的目录不存在：{name}"
            ))));
        }
        let base = self.root.join("backups").join("skills");
        fs::create_dir_all(&base)?;
        let stamp = chrono::Utc::now().timestamp_millis();
        let label = format!("{stamp}_adopt_{agent_id}_{name}");
        let mut target = base.join(&label);
        let mut suffix = 1;
        while target.exists() {
            suffix += 1;
            target = base.join(format!("{label}_{suffix}"));
        }
        copy_dir(source, &target)?;
        let _ = self.prune_skill_backups(SKILL_BACKUP_KEEP);
        Ok(target)
    }

    /// 只保留最近 `keep` 份 skill 备份，返回删除的份数。
    pub fn prune_skill_backups(&self, keep: usize) -> Result<usize, StoreError> {
        let base = self.root.join("backups").join("skills");
        if !base.is_dir() {
            return Ok(0);
        }
        let mut entries = fs::read_dir(&base)?
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect::<Vec<_>>();
        // 目录名以 13 位毫秒时间戳开头，按名称排序即按时间排序。
        entries.sort();
        let excess = entries.len().saturating_sub(keep);
        let mut removed = 0;
        for name in entries.into_iter().take(excess) {
            fs::remove_dir_all(base.join(name))?;
            removed += 1;
        }
        Ok(removed)
    }

    /// 来源安装/更新的暂存区，必须与真源在同一卷上，rename 才是原子的。
    pub fn staging_dir(&self) -> PathBuf {
        self.root.join("state").join("staging")
    }

    /// 清理超过 `max_age` 的暂存目录，返回删除的目录数。
    /// 目录名里的毫秒时间戳优先（可测试、不受复制操作影响 mtime 的干扰）。
    pub fn cleanup_staging(&self, max_age: std::time::Duration) -> Result<usize, StoreError> {
        let root = self.staging_dir();
        if !root.is_dir() {
            return Ok(0);
        }
        let now = std::time::SystemTime::now();
        let max_age_ms = max_age.as_millis() as i64;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut removed = 0;
        for entry in fs::read_dir(&root)?.filter_map(Result::ok) {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let created_at = staging_timestamp(&name).unwrap_or_else(|| {
                entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .map(|age| now_ms - age.as_millis() as i64)
                    .unwrap_or(now_ms)
            });
            if now_ms.saturating_sub(created_at) >= max_age_ms {
                fs::remove_dir_all(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// ID 直接参与文件名拼接，因此只允许 slug 字符，且排除 . / ..
pub(crate) fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 暂存目录名像 `preview-1700000000000-3` / `install-1700000000000-3`，
/// 取第一个能解析成毫秒时间戳的段。
fn staging_timestamp(name: &str) -> Option<i64> {
    name.split('-')
        .filter_map(|part| part.parse::<i64>().ok())
        .find(|value| *value > 1_000_000_000_000)
}

/// 按跨机可移植口径复制目录：遵循技能自带 `.gitignore`，跳过链接与生成物。
pub(crate) fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    retry_file_busy(&[to], || fs::create_dir_all(to))?;
    let walker = skill_tree::skill_walker(from, false);
    for entry in walker.build() {
        let entry = entry.map_err(|error| std::io::Error::other(error.to_string()))?;
        let path = entry.path();
        let relative = match path.strip_prefix(from) {
            Ok(relative) if !relative.as_os_str().is_empty() => relative,
            _ => continue,
        };
        let target = to.join(relative);
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            retry_file_busy(&[&target], || fs::create_dir_all(&target))?;
        } else if file_type.is_file() {
            if let Some(parent) = target.parent() {
                retry_file_busy(&[parent], || fs::create_dir_all(parent))?;
            }
            retry_file_busy(&[path, &target], || fs::copy(path, &target))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AssetType;
    use tempfile::tempdir;

    #[test]
    fn init_creates_layout_and_gitignore() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "node_modules/\n").unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        for name in [
            "mcp",
            "skills",
            "prompts",
            "rules",
            "subagents",
            "hooks",
            "commands",
        ] {
            assert!(store.root().join("assets").join(name).is_dir());
        }
        let ignore = std::fs::read_to_string(store.root().join(".gitignore")).unwrap();
        assert!(ignore.contains("node_modules/"));
        assert!(ignore.contains("index.db"));
        assert!(ignore.contains("local/"));
        assert!(ignore.contains("secrets.local.json"));
    }

    #[test]
    fn write_read_delete_roundtrip() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        store
            .write(AssetType::Mcp, "pw", b"{\"id\":\"pw\"}")
            .unwrap();
        assert_eq!(
            store.read(AssetType::Mcp, "pw").unwrap(),
            b"{\"id\":\"pw\"}"
        );
        assert_eq!(store.list_ids(AssetType::Mcp).unwrap(), vec!["pw"]);
        assert!(store.delete(AssetType::Mcp, "pw").unwrap());
        assert!(!store.read(AssetType::Mcp, "pw").is_ok());
    }

    #[test]
    fn rejects_unsafe_ids() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        for id in ["../evil", "a/b", "", ".."] {
            assert!(store.entry_path(AssetType::Mcp, id).is_err(), "id={id}");
        }
    }

    #[test]
    fn overwrite_replaces_content_without_temp_files() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        store.write(AssetType::Mcp, "pw", b"one").unwrap();
        store.write(AssetType::Mcp, "pw", b"two").unwrap();
        assert_eq!(store.read(AssetType::Mcp, "pw").unwrap(), b"two");
        let leftovers: Vec<_> = std::fs::read_dir(store.asset_dir(AssetType::Mcp))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn backup_preserves_previous_content() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        store.write(AssetType::Mcp, "pw", b"one").unwrap();
        let backup = store.backup(AssetType::Mcp, "pw").unwrap().unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), b"one");
    }

    #[test]
    fn skill_backups_keep_twenty_and_leave_other_backups_alone() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        let skill = store.asset_dir(AssetType::Skill).join("demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "v0\n").unwrap();

        let other = store.root().join("backups/other/keep");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("note"), "别动").unwrap();

        for version in 1..=22 {
            std::fs::write(skill.join("SKILL.md"), format!("v{version}\n")).unwrap();
            store.backup_skill("demo").unwrap().unwrap();
        }

        let mut backups = std::fs::read_dir(store.root().join("backups/skills"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect::<Vec<_>>();
        backups.sort();
        assert_eq!(backups.len(), SKILL_BACKUP_KEEP);
        assert!(
            std::fs::read(other.join("note")).is_ok(),
            "只清理 backups/skills，别的资产备份不能碰"
        );
    }

    #[test]
    fn copy_dir_skips_node_modules_and_gitignored_artifacts() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("skill");
        let target = dir.path().join("copy");
        std::fs::create_dir_all(source.join("workbench/node_modules/pkg")).unwrap();
        std::fs::create_dir_all(source.join("workbench/dist")).unwrap();
        std::fs::write(source.join("SKILL.md"), "# demo\n").unwrap();
        std::fs::write(source.join("workbench/package.json"), "{}\n").unwrap();
        std::fs::write(source.join("workbench/.gitignore"), "dist/\n").unwrap();
        std::fs::write(source.join("workbench/src.ts"), "src").unwrap();
        std::fs::write(source.join("workbench/node_modules/pkg/index.js"), "dep").unwrap();
        std::fs::write(source.join("workbench/dist/bundle.js"), "built").unwrap();

        copy_dir(&source, &target).unwrap();
        assert!(target.join("SKILL.md").is_file());
        assert!(target.join("workbench/package.json").is_file());
        assert!(target.join("workbench/src.ts").is_file());
        assert!(!target.join("workbench/node_modules").exists());
        assert!(!target.join("workbench/dist").exists());
    }

    #[cfg(windows)]
    #[test]
    fn copy_dir_skips_junctions_without_following_them() {
        let dir = tempdir().unwrap();
        let external = dir.path().join("external");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("secret.txt"), "外").unwrap();
        let source = dir.path().join("skill");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("SKILL.md"), "# demo\n").unwrap();
        let link = source.join("workbench");
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy().replace('/', "\\"),
                &external.to_string_lossy().replace('/', "\\"),
            ])
            .output()
            .unwrap();
        if !status.status.success() {
            return;
        }

        let target = dir.path().join("copy");
        copy_dir(&source, &target).unwrap();
        assert!(target.join("SKILL.md").is_file());
        assert!(!target.join("workbench").exists());
        assert!(!target.join("workbench/secret.txt").exists());
    }

    #[test]
    fn staging_cleanup_removes_only_expired_directories() {
        let dir = tempdir().unwrap();
        let store = Store::init(dir.path().to_path_buf()).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let stale = store.staging_dir().join("preview-1700000000000-1");
        let fresh = store.staging_dir().join(format!("preview-{now}-2"));
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::create_dir_all(&fresh).unwrap();

        let removed = store
            .cleanup_staging(std::time::Duration::from_secs(24 * 3600))
            .unwrap();
        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(fresh.exists());
    }

}
