export type AssetType =
  | "mcp"
  | "skill"
  | "prompt"
  | "rule"
  | "subagent"
  | "hook"
  | "command";
export type Pane =
  | AssetType
  | "sessions"
  | "agents"
  | "plugins"
  | "network"
  | "backup"
  | "settings";
export type Theme = "light" | "dark" | "system";

/** Claude Code 插件；id 是 `name@marketplace`。 */
export interface PluginEntry {
  id: string;
  name: string;
  version: string | null;
  enabled: boolean;
  scope: string | null;
  projectPath: string | null;
  installPath: string | null;
  /** 只有 user 范围的插件由本应用管理；project/local 跟随项目，只读展示。 */
  manageable: boolean;
}

export interface PluginMarketplace {
  name: string;
  source: string;
  repo: string | null;
  installLocation: string | null;
}

export interface PluginActionOutcome {
  /** 操作确实改了东西；更新时已经是最新版为 false。 */
  changed: boolean;
  message: string | null;
}

export interface PluginUpdateInfo {
  id: string;
  name: string;
  installedVersion: string | null;
  latestVersion: string | null;
  updateAvailable: boolean;
  note?: string | null;
}

export interface PluginCheckReport {
  checkedAt: number;
  /** 市场目录版本高于已安装版本。 */
  updates: PluginUpdateInfo[];
  /** 已安装且已是最新。 */
  upToDate: string[];
  /** 查不到目录版本或版本号不可比较。 */
  unknown: PluginUpdateInfo[];
}

export interface AssetSummary {
  assetType: AssetType;
  id: string;
  name: string;
  updatedAt: number;
  hash: string;
  /** 列表行副标题；由后端从真源内容补齐。 */
  description?: string | null;
  /** Skill 来源仓库 owner/repo。 */
  source?: string | null;
  /** 真源文件 mtime（毫秒）。 */
  mtime?: number | null;
  /** 真源文件字节数。 */
  size?: number | null;
  /** MCP 传输方式。 */
  transport?: string | null;
  /** Skill 的来源与更新状态。 */
  origin?: SkillOrigin | null;
}

export type SkillSourceKind = "github" | "zip" | "local" | "cc-switch";

export interface SkillOrigin {
  kind: SkillSourceKind;
  repo?: string | null;
  branch?: string | null;
  sourceUrl?: string | null;
  readmeUrl?: string | null;
  installedAt?: number | null;
  updatedAt?: number | null;
  lastCheckedAt?: number | null;
  updateAvailable: boolean;
  lastCheckError?: string | null;
  /** 有 owner/repo 才能从上游检查更新。 */
  updatable: boolean;
}

/** 近 30 天本地会话里某个 Skill 的调用次数（按调用名聚合）。 */
export interface SkillUsageStat {
  name: string;
  calls: number;
}

export interface AppSettings {
  storeRoot: string;
  theme: Theme;
  /** null = 全部启用；空数组 = 全部禁用。 */
  enabledAgents: string[] | null;
  /** Agents 页的显示顺序；null = 按内置注册表顺序，未列出的排在最后。 */
  agentOrder: string[] | null;
  /** 关闭窗口时隐藏到托盘。 */
  closeToTray: boolean;
  /** 发现新版本后自动下载、安装并重启；无人值守的机器默认开启。 */
  autoUpdate: boolean;
  proxy: { url: string | null; username: string | null };
  /** null = 使用内置默认仓库。 */
  skillRepos: SkillRepo[] | null;
  backup: BackupSettings;
  cloud: CloudBackupSettings;
}

export interface BackupSettings {
  /** 0 = 关闭自动快照。 */
  intervalHours: number;
  retainCount: number;
  git: GitBackupSettings;
}

export interface GitBackupSettings {
  enabled: boolean;
  autoCommit: boolean;
  autoPull: boolean;
  remote: string | null;
  branch: string;
}

export type SnapshotKind = "manual" | "auto" | "preRestore" | "prePull";

export interface BackupSnapshot {
  name: string;
  kind: SnapshotKind;
  /** 毫秒时间戳。 */
  createdAt: number;
  sizeBytes: number;
  files: number;
}

export interface BackupUsageSection {
  id: "snapshots" | "writes" | "logs" | "index";
  path: string;
  bytes: number;
  items: number;
}

export interface BackupUsage {
  sections: BackupUsageSection[];
  totalBytes: number;
}

