import { useEffect, useRef, useState } from "react";
import { open, save as saveFile } from "@tauri-apps/plugin-dialog";
import { Cloud, Eye, EyeOff, RefreshCw } from "lucide-react";
import { Badge } from "../ui/Badge";
import { Button } from "../ui/Button";
import { Checkbox } from "../ui/Checkbox";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";
import { IconButton } from "../ui/IconButton";
import { Input } from "../ui/Input";
import { Notice } from "../ui/Notice";
import { Select } from "../ui/Select";
import { formatBytes, formatRelativeTime } from "../../lib/format";
import type {
  CloudProvider,
  CloudSettingsView,
  CloudStatus,
  WebDavAccountInput,
  WebDavAccountsPreview,
  WebDavImportMode,
} from "../../types";

/**
 * 云备份表单的草稿。密码 / Secret 为 null 表示「保持不变」——
 * 后端里的密钥只存在 secrets.local.json，页面留空不能被当成清空。
 * 两个通道的字段放在同一份草稿里，切换标签页时未保存的输入不会丢。
 */
export interface CloudDraft {
  provider: CloudProvider;
  /** WebDAV 完整账号列表；保存时整表提交。 */
  webdavAccounts: WebDavAccountInput[];
  /** 当前选中的账号 id；保存后成为后端当前账号。 */
  activeWebdav: string | null;
  /** 当前选中账号的连接参数，仅用于「测试连接」。 */
  baseUrl: string;
  username: string;
  remoteDir: string;
  password: string | null;
  webdavAccountId: string | null;
  ossRegion: string;
  ossBucket: string;
  ossAccessKeyId: string;
  ossPrefix: string;
  ossAccessKeySecret: string | null;
}

interface WebDavForm {
  id: string;
  name: string;
  baseUrl: string;
  username: string;
  remoteDir: string;
  password: string;
  passwordDirty: boolean;
  hasPassword: boolean;
  /** 本地新建、尚未保存的账号。 */
  isNew: boolean;
}

interface ChannelDraft {
  accounts: WebDavForm[];
  selectedId: string | null;
  ossRegion: string;
  ossBucket: string;
  ossAccessKeyId: string;
  ossPrefix: string;
  ossAccessKeySecret: string;
  ossSecretDirty: boolean;
}

