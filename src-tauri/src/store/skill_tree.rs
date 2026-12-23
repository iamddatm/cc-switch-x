//! Skill 目录「可移植内容」的统一口径：备份、复制与哈希共用。
//!
//! 依赖与构建产物可由目标机按 README 重装/重新生成，且可能带平台相关二进制，
//! 跨机恢复时一律跳过；链接（含 Windows junction）指向 store 外部，既不跟随也不复制。
//! 技能自带的 `.gitignore`（含子目录）与通用垃圾都按「一次全新安装」处理。

use ignore::WalkBuilder;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 按「一次全新安装」口径遍历技能目录：遵循自带 `.gitignore`，跳过链接与生成物。
///
/// `hidden` 为 `true` 时跳过点开头条目（哈希沿用旧口径，不把 `.meta.json` 算进去）；
/// 为 `false` 时保留隐藏文件（备份与复制需要带上 `.meta.json`、`.gitignore`）。
pub(crate) fn skill_walker(root: &Path, hidden: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(hidden)
        // 只看技能目录自身的 ignore 文件，不借用 store 根或全局规则。
        .parents(false)
        .ignore(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false)
        // 技能目录通常没有 .git，仍要按 .gitignore 过滤。
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| !skip_skill_entry(entry.path()));
    builder
}

/// 技能目录里任何技能都不该分发的条目。
///
/// `node_modules` 只在旁边有 `package.json` 时跳过：能重装才算生成物，
/// 否则可能是技能有意随包提交的依赖。链接同样跳过：不跟随就不会把 store 外部
/// 内容拷进来，也避免 Windows 上对目录链接调用 `fs::copy` 报拒绝访问后被误判成文件占用。
pub(crate) fn skip_skill_entry(path: &Path) -> bool {
    if crate::adapters::skills::is_link(path) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    if name == ".git" || name == "__pycache__" {
        return true;
    }
    if name == "node_modules" {
        return path
            .parent()
            .is_some_and(|parent| parent.join("package.json").is_file());
    }
    matches!(name, ".DS_Store" | "Thumbs.db") || name.ends_with(".pyc")
}

/// 一次迁出的结果：迁出根目录与原始路径映射，替换失败时据此原路放回。
pub(crate) struct Evacuation {
    dest_root: PathBuf,
    moved: Vec<(PathBuf, PathBuf)>,
}

impl Evacuation {
    pub(crate) fn dest_root(&self) -> &Path {
        &self.dest_root
    }

    /// 替换没有成功时把迁出的内容放回原目录（尽力恢复，全部放回后才清理空目录）。
    pub(crate) fn restore(self) -> std::io::Result<()> {
        let mut first_error = None;
        for (original, dest) in self.moved.iter().rev() {
            let result = original
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| fs::rename(dest, original));
            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        if first_error.is_none() {
            let _ = fs::remove_dir_all(&self.dest_root);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// 把技能目录里跨机口径会跳过的本地内容（被 `.gitignore` 忽略的依赖/产物、
/// 本机链接等）整棵迁到 `dest_root/<相对路径>`，保留原目录结构；
/// 纯垃圾随旧目录一起删除，不迁出。
///
/// 返回 `Ok(None)` 表示没有需要迁出的内容。
pub(crate) fn evacuate_local_entries(
    root: &Path,
    dest_root: &Path,
) -> std::io::Result<Option<Evacuation>> {
    let mut keep = HashSet::new();
    for entry in skill_walker(root, false).build() {
        let entry = entry.map_err(|error| std::io::Error::other(error.to_string()))?;
        if let Ok(relative) = entry.path().strip_prefix(root) {
            if !relative.as_os_str().is_empty() {
                keep.insert(relative.to_path_buf());
            }
        }
    }
    let mut moved = Vec::new();
    match collect_local_entries(root, root, &keep, dest_root, &mut moved) {
        Ok(()) if moved.is_empty() => Ok(None),
        Ok(()) => Ok(Some(Evacuation {
            dest_root: dest_root.to_path_buf(),
            moved,
        })),
        Err(error) => {
            // 迁出中途失败：把已迁走的放回原位再报错。
            let evacuation = Evacuation {
                dest_root: dest_root.to_path_buf(),
                moved,
            };
            let _ = evacuation.restore();
            Err(error)
        }
    }
}

fn collect_local_entries(
    root: &Path,
    dir: &Path,
    keep: &HashSet<PathBuf>,
    dest_root: &Path,
    moved: &mut Vec<(PathBuf, PathBuf)>,
) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if keep.contains(&relative) {
            if entry.file_type()?.is_dir() {
                collect_local_entries(root, &path, keep, dest_root, moved)?;
            }
            continue;
        }
        if discard_local_entry(&path) {
            continue;
        }
        let dest = dest_root.join(&relative);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&path, &dest)?;
        moved.push((path, dest));
    }
    Ok(())
}