export interface RestoreBackupReport {
  safetyBackup: string;
  restoredFiles: number;
  removedFiles: number;
}

/** 云备份通道：两种通道的配置并存保存，同一时刻只启用一种。 */
export type CloudProvider = "webdav" | "oss";

/** 单个 WebDAV 账号的连接参数；密码只存在本机密钥文件里。 */
export interface WebDavAccount {
  id: string;
  name: string;
  baseUrl: string;
  username: string;
  remoteDir: string;
}

export interface WebDavAccountView extends WebDavAccount {
  hasPassword: boolean;
}

export interface WebDavAccountInput extends WebDavAccount {
  /** null = 保留该账号已保存的密码；空串 = 清除。 */
  password: string | null;
}

export interface CloudBackupSettings {
  /** 通道是否启用（参与「远端备份方式」单选）。 */
  enabled: boolean;
  /** 真源变化后是否自动上传；通道未启用时恒为 false。 */
  autoUpload: boolean;
  /** 启动或检测到远端变化后是否自动下载；通道未启用时恒为 false。 */
  autoDownload: boolean;
  /** 上传防抖窗口（小时），1–24。 */
  uploadDelayHours: number;
  /** 当前启用的通道。 */
  provider: CloudProvider;
  /** WebDAV 全部账号。 */
  webdavAccounts: WebDavAccount[];
  /** 当前使用的 WebDAV 账号 id。 */
  activeWebdav: string | null;
  // 当前账号的摊平字段：保留给只读单个连接的调用方。
  baseUrl: string;
  username: string;
  remoteDir: string;
  // 阿里云 OSS（S3 兼容接口）
  ossRegion: string;
  ossBucket: string;
  ossAccessKeyId: string;
  ossPrefix: string;
}

export interface CloudSettingsView extends CloudBackupSettings {
  webdavAccounts: WebDavAccountView[];
  hasPassword: boolean;
  hasOssSecret: boolean;
}

export type CloudSettingsInput = Omit<CloudBackupSettings, "webdavAccounts"> & {
  /** 整表提交的账号列表；每个账号的密码语义见 WebDavAccountInput。 */
  webdavAccounts: WebDavAccountInput[];
  /** null = 保留当前账号已保存的密码；空串 = 清除。 */
  password: string | null;
  /** null = 保留已保存的 AccessKey Secret；空串 = 清除。 */
  ossAccessKeySecret: string | null;
  /** 测试连接时从哪个账号取已保存密码；保存时忽略。 */
  webdavAccountId?: string | null;
};

export type CloudTestInput = Pick<
  CloudSettingsInput,
  | "provider"
  | "baseUrl"
  | "username"
  | "password"
  | "remoteDir"
  | "webdavAccountId"
  | "ossRegion"
  | "ossBucket"
  | "ossAccessKeyId"
  | "ossAccessKeySecret"
  | "ossPrefix"
>;

/** 账号导入预览：只含展示字段，不含密码。 */
export interface WebDavAccountPreview {
  name: string;
  baseUrl: string;
  username: string;
  remoteDir: string;
  hasPassword: boolean;
}

export interface WebDavAccountsPreview {
  accounts: WebDavAccountPreview[];
  activeWebdav: string | null;
}

export type WebDavImportMode = "merge" | "replace";

export interface CloudRemoteStatus {
  exists: boolean;
  sizeBytes: number | null;
  modifiedAt: number | null;
  etag: string | null;
}

/** 云端 manifest 的展示视图：换机时不上传/下载就能看清包是哪台机器、哪个版本传的。 */
export interface CloudManifestInfo {
  appVersion: string;
  deviceName: string;
  createdAt: number;
  files: number;
  /** 全部资产对象字节数之和，面板上显示为远端大小。 */
  totalBytes: number;
  schema: number;
  /** format/schema 与本机一致时才为真；不兼容的备份不能恢复。 */
  compatible: boolean;
}

export interface CloudStatus {
  configured: boolean;
  hasPassword: boolean;
  /** 当前启用（或待启用）的通道。 */
  provider: CloudProvider;
  autoUpload: boolean;
  autoDownload: boolean;
  uploadDelayHours: number;
  remote: CloudRemoteStatus | null;
  remoteError: string | null;
  /** 旧版上传的裸包没有 manifest，这里为 null。 */
  manifest: CloudManifestInfo | null;
  manifestError: string | null;
  lastUploadAt: number | null;
  lastDownloadAt: number | null;
  lastError: string | null;
  lastDownloadError: string | null;
  /** 本机本自然月累计上传字节。 */
  uploadedBytesMonth: number;
  /** true 表示来自本地缓存，尚未联网探测。 */
  fromCache: boolean;
}