function freshAccountId(): string {
  return `acct-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
}

function emptyAccount(): WebDavForm {
  return {
    id: freshAccountId(),
    name: "",
    baseUrl: "",
    username: "",
    remoteDir: "ccswitchx",
    password: "",
    passwordDirty: false,
    hasPassword: false,
    isNew: true,
  };
}

function seedAccounts(cloud: CloudSettingsView): WebDavForm[] {
  if (cloud.webdavAccounts.length === 0) return [emptyAccount()];
  return cloud.webdavAccounts.map((account) => ({
    id: account.id,
    name: account.name,
    baseUrl: account.baseUrl,
    username: account.username,
    remoteDir: account.remoteDir,
    password: "",
    passwordDirty: false,
    hasPassword: account.hasPassword,
    isNew: false,
  }));
}

/** 没有任何输入的「新账号」只是占位，不参与脏检查和保存。 */
function isBlankNew(account: WebDavForm): boolean {
  return (
    account.isNew &&
    !account.name.trim() &&
    !account.baseUrl.trim() &&
    !account.username.trim() &&
    !account.passwordDirty
  );
}

function accountLabel(account: WebDavForm): string {
  if (account.name.trim()) return account.name.trim();
  const host = account.baseUrl
    .replace(/^https?:\/\//, "")
    .split("/")[0]
    .trim();
  if (account.username.trim()) {
    return `${account.username.trim()}${host ? ` @ ${host}` : ""}`;
  }
  return host || "未命名账号";
}

function remoteHost(baseUrl: string): string {
  return baseUrl.replace(/^https?:\/\//, "").split("/")[0] || "—";
}

const PROVIDER_LABEL: Record<CloudProvider, string> = {
  webdav: "WebDAV",
  oss: "阿里云 OSS",
};

function cloudState(
  status: CloudStatus | null,
  active: boolean,
): { label: string; tone: "neutral" | "success" | "warning" | "danger" } {
  if (!active) return { label: "未启用", tone: "neutral" };
  if (!status?.configured) return { label: "未配置", tone: "neutral" };
  if (status.remoteError) return { label: "连接失败", tone: "danger" };
  if (status.remote?.exists) return { label: "云端有备份", tone: "success" };
  return { label: "已配置", tone: "neutral" };
}

/**
 * 云备份区：按 `provider` 显示 WebDAV 或阿里云 OSS 的连接表单。
 * WebDAV 支持多账号：下拉切换当前账号，账号列表与密码一起随「保存配置」落盘；
 * 没有未保存修改时切换账号会立即生效，远端随之切换并作废旧同步基线。
 */
export function CloudSection({
  provider,
  cloud,
  cloudStatus,
  cloudChecking,
  loading,
  busy,
  onRefreshStatus,
  onTest,
  onSave,
  onSwitchAccount,
  onExportAccounts,
  onPreviewImport,
  onImportAccounts,
  onToggleChannel,
  onToggleAuto,
  onUpload,
  onOpenRestore,
}: {
  provider: CloudProvider;
  cloud: CloudSettingsView | null;
  cloudStatus: CloudStatus | null;
  cloudChecking: boolean;
  loading: boolean;
  busy: string | null;
  onRefreshStatus: () => void;
  onTest: (draft: CloudDraft, provider: CloudProvider) => void;
  onSave: (
    draft: CloudDraft,
    provider: CloudProvider,
  ) => Promise<CloudSettingsView | null>;
  onSwitchAccount: (accountId: string) => Promise<CloudSettingsView | null>;
  onExportAccounts: (path: string, passphrase: string) => Promise<number>;
  onPreviewImport: (
    path: string,
    passphrase: string,
  ) => Promise<WebDavAccountsPreview>;
  onImportAccounts: (
    path: string,
    passphrase: string,
    mode: WebDavImportMode,
  ) => Promise<CloudSettingsView | null>;
  onToggleChannel: (provider: CloudProvider, enabled: boolean) => void;
  onToggleAuto: (
    patch: Partial<
      Pick<CloudSettingsView, "autoUpload" | "autoDownload" | "uploadDelayHours">
    >,
  ) => void;
  onUpload: () => void;
  onOpenRestore: () => void;
}) {
  const [draft, setDraft] = useState<ChannelDraft>({
    accounts: [emptyAccount()],
    selectedId: null,
    ossRegion: "",
    ossBucket: "",
    ossAccessKeyId: "",
    ossPrefix: "ccswitchx",
    ossAccessKeySecret: "",
    ossSecretDirty: false,
  });
  const [showSecret, setShowSecret] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [exportPassphrase, setExportPassphrase] = useState("");
  const [exportConfirm, setExportConfirm] = useState("");
  const [exporting, setExporting] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [importPath, setImportPath] = useState<string | null>(null);
  const [importPassphrase, setImportPassphrase] = useState("");
  const [importPreview, setImportPreview] =
    useState<WebDavAccountsPreview | null>(null);
  const [importing, setImporting] = useState(false);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const seeded = useRef(false);

  useEffect(() => {
    if (seeded.current || !cloud) return;
    seeded.current = true;
    const accounts = seedAccounts(cloud);
    setDraft({
      accounts,
      selectedId:
        accounts.find((account) => account.id === cloud.activeWebdav)?.id ??
        accounts[0]?.id ??
        null,
      ossRegion: cloud.ossRegion,
      ossBucket: cloud.ossBucket,
      ossAccessKeyId: cloud.ossAccessKeyId,
      ossPrefix: cloud.ossPrefix,
      ossAccessKeySecret: "",
      ossSecretDirty: false,
    });
  }, [cloud]);

  const selected =
    draft.accounts.find((account) => account.id === draft.selectedId) ??
    draft.accounts[0] ??
    null;

  const updateSelected = (patch: Partial<WebDavForm>) => {
    setDraft((current) => ({
      ...current,
      accounts: current.accounts.map((account) =>
        account.id === current.selectedId ? { ...account, ...patch } : account,
      ),
    }));
  };

  const savedAccounts = cloud?.webdavAccounts ?? [];
  const payloadAccounts = draft.accounts.filter((account) => !isBlankNew(account));
  const payloadActiveId =
    payloadAccounts.find((account) => account.id === draft.selectedId)?.id ??
    payloadAccounts.find((account) => account.id === cloud?.activeWebdav)?.id ??
    payloadAccounts[0]?.id ??
    null;

  const webdavDirty =
    payloadAccounts.length !== savedAccounts.length ||
    payloadAccounts.some((account) => {
      const saved = savedAccounts.find((item) => item.id === account.id);
      return (
        !saved ||
        account.passwordDirty ||
        account.name !== saved.name ||
        account.baseUrl !== saved.baseUrl ||
        account.username !== saved.username ||
        account.remoteDir !== saved.remoteDir
      );
    }) ||
    payloadActiveId !== (cloud?.activeWebdav ?? null);

  const ossDirty =
    draft.ossSecretDirty ||
    draft.ossRegion !== (cloud?.ossRegion ?? "") ||
    draft.ossBucket !== (cloud?.ossBucket ?? "") ||
    draft.ossAccessKeyId !== (cloud?.ossAccessKeyId ?? "") ||
    draft.ossPrefix !== (cloud?.ossPrefix ?? "");
  const draftDirty = provider === "webdav" ? webdavDirty : ossDirty;

  /** 另一通道的字段取已保存值：保存本通道时不能把它清掉。 */
  const draftFor = (target: CloudProvider): CloudDraft => {
    const accounts: WebDavAccountInput[] = payloadAccounts.map((account) => ({
      id: account.id,
      name: account.name.trim(),
      baseUrl: account.baseUrl.trim(),
      username: account.username.trim(),
      remoteDir: account.remoteDir.trim(),
      password: account.passwordDirty ? account.password : null,
    }));
    const picked = accounts.find((account) => account.id === draft.selectedId);
    const selectedAccount =
      picked ??
      accounts.find((account) => account.id === cloud?.activeWebdav) ??
      accounts[0] ??
      null;
    const pickedForm = draft.accounts.find(
      (account) => account.id === draft.selectedId,
    );
    return {
      provider: target,
      webdavAccounts: accounts,
      activeWebdav: selectedAccount?.id ?? null,
      baseUrl:
        target === "webdav"
          ? (selectedAccount?.baseUrl ?? "")
          : (cloud?.baseUrl ?? ""),
      username:
        target === "webdav"
          ? (selectedAccount?.username ?? "")
          : (cloud?.username ?? ""),
      remoteDir:
        target === "webdav"
          ? (selectedAccount?.remoteDir ?? "")
          : (cloud?.remoteDir ?? ""),
      password:
        target === "webdav" && picked && pickedForm?.passwordDirty
          ? pickedForm.password
          : null,
      webdavAccountId:
        target === "webdav" ? (selectedAccount?.id ?? null) : null,
      ossRegion: target === "oss" ? draft.ossRegion : (cloud?.ossRegion ?? ""),
      ossBucket: target === "oss" ? draft.ossBucket : (cloud?.ossBucket ?? ""),
      ossAccessKeyId:
        target === "oss" ? draft.ossAccessKeyId : (cloud?.ossAccessKeyId ?? ""),
      ossPrefix: target === "oss" ? draft.ossPrefix : (cloud?.ossPrefix ?? ""),
      ossAccessKeySecret:
        target === "oss" && draft.ossSecretDirty
          ? draft.ossAccessKeySecret
          : null,
    };
  };

  const applySaved = (target: CloudProvider, saved: CloudSettingsView) => {
    setShowSecret(false);
    if (target === "webdav") {
      const accounts = seedAccounts(saved);
      setDraft((current) => ({
        ...current,
        accounts,
        selectedId:
          accounts.find((account) => account.id === saved.activeWebdav)?.id ??
          accounts[0]?.id ??
          null,
      }));
    } else {
      setDraft((current) => ({
        ...current,
        ossRegion: saved.ossRegion,
        ossBucket: saved.ossBucket,
        ossAccessKeyId: saved.ossAccessKeyId,
        ossPrefix: saved.ossPrefix,
        ossAccessKeySecret: "",
        ossSecretDirty: false,
      }));
    }
  };

  const save = async () => {
    const saved = await onSave(draftFor(provider), provider);
    if (saved) applySaved(provider, saved);
  };

  /** 切换账号：没有未保存修改时立即落盘，切换本身就会换远端。 */
  const selectAccount = (accountId: string) => {
    const previous = draft.selectedId;
    const next = draft.accounts.find((account) => account.id === accountId);
    setDraft((current) => ({ ...current, selectedId: accountId }));
    if (!draftDirty && next && !next.isNew) {
      void onSwitchAccount(accountId).then((saved) => {
        if (!saved) {
          setDraft((current) => ({ ...current, selectedId: previous }));
        }
      });
    }
  };

  const addAccount = () => {
    const account = emptyAccount();
    setDraft((current) => ({
      ...current,
      accounts: [...current.accounts, account],
      selectedId: account.id,
    }));
  };

  const removeAccount = (accountId: string) => {
    setDraft((current) => {
      const accounts = current.accounts.filter(
        (account) => account.id !== accountId,
      );
      const next = accounts.length > 0 ? accounts : [emptyAccount()];
      return { ...current, accounts: next, selectedId: next[0]?.id ?? null };
    });
    setDeleteOpen(false);
  };

  const requestDelete = () => {
    if (!selected) return;
    if (selected.isNew) {
      removeAccount(selected.id);
      return;
    }
    setDeleteOpen(true);
  };

  const startExport = () => {
    setDialogError(null);
    setExportPassphrase("");
    setExportConfirm("");
    setExportOpen(true);
  };

  const confirmExport = async () => {
    if (exportPassphrase.length < 8) {
      setDialogError("加密口令至少需要 8 个字符");
      return;
    }
    if (exportPassphrase !== exportConfirm) {
      setDialogError("两次输入的口令不一致");
      return;
    }
    let path: string | null;
    try {
      path = await saveFile({
        defaultPath: "cc-switch-webdav-accounts.json",
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
    } catch (reason) {
      setDialogError(String(reason));
      return;
    }
    if (!path) return;
    setExporting(true);
    setDialogError(null);
    try {
      await onExportAccounts(path, exportPassphrase);
      setExportOpen(false);
    } catch (reason) {
      setDialogError(String(reason));
    } finally {
      setExporting(false);
    }
  };

  const startImport = async () => {
    setDialogError(null);
    setImportPreview(null);
    setImportPassphrase("");
    setImportPath(null);
    let picked: string | string[] | null;
    try {
      picked = await open({
        multiple: false,
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
    } catch {
      return;
    }
    if (typeof picked !== "string") return;
    setImportPath(picked);
    setImportOpen(true);
  };

  const decryptPreview = async () => {
    if (!importPath || !importPassphrase) {
      setDialogError("请输入导出时设置的口令");
      return;
    }
    setImporting(true);
    setDialogError(null);
    try {
      setImportPreview(await onPreviewImport(importPath, importPassphrase));
    } catch (reason) {
      setDialogError(String(reason));
    } finally {
      setImporting(false);
    }
  };

  const applyImport = async (mode: WebDavImportMode) => {
    if (!importPath) return;
    setImporting(true);
    setDialogError(null);
    try {
      const saved = await onImportAccounts(importPath, importPassphrase, mode);
      if (saved) applySaved("webdav", saved);
      setImportOpen(false);
    } catch (reason) {
      setDialogError(String(reason));
    } finally {
      setImporting(false);
    }
  };

  const active = !!cloud?.enabled && cloud.provider === provider;
  // 状态与手动操作跟随「当前配置的通道」，不要求它已启用；自动任务才要求启用。
  const statusVisible = !!cloud && cloud.provider === provider;
  // 启用只认已保存的配置：草稿没保存就启用，自动任务会拿着旧连接跑。
  const configured =
    provider === "webdav"
      ? !!cloud?.baseUrl && !!cloud?.username && !!cloud?.hasPassword
      : !!cloud?.ossRegion &&
        !!cloud?.ossBucket &&
        !!cloud?.ossAccessKeyId &&
        !!cloud?.hasOssSecret;
  const canEnable = configured && !draftDirty && !busy;

  const knownMissing =
    statusVisible && cloudStatus?.remote?.exists === false;
  const knownIncompatible =
    statusVisible &&
    (cloudStatus?.manifest?.compatible === false ||
      !!cloudStatus?.manifestError ||
      (cloudStatus?.remote?.exists === true && !cloudStatus?.manifest));
  const restoreBlocked =
    !!busy ||
    draftDirty ||
    !statusVisible ||
    !cloudStatus?.configured ||
    knownMissing ||
    knownIncompatible;
  const delayHours = cloud?.uploadDelayHours ?? 1;
  const autoUploadHint = `改动停下 ${delayHours} 小时后上传；持续编辑最多每 ${Math.min(
    delayHours * 4,
    24,
  )} 小时补传一次，内容没变不重复上传。`;
  const badge = cloudState(cloudStatus, statusVisible);

  // 状态区展示的是「已保存的当前账号」；草稿切到别的账号还没保存时，远端路径不能跟着变。
  const remoteDir = (cloud?.remoteDir ?? "").replace(/^\/+|\/+$/g, "");
  const ossPrefix = draft.ossPrefix.trim().replace(/^\/+|\/+$/g, "");
  // 云端是 manifest + objects/ 目录，不再是单个 zip；这里展示备份所在的远端目录。
  const remotePath =
    provider === "webdav"
      ? cloud?.baseUrl
        ? `${cloud.baseUrl}/${remoteDir ? `${remoteDir}/` : ""}`
        : "—"
      : draft.ossRegion.trim() && draft.ossBucket.trim()
        ? `${draft.ossBucket.trim()}.s3.oss-${draft.ossRegion.trim()}.aliyuncs.com/${
            ossPrefix ? `${ossPrefix}/` : ""
          }`
        : "—";

  return (
    <>
      <section className="rounded-panel border border-border bg-surface">
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <Cloud size={15} className="text-fg-3" aria-hidden />
          <h3 className="text-strong text-fg-1">
            云备份（{PROVIDER_LABEL[provider]}）
          </h3>
          <Badge tone={badge.tone}>{badge.label}</Badge>
          <span className="ml-auto flex items-center gap-2">
            {statusVisible && cloudChecking && (
              <span className="text-caption text-fg-3">检查中…</span>
            )}
            <IconButton
              label="刷新云状态"
              disabled={loading || !statusVisible}
              onClick={onRefreshStatus}
            >
              <RefreshCw size={13} aria-hidden />
            </IconButton>
          </span>
        </div>

        {!cloud ? (
          <p className="px-4 py-3 text-caption text-fg-3">正在读取云备份设置…</p>
        ) : (
          <>
            <div className="space-y-3 border-b border-border px-4 py-3">
              {provider === "webdav" ? (
                <>
                  {selected?.baseUrl.startsWith("http://") && (
                    <Notice tone="warning">
                      HTTP 会明文传输凭据，仅建议在内网使用。
                    </Notice>
                  )}
                  <div className="flex flex-wrap items-end gap-2">
                    <Field
                      label="当前账号"
                      htmlFor="cloud-webdav-account"
                      className="min-w-[240px] flex-1"
                    >
                      <Select
                        id="cloud-webdav-account"
                        value={draft.selectedId ?? ""}
                        onChange={(event) => selectAccount(event.target.value)}
                      >
                        {draft.accounts.map((account) => (
                          <option key={account.id} value={account.id}>
                            {accountLabel(account)}
                          </option>
                        ))}
                      </Select>
                    </Field>
                    <div className="flex items-center gap-1.5 pb-0.5">
                      <Button size="sm" onClick={addAccount} disabled={!!busy}>
                        新增
                      </Button>
                      <Button
                        size="sm"
                        onClick={() => void startImport()}
                        disabled={!!busy || importing}
                      >
                        导入
                      </Button>
                      <Button
                        size="sm"
                        onClick={startExport}
                        disabled={
                          !!busy ||
                          exporting ||
                          payloadAccounts.length === 0
                        }
                      >
                        导出
                      </Button>
                      <Button
                        size="sm"
                        variant="danger"
                        onClick={requestDelete}
                        disabled={!selected || !!busy}
                      >
                        删除
                      </Button>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-end gap-2">
                    <Field
                      label="账号名称"
                      htmlFor="cloud-account-name"
                      className="w-48"
                    >
                      <Input
                        id="cloud-account-name"
                        placeholder="例如：坚果云 A"
                        value={selected?.name ?? ""}
                        onChange={(event) =>
                          updateSelected({ name: event.target.value })
                        }
                      />
                    </Field>
                    <Field
                      label="WebDAV 地址"
                      htmlFor="cloud-base-url"
                      className="min-w-[280px] flex-1"
                    >
                      <Input
                        id="cloud-base-url"
                        className="font-mono"
                        placeholder="https://dav.example.com/dav"
                        value={selected?.baseUrl ?? ""}
                        onChange={(event) =>
                          updateSelected({ baseUrl: event.target.value })
                        }
                      />
                    </Field>
                    <Field
                      label="用户名"
                      htmlFor="cloud-username"
                      className="w-40"
                    >
                      <Input
                        id="cloud-username"
                        value={selected?.username ?? ""}
                        onChange={(event) =>
                          updateSelected({ username: event.target.value })
                        }
                      />
                    </Field>
                  </div>
                  <div className="flex flex-wrap items-end gap-2">
                    <Field
                      label="密码"
                      htmlFor="cloud-password"
                      className="w-56"
                    >
                      <div className="flex items-center gap-1">
                        <Input
                          id="cloud-password"
                          type={showSecret ? "text" : "password"}
                          placeholder={
                            selected?.hasPassword && !selected.passwordDirty
                              ? "已保存，留空保持不变"
                              : ""
                          }
                          value={selected?.password ?? ""}
                          onChange={(event) =>
                            updateSelected({
                              password: event.target.value,
                              passwordDirty: true,
                            })
                          }
                        />
                        <IconButton
                          label={showSecret ? "隐藏密码" : "显示密码"}
                          onClick={() => setShowSecret((value) => !value)}
                        >
                          {showSecret ? (
                            <EyeOff size={14} aria-hidden />
                          ) : (
                            <Eye size={14} aria-hidden />
                          )}
                        </IconButton>
                      </div>
                    </Field>
                    <Field
                      label="远端目录"
                      htmlFor="cloud-remote-dir"
                      className="w-40"
                    >
                      <Input
                        id="cloud-remote-dir"
                        className="font-mono"
                        value={selected?.remoteDir ?? ""}
                        onChange={(event) =>
                          updateSelected({ remoteDir: event.target.value })
                        }
                      />
                    </Field>
                    <p className="pb-1.5 text-caption text-fg-3">
                      切换账号后，自动上传/下载会以新账号的远端为准。
                    </p>
                  </div>
                </>
              ) : (
                <>
                  <div className="flex flex-wrap items-end gap-2">
                    <Field label="地域" htmlFor="cloud-oss-region" className="w-44">
                      <Input
                        id="cloud-oss-region"
                        className="font-mono"
                        placeholder="cn-hangzhou"
                        value={draft.ossRegion}
                        onChange={(event) =>
                          setDraft((current) => ({
                            ...current,
                            ossRegion: event.target.value,
                          }))
                        }
                      />
                    </Field>
                    <Field label="Bucket" htmlFor="cloud-oss-bucket" className="w-52">
                      <Input
                        id="cloud-oss-bucket"
                        className="font-mono"
                        value={draft.ossBucket}
                        onChange={(event) =>
                          setDraft((current) => ({
                            ...current,
                            ossBucket: event.target.value,
                          }))
                        }
                      />
                    </Field>
                    <Field label="对象前缀" htmlFor="cloud-oss-prefix" className="w-40">
                      <Input
                        id="cloud-oss-prefix"
                        className="font-mono"
                        value={draft.ossPrefix}
                        onChange={(event) =>
                          setDraft((current) => ({
                            ...current,
                            ossPrefix: event.target.value,
                          }))
                        }
                      />
                    </Field>
                  </div>
                  <div className="flex flex-wrap items-end gap-2">
                    <Field
                      label="AccessKey ID"
                      htmlFor="cloud-oss-access-key-id"
                      className="w-64"
                    >
                      <Input
                        id="cloud-oss-access-key-id"
                        className="font-mono"
                        value={draft.ossAccessKeyId}
                        onChange={(event) =>
                          setDraft((current) => ({
                            ...current,
                            ossAccessKeyId: event.target.value,
                          }))
                        }
                      />
                    </Field>
                    <Field
                      label="AccessKey Secret"
                      htmlFor="cloud-oss-secret"
                      className="w-64"
                    >
                      <div className="flex items-center gap-1">
                        <Input
                          id="cloud-oss-secret"
                          type={showSecret ? "text" : "password"}
                          placeholder={
                            cloud.hasOssSecret && !draft.ossSecretDirty
                              ? "已保存，留空保持不变"
                              : ""
                          }
                          value={draft.ossAccessKeySecret}
                          onChange={(event) =>
                            setDraft((current) => ({
                              ...current,
                              ossAccessKeySecret: event.target.value,
                              ossSecretDirty: true,
                            }))
                          }
                        />
                        <IconButton
                          label={showSecret ? "隐藏密钥" : "显示密钥"}
                          onClick={() => setShowSecret((value) => !value)}
                        >
                          {showSecret ? (
                            <EyeOff size={14} aria-hidden />
                          ) : (
                            <Eye size={14} aria-hidden />
                          )}
                        </IconButton>
                      </div>
                    </Field>
                  </div>
                  <p className="text-caption text-fg-3">
                    走阿里云 OSS 的 S3 兼容接口；AccessKey 建议使用只授予该 Bucket
                    读写权限的 RAM 子账号。
                  </p>
                </>
              )}

              <div className="space-y-2">
                <div className="flex flex-wrap items-end gap-x-4 gap-y-2">
                  <div className="pb-1.5">
                    <Checkbox
                      id="cloud-auto-upload"
                      label="自动上传"
                      checked={cloud.autoUpload}
                      disabled={!active || !!busy}
                      onChange={(event) =>
                        onToggleAuto({ autoUpload: event.target.checked })
                      }
                    />
                  </div>
                  <Field label="上传延迟" htmlFor="cloud-upload-delay" className="w-32">
                    <Select
                      id="cloud-upload-delay"
                      value={String(cloud.uploadDelayHours)}
                      disabled={!active || !!busy}
                      onChange={(event) =>
                        onToggleAuto({ uploadDelayHours: Number(event.target.value) })
                      }
                    >
                      {[1, 6, 12, 24].map((hours) => (
                        <option key={hours} value={hours}>
                          {hours} 小时
                        </option>
                      ))}
                    </Select>
                  </Field>
                </div>
                <p className="text-caption text-fg-3">{autoUploadHint}</p>
                <div>
                  <Checkbox
                    id="cloud-auto-download"
                    label="自动下载"
                    checked={cloud.autoDownload}
                    disabled={!active || !!busy}
                    onChange={(event) =>
                      onToggleAuto({ autoDownload: event.target.checked })
                    }
                  />
                </div>
                <p className="text-caption text-fg-3">
                  启动时及每 15 分钟检查云端；有更新就覆盖本机（云端为准，覆盖前自动建安全快照）。
                </p>
              </div>
              {draftDirty && (
                <Notice tone="warning">
                  配置有未保存的更改：上传与恢复会使用已保存的连接，请先保存。
                </Notice>
              )}
              <div className="flex flex-wrap gap-2">
                <Button
                  onClick={() => onTest(draftFor(provider), provider)}
                  loading={busy === "cloud-test"}
                  disabled={
                    (provider === "webdav"
                      ? !selected?.baseUrl.trim()
                      : !draft.ossRegion.trim() || !draft.ossBucket.trim()) ||
                    (!!busy && busy !== "cloud-test")
                  }
                >
                  测试连接
                </Button>
                <Button
                  onClick={() => void save()}
                  loading={busy === "cloud-save"}
                  disabled={!!busy && busy !== "cloud-save"}
                >
                  保存配置
                </Button>
                {active ? (
                  <Button
                    variant="danger"
                    loading={busy === "cloud-channel"}
                    disabled={!!busy && busy !== "cloud-channel"}
                    onClick={() => onToggleChannel(provider, false)}
                  >
                    停用云端备份
                  </Button>
                ) : (
                  <Button
                    variant="primary"
                    loading={busy === "cloud-channel"}
                    disabled={!canEnable || (!!busy && busy !== "cloud-channel")}
                    onClick={() => onToggleChannel(provider, true)}
                  >
                    启用 {PROVIDER_LABEL[provider]} 备份
                  </Button>
                )}
                <Button
                  onClick={onUpload}
                  loading={busy === "cloud-upload"}
                  disabled={
                    !statusVisible ||
                    !cloudStatus?.configured ||
                    draftDirty ||
                    (!!busy && busy !== "cloud-upload")
                  }
                >
                  立即上传
                </Button>
                <Button
                  variant="danger"
                  disabled={restoreBlocked}
                  title={
                    restoreBlocked
                      ? "云端没有可恢复的备份，或该备份与当前版本不兼容"
                      : undefined
                  }
                  onClick={onOpenRestore}
                >
                  从云端恢复
                </Button>
              </div>
              <p className="text-caption text-fg-3">
                {active
                  ? "上传按资产增量同步：只传改动过的 skill、命令等；恢复前会自动创建本地安全快照。"
                  : "先保存完整连接配置，再启用此通道；同一时刻只能启用一种云端备份。"}
                {provider === "webdav" &&
                  " 测试连接会写入并删除一个临时小文件，以确认远端可写。"}
              </p>
            </div>

            {statusVisible && (
              <>
                <div className="grid grid-cols-2 gap-3 px-4 py-3 sm:grid-cols-3">
                  <div className="min-w-0">
                    <p className="text-caption text-fg-3">远端目录</p>
                    <p
                      className="truncate font-mono text-caption text-fg-1"
                      title={remotePath}
                    >
                      {remotePath}
                    </p>
                  </div>
                  <div className="min-w-0">
                    <p className="text-caption text-fg-3">上传来源</p>
                    <p
                      className="truncate text-body text-fg-1"
                      title={
                        cloudStatus?.manifest
                          ? `${cloudStatus.manifest.deviceName} · v${cloudStatus.manifest.appVersion} · ${
                              cloudStatus.manifest.files
                            } 个文件 · ${formatRelativeTime(cloudStatus.manifest.createdAt)}上传`
                          : "尚未探测到云端 manifest"
                      }
                    >
                      {cloudStatus?.manifest
                        ? `${cloudStatus.manifest.deviceName} · v${cloudStatus.manifest.appVersion}`
                        : "—"}
                    </p>
                  </div>
                  <div>
                    <p className="text-caption text-fg-3">远端大小</p>
                    <p className="text-body text-fg-1">
                      {cloudStatus?.remote?.sizeBytes != null
                        ? formatBytes(cloudStatus.remote.sizeBytes)
                        : "—"}
                    </p>
                  </div>
                  <div>
                    <p className="text-caption text-fg-3">远端修改时间</p>
                    <p className="text-body text-fg-1">
                      {cloudStatus?.remote?.modifiedAt
                        ? formatRelativeTime(cloudStatus.remote.modifiedAt)
                        : "—"}
                    </p>
                  </div>
                  <div>
                    <p className="text-caption text-fg-3">上次上传</p>
                    <p className="text-body text-fg-1">
                      {cloudStatus?.lastUploadAt
                        ? formatRelativeTime(cloudStatus.lastUploadAt)
                        : "—"}
                    </p>
                  </div>
                  <div>
                    <p className="text-caption text-fg-3">上次下载</p>
                    <p className="text-body text-fg-1">
                      {cloudStatus?.lastDownloadAt
                        ? formatRelativeTime(cloudStatus.lastDownloadAt)
                        : "—"}
                    </p>
                  </div>
                  <div>
                    <p className="text-caption text-fg-3">本机本月上传</p>
                    <p className="text-body text-fg-1">
                      {cloudStatus ? formatBytes(cloudStatus.uploadedBytesMonth) : "—"}
                    </p>
                  </div>
                </div>

                {cloudStatus?.remoteError && (
                  <div className="px-4 pb-3">
                    <Notice tone="danger">{cloudStatus.remoteError}</Notice>
                  </div>
                )}
                {cloudStatus?.manifest && !cloudStatus.manifest.compatible && (
                  <div className="px-4 pb-3">
                    <Notice tone="danger">
                      {`云端备份由不兼容的版本上传（manifest schema ${cloudStatus.manifest.schema}），请从源设备重新上传一次。`}
                    </Notice>
                  </div>
                )}
                {cloudStatus?.manifestError && (
                  <div className="px-4 pb-3">
                    <Notice tone="warning">
                      云端 manifest 无法解析：{cloudStatus.manifestError}
                    </Notice>
                  </div>
                )}
                {cloudStatus?.lastError && (
                  <div className="px-4 pb-3">
                    <Notice tone="warning">
                      上次上传失败：{cloudStatus.lastError}
                    </Notice>
                  </div>
                )}
                {cloudStatus?.lastDownloadError && (
                  <div className="px-4 pb-3">
                    <Notice tone="warning">
                      上次自动下载失败：{cloudStatus.lastDownloadError}
                    </Notice>
                  </div>
                )}
              </>
            )}
          </>
        )}
      </section>

      <ConfirmDialog
        open={deleteOpen}
        title="删除 WebDAV 账号？"
        body={
          selected
            ? `删除“${accountLabel(selected)}”后，它的密码也会从本机移除；点击“保存配置”后生效。`
            : undefined
        }
        confirmLabel="删除"
        danger
        onConfirm={() => selected && removeAccount(selected.id)}
        onCancel={() => setDeleteOpen(false)}
      />

      <Dialog
        open={exportOpen}
        onClose={() => !exporting && setExportOpen(false)}
        title="导出 WebDAV 账号"
        description="导出文件包含全部账号与密码，密码用口令加密；请把文件和口令分开保管。"
        footer={
          <>
            <Button
              onClick={() => setExportOpen(false)}
              disabled={exporting}
            >
              取消
            </Button>
            <Button
              variant="primary"
              loading={exporting}
              onClick={() => void confirmExport()}
            >
              选择位置并导出
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          <Field label="加密口令" htmlFor="webdav-export-passphrase">
            <Input
              id="webdav-export-passphrase"
              type="password"
              autoComplete="new-password"
              value={exportPassphrase}
              onChange={(event) => setExportPassphrase(event.target.value)}
            />
          </Field>
          <Field label="确认口令" htmlFor="webdav-export-confirm">
            <Input
              id="webdav-export-confirm"
              type="password"
              autoComplete="new-password"
              value={exportConfirm}
              onChange={(event) => setExportConfirm(event.target.value)}
            />
          </Field>
          {dialogError && <Notice tone="danger">{dialogError}</Notice>}
        </div>
      </Dialog>

      <Dialog
        open={importOpen}
        onClose={() => !importing && setImportOpen(false)}
        title="导入 WebDAV 账号"
        description={
          importPreview
            ? `解密成功，共 ${importPreview.accounts.length} 个账号。选择合并会保留本机已有账号，替换会整套覆盖。`
            : "输入导出时设置的口令，先解密预览，再决定合并或替换。"
        }
        footer={
          importPreview ? (
            <>
              <Button onClick={() => setImportOpen(false)} disabled={importing}>
                取消
              </Button>
              <Button
                onClick={() => void applyImport("merge")}
                loading={importing}
              >
                合并导入
              </Button>
              <Button
                variant="dangerSolid"
                onClick={() => void applyImport("replace")}
                loading={importing}
              >
                替换全部
              </Button>
            </>
          ) : (
            <>
              <Button onClick={() => setImportOpen(false)} disabled={importing}>
                取消
              </Button>
              <Button
                variant="primary"
                loading={importing}
                onClick={() => void decryptPreview()}
              >
                解密预览
              </Button>
            </>
          )
        }
      >
        <div className="space-y-3">
          <p
            className="truncate font-mono text-caption text-fg-3"
            title={importPath ?? ""}
          >
            {importPath}
          </p>
          <Field label="口令" htmlFor="webdav-import-passphrase">
            <Input
              id="webdav-import-passphrase"
              type="password"
              autoComplete="current-password"
              value={importPassphrase}
              onChange={(event) => setImportPassphrase(event.target.value)}
              disabled={!!importPreview}
            />
          </Field>
          {importPreview && (
            <ul className="max-h-48 space-y-1 overflow-auto">
              {importPreview.accounts.map((account, index) => (
                <li
                  key={`${account.baseUrl}-${index}`}
                  className="rounded-control border border-border px-2 py-1 text-caption"
                >
                  <span className="text-fg-1">
                    {account.name || account.username || "未命名账号"}
                  </span>
                  <span className="ml-2 text-fg-3">
                    {account.username} @ {remoteHost(account.baseUrl)}
                  </span>
                  {!account.hasPassword && (
                    <span className="ml-2 text-warning-text">无密码</span>
                  )}
                </li>
              ))}
            </ul>
          )}
          {dialogError && <Notice tone="danger">{dialogError}</Notice>}
        </div>
      </Dialog>
    </>
  );
}
