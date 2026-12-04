# 同步基线

每轮评估前先读这里，只处理基线之后的新内容。评估结束后更新本文件。

## 当前基线

| 项 | 值 |
|---|---|
| 参考仓库 | farion1231/cc-switch |
| 评估到 | v4.0.47（2026-12-02）+ 截至 2026-12-04 的提交 |
| 评估日期 | 2026-12-04 |
| 下次起点 | v4.0.48 及之后的 release / 提交 |

## 已落地

| 参考项 | 本项目改动 | 状态 |
|---|---|---|
| #10061 Skills 刷新前探测 commit | 新增 `net/git_ref.rs`、`RepoFetcher::probe/fetch_at`、发现缓存记录 `commitSha` | 已提交 `aa42156` |
| #10190 会话按归档状态筛选 | `SessionSummary.archived`、SessionsPanel 三态筛选 | 已提交 `e8dbf59` |
| #10020 配置读不出时保留原文件 | `settings::load_or_recover_from`，损坏文件改名 `.unreadable-<ts>` | 已提交 `91ce93e` |

## 用户明确不做

| 项 | 原因 |
|---|---|
| #10152 云备份加密 | 本项目云备份不含 secrets，用户判断收益不足 |

## 本次评估明确不适用

| 项 | 原因 |
|---|---|
| #10216 Skills 单格回滚 | 我们是后端整批原子回滚，属有意设计 |
| #10081 Windows junction | `adapters/skills.rs` 已有 symlink → junction → copy 降级 |
| #10295 BOM 配置读取 | `domain/frontmatter.rs` 已处理 |
| #10203 Markdown 图片标签 | `sessions/export.rs` 已有图片占位，且不内联 base64 |
| #10201 MCP 批量导入重试 | 我们没有「一次粘贴多个 server 写多个应用」的表单 |
| #8761 禁用文本选中 / 右键菜单 | 会妨碍会话阅读与复制 |
| 供应商路由、故障转移、聚合、额度、授权中心、托盘、onboarding、ZCode / Antigravity | 领域不同 |

## 待办提醒

- `skill_update.rs` 的更新检查仍每次下载整包，commit 探测可复用但尚未接入。