export interface CloudRestoreReport {
  safetyBackup: string;
  restoredFiles: number;
  removedFiles: number;
  downloadedSnapshot: string;
  remoteSizeBytes: number;
  remoteModifiedAt: number | null;
}

export type GitSyncState =
  | "unavailable"
  | "disabled"
  | "idle"
  | "syncing"
  | "paused"
  | "error";

export interface GitStatus {
  available: boolean;
  initialized: boolean;
  enabled: boolean;
  /** 当前远端地址是否通过了 ls-remote 验证。 */
  remoteVerified: boolean;
  branch: string | null;
  remote: string | null;
  dirty: number;
  ahead: number;
  behind: number;
  lastCommitAt: number | null;
  lastPullAt: number | null;
  state: GitSyncState;
  lastError: string | null;
  conflictFiles: string[];
}

export interface GitCommit {
  hash: string;
  shortHash: string;
  message: string;
  timestamp: number;
}

export interface GitRestoreReport {
  safetyBackup: string;
  commit: string;
  files: number;
}

export type PullOutcome =
  | { kind: "upToDate" }
  | { kind: "noRemote" }
  | { kind: "pulled"; commits: number; safetyBackup: string }
  | { kind: "conflict"; files: string[]; safetyBackup: string };

export interface ProxySettingsView {
  url: string | null;
  username: string | null;
  hasPassword: boolean;
  /** 实际生效的开关；没有填写地址时恒为 false。 */
  enabled: boolean;
  /** 云端备份（WebDAV / OSS）是否也用这个代理；关闭后云备份直连。 */
  webdavUsesProxy: boolean;
}

export interface ProxyTestResult {
  success: boolean;
  latencyMs: number;
  error: string | null;
}

export interface DetectedProxy {
  url: string;
  proxyType: string;
  port: number;
}

export interface SkillRepo {
  owner: string;
  name: string;
  branch: string;
  enabled: boolean;
}

export interface DiscoverableSkill {
  key: string;
  name: string;
  description: string | null;
  relativePath: string;
  suggestedId: string;
  repo: string;
  branch: string;
  installed: boolean;
}

export interface SkillDiscoveryReport {
  skills: DiscoverableSkill[];
  failures: SkillRepoFailure[];
  /** 本次实际读取的仓库：配置为启用的仓库 + 用户显式勾选的已安装来源仓库。 */
  repos: SkillRepo[];
  /** 只在已安装 Skill 元数据里出现的仓库；默认不读取，由用户勾选后再传 `extraRepos`。 */
  installedRepos: SkillRepo[];
}

export interface DiscoveredSkillInstallInput {
  repo: string;
  branch?: string | null;
  relativePath?: string | null;
  /** skills.sh 的 skillId。 */
  directory?: string | null;
  name?: string | null;
}

export interface SkillsShSkill {
  key: string;
  name: string;
  directory: string;
  repoOwner: string;
  repoName: string;
  repoBranch: string;
  installs: number;
  readmeUrl: string;
}

export interface SkillsShSearchResult {
  skills: SkillsShSkill[];
  totalCount: number;
  query: string;
}

/** skills.sh 趋势榜：站点固定每页 200 条，page 从 0 开始。 */
export interface SkillsShTrendingResult {
  skills: SkillsShSkill[];
  hasMore: boolean;
}

/** 后端 AssetState 的 snake_case 序列化结果 */
export type AssetState = "off" | "written" | "effective" | "drifted";

/** 后端 AssetKind 的 snake_case 序列化结果：比 AssetType 多一个 session。 */
export type AssetKind = AssetType | "session";

export interface CapabilityStatus {
  kind: AssetKind;
  /** false = 该 agent 没有这一类落点（Codex 的 rules 是执行策略 DSL） */
  supported: boolean;
  /** true 才给开关；supported 而 !verified 只是「落点在，没实测」 */
  verified: boolean;
}

