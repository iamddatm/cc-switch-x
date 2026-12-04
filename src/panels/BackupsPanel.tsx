import { useEffect, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ArchiveRestore, HardDrive } from "lucide-react";
import { Badge } from "../components/ui/Badge";
import { Button } from "../components/ui/Button";
import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { Dialog } from "../components/ui/Dialog";
import { EmptyState } from "../components/ui/EmptyState";
import { FeedbackBar } from "../components/ui/FeedbackBar";
import { Field } from "../components/ui/Field";
import { Input } from "../components/ui/Input";
import { Notice } from "../components/ui/Notice";
import { PageHeader } from "../components/ui/PageHeader";
import {
  SegmentedControl,
  type SegmentedItem,
} from "../components/ui/SegmentedControl";
import { Select } from "../components/ui/Select";
import { CloudBackupMeta } from "../components/backups/CloudBackupMeta";
import { CloudSection, type CloudDraft } from "../components/backups/CloudSection";
import { GitSection, type GitDraft } from "../components/backups/GitSection";
import { useBackups } from "../hooks/useBackups";
import { api } from "../lib/api";
import { formatBytes, formatRelativeTime } from "../lib/format";
import type {
  BackupSettings,
  CloudProvider,
  CloudSettingsInput,
  CloudSettingsView,
  GitCommit,
  SnapshotKind,
  WebDavAccountInput,
  WebDavAccountsPreview,
  WebDavImportMode,
} from "../types";

const INTERVALS = [0, 6, 12, 24, 48, 168];
const RETAINS = [3, 5, 10, 15, 20, 30, 50];

/** 远端备份只能启用一种；标签页只控制显示哪个通道的配置。 */
type BackupTab = "git" | CloudProvider;

/** 后端自动同步成功后推送的载荷；上传带大小，下载带恢复/删除数与安全快照。 */
type CloudAutoSyncedPayload =
  | { kind: "upload"; bytes: number }
  | {
      kind: "download";
      restoredFiles: number;
      removedFiles: number;
      safetyBackup: string;
    };

type CloudAutoPatch = Partial<
  Pick<CloudSettingsView, "autoUpload" | "autoDownload" | "uploadDelayHours">
>;

const KIND_LABEL: Record<SnapshotKind, string> = {
  manual: "手动",
  auto: "自动",
  preRestore: "恢复前",
  prePull: "拉取前",
};

const USAGE_LABEL: Record<string, string> = {
  snapshots: "快照",
  writes: "写入备份",
  logs: "日志",
  index: "索引",
};

function withCurrent(options: number[], current: number): number[] {
  return options.includes(current)
    ? options
    : [...options, current].sort((left, right) => left - right);
}

/**
 * 备份面板：容器持有数据、动作与确认对话框；
 * Git 与云两块字段多、形态复杂，各自拆到 components/backups/ 下。
 */
