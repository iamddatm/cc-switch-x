---
name: x-sync-reference
description: 同步参考实现 cc-switch（https://github.com/farion1231/cc-switch）的最新变更，逐项判断哪些值得移植、哪些不适用，并结合 cc-switch-x 的架构与硬约束给出改造方案，而不是照抄代码。当用户说「看看 cc-switch 最新更新」「同步参考实现」「参考仓库有什么可借鉴」「cc-switch 有没有新功能可以拿过来」「对比 farion1231/cc-switch」「参考实现又更新了」时使用。
---

# x-sync-reference

定期把参考实现 cc-switch 的更新过一遍，只取真正适配本项目的能力。

## 为什么不能照抄

两个项目解决的不是同一类问题：

- **cc-switch**：供应商 / 账号 / 额度切换器，核心是改各 agent 的供应商配置、路由请求、查额度。
- **cc-switch-x**：资产分发器，核心是用文本真源管理 MCP / Skills / Prompts / Rules / Subagents / Hooks / Commands，并分发到各 agent。

参考仓库的热更新大部分落在我们根本没有的领域。真正有价值的是它在交集问题上的**做法和边界处理**，不是代码。每一条都要先问「我们的用户是否有同样的问题」，再问「我们的架构允许怎么做」。

## 每次运行的流程

### 0. 读同步基线

先读 `sync-log.md`。里面记录了上次评估到的参考版本、已落地项、明确不做的项。只评估基线之后的新内容；没有基线就从最近 6 个 release 开始。不要让用户重复讨论已经否决过的项。

### 1. 拉取参考仓库更新

已在本机验证可用的命令：

```bash
gh auth status
gh api repos/farion1231/cc-switch/releases --jq '.[0:6][] | "===== \(.tag_name)\n\(.body)"'
gh api "repos/farion1231/cc-switch/commits?per_page=60" \
  --jq '.[] | "\(.sha[0:7]) \(.commit.author.date) \(.commit.message | split("\n")[0])"'
```

需要实现细节时，再按需拉 PR 的文件列表与 diff：

```bash
gh api repos/farion1231/cc-switch/pulls/<N> --jq '.title, .body'
gh api repos/farion1231/cc-switch/pulls/<N>/files --jq '.[] | "\(.status) \(.filename)"'
gh api repos/farion1231/cc-switch/commits/<sha> --jq '.files[].patch'
```

github.com 直连失败时，给单条命令加 `HTTPS_PROXY=http://127.0.0.1:7890`，不要写进全局配置。

### 2. 建立本项目现状

在评估任何一项之前，先确认我们现在的实现。顺序：

1. 读 `AGENTS.md`，特别是「必须保持的约束」与「真源与数据目录」。
2. 用 `codegraph_explore`（项目有 `.codegraph/`）或 Grep/Read 定位相关模块，确认功能是否已经存在。
3. 已有等价能力时，直接标「已有，不重复做」，并给出文件与行号作为证据。

常见误判：参考仓库修了一个问题，我们也跟着做，但其实我们早已处理（例如 BOM、Windows junction、Markdown 图片占位）。

### 3. 只保留领域交集

先按下面的适配表筛掉领域不同的项，再逐项深挖。不要把供应商路由、额度查询、授权中心、托盘额度、Antigravity、用量统计之类的东西硬套到资产分发器上。

### 4. 逐项评估（每项回答四个问题）

1. **问题存在吗**：这个更新解决的用户问题，在 cc-switch-x 里是否也真实存在？给出现状证据。
2. **已有吗**：现有代码是否已经覆盖？覆盖到什么程度？
3. **怎么落地**：如果要借鉴，应该改哪些文件 / 模块？是否需要新依赖？是否触碰硬约束？
4. **怎么验证**：单测怎么写？是否需要临时 store + `baseOverride` 真机验证？是否需要真实网络测试？

四问里有任何一个答不上来，就不要把它放进「可借鉴」，最多放进「待确认」。

### 5. 输出

默认用下面的结构。用户要的是能直接决策和执行的清单，不是功能摘要。

```markdown
## 结论
一句话说明这一轮有没有值得做的项。

## 可借鉴
| 优先级 | 项 | 参考实现 | 本项目现状（文件:行） | 建议 |

### 逐项说明
每个 P1/P2 项：解决什么问题、参考做法、我们怎么改、验证方式。

## 明确不适用
每项一句原因，避免下一轮重复讨论。

## 验证计划
命令与检查点。

## 基线更新
评估到的参考版本与日期（确认后写入 sync-log.md）。
```

