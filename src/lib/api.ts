import { invoke } from "@tauri-apps/api/core";
import type {
  ActivateOutcome,
  AgentStatus,
  AgentVersionReport,
  AppSettings,
  AssetSummary,
  AssetType,
  BackupSettings,
  BackupSnapshot,
  BackupUsage,
  CloudRestoreReport,
  CloudSettingsInput,
  CloudSettingsView,
  CloudStatus,
  CloudTestInput,
  WebDavAccountsPreview,
  WebDavImportMode,
  ConflictPolicy,
  DetectedProxy,
  DiscoveredSkillInstallInput,
  DriftRecord,
  GitCommit,
  GitRestoreReport,
  GitStatus,
  HooksNeedUserAction,
  ImportPreview,
  ImportSummary,
  ResolveAction,
  ResolveOutcome,
  ResumeInfo,
  InstallSelection,
  ProxySettingsView,
  ProxyTestResult,
  PullOutcome,
  ProjectConflictResolution,
  ProjectInstallReport,
  ProjectRelocationReport,
  ProjectSkillView,
  ProjectSkillsView,
  ProjectSyncReport,
  ProjectView,
  PiPromptFileKind,
  PiPromptFileSnapshot,
  PiPromptTemplate,
  PromptTarget,
  MigrationDecision,
  ProjectMigrationReport,
  RestoreBackupReport,
  ScanReport,
  SkillBatchReport,
  SkillCheckReport,
  SkillDeploymentIssue,
  SkillDiscoveryReport,
  SkillInstallOutcome,
  SkillInstallReport,
  SkillRepairReport,
  SkillRepo,
  SkillSourceInput,
  SkillSourcePreview,
  SkillUninstallReport,
  SkillUpdateReport,
  SkillUsageStat,
  SkillsShSearchResult,
  SkillsShTrendingResult,
  SessionDetail,
  SessionMatch,
  SessionProviderStatus,
  SessionScanReport,
  SessionSearchHit,
  SessionSummary,
  Theme,
  DiscardReport,
  ReconcileReport,
  UnmanagedCommandReport,
  UnmanagedImportInput,
  UnmanagedImportReport,
  UnmanagedSkillReport,
  UpdateInfo,
  PluginActionOutcome,
  PluginCheckReport,
  PluginEntry,
  PluginMarketplace,
} from "../types";