export interface AgentStatus {
  id: string;
  displayName: string;
  detected: boolean;
  /** PATH 与常见安装目录中是否找得到 CLI；只用于展示，不参与写入门禁。 */
  cliAvailable: boolean;
  /** 探测用的命令名。 */
  cliProgram: string;
  capabilities: CapabilityStatus[];
  /** null = 未实测，UI 保守提示「可能需要重启」 */
  mcpNeedsRestart: boolean | null;
  mcpPath: string;
  /** 提示词整文件落点。 */
  promptPath: string;
  /** skills 目录落点。 */
  skillsDir: string;
  /** 是否在全局启用范围内；false 时面板不展示这一列。 */
  enabled: boolean;
  enabledMcp: string[];
  enabledSkills: string[];
  enabledRules: string[];
  enabledSubagents: string[];
  enabledHooks: string[];
  enabledCommands: string[];
  activePrompt: string | null;
}

/**
 * 一次版本检查里某个 agent 的账（只读探测，本应用不代跑安装/升级）。
 * `error` 有值表示「这一路没问出来」，不等于「没有更新」。
 */
export interface AgentVersionStatus {
  id: string;
  displayName: string;
  /** 在 PATH 与常见安装目录里找得到 CLI。 */
  cliFound: boolean;
  installedVersion: string | null;
  latestVersion: string | null;
  /** 只有两边都比得出高低、且本机这份不是开发构建才为真。 */
  updateAvailable: boolean;
  error: string | null;
}

export interface AgentVersionReport {
  agents: AgentVersionStatus[];
  checkedAt: number;
}

export function supported(agent: AgentStatus, kind: AssetKind): boolean {
  return agent.capabilities.some((c) => c.kind === kind && c.supported);
}

/** 唯一允许出现开关的条件；面板不许自己拼 supported && verified。 */
export function switchable(agent: AgentStatus, kind: AssetKind): boolean {
  return agent.capabilities.some((c) => c.kind === kind && c.supported && c.verified);
}

/** 该 agent 已勾选的资产 id。矩阵一次取全，省掉每个资产问一次的往返。 */
export function enabledFor(agent: AgentStatus, kind: AssetType): string[] {
  switch (kind) {
    case "mcp":
      return agent.enabledMcp;
    case "skill":
      return agent.enabledSkills;
    case "rule":
      return agent.enabledRules;
    case "subagent":
      return agent.enabledSubagents;
    case "hook":
      return agent.enabledHooks;
    case "command":
      return agent.enabledCommands;
    default:
      // prompts 同时只能激活一份，走 activePrompt，不在这张表里
      return [];
  }
}

/** 某个 agent 提示词目标文件的当前内容；只用于编辑器里与真源对比。 */
export interface PromptTarget {
  path: string;
  content: string;
}

/** pi 的两个固定系统提示文件：存在即生效，没有启用开关。 */
export type PiPromptFileKind = "system_append" | "system_override";

export interface PiPromptFileSnapshot {
  exists: boolean;
  revision: string;
  content: string;
}

/** pi 的斜杠命令模板：`~/.pi/agent/prompts/<slug>.md`。 */
export interface PiPromptTemplate {
  slug: string;
  content: string;
  revision: string;
}

export type DriftKind = "modified" | "missing";

/** 后端 drift::DriftRecord。targetPath 是绝对路径，处置前用户要能看到到底在动哪个文件。 */
export interface DriftRecord {
  id: number;
  assetType: AssetType;
  assetId: string;
  agentId: string;
  kind: DriftKind;
  detectedAt: number;
  targetPath: string;
}

export type ResolveAction = "adoptDisk" | "repushSource";

export type SkillDeploymentStatus = "foreign" | "missing" | "sourceGone";

/**
 * 后端 skill_verify::SkillDeploymentIssue：启用矩阵说这个 Skill 已启用，
 * 但落点上的内容已经不是我们那一份（被别的工具接走、被删掉，或真源已不在）。
 */
export interface SkillDeploymentIssue {
  agentId: string;
  skillId: string;
  status: SkillDeploymentStatus;
  targetPath: string;
  detail: string;
}

/**
 * 后端 skill_repair::SkillRepairItem：一条核对差异的处置结局。
 * refused 表示「按纪律没动它」，不是执行出错 —— 例如落点是一份与真源内容不同的外来目录。
 */
export interface SkillRepairItem {
  agentId: string;
  skillId: string;
  status: "redeployed" | "reclaimed" | "already" | "detached" | "refused";
  detail: string;
}