列表按优先级排序，同级不超过 5 项；其余留在内部，等用户问再展开。

### 6. 实施（仅在用户确认后）

- 一次只做一个 P 项，先给方案再动代码。
- 严格遵循项目硬约束，见下一节。
- 改完跑对应单测、全量 `cargo test` / `pnpm test`，需要时跑 `pnpm build`。
- 提交信息用中文 Conventional Commits；推送前必须获得用户确认。
- 完成后更新 `sync-log.md`：版本、结论、落地提交、用户明确不做的项。

## 本项目适配表

| 参考领域 | 本项目对应模块 | 判断要点 |
|---|---|---|
| Skills 发现 / 安装 / 更新 | `services/skill_discovery.rs`、`skill_source.rs`、`skill_update.rs`、`adapters/skills.rs` | 我们只读 GitHub 公开仓库；注意缓存、链接方式、更新检查 |
| 云同步 / 加密 | `services/cloud_backup.rs`、`net/webdav.rs`、`net/oss.rs` | 我们只同步 `assets/` 与 `agents/`，不含 secrets；加密是隐私增强而非堵漏 |
| MCP 管理 | `services/assets.rs`、`adapters/mcp.rs`、`panels/McpPanel.tsx` | 共享 JSON 只改自己子树，`preserve_order` |
| 会话浏览 / 搜索 / 导出 | `sessions/`、`index/sessions.rs`、`panels/SessionsPanel.tsx` | 只读；归档状态按 `source_path` 路径段判定 |
| UI / 交互 | `panels/`、`components/` | 无全局状态库，mutation 后手动 refresh；文案中文 |
| 配置 / 文件健壮性 | `store/`、`settings/` | 文本优先；损坏文件要保留而不是覆盖 |
| 依赖安全 | `Cargo.lock`、`Cargo.toml` | 只有确认受影响才升级；不为跟版本而升级 |

## 实施时的硬约束

这些来自 `AGENTS.md`，违反任何一条的方案都不能落地：

- **文本优先**：真源是可读文本，`index.db` 只是可删缓存。
- **能力闸**：`supported` 与 `verified` 分开，两者都为真才允许写。
- **不碰外来内容**：共享 JSON/TOML 只改自己子树；无法确认归属就返回 `Foreign`。
- **漂移只报告**：启用/换激活遇到未解决漂移返回 `DriftUnresolved`，不静默覆盖。
- **写入流水线**：先备份，原子写后回读校验，任一失败整批回滚。
- **会话只读**：不把会话内容复制进真源、备份或同步包。
- **ID 安全**：资产 ID 只允许 `[A-Za-z0-9._-]`，外部 ID 先经 `import::slug`。
- **测试隔离**：真机验证必须用临时 store + `baseOverride`，禁止碰真实 `~/.claude` 等目录。

## 设计取舍原则

参考实现的代码绑定它自己的产品形态。借鉴时按这三类处理：

1. **直接借思路**：问题相同、架构不冲突。例如「刷新前先探测 commit」。
2. **改造后借**：思路好但实现依赖它的架构。例如它的「Skills 单格回滚」是前端乐观更新 bug；我们是后端整批原子回滚，不应照搬。
3. **不借**：领域不同、会破坏只读/文本优先/能力闸等约束、或产品形态根本不同。

判断「已有等价能力」时，以代码和测试为准，不以发布说明为准。

## 常见误判清单

- 把供应商路由、故障转移、额度查询、授权中心当成可借鉴项。
- 照抄它的前端状态管理：我们没有全局状态库，数据获取在 `hooks/`。
- 把它 TypeScript / 后端结构搬进我们的 Rust 分层（`domain/store/index/adapters/services/commands`）。
- 参考仓库修了一个问题就以为我们也有：先查我们的实现与测试。
- 把「安全加固」当成「功能移植」：先确认攻击面是否相同。

## 参考文件

- `sync-log.md`：同步基线、历次结论、已否决项。每轮评估前必读，评估后更新。
- 参考仓库发布说明：`https://github.com/farion1231/cc-switch/releases`