export const api = {
  listAssets: (assetType?: AssetType) => invoke<AssetSummary[]>("list_assets", { assetType }),
  readAsset: (assetType: AssetType, id: string) => invoke<string>("read_asset", { assetType, id }),
  writeAsset: (assetType: AssetType, id: string, content: string) =>
    invoke<AssetSummary>("write_asset", { assetType, id, content }),
  deleteAsset: (assetType: AssetType, id: string) =>
    invoke<boolean>("delete_asset", { assetType, id }),
  importSkillDir: (source: string) => invoke<AssetSummary>("import_skill_dir", { source }),
  previewSkillSource: (input: SkillSourceInput) =>
    invoke<SkillSourcePreview>("preview_skill_source", { input }),
  installSkill: (
    input: SkillSourceInput,
    stagingId: string | null,
    selections: InstallSelection[],
    policy: ConflictPolicy,
  ) =>
    invoke<SkillInstallReport>("install_skill", {
      input,
      stagingId,
      selections,
      policy,
    }),
  checkSkillUpdates: (ids?: string[]) =>
    invoke<SkillCheckReport>("check_skill_updates", { ids }),
  updateSkills: (ids: string[]) =>
    invoke<SkillUpdateReport>("update_skills", { ids }),
  uninstallSkills: (ids: string[]) =>
    invoke<SkillUninstallReport>("uninstall_skills", { ids }),
  setSkillsEnabled: (ids: string[], agentId: string, enabled: boolean) =>
    invoke<SkillBatchReport>("set_skills_enabled", { ids, agentId, enabled }),
  /** 近 30 天本地会话里每个 Skill 的调用次数；刷新前需先 scanSessions。 */
  skillUsageStats: () => invoke<SkillUsageStat[]>("skill_usage_stats"),
  getSettings: () => invoke<AppSettings>("get_settings"),
  setTheme: (theme: Theme) => invoke<AppSettings>("set_theme", { theme }),
  setStoreRoot: (storeRoot: string) => invoke<boolean>("set_store_root", { storeRoot }),
  setCloseToTray: (enabled: boolean) =>
    invoke<AppSettings>("set_close_to_tray", { enabled }),
  setAutoUpdate: (enabled: boolean) =>
    invoke<AppSettings>("set_auto_update", { enabled }),
  getAutostart: () => invoke<boolean>("get_autostart"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),
  setEnabledAgents: (agentIds: string[]) =>
    invoke<AppSettings>("set_enabled_agents", { agentIds }),
  setAgentOrder: (agentIds: string[]) =>
    invoke<AppSettings>("set_agent_order", { agentIds }),
  getProxySettings: () => invoke<ProxySettingsView>("get_proxy_settings"),
  /** password: null = 保留已保存密码，空串 = 清除；enabled=false 只停用代理，配置保留。 */
  setProxySettings: (
    url: string,
    username: string,
    password: string | null,
    enabled: boolean,
    webdavUsesProxy: boolean,
  ) =>
    invoke<ProxySettingsView>("set_proxy_settings", {
      url,
      username,
      password,
      enabled,
      webdavUsesProxy,
    }),
  testProxySettings: (url: string, username: string, password: string | null) =>
    invoke<ProxyTestResult>("test_proxy_settings", { url, username, password }),
  scanLocalProxies: () => invoke<DetectedProxy[]>("scan_local_proxies"),

  listBackupSnapshots: () => invoke<BackupSnapshot[]>("list_backup_snapshots"),
  createBackupSnapshot: (name?: string) =>
    invoke<BackupSnapshot>("create_backup_snapshot", { name: name ?? null }),
  renameBackupSnapshot: (oldName: string, newName: string) =>
    invoke<BackupSnapshot>("rename_backup_snapshot", { oldName, newName }),
  deleteBackupSnapshot: (name: string) =>
    invoke<void>("delete_backup_snapshot", { name }),
  restoreBackupSnapshot: (name: string) =>
    invoke<RestoreBackupReport>("restore_backup_snapshot", { name }),
  getBackupUsage: () => invoke<BackupUsage>("get_backup_usage"),
  getBackupSettings: () => invoke<BackupSettings>("get_backup_settings"),
  setBackupSettings: (settings: BackupSettings) =>
    invoke<AppSettings>("set_backup_settings", { settings }),
  deleteBackupCategory: (id: string) =>
    invoke<number>("delete_backup_category", { id }),
  revealBackupLocation: (id: string) =>
    invoke<void>("reveal_backup_location", { id }),

  getCloudSettings: () => invoke<CloudSettingsView>("get_cloud_settings"),
  setCloudSettings: (input: CloudSettingsInput) =>
    invoke<CloudSettingsView>("set_cloud_settings", { input }),
  setActiveWebdavAccount: (accountId: string) =>
    invoke<CloudSettingsView>("set_active_webdav_account", { accountId }),
  exportWebdavAccounts: (path: string, passphrase: string) =>
    invoke<number>("export_webdav_accounts", { path, passphrase }),
  previewWebdavAccountsImport: (path: string, passphrase: string) =>
    invoke<WebDavAccountsPreview>("preview_webdav_accounts_import", {
      path,
      passphrase,
    }),
  importWebdavAccounts: (
    path: string,
    passphrase: string,
    mode: WebDavImportMode,
  ) =>
    invoke<CloudSettingsView>("import_webdav_accounts", {
      path,
      passphrase,
      mode,
    }),
  testCloudConnection: (input: CloudTestInput) =>
    invoke<number>("test_cloud_connection", { input }),
  getCloudStatus: () => invoke<CloudStatus>("get_cloud_status"),
  getCloudStatusCached: () => invoke<CloudStatus>("get_cloud_status_cached"),
  cloudUploadNow: () => invoke<CloudStatus>("cloud_upload_now"),
  cloudRestoreLatest: () =>
    invoke<CloudRestoreReport>("cloud_restore_latest"),

  getGitStatus: () => invoke<GitStatus>("get_git_status"),
  gitInit: (branch?: string) =>
    invoke<GitStatus>("git_init", { branch: branch ?? null }),
  gitSetRemote: (remote: string | null, branch: string) =>
    invoke<GitStatus>("git_set_remote", { remote, branch }),
  gitVerifyRemote: (remote: string | null, branch: string) =>
    invoke<GitStatus>("git_verify_remote", { remote, branch }),
  gitCommitNow: (message?: string) =>
    invoke<GitStatus>("git_commit_now", { message: message ?? null }),
  gitPushNow: () => invoke<GitStatus>("git_push_now"),
  gitPullNow: () => invoke<PullOutcome>("git_pull_now"),
  gitListCommits: (limit?: number) =>
    invoke<GitCommit[]>("git_list_commits", { limit: limit ?? null }),
  gitRestoreCommit: (hash: string) =>
    invoke<GitRestoreReport>("git_restore_commit", { hash }),
  gitResolveConflict: (action: "keepLocal" | "keepRemote") =>
    invoke<GitStatus>("git_resolve_conflict", { action }),
  getSkillRepos: () => invoke<SkillRepo[]>("get_skill_repos"),
  setSkillRepos: (repos: SkillRepo[]) =>
    invoke<SkillRepo[]>("set_skill_repos", { repos }),
  /** `force` 跳过本地缓存；`extraRepos` 是用户勾选的「已安装 Skill 来源仓库」。 */
  discoverSkills: (options?: { force?: boolean; extraRepos?: SkillRepo[] }) =>
    invoke<SkillDiscoveryReport>("discover_available_skills", {
      force: options?.force ?? false,
      extraRepos: options?.extraRepos ?? [],
    }),
  /** 在系统浏览器打开 GitHub 页面（后端会再校验协议与主机）。 */
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  installDiscoveredSkill: (input: DiscoveredSkillInstallInput, policy: ConflictPolicy) =>
    invoke<SkillInstallOutcome>("install_discovered_skill", { input, policy }),
  searchSkillsSh: (query: string, limit: number, offset: number) =>
    invoke<SkillsShSearchResult>("search_skills_sh", { query, limit, offset }),
  /** 扫描各 agent 的 skills 落点，列出不是我们落的 Skill（只读）。 */
  scanUnmanagedSkills: () => invoke<UnmanagedSkillReport>("scan_unmanaged_skills"),
  /** 收进真源，并按选择把盘上那份外来目录接管成指向真源的部署。 */
  importUnmanagedSkills: (inputs: UnmanagedImportInput[], policy: ConflictPolicy) =>
    invoke<UnmanagedImportReport>("import_unmanaged_skills", { inputs, policy }),
  /** 删除盘上那份未纳管副本：链接只解链，真目录先整份留底再删；不碰真源。 */
  discardUnmanagedSkills: (directories: string[]) =>
    invoke<DiscardReport>("discard_unmanaged_skills", { directories }),
  listSkillsShTrending: (page: number) =>
    invoke<SkillsShTrendingResult>("list_skills_sh_trending", { page }),
  checkAppUpdate: () => invoke<UpdateInfo | null>("check_app_update"),
  installAppUpdate: () => invoke<boolean>("install_app_update"),

  listAgents: () => invoke<AgentStatus[]>("list_agents"),
  checkAgentVersions: () => invoke<AgentVersionReport>("check_agent_versions"),
  importPreview: () => invoke<ImportPreview>("import_preview"),
  importApply: (policy: ConflictPolicy) => invoke<ImportSummary>("import_apply", { policy }),
  revertLast: () => invoke<ApplyReport>("revert_last"),
  setMcpEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<ApplyReport>("set_mcp_enabled", { id, agentId, enabled }),
  /** 返回实测的落地方式：symlink / junction / copy / already / removed / absent / detached（落点是别人的东西，只退勾选不删文件） */
  setSkillEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<string>("set_skill_enabled", { id, agentId, enabled }),
  activatePrompt: (
    promptId: string,
    agentId: string,
    options?: { confirm?: boolean; saveExistingAs?: string },
  ) =>
    invoke<ActivateOutcome>("activate_prompt", {
      promptId,
      agentId,
      confirm: options?.confirm ?? false,
      saveExistingAs: options?.saveExistingAs,
    }),
  deactivatePrompt: (agentId: string) =>
    invoke<boolean>("deactivate_prompt", { agentId }),
  /** 读取 agent 提示词目标文件的当前内容；文件不存在返回 null（只读，不写盘）。 */
  readPromptTarget: (agentId: string) =>
    invoke<PromptTarget | null>("read_prompt_target", { agentId }),
  /** 用系统默认程序打开 agent 的提示词目标文件；文件不存在时后端报错。 */
  openPromptTarget: (agentId: string) =>
    invoke<void>("open_prompt_target", { agentId }),

  /** pi 的系统提示文件（SYSTEM.md / APPEND_SYSTEM.md）。 */
  readPiPromptFile: (kind: PiPromptFileKind) =>
    invoke<PiPromptFileSnapshot>("read_pi_prompt_file", { kind }),
  replacePiPromptFile: (kind: PiPromptFileKind, expectedRevision: string, content: string) =>
    invoke<PiPromptFileSnapshot>("replace_pi_prompt_file", {
      kind,
      expectedRevision,
      content,
    }),
  deletePiPromptFile: (kind: PiPromptFileKind, expectedRevision: string) =>
    invoke<boolean>("delete_pi_prompt_file", { kind, expectedRevision }),

  /** pi 的斜杠命令模板目录。 */
  listPiPromptTemplates: () =>
    invoke<PiPromptTemplate[]>("list_pi_prompt_templates"),
  savePiPromptTemplate: (
    slug: string,
    originalSlug: string | undefined,
    expectedRevision: string,
    content: string,
  ) =>
    invoke<PiPromptTemplate>("save_pi_prompt_template", {
      slug,
      originalSlug,
      expectedRevision,
      content,
    }),
  deletePiPromptTemplate: (slug: string, expectedRevision: string) =>
    invoke<boolean>("delete_pi_prompt_template", { slug, expectedRevision }),

  /** 返回实测标签：written / removed / absent；外来内容会直接报错 */
  setRuleEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<string>("set_rule_enabled", { id, agentId, enabled }),
  scanRules: (agentId: string) => invoke<ScanReport>("scan_rules", { agentId }),
  setSubagentEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<string>("set_subagent_enabled", { id, agentId, enabled }),
  scanSubagents: (agentId: string) =>
    invoke<ScanReport>("scan_subagents", { agentId }),
  setCommandEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<string>("set_command_enabled", { id, agentId, enabled }),
  scanCommands: (agentId: string) =>
    invoke<ScanReport>("scan_commands", { agentId }),
  /** 只读发现 agent 命令目录里、真源还没有的命令；确认后才走 `importUnmanagedCommands`。 */
  scanUnmanagedCommands: () => invoke<UnmanagedCommandReport>("scan_unmanaged_commands"),
  /** 把确认过的未纳管命令收进真源；只写新条目，已有同名的一律跳过。 */
  importUnmanagedCommands: (ids: string[]) =>
    invoke<ScanReport>("import_unmanaged_commands", { ids }),
  /** 最近一次跨机同步对账的结果；还没跑过时为 null。 */
  getReconcileReport: () => invoke<ReconcileReport | null>("get_reconcile_report"),
  setHookEnabled: (id: string, agentId: string, enabled: boolean) =>
    invoke<ApplyReport>("set_hook_enabled", { id, agentId, enabled }),
  /** 该 agent 的 hook 文件里不是本工具写的条目数 */
  foreignHookCount: (agentId: string) => invoke<number>("foreign_hook_count", { agentId }),
  /** null = 不需要用户额外打开开关 */
  hooksGateStatus: (agentId: string) =>
    invoke<HooksNeedUserAction | null>("hooks_gate_status", { agentId }),

  rescanDrift: () => invoke<DriftRecord[]>("rescan_drift"),
  listDrifts: () => invoke<DriftRecord[]>("list_drifts"),
  resolveDrift: (id: number, action: ResolveAction, agentId: string) =>
    invoke<ResolveOutcome>("resolve_drift", { id, action, agentId }),
  /** Skill 侧的落盘核对：勾选说已启用，落点还是不是我们那一份（只读，现算）。 */
  verifySkillDeployments: () =>
    invoke<SkillDeploymentIssue[]>("verify_skill_deployments"),
  /**
   * 一键处理核对结果：重刷空落点、把对侧链接换成我们的、清掉真源已删的悬空勾选。
   * 唯一会因核对结果动盘的入口，清单由服务端现算，调用前必须让用户确认过。
   */
  repairSkillDeployments: () => invoke<SkillRepairReport>("repair_skill_deployments"),

  scanSessions: () => invoke<SessionScanReport>("scan_sessions"),
  listClaudePlugins: () => invoke<PluginEntry[]>("list_claude_plugins"),
  listClaudePluginMarketplaces: () =>
    invoke<PluginMarketplace[]>("list_claude_plugin_marketplaces"),
  checkClaudePluginUpdates: () =>
    invoke<PluginCheckReport>("check_claude_plugin_updates"),
  installClaudePlugin: (id: string) =>
    invoke<PluginActionOutcome>("install_claude_plugin", { id }),
  uninstallClaudePlugin: (id: string) =>
    invoke<PluginActionOutcome>("uninstall_claude_plugin", { id }),
  setClaudePluginEnabled: (id: string, enabled: boolean) =>
    invoke<PluginActionOutcome>("set_claude_plugin_enabled", { id, enabled }),
  updateClaudePlugin: (id: string) =>
    invoke<PluginActionOutcome>("update_claude_plugin", { id }),
  addClaudePluginMarketplace: (source: string) =>
    invoke<PluginActionOutcome>("add_claude_plugin_marketplace", { source }),
  removeClaudePluginMarketplace: (name: string) =>
    invoke<PluginActionOutcome>("remove_claude_plugin_marketplace", { name }),
  refreshClaudePluginMarketplaces: () =>
    invoke<PluginActionOutcome>("refresh_claude_plugin_marketplaces"),
  revealClaudePluginLocation: (id: string) =>
    invoke<void>("reveal_claude_plugin_location", { id }),
  revealClaudeMarketplaceLocation: (name: string) =>
    invoke<void>("reveal_claude_marketplace_location", { name }),
  listSessions: (agentId?: string, query?: string, offset?: number, limit?: number) =>
    invoke<SessionSummary[]>("list_sessions", { agentId, query, offset, limit }),
  getSession: (agentId: string, sessionId: string, offset?: number, limit?: number) =>
    invoke<SessionDetail>("get_session", { agentId, sessionId, offset, limit }),
  searchSessions: (query: string, limit?: number) =>
    invoke<SessionSearchHit[]>("search_sessions", { query, limit }),
  searchInSession: (agentId: string, sessionId: string, query: string, limit?: number) =>
    invoke<SessionMatch[]>("search_in_session", { agentId, sessionId, query, limit }),
  sessionProviders: () =>
    invoke<SessionProviderStatus[]>("session_providers"),
  sessionResume: (agentId: string, sessionId: string) =>
    invoke<ResumeInfo>("session_resume", { agentId, sessionId }),
  exportSessionMarkdown: (agentId: string, sessionId: string, dest: string) =>
    invoke<string>("export_session_markdown", { agentId, sessionId, dest }),

  listProjects: () => invoke<ProjectView[]>("list_projects"),
  addProject: (path: string) => invoke<ProjectView>("add_project", { path }),
  removeProject: (id: string) => invoke<void>("remove_project", { id }),
  touchProject: (id: string) => invoke<ProjectView>("touch_project", { id }),
  setProjectAutoSync: (id: string, enabled: boolean) =>
    invoke<ProjectView>("set_project_auto_sync", { id, enabled }),
  resolveProjectLayout: (projectId: string, choice: "store" | "legacy") =>
    invoke<ProjectRelocationReport>("resolve_project_layout", { projectId, choice }),
  listProjectSkills: (projectId: string) =>
    invoke<ProjectSkillsView>("list_project_skills", { projectId }),
  revealProjectFolder: (projectId: string) =>
    invoke<void>("reveal_project_folder", { projectId }),
  setProjectSkillTargets: (projectId: string, skillId: string, targets: string[]) =>
    invoke<ProjectSkillView>("set_project_skill_targets", { projectId, skillId, targets }),
  syncProjectSkills: (projectId: string, resolutions: ProjectConflictResolution[] = []) =>
    invoke<ProjectSyncReport>("sync_project_skills", { projectId, resolutions }),
  removeProjectSkillCopy: (projectId: string, skillId: string, dir: string) =>
    invoke<ProjectSyncReport>("remove_project_skill_copy", { projectId, skillId, dir }),
  uninstallProjectSkill: (projectId: string, skillId: string) =>
    invoke<ProjectSyncReport>("uninstall_project_skill", { projectId, skillId }),
  /** v1 台账 → 项目真源的显式迁移；decisions 覆盖所有冲突与候选，否则整体拒绝。 */
  migrateProjectSkills: (projectId: string, decisions: MigrationDecision[]) =>
    invoke<ProjectMigrationReport>("migrate_project_skills", { projectId, decisions }),
  /** 把某个目录里现有的 skill 收进项目真源（先备份旧真源）。 */
  adoptProjectSkill: (projectId: string, skillId: string, dir: string) =>
    invoke<ProjectSyncReport>("adopt_project_skill", { projectId, skillId, dir }),
  readProjectSkillBody: (projectId: string, skillId: string) =>
    invoke<string>("read_project_skill_body", { projectId, skillId }),
  /** 只替换真源的 SKILL.md；渲染留给下一次同步。 */
  writeProjectSkillBody: (projectId: string, skillId: string, content: string) =>
    invoke<ProjectSyncReport>("write_project_skill_body", { projectId, skillId, content }),
  /** 装进项目真源：预览仍走全局的 previewSkillSource（只读中央库暂存，与目的端无关）。 */
  installProjectSkill: (
    projectId: string,
    input: SkillSourceInput,
    stagingId: string | null,
    selections: InstallSelection[],
    policy: ConflictPolicy,
    targets: string[],
  ) =>
    invoke<ProjectInstallReport>("install_project_skill", {
      projectId,
      input,
      stagingId,
      selections,
      policy,
      targets,
    }),
  installDiscoveredProjectSkill: (
    projectId: string,
    input: DiscoveredSkillInstallInput,
    policy: ConflictPolicy,
    targets: string[],
  ) =>
    invoke<ProjectInstallReport>("install_discovered_project_skill", {
      projectId,
      input,
      policy,
      targets,
    }),
  importProjectSkillDir: (projectId: string, source: string, targets: string[]) =>
    invoke<ProjectInstallReport>("import_project_skill_dir", { projectId, source, targets }),
  createProjectSkill: (projectId: string, skillId: string, content: string, targets: string[]) =>
    invoke<ProjectInstallReport>("create_project_skill", {
      projectId,
      skillId,
      content,
      targets,
    }),
  /** 检查结果只写本机缓存，不改随仓库提交的台账。 */
  checkProjectSkillUpdates: (projectId: string, ids?: string[]) =>
    invoke<SkillCheckReport>("check_project_skill_updates", { projectId, ids }),
  /** 只换项目真源；渲染产物留给下一次同步。 */
  updateProjectSkills: (projectId: string, ids: string[]) =>
    invoke<SkillUpdateReport>("update_project_skills", { projectId, ids }),
};

export interface ApplyReport {
  written: number;
  skipped: number;
  ok: boolean;
  backupDir: string;
  error: string | null;
  /** 这批写入实际走了哪条路径：CLI 确认过的才配得上「已生效」 */
  methodUsed: "cli" | "file";
  /** 为什么走这条（CLI 失败原因 / 没装 CLI / 已回滚）。没有额外说明时是 null。 */
  note: string | null;
}