/** 后端 skill_repair::SkillRepairReport，逐条独立成败。 */
export interface SkillRepairReport {
  items: SkillRepairItem[];
}

export type ResolveOutcome =
  | { kind: "adopted"; path: string }
  | { kind: "repushed"; path: string; written: number; skipped: number };

export interface SkippedFile {
  file: string;
  reason: string;
}

export interface ScanReport {
  imported: number;
  updated: number;
  unchanged: number;
  skipped: SkippedFile[];
}

/** agent 命令目录里发现、但真源里还没有的命令（只读发现，确认后才写）。 */
export interface FoundCommand {
  /** 导入后会变成的真源 ID。 */
  id: string;
  /** 磁盘上的文件名。 */
  file: string;
  /** 先被发现的那份的路径，导入内容以它为准。 */
  path: string;
  /** 在哪些 agent 的命令目录里看到了它。 */
  foundIn: string[];
}

export interface UnmanagedCommandReport {
  commands: FoundCommand[];
  /** 读不了或导不进的文件，逐条点名。 */
  skipped: SkippedFile[];
}

/** 跨机同步对账补写成功的一条落盘。 */
export interface ReconcileItem {
  agentId: string;
  assetType: AssetType;
  assetId: string;
  path: string;
}

/** 对账没有自动处理的一条，附原因。 */
export interface ReconcileNote {
  agentId: string;
  assetType: AssetType;
  assetId: string;
  reason: string;
}

/** 同步只搬真源与启用矩阵；对账按矩阵把本机缺失的落点补齐。 */
export interface ReconcileReport {
  deployed: ReconcileItem[];
  /** 落点已有内容（或外来内容），只报告不覆盖。 */
  blocked: ReconcileNote[];
  /** agent 未检测、落点未实测或真源已删除。 */
  skipped: ReconcileNote[];
  failed: ReconcileNote[];
  checkedAt: number;
}

/** 该工具的 hooks 要用户自己打开功能开关；我们只报告，不代改。 */
export interface HooksNeedUserAction {
  file: string;
  why: string;
}

/** hook 事件白名单，与后端 `domain::hook::KNOWN_EVENTS` 同源（Qoder CN 的事件枚举）。 */
export const HOOK_EVENTS: string[] = [
  "PreToolUse",
  "PostToolUse",
  "PostToolUseFailure",
  "SubagentStart",
  "Notification",
  "SubagentStop",
  "SessionStart",
  "Setup",
  "SessionEnd",
  "PreCompact",
  "PostCompact",
  "Stop",
  "QueryEnd",
  "UserPromptSubmit",
  "ConfigChange",
  "StopFailure",
  "TeammateIdle",
  "InstructionsLoaded",
  "CwdChanged",
  "FileChanged",
  "WorktreeCreate",
  "WorktreeRemove",
  "Elicitation",
  "ElicitationResult",
  "TaskCreated",
  "TaskCompleted",
  "PermissionRequest",
  "PermissionDenied",
];

export interface ImportPreview {
  mcpCount: number;
  promptsCount: number;
  skillsCount: number;
  ignoredColumns: string[];
  missingSkillDirs: string[];
  conflicts: string[];
}

export interface ImportSummary {
  mcpImported: number;
  promptsImported: number;
  skillsImported: number;
  unchanged: number;
  skipped: number;
  failed: string[];
  missingSkillDirs: string[];
  ambiguousActive: string[];
  preview: ImportPreview;
}

export type ConflictPolicy = "skip" | "overwrite" | "keepBoth";

export type SkillSourceInput =
  | { kind: "github"; repo: string; branch?: string | null }
  | { kind: "zip"; path: string }
  | { kind: "directory"; path: string };

export interface SkillCandidate {
  relativePath: string;
  name: string;
  description?: string | null;
  suggestedId: string;
  exists: boolean;
}

export interface SkillSourcePreview {
  kind: SkillSourceKind;
  repo?: string | null;
  branch?: string | null;
  stagingId?: string | null;
  candidates: SkillCandidate[];
  warnings: string[];
}

export interface InstallSelection {
  relativePath: string;
  id: string;
}

export interface SkillInstallOutcome {
  id: string;
  name: string;
  status: "installed" | "overwritten" | "skipped" | "failed";
  backupPath?: string | null;
  error?: string | null;
  warnings: string[];
}

export interface SkillInstallReport {
  outcomes: SkillInstallOutcome[];
}