/// 纯垃圾：随旧目录一起删掉，不费劲迁出。
fn discard_local_entry(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    if name == ".git" || name == "__pycache__" {
        return true;
    }
    matches!(name, ".DS_Store" | "Thumbs.db") || name.ends_with(".pyc")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn evacuate_moves_gitignored_and_dependency_entries_out() {
        let dir = tempdir().unwrap();
        let skill = dir.path().join("skill");
        fs::create_dir_all(skill.join("workbench/node_modules/pkg")).unwrap();
        fs::create_dir_all(skill.join("workbench/dist")).unwrap();
        fs::write(skill.join("SKILL.md"), "# demo\n").unwrap();
        fs::write(skill.join("workbench/package.json"), "{}\n").unwrap();
        fs::write(skill.join("workbench/.gitignore"), "dist/\n").unwrap();
        fs::write(skill.join("workbench/src.ts"), "src").unwrap();
        fs::write(skill.join("workbench/node_modules/pkg/index.js"), "dep").unwrap();
        fs::write(skill.join("workbench/dist/bundle.js"), "built").unwrap();
        fs::write(skill.join(".DS_Store"), "junk").unwrap();

        let dest = dir.path().join("local/out");
        let evacuation = evacuate_local_entries(&skill, &dest).unwrap().unwrap();
        assert!(skill.join("SKILL.md").is_file());
        assert!(skill.join("workbench/src.ts").is_file());
        assert!(skill.join("workbench/package.json").is_file());
        assert!(!skill.join("workbench/node_modules").exists());
        assert!(!skill.join("workbench/dist").exists());
        assert!(dest.join("workbench/node_modules/pkg/index.js").is_file());
        assert!(dest.join("workbench/dist/bundle.js").is_file());
        assert!(!dest.join(".DS_Store").exists(), "纯垃圾不迁出");
        assert_eq!(evacuation.dest_root(), dest);

        evacuation.restore().unwrap();
        assert!(skill.join("workbench/node_modules/pkg/index.js").is_file());
        assert!(skill.join("workbench/dist/bundle.js").is_file());
        assert!(!dest.exists());
    }

    #[cfg(windows)]
    #[test]
    fn evacuate_moves_junctions_without_touching_targets() {
        let dir = tempdir().unwrap();
        let external = dir.path().join("external");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("keep.txt"), "外部").unwrap();
        let skill = dir.path().join("skill");
        fs::create_dir_all(skill.join("workbench")).unwrap();
        fs::write(skill.join("SKILL.md"), "# demo\n").unwrap();
        let link = skill.join("workbench/proj");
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

        let dest = dir.path().join("local/out");
        let evacuation = evacuate_local_entries(&skill, &dest).unwrap().unwrap();
        assert!(!skill.join("workbench/proj").exists());
        assert!(crate::adapters::skills::is_link(&dest.join("workbench/proj")));
        assert!(external.join("keep.txt").is_file(), "不能动到链接目标");

        evacuation.restore().unwrap();
        assert!(crate::adapters::skills::is_link(&skill.join("workbench/proj")));
        assert!(external.join("keep.txt").is_file());
    }
}