export function BackupsPanel() {
  const {
    snapshots,
    usage,
    settings,
    git,
    commits,
    cloud,
    cloudStatus,
    cloudChecking,
    loading,
    busy,
    error,
    refresh,
    refreshCloudStatus,
    run,
  } = useBackups();
  const [notice, setNotice] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [restoreTarget, setRestoreTarget] = useState<string | null>(null);
  const [cleanupTarget, setCleanupTarget] = useState<"writes" | "logs" | null>(null);
  const [gitRestoreTarget, setGitRestoreTarget] = useState<GitCommit | null>(null);
  const [conflictAction, setConflictAction] = useState<"keepLocal" | "keepRemote" | null>(
    null,
  );
  const [cloudRestoreOpen, setCloudRestoreOpen] = useState(false);
  const [cloudRefreshing, setCloudRefreshing] = useState(false);
  const [restoreProgress, setRestoreProgress] = useState<{
    received: number;
    total: number;
  } | null>(null);
  /** 标签页只切显示，不改配置；首次加载后跟随当前启用的方式。 */
  const [tab, setTab] = useState<BackupTab>("webdav");
  const tabSeeded = useRef(false);
  /** 用户先点了标签就以用户为准，数据到齐后不再覆盖。 */
  const tabTouched = useRef(false);
  const selectTab = (value: BackupTab) => {
    tabTouched.current = true;
    setTab(value);
  };

  // 恢复期间后端按块推下载进度；确认框关掉就断开监听。
  useEffect(() => {
    if (!cloudRestoreOpen) {
      setRestoreProgress(null);
      return;
    }
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    void listen<{ received: number; total: number }>(
      "cloud-restore-progress",
      (event) => setRestoreProgress(event.payload),
    ).then((stop) => {
      if (cancelled) stop();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [cloudRestoreOpen]);

  // 后台 worker 完成自动上传/下载后推送事件：整面板刷新（含新安全快照与清理结果），
  // 并在固定提示条里说明本次同步结果。
  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    void listen<CloudAutoSyncedPayload>("cloud-auto-synced", (event) => {
      const payload = event.payload;
      setNotice(
        payload.kind === "download"
          ? `已自动从云端恢复 ${payload.restoredFiles} 个文件，删除 ${payload.removedFiles} 个；安全快照：${payload.safetyBackup}`
          : `已自动同步云端备份（当前 ${formatBytes(payload.bytes)}）`,
      );
      void refresh();
    }).then((stop) => {
      if (cancelled) stop();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  // 初版数据到齐后只定位一次：启用云通道就显示它，否则 Git 已就绪就显示 Git。
  useEffect(() => {
    if (tabSeeded.current || tabTouched.current || !cloud || !git || !settings) {
      return;
    }
    tabSeeded.current = true;
    setTab(
      cloud.enabled
        ? cloud.provider
        : settings.git.enabled && git.remoteVerified
          ? "git"
          : "webdav",
    );
  }, [cloud, git, settings]);

  /** 打开确认框后先拉一次远端状态：缓存可能已经过期，不能拿旧包信息确认覆盖。 */
  const openCloudRestore = async () => {
    setCloudRestoreOpen(true);
    setCloudRefreshing(true);
    try {
      await refreshCloudStatus();
    } finally {
      setCloudRefreshing(false);
    }
  };

  const act = async (key: string, action: () => Promise<unknown>, success?: string) => {
    setNotice(null);
    try {
      await run(key, action);
      if (success) setNotice(success);
    } catch {
      // hook 已把错误写进 error
    }
  };

  const savePolicy = (patch: Partial<Pick<BackupSettings, "intervalHours" | "retainCount">>) => {
    if (!settings) return;
    void act(
      "policy",
      () => api.setBackupSettings({ ...settings, ...patch }),
      "备份策略已保存",
    );
  };

  const saveGitToggle = (patch: Partial<BackupSettings["git"]>) => {
    if (!settings) return;
    void act("git-settings", () =>
      api.setBackupSettings({
        ...settings,
        git: { ...settings.git, ...patch },
      }),
    );
  };

  /** 空地址在后端语义是「清除远端」，草稿的裁剪与翻译只在这一处发生。 */
  const gitEndpoint = (draft: GitDraft) => ({
    remote: draft.remote.trim() || null,
    branch: draft.branch.trim() || "main",
  });

  const saveRemote = (draft: GitDraft) => {
    const { remote, branch } = gitEndpoint(draft);
    void act("git-remote", () => api.gitSetRemote(remote, branch), "远端设置已保存");
  };

  const verifyRemote = async (draft: GitDraft) => {
    const { remote, branch } = gitEndpoint(draft);
    setNotice(null);
    try {
      await run("git-verify", () => api.gitVerifyRemote(remote, branch));
      setNotice("远端验证通过，可以启用 Git 备份");
    } catch {
      // 错误已展示；验证失败时地址仍已保存，刷新一次让状态同步
      void refresh();
    }
  };

  const createSnapshot = () => {
    void act(
      "create",
      async () => {
        const info = await api.createBackupSnapshot();
        setNotice(`已创建快照：${info.name}`);
      },
    );
  };

  const confirmRename = async () => {
    if (!renameTarget || !renameValue.trim()) return;
    setNotice(null);
    try {
      await run("rename", () =>
        api.renameBackupSnapshot(renameTarget, renameValue.trim()),
      );
      setNotice(`快照已重命名为「${renameValue.trim()}」`);
      setRenameTarget(null);
    } catch {
      // 错误已展示
    }
  };

  const confirmDelete = async () => {
    if (!deleteTarget) return;
    setNotice(null);
    try {
      await run("delete", () => api.deleteBackupSnapshot(deleteTarget));
      setNotice(`已删除快照「${deleteTarget}」`);
      setDeleteTarget(null);
    } catch {
      // 错误已展示
    }
  };

  const confirmRestore = async () => {
    if (!restoreTarget) return;
    setNotice(null);
    try {
      const report = await run("restore", () =>
        api.restoreBackupSnapshot(restoreTarget),
      );
      setNotice(
        `已恢复 ${report.restoredFiles} 个文件，删除 ${report.removedFiles} 项；安全快照：${report.safetyBackup}`,
      );
      setRestoreTarget(null);
    } catch {
      // 错误已展示
    }
  };

  const confirmCleanup = async () => {
    if (!cleanupTarget) return;
    setNotice(null);
    try {
      const freed = await run("cleanup", () =>
        api.deleteBackupCategory(cleanupTarget),
      );
      setNotice(`已清理，释放 ${formatBytes(freed)}`);
      setCleanupTarget(null);
    } catch {
      // 错误已展示
    }
  };

  const pullNow = async () => {
    setNotice(null);
    try {
      const outcome = await run("pull", () => api.gitPullNow());
      if (outcome.kind === "pulled") {
        setNotice(
          `已拉取 ${outcome.commits} 个提交；安全快照：${outcome.safetyBackup}`,
        );
      } else if (outcome.kind === "conflict") {
        setNotice(`拉取冲突：${outcome.files.join("、")}`);
      } else if (outcome.kind === "noRemote") {
        setNotice("远端还没有这个分支，先推送一次即可");
      } else {
        setNotice("远端没有新提交");
      }
    } catch {
      // 错误已展示
    }
  };

  const confirmGitRestore = async () => {
    if (!gitRestoreTarget) return;
    setNotice(null);
    try {
      const report = await run("git-restore", () =>
        api.gitRestoreCommit(gitRestoreTarget.hash),
      );
      setNotice(
        `已恢复到 ${gitRestoreTarget.shortHash}，新提交 ${report.commit.slice(0, 8)}；安全快照：${report.safetyBackup}`,
      );
      setGitRestoreTarget(null);
    } catch {
      // 错误已展示
    }
  };

  const confirmConflict = async () => {
    if (!conflictAction) return;
    setNotice(null);
    try {
      await run("conflict", () => api.gitResolveConflict(conflictAction));
      setNotice(
        conflictAction === "keepLocal"
          ? "已保留本地并覆盖远端"
          : "已用远端覆盖本地；恢复前快照保留在快照列表里",
      );
      setConflictAction(null);
    } catch {
      // 错误已展示
    }
  };

  /** 把已保存的账号视图转成保存输入：密码传 null 表示保持不变。 */
  const savedAccountsInput = (
    view: CloudSettingsView | null,
  ): WebDavAccountInput[] =>
    (view?.webdavAccounts ?? []).map((account) => ({
      id: account.id,
      name: account.name,
      baseUrl: account.baseUrl,
      username: account.username,
      remoteDir: account.remoteDir,
      password: null,
    }));

  /** 把表单草稿与当前已保存的开关拼成完整输入；两个通道的字段一起传，避免清掉另一边。 */
  const buildCloudInput = (
    draft: CloudDraft,
    overrides: Partial<CloudSettingsInput> = {},
  ): CloudSettingsInput => ({
    provider: cloud?.provider ?? "webdav",
    enabled: cloud?.enabled ?? false,
    autoUpload: cloud?.autoUpload ?? false,
    autoDownload: cloud?.autoDownload ?? false,
    uploadDelayHours: cloud?.uploadDelayHours ?? 1,
    webdavAccounts: draft.webdavAccounts,
    activeWebdav: draft.activeWebdav,
    baseUrl: draft.baseUrl.trim(),
    username: draft.username.trim(),
    password: draft.password,
    remoteDir: draft.remoteDir.trim(),
    // 保存时不需要指定账号 id；保持字段存在，让保存与策略切换的输入形状一致。
    webdavAccountId: null,
    ossRegion: draft.ossRegion.trim(),
    ossBucket: draft.ossBucket.trim(),
    ossAccessKeyId: draft.ossAccessKeyId.trim(),
    ossAccessKeySecret: draft.ossAccessKeySecret,
    ossPrefix: draft.ossPrefix.trim(),
    ...overrides,
  });

  /** 保存成功要把后端回读的配置交还给分区，让它把草稿与 dirty 标记收干净。 */
  const saveCloud = async (draft: CloudDraft) => {
    setNotice(null);
    try {
      const saved = await run("cloud-save", () =>
        api.setCloudSettings(buildCloudInput(draft)),
      );
      setNotice("云备份设置已保存");
      return saved;
    } catch {
      // 错误已展示
      return null;
    }
  };

  /** 自动上传/下载是策略而非草稿：切换即保存，避免和连接字段的「保存」混在一起。 */
  const toggleCloudAuto = (patch: CloudAutoPatch) => {
    if (!cloud || !cloud.enabled) return;
    const connection = {
      webdavAccounts: savedAccountsInput(cloud),
      activeWebdav: cloud.activeWebdav,
      baseUrl: cloud.baseUrl,
      username: cloud.username,
      remoteDir: cloud.remoteDir,
      ossRegion: cloud.ossRegion,
      ossBucket: cloud.ossBucket,
      ossAccessKeyId: cloud.ossAccessKeyId,
      ossPrefix: cloud.ossPrefix,
    };
    void act("cloud-auto", () =>
      api.setCloudSettings({
        ...connection,
        provider: cloud.provider,
        enabled: true,
        autoUpload: patch.autoUpload ?? cloud.autoUpload,
        autoDownload: patch.autoDownload ?? cloud.autoDownload,
        uploadDelayHours: patch.uploadDelayHours ?? cloud.uploadDelayHours,
        password: null,
        webdavAccountId: null,
        ossAccessKeySecret: null,
      }),
    );
  };

  /** 启用 / 停用远端通道：启用时只认已保存的配置，两个通道互斥由后端保证。 */
  const toggleChannel = (provider: CloudProvider, enabled: boolean) => {
    if (!cloud) return;
    void act(
      "cloud-channel",
      () =>
        api.setCloudSettings({
          provider,
          enabled,
          autoUpload: enabled ? cloud.autoUpload : false,
          autoDownload: enabled ? cloud.autoDownload : false,
          uploadDelayHours: cloud.uploadDelayHours,
          webdavAccounts: savedAccountsInput(cloud),
          activeWebdav: cloud.activeWebdav,
          baseUrl: cloud.baseUrl,
          username: cloud.username,
          password: null,
          remoteDir: cloud.remoteDir,
          webdavAccountId: null,
          ossRegion: cloud.ossRegion,
          ossBucket: cloud.ossBucket,
          ossAccessKeyId: cloud.ossAccessKeyId,
          ossAccessKeySecret: null,
          ossPrefix: cloud.ossPrefix,
        }),
      enabled
        ? provider === "oss"
          ? "已启用阿里云 OSS 备份"
          : "已启用 WebDAV 云备份"
        : "已停用云端备份",
    );
  };

  /** 下拉切换账号：没有未保存修改时立即生效，切换本身就会换远端。 */
  const switchWebdavAccount = async (accountId: string) => {
    setNotice(null);
    try {
      return await run("cloud-account-switch", () =>
        api.setActiveWebdavAccount(accountId),
      );
    } catch {
      return null;
    }
  };

  // 导出只读设置，不联网；不用 run() 触发整面板刷新，避免离线时顺带探测云端。
  const exportWebdavAccounts = async (path: string, passphrase: string) => {
    setNotice(null);
    const count = await api.exportWebdavAccounts(path, passphrase);
    setNotice(`已导出 ${count} 个 WebDAV 账号`);
    return count;
  };

  const previewWebdavImport = (
    path: string,
    passphrase: string,
  ): Promise<WebDavAccountsPreview> =>
    api.previewWebdavAccountsImport(path, passphrase);

  const importWebdavAccounts = async (
    path: string,
    passphrase: string,
    mode: WebDavImportMode,
  ) => {
    setNotice(null);
    const saved = await run("cloud-import", () =>
      api.importWebdavAccounts(path, passphrase, mode),
    );
    setNotice(
      mode === "merge" ? "已合并导入 WebDAV 账号" : "已替换全部 WebDAV 账号",
    );
    return saved;
  };

  const testCloud = async (draft: CloudDraft, provider: CloudProvider) => {
    setNotice(null);
    try {
      const latency = await run("cloud-test", () =>
        api.testCloudConnection({
          provider,
          baseUrl: draft.baseUrl.trim(),
          username: draft.username.trim(),
          password: draft.password,
          remoteDir: draft.remoteDir.trim(),
          webdavAccountId: draft.webdavAccountId,
          ossRegion: draft.ossRegion.trim(),
          ossBucket: draft.ossBucket.trim(),
          ossAccessKeyId: draft.ossAccessKeyId.trim(),
          ossAccessKeySecret: draft.ossAccessKeySecret,
          ossPrefix: draft.ossPrefix.trim(),
        }),
      );
      setNotice(`连接成功（${latency} ms）`);
    } catch {
      // 错误已展示
    }
  };

  const uploadCloud = async () => {
    setNotice(null);
    try {
      const status = await run("cloud-upload", () => api.cloudUploadNow());
      const size = status.remote?.sizeBytes;
      setNotice(
        size != null
          ? `云端备份已更新（当前 ${formatBytes(size)}）`
          : "云端备份已更新",
      );
    } catch {
      // 错误已展示
    }
  };

  const confirmCloudRestore = async () => {
    setNotice(null);
    try {
      const report = await run("cloud-restore", () => api.cloudRestoreLatest());
      setCloudRestoreOpen(false);
      setNotice(
        `已从云端恢复 ${report.restoredFiles} 个文件，删除 ${report.removedFiles} 个；安全快照：${report.safetyBackup}`,
      );
    } catch {
      // 错误已展示
    }
  };

  const interval = settings?.intervalHours ?? 24;
  const retain = settings?.retainCount ?? 10;
  const tabItems: SegmentedItem<BackupTab>[] = [
    { value: "git", label: "Git 备份" },
    { value: "webdav", label: "WebDAV" },
    { value: "oss", label: "阿里云 OSS" },
  ];
  // 标签页只切显示；未激活的面板保持挂载，切回来时表单草稿还在。
  const cloudTab: CloudProvider = tab === "oss" ? "oss" : "webdav";
  const currentChannel = cloud?.enabled ? cloud.provider : null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader
        icon={ArchiveRestore}
        title="备份"
        description="快照可跨机器恢复；Git、WebDAV 与阿里云 OSS 可把真源同步到远端。"
        actions={
          <>
            <Button
              variant="primary"
              onClick={createSnapshot}
              loading={busy === "create"}
              disabled={!!busy && busy !== "create"}
            >
              立即备份
            </Button>
            <Button onClick={() => void refresh()} loading={loading}>
              刷新
            </Button>
          </>
        }
      />
      {/* 面板比一屏长，提示固定在滚动区上方：在页底的 Git / WebDAV 区点完按钮也能立刻看到结果。 */}
      {(error || notice) && (
        <FeedbackBar className="max-w-4xl">
          {error && <Notice tone="danger">{error}</Notice>}
          {notice && <Notice tone="success">{notice}</Notice>}
        </FeedbackBar>
      )}
      <div className="min-h-0 flex-1 overflow-auto px-6 py-5">
        <div className="max-w-4xl space-y-6">
          <section className="rounded-panel border border-border bg-surface px-4 py-3">
            <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
              <div className="min-w-0 flex-1">
                <h3 className="text-strong text-fg-1">远端备份方式</h3>
                <p className="text-caption text-fg-3">
                  Git、WebDAV 与阿里云 OSS 只能启用一种；标签页只切换显示，未保存的填写不会丢。本机快照不受影响。
                </p>
              </div>
              <SegmentedControl
                ariaLabel="远端备份方式"
                value={tab}
                items={tabItems}
                onValueChange={selectTab}
              />
            </div>
            {currentChannel && (
              <p className="mt-2 text-caption text-fg-3">
                当前启用：
                {currentChannel === "oss" ? "阿里云 OSS" : "WebDAV 云备份"}
              </p>
            )}
          </section>

          {/* 三个面板都保持挂载，只切换可见性：切回来时未保存的草稿还在。 */}
          <div hidden={tab !== "git"}>
            <GitSection
              git={git}
              settings={settings}
              commits={commits}
              busy={busy}
              onInit={() =>
                void act("git-init", () => api.gitInit(), "Git 备份已初始化")
              }
              onSaveRemote={saveRemote}
              onVerifyRemote={(draft) => void verifyRemote(draft)}
              onToggle={saveGitToggle}
              onCommit={() =>
                void act("commit", () => api.gitCommitNow(), "已提交当前真源")
              }
              onPull={() => void pullNow()}
              onPush={() => void act("push", () => api.gitPushNow(), "已推送到远端")}
              onRestoreCommit={setGitRestoreTarget}
              onResolveConflict={setConflictAction}
              onRevealStore={() =>
                void act("reveal", () => api.revealBackupLocation("store"))
              }
            />
          </div>

          <div hidden={tab !== "webdav" && tab !== "oss"}>
            <CloudSection
              provider={cloudTab}
              cloud={cloud}
              cloudStatus={cloudStatus}
              cloudChecking={cloudChecking}
              loading={loading}
              busy={busy}
              onRefreshStatus={() => void refreshCloudStatus()}
              onTest={(draft, provider) => void testCloud(draft, provider)}
              onSave={saveCloud}
              onSwitchAccount={switchWebdavAccount}
              onExportAccounts={exportWebdavAccounts}
              onPreviewImport={previewWebdavImport}
              onImportAccounts={importWebdavAccounts}
              onToggleChannel={toggleChannel}
              onToggleAuto={toggleCloudAuto}
              onUpload={() => void uploadCloud()}
              onOpenRestore={() => void openCloudRestore()}
            />
          </div>

          <section className="rounded-panel border border-border bg-surface">
            <div className="flex items-center gap-2 border-b border-border px-4 py-3">
              <ArchiveRestore size={15} className="text-fg-3" aria-hidden />
              <h3 className="text-strong text-fg-1">快照</h3>
              <span className="text-caption text-fg-3">
                只包含 assets/、agents/ 与 .gitignore
              </span>
            </div>

            <div className="flex flex-wrap items-end gap-3 border-b border-border px-4 py-3">
              <Field label="自动备份间隔" htmlFor="backup-interval" className="w-40">
                <Select
                  id="backup-interval"
                  value={String(interval)}
                  disabled={!settings || busy === "policy"}
                  onChange={(event) =>
                    savePolicy({ intervalHours: Number(event.target.value) })
                  }
                >
                  {withCurrent(INTERVALS, interval).map((hours) => (
                    <option key={hours} value={hours}>
                      {hours === 0 ? "关闭" : `${hours} 小时`}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label="保留份数" htmlFor="backup-retain" className="w-32">
                <Select
                  id="backup-retain"
                  value={String(retain)}
                  disabled={!settings || busy === "policy"}
                  onChange={(event) =>
                    savePolicy({ retainCount: Number(event.target.value) })
                  }
                >
                  {withCurrent(RETAINS, retain).map((count) => (
                    <option key={count} value={count}>
                      {count}
                    </option>
                  ))}
                </Select>
              </Field>
              <p className="pb-1.5 text-caption text-fg-3">
                间隔为 0 时关闭自动快照；内容没有变化时不产生重复快照，也不会上传覆盖。保留数只裁剪 snapshots 目录里的旧快照，不动写入留底与日志。
              </p>
            </div>

            {snapshots.length === 0 ? (
              <EmptyState
                icon={ArchiveRestore}
                title="还没有快照"
                description="备份会打包可移植真源，恢复前还会自动创建安全快照。"
                actions={
                  <Button variant="primary" onClick={createSnapshot}>
                    创建第一份快照
                  </Button>
                }
              />
            ) : (
              <div className="max-h-[360px] overflow-auto">
                {snapshots.map((snapshot) => (
                  <div
                    key={snapshot.name}
                    className="flex items-center gap-3 border-t border-border px-4 py-2.5 transition-colors duration-150 first:border-t-0 hover:bg-subtle"
                  >
                    <Badge tone="neutral">{KIND_LABEL[snapshot.kind]}</Badge>
                    <div className="min-w-0">
                      <p className="truncate text-body text-fg-1">{snapshot.name}</p>
                      <p className="text-caption text-fg-3">
                        {formatRelativeTime(snapshot.createdAt)} ·{" "}
                        {formatBytes(snapshot.sizeBytes)} · {snapshot.files} 个文件
                      </p>
                    </div>
                    <div className="ml-auto flex shrink-0 gap-1.5">
                      <Button
                        size="sm"
                        variant="primary"
                        disabled={!!busy}
                        onClick={() => setRestoreTarget(snapshot.name)}
                      >
                        恢复
                      </Button>
                      <Button
                        size="sm"
                        disabled={!!busy}
                        onClick={() => {
                          setRenameValue(snapshot.name);
                          setRenameTarget(snapshot.name);
                        }}
                      >
                        重命名
                      </Button>
                      <Button
                        size="sm"
                        variant="danger"
                        disabled={!!busy}
                        onClick={() => setDeleteTarget(snapshot.name)}
                      >
                        删除
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          <section className="rounded-panel border border-border bg-surface">
            <div className="flex items-center gap-2 border-b border-border px-4 py-3">
              <HardDrive size={15} className="text-fg-3" aria-hidden />
              <h3 className="text-strong text-fg-1">占用空间</h3>
              {usage && (
                <span className="text-caption text-fg-3">
                  合计 {formatBytes(usage.totalBytes)}
                </span>
              )}
            </div>
            {usage ? (
              <>
                <div className="grid grid-cols-2 gap-3 px-4 py-3 sm:grid-cols-4">
                  {usage.sections.map((section) => (
                    <div key={section.id} title={section.path}>
                      <p className="text-caption text-fg-3">
                        {USAGE_LABEL[section.id] ?? section.id}
                      </p>
                      <p className="text-body text-fg-1">
                        {formatBytes(section.bytes)}
                      </p>
                      <p className="text-caption text-fg-3">{section.items} 项</p>
                    </div>
                  ))}
                </div>
                <div className="flex flex-wrap items-center gap-2 border-t border-border px-4 py-3">
                  <Button
                    size="sm"
                    onClick={() =>
                      void act("reveal", () => api.revealBackupLocation("writes"))
                    }
                  >
                    打开备份目录
                  </Button>
                  <Button
                    size="sm"
                    onClick={() =>
                      void act("reveal-store", () => api.revealBackupLocation("store"))
                    }
                  >
                    打开存储目录
                  </Button>
                  <div className="ml-auto flex gap-2">
                    <Button
                      size="sm"
                      variant="danger"
                      disabled={!!busy}
                      onClick={() => setCleanupTarget("writes")}
                    >
                      清理写入备份
                    </Button>
                    <Button
                      size="sm"
                      variant="danger"
                      disabled={!!busy}
                      onClick={() => setCleanupTarget("logs")}
                    >
                      清理日志
                    </Button>
                  </div>
                </div>
              </>
            ) : (
              <p className="px-4 py-3 text-caption text-fg-3">正在统计占用…</p>
            )}
          </section>
        </div>
      </div>

      <Dialog
        open={!!renameTarget}
        onClose={() => setRenameTarget(null)}
        title="重命名快照"
        footer={
          <>
            <Button onClick={() => setRenameTarget(null)} disabled={busy === "rename"}>
              取消
            </Button>
            <Button
              variant="primary"
              onClick={() => void confirmRename()}
              loading={busy === "rename"}
            >
              保存
            </Button>
          </>
        }
      >
        <Field label="快照名称" htmlFor="backup-rename">
          <Input
            id="backup-rename"
            value={renameValue}
            onChange={(event) => setRenameValue(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void confirmRename();
            }}
          />
        </Field>
      </Dialog>

      <ConfirmDialog
        open={cloudRestoreOpen}
        title="从云端恢复？"
        body={
          <div className="space-y-3">
            <CloudBackupMeta status={cloudStatus} />
            {cloudRefreshing && (
              <p className="text-caption text-fg-3">正在向云端确认最新状态…</p>
            )}
            <p>
              将下载云端最新包并覆盖 <code>assets/</code> 与 <code>agents/</code>，
              删除包中不存在的资产。恢复前会自动创建安全快照；本机{" "}
              <code>local/</code>、密钥与索引不会被动。
            </p>
            {busy === "cloud-restore" && restoreProgress && (
              <div className="space-y-1" role="status">
                <p className="text-caption text-fg-2">
                  正在下载云端备份：{formatBytes(restoreProgress.received)}
                  {restoreProgress.total > 0
                    ? ` / ${formatBytes(restoreProgress.total)}（${Math.min(
                        100,
                        Math.floor((restoreProgress.received / restoreProgress.total) * 100),
                      )}%）`
                    : ""}
                </p>
                {restoreProgress.total > 0 && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-subtle">
                    <div
                      className="h-full bg-action transition-[width] duration-200"
                      style={{
                        width: `${Math.min(
                          100,
                          (restoreProgress.received / restoreProgress.total) * 100,
                        )}%`,
                      }}
                    />
                  </div>
                )}
              </div>
            )}
          </div>
        }
        confirmLabel="恢复"
        pending={busy === "cloud-restore"}
        confirmDisabled={cloudRefreshing}
        onConfirm={() => void confirmCloudRestore()}
        onCancel={() => setCloudRestoreOpen(false)}
      />

      <ConfirmDialog
        open={!!deleteTarget}
        title="删除快照？"
        body={`「${deleteTarget ?? ""}」将被永久删除，无法恢复。`}
        danger
        confirmLabel="删除"
        pending={busy === "delete"}
        onConfirm={() => void confirmDelete()}
        onCancel={() => setDeleteTarget(null)}
      />

      <ConfirmDialog
        open={!!restoreTarget}
        title="恢复到此快照？"
        body={
          <>
            将用「{restoreTarget}」覆盖 <code>assets/</code> 与 <code>agents/</code>，
            删除快照里没有的资产。恢复前会自动创建安全快照；本机{" "}
            <code>local/</code>、密钥与索引不会被动。
          </>
        }
        confirmLabel="恢复"
        pending={busy === "restore"}
        onConfirm={() => void confirmRestore()}
        onCancel={() => setRestoreTarget(null)}
      />

      <ConfirmDialog
        open={!!cleanupTarget}
        title={cleanupTarget === "logs" ? "清理全部日志？" : "清理写入备份？"}
        body={
          cleanupTarget === "logs"
            ? "logs/ 下的日志会被永久删除，不影响资产与快照。"
            : "backups/ 下除 snapshots 外的写入留底会被永久删除；快照列表不受影响。"
        }
        danger
        confirmLabel="清理"
        pending={busy === "cleanup"}
        onConfirm={() => void confirmCleanup()}
        onCancel={() => setCleanupTarget(null)}
      />

      <ConfirmDialog
        open={!!gitRestoreTarget}
        title="恢复到这次提交？"
        body={
          <>
            将把工作区恢复到 {gitRestoreTarget?.shortHash} 的内容，并生成一个新提交。
            恢复前会自动创建安全快照；<code>local/</code>、<code>state/</code>{" "}
            与密钥不在 Git 中，不会被改动。
          </>
        }
        confirmLabel="恢复"
        pending={busy === "git-restore"}
        onConfirm={() => void confirmGitRestore()}
        onCancel={() => setGitRestoreTarget(null)}
      />

      <ConfirmDialog
        open={conflictAction === "keepLocal"}
        title="保留本地并覆盖远端？"
        body="会用本地提交强推覆盖远端分支。远端上尚未合并的提交会被覆盖，操作前请确认。"
        danger
        confirmLabel="保留本地"
        pending={busy === "conflict"}
        onConfirm={() => void confirmConflict()}
        onCancel={() => setConflictAction(null)}
      />

      <ConfirmDialog
        open={conflictAction === "keepRemote"}
        title="保留远端并覆盖本地？"
        body="会用远端分支覆盖本地内容和本地提交。覆盖前会自动创建安全快照，可在快照列表里找回。"
        danger
        confirmLabel="保留远端"
        pending={busy === "conflict"}
        onConfirm={() => void confirmConflict()}
        onCancel={() => setConflictAction(null)}
      />
    </div>
  );
}