export interface SkillItemFailure {
  id: string;
  error: string;
}

export interface SkillSkipped {
  id: string;
  reason: string;
}

export interface SkillUpdateInfo {
  id: string;
  name: string;
  currentHash?: string | null;
  remoteHash: string;
  missingLocal: boolean;
}

export interface SkillRepoFailure {
  repo: string;
  branch?: string | null;
  error: string;
}

export interface SkillCheckReport {
  checkedAt: number;
  updates: SkillUpdateInfo[];
  upToDate: string[];
  skipped: SkillSkipped[];
  repoFailures: SkillRepoFailure[];
  skillFailures: SkillItemFailure[];
}

export interface SkillUpdateOutcome {
  id: string;
  name: string;
  status: "updated" | "upToDate" | "failed";
  backupPath?: string | null;
  warnings: string[];
  error?: string | null;
}

export interface SkillUpdateReport {
  outcomes: SkillUpdateOutcome[];
}

export interface SkillUninstallOutcome {
  id: string;
  backupPath?: string | null;
  disabledAgents: string[];
  warnings: string[];
  error?: string | null;
}

export interface SkillUninstallReport {
  outcomes: SkillUninstallOutcome[];
}

export interface SkillBatchOk {
  id: string;
  label: string;
}

export interface SkillBatchReport {
  ok: SkillBatchOk[];
  failed: SkillItemFailure[];
}

// ── 本地未纳管 Skills ─────────────────────────────────────────────

/** 一份未纳管副本被发现的位置。`sourceId` 为 null 是跨工具共享目录，我们不会往它写。 */
export interface FoundLocation {
  sourceId: string | null;
  label: string;
  path: string;
  linkTarget?: string | null;
  /** 能否接管并启用给这一处（能力闸：落点未实测就只能收进真源）。 */
  takeoverPossible: boolean;
}

export interface UnmanagedSkill {
  /** 磁盘上的目录名，导入按它定位。 */
  directory: string;
  suggestedId: string;
  name: string;
  description: string | null;
  /** 先被发现的那份路径，导入的内容以它为准。 */
  path: string;
  foundIn: FoundLocation[];
  /** 目录名含非法字符，导入会改名。 */
  idRenamed: boolean;
}

export interface SkippedDir {
  dir: string;
  reason: string;
}

export interface ScannedRoot {
  sourceId: string | null;
  label: string;
  path: string;
  exists: boolean;
  sandboxed: boolean;
}

export interface UnmanagedSkillReport {
  skills: UnmanagedSkill[];
  /** 真源里已有同名 ID、但盘上这份不是我们落的：只允许另存，不能接管。 */
  conflicts: UnmanagedSkill[];
  skipped: SkippedDir[];
  roots: ScannedRoot[];
  warnings: string[];
}

export interface UnmanagedImportInput {
  directory: string;
  /** 要接管并启用给的 agent id；空数组就是只收进真源、不改盘。 */
  takeOver: string[];
}

export interface TakeoverOutcome {
  sourceId: string;
  label: string;
  status: "linked" | "already" | "refused";
  /** 实测落地方式或拒绝原因。 */
  detail?: string | null;
  backupPath?: string | null;
}

export interface UnmanagedImportOutcome {
  directory: string;
  id: string;
  status: "installed" | "overwritten" | "skipped" | "failed";
  takenOver: TakeoverOutcome[];
  warnings: string[];
  error?: string | null;
}

export interface UnmanagedImportReport {
  outcomes: UnmanagedImportOutcome[];
}

/** 未纳管副本的一处删除结局。 */
export interface DiscardLocationOutcome {
  sourceId: string | null;
  label: string;
  path: string;
  /** removedLink（只解链）/ removedDirectory（先整份留底再删）/ missing / refused */
  status: "removedLink" | "removedDirectory" | "missing" | "refused";
  detail?: string | null;
  /** 真目录删除前的整份留底；链接只解链，没有备份。 */
  backupPath?: string | null;
}

export interface DiscardOutcome {
  directory: string;
  deleted: DiscardLocationOutcome[];
  /** 本次扫描里找不到该目录时的原因。 */
  error?: string | null;
}

export interface DiscardReport {
  outcomes: DiscardOutcome[];
}

// ── 项目级 Skills ─────────────────────────────────────────────────

export type ProjectScope = "global" | "project";

export interface ProjectView {
  id: string;
  path: string;
  name: string;
  addedAt: string;
  lastOpenedAt: string;
  autoSync: boolean;
  exists: boolean;
}

export type ProjectSkillDirKey = "claude" | "qoder" | "agents";

export interface ProjectDirMeta {
  key: ProjectSkillDirKey;
  label: string;
  relativePath: string;
  agents: string[];
  /** 映射到这个物理目录的 agent id；矩阵按 agent 展开列时靠它反查。 */
  agentIds: string[];
  verified: boolean;
}

/**
 * 一格相对项目真源的状态。两轴：与上次渲染基线的差 = 是否被外部改过；
 * 与真源的差 = 是否落后。
 * - `stale` 真源已更新，可以直接覆盖（安全）。
 * - `edited` 被外部改过，必须人工裁决，永不自动覆盖。
 * - `untracked` 不在渲染目标里的副本，永不触碰。
 */
export type ProjectDirState =
  | "present"
  | "absent"
  | "stale"
  | "edited"
  | "untracked"
  | "unavailable";

export interface ProjectDirView extends ProjectDirMeta {
  state: ProjectDirState;
}

export interface ProjectSkillSource {
  kind: string;
  repo?: string | null;
  branch?: string | null;
  subpath?: string | null;
  treeHash?: string | null;
}

export interface ProjectSkillOp {
  dir: string;
  action: string;
  at: string;
}

export interface ProjectSkillView {
  id: string;
  name: string;
  description: string | null;
  targets: string[];
  dirs: Record<string, ProjectDirView>;
  source: ProjectSkillSource | null;
  lastOp: ProjectSkillOp | null;
  /** 项目真源（客户端 `local/projects/<id>/skills/<id>/`）是否已落地。 */
  canonical: boolean;
  /** 账本记着有真源、磁盘上却没有：只能由显式「删除全部副本」处置。 */
  canonicalMissing: boolean;
  /** 上次检查更新的结果；只存本机 `local/project-skill-checks/`，从没检查过时为 null。 */
  check?: ProjectSkillCheck | null;
}

/** 后端 `store::project_checks::ProjectSkillCheck`：项目 skill 的本机检查状态。 */
export interface ProjectSkillCheck {
  updateAvailable: boolean;
  latestHash?: string | null;
  lastCheckedAt?: number | null;
  lastCheckError?: string | null;
  updatable: boolean;
}

export interface ProjectSkillsView {
  project: ProjectView;
  dirs: ProjectDirMeta[];
  skills: ProjectSkillView[];
  conflictCount: number;
  /** v1 台账的迁移计划；已迁移或无事可做时为 null。只读计算，不落盘。 */
  migration: ProjectMigrationPlan | null;
  /** 项目数据布局。hybrid / foreign 时面板顶部要给显式提示。 */
  layout: ProjectLayoutStatus;
}

/** 项目数据布局（后端 `domain::project::ProjectLayoutStatus`）。 */
export type ProjectLayoutStatus =
  | { kind: "native" }
  | { kind: "legacy" }
  | { kind: "hybrid"; collisions: string[] }
  | { kind: "redundantLegacy"; entries: string[] }
  | { kind: "foreign"; entries: string[] }
  | { kind: "unsupported"; version: number };

/** 布局搬迁的结果（后端 `services::project_relocate::ProjectRelocationReport`）。 */
export interface ProjectRelocationReport {
  status: ProjectLayoutStatus;
  migrated: string[];
  legacyRemoved: boolean;
  warnings: string[];
}

/** 迁移的一条采纳：把某个目录的现有字节新建进项目真源，agent 目录本身不动。 */
export interface MigrationItem {
  skillId: string;
  fromDir: string;
  /** 将在真源里新建的文件（相对项目根）。 */
  files: string[];
}

/** 从没被勾选为目标的副本：是否收进真源由用户决定。 */
export interface MigrationProposal extends MigrationItem {
  candidates: string[];
  defaultAdopt: boolean;
  reason: string;
}

export interface MigrationConflict {
  skillId: string;
  dirs: string[];
  recommended: string | null;
  /** targetsDiffer：各目录内容不一致；unresolvable：状态取不到（链接等）。 */
  kind: "targetsDiffer" | "unresolvable" | string;
}

export interface ProjectMigrationPlan {
  adopts: MigrationItem[];
  proposals: MigrationProposal[];
  conflicts: MigrationConflict[];
  /** 台账里有、磁盘上什么都没有：只去条目，不写任何文件。 */
  drops: string[];
  warnings: string[];
}

/** 一条裁决；`dir` 为空串表示这条跳过不动。 */
export interface MigrationDecision {
  skillId: string;
  dir: string;
}

export interface ProjectMigrationReport {
  adopted: string[];
  skipped: string[];
  dropped: string[];
  warnings: string[];
  ledgerBackup?: string | null;
  version: number;
}

export interface ProjectConflict {
  skillId: string;
  dirs: string[];
  recommended: string | null;
  /** targetVsCanonical：副本被外部改过；canonicalMissing：账本有真源、磁盘没有。 */
  kind: "targetVsCanonical" | "canonicalMissing" | string;
}

/**
 * 冲突处置：
 * - `use` dir 是胜出目录，先收进真源再渲染其余。
 * - `keepBoth` dir 是被保住的手改副本，另存为未跟踪 `<id>-copy`。
 * - `purge` 仅用于 canonicalMissing：删除全部副本（先备份）。
 */
export interface ProjectConflictResolution {
  skillId: string;
  dir: string;
  action: "use" | "keepBoth" | "purge";
}

export interface ProjectSyncOutcome {
  skillId: string;
  dir: string;
  /** render：真源→目标；adopt：目录→真源；delete：删副本；keepBoth：保住被外部改过的副本。 */
  action: "render" | "delete" | "adopt" | "keepBoth" | string;
  status: "ok" | "failed" | string;
  backupPath?: string | null;
  error?: string | null;
}

export interface ProjectSyncReport {
  outcomes: ProjectSyncOutcome[];
  conflicts: ProjectConflict[];
  warnings: string[];
}

/**
 * 装进项目真源的结果：`installed` 是真源落地情况，`render` 是同一次调用里
 * 同步引擎顺带铺开的产物（没勾选目标时就是空的）。
 */
export interface ProjectInstallReport {
  installed: SkillInstallOutcome[];
  render: ProjectSyncReport;
  warnings: string[];
}

export type ActivateOutcome =
  | { kind: "activated"; path: string }
  | { kind: "alreadyActive"; path: string }
  | { kind: "needsConfirmation"; path: string };

// ── 会话（只读本地浏览） ───────────────────────────────────────────

export type SessionRole = "user" | "assistant" | "tool" | "system";
export type SessionMessageKind =
  | "text"
  | "thinking"
  | "tool_call"
  | "tool_result"
  | "image"
  | "event";

export interface SessionSummary {
  agentId: string;
  sessionId: string;
  title: string;
  projectPath: string | null;
  sourcePath: string;
  createdAt: number | null;
  updatedAt: number;
  messageCount: number;
  parseError: string | null;
  /** 最后一条文本消息摘要。 */
  preview?: string | null;
  /** 源文件位于 `archived_sessions` 目录（Codex / Grok 的归档区）。 */
  archived: boolean;
}

export interface SessionMessage {
  seq: number;
  role: SessionRole;
  kind: SessionMessageKind;
  content: string;
  toolName: string | null;
}

export interface SessionDetail {
  session: SessionSummary;
  messages: SessionMessage[];
  total: number;
}

export interface SessionSearchHit {
  session: SessionSummary;
  index: number;
  seq: number;
  snippet: string;
}

export interface SessionMatch {
  index: number;
  seq: number;
  snippet: string;
}

export interface SessionProviderStatus {
  agentId: string;
  displayName: string;
  verified: boolean;
  parseReady: boolean;
  roots: string[];
  rootExists: boolean;
  foundFiles: number;
  sessionCount: number;
}

export interface SessionFileFailure {
  agentId: string;
  file: string;
  reason: string;
}

export interface SessionFileWarning {
  agentId: string;
  file: string;
  line: number;
  message: string;
}

export interface SessionScanReport {
  added: number;
  updated: number;
  removed: number;
  unchanged: number;
  failures: SessionFileFailure[];
  warnings: SessionFileWarning[];
}

export interface ResumeInfo {
  agentId: string;
  sessionId: string;
  cwd: string | null;
  command: string;
}

export interface UpdateInfo {
  currentVersion: string;
  version: string;
  notes: string | null;
  pubDate: string | null;
}

export interface UpdateDownloadProgress {
  downloaded: number;
  total: number | null;
}
