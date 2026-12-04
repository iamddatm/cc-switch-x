import { useState } from "react";
import { Puzzle, RefreshCw } from "lucide-react";
import { Badge } from "../components/ui/Badge";
import { Button } from "../components/ui/Button";
import { Checkbox } from "../components/ui/Checkbox";
import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { EmptyState } from "../components/ui/EmptyState";
import { Input } from "../components/ui/Input";
import { Notice } from "../components/ui/Notice";
import { PageHeader } from "../components/ui/PageHeader";
import { usePlugins } from "../hooks/usePlugins";
import { api } from "../lib/api";
import type { PluginActionOutcome, PluginCheckReport } from "../types";

type ConfirmKind = "install" | "uninstall" | "add-market" | "remove-market";
type ConfirmAction = { kind: ConfirmKind; id: string };

function confirmCopy({ kind, id }: ConfirmAction) {
  switch (kind) {
    case "install":
      return {
        title: "安装插件",
        confirmLabel: "确认安装",
        danger: false,
        body: (
          <>
            将从市场安装 <span className="font-mono">{id}</span>。插件可能包含命令、hooks 或 MCP
            服务；需要你确认的安装命令会被 Claude Code 拒绝，不会代为同意。
          </>
        ),
      };
    case "uninstall":
      return {
        title: "卸载插件",
        confirmLabel: "确认卸载",
        danger: true,
        body: (
          <>
            将从 user 范围卸载 <span className="font-mono">{id}</span>。插件的持久化数据会保留。
          </>
        ),
      };
    case "add-market":
      return {
        title: "添加市场",
        confirmLabel: "确认添加",
        danger: false,
        body: (
          <>
            将把 <span className="font-mono">{id}</span> 注册为插件市场，来源会被克隆到本机。请确认来源可信。
          </>
        ),
      };
    case "remove-market":
      return {
        title: "移除市场",
        confirmLabel: "确认移除",
        danger: true,
        body: (
          <>
            将从 user 范围移除市场 <span className="font-mono">{id}</span>。已安装的插件不会被卸载。
          </>
        ),
      };
  }
}

export function PluginsPanel() {
  const { plugins, marketplaces, loading, error, reload } = usePlugins();
  const [installId, setInstallId] = useState("");
  const [marketSource, setMarketSource] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkReport, setCheckReport] = useState<PluginCheckReport | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [batchConfirm, setBatchConfirm] = useState(false);
  const [batchUpdating, setBatchUpdating] = useState(false);
  const [batchFailures, setBatchFailures] = useState<string[]>([]);

  const run = async (
    id: string,
    action: () => Promise<PluginActionOutcome>,
  ): Promise<boolean> => {
    setBusyId(id);
    setActionError(null);
    setActionMessage(null);
    try {
      const outcome = await action();
      setActionMessage(
        outcome.message ?? (outcome.changed ? "操作已完成。" : "已是最新版本。"),
      );
      await reload();
      return true;
    } catch (cause) {
      setActionError(String(cause));
      return false;
    } finally {
      setBusyId(null);
    }
  };

  // 手动刷新要把上一次操作的错误/成功提示一起清掉，否则重读成功后旧提示还挂着。
  const reloadAll = () => {
    setActionError(null);
    setActionMessage(null);
    void reload();
  };

  /** 打开目录或外链：只做错误展示，不触发插件列表刷新。 */
  const quietly = async (task: () => Promise<void>) => {
    setActionError(null);
    try {
      await task();
    } catch (cause) {
      setActionError(String(cause));
    }
  };

  /** 只有 `owner/repo` 能拼成 GitHub 链接；url / 本地路径来源不渲染外链。 */
  const githubUrl = (repo: string | null): string | null =>
    repo && /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)
      ? `https://github.com/${repo}`
      : null;

  const updatesCount = checkReport?.updates.length ?? 0;
  const updateById = new Map(
    (checkReport?.updates ?? []).map((update) => [update.id, update]),
  );

  /**
   * 只读检查：先刷新市场（联网、走应用代理），再用 CLI 的市场目录版本比对。
   * 刷新失败不阻断比对，只是结果可能来自旧目录，用 checkError 说明。
   */
  const checkUpdates = async () => {
    setChecking(true);
    setCheckError(null);
    setActionError(null);
    setActionMessage(null);
    setBatchFailures([]);
    let refreshError: string | null = null;
    try {
      await api.refreshClaudePluginMarketplaces();
    } catch (cause) {
      refreshError = String(cause);
    }
    try {
      setCheckReport(await api.checkClaudePluginUpdates());
      if (refreshError) {
        setCheckError(`市场刷新失败，以下按本地目录比对：${refreshError}`);
      }
    } catch (cause) {
      setCheckError(
        refreshError
          ? `市场刷新失败：${refreshError}；检查更新失败：${String(cause)}`
          : String(cause),
      );
    } finally {
      setChecking(false);
    }
  };

  /** 单个更新：成功后把它从「可更新」列表里摘掉，徽标立即消失。 */
  const updateOne = async (id: string) => {
    setBusyId(id);
    setActionError(null);
    setActionMessage(null);
    try {
      const outcome = await api.updateClaudePlugin(id);
      setActionMessage(
        outcome.message ??
          (outcome.changed ? "插件已更新，重启 Claude Code 后生效。" : "已是最新版本。"),
      );
      setCheckReport((previous) =>
        previous
          ? {
              ...previous,
              updates: previous.updates.filter((update) => update.id !== id),
              upToDate: [...previous.upToDate, id],
            }
          : previous,
      );
      await reload();
    } catch (cause) {
      setActionError(String(cause));
    } finally {
      setBusyId(null);
    }
  };

  /** 全部更新：逐个调用 CLI；失败的留在列表里，用户可以再点一次重试。 */
  const runBatchUpdate = async () => {
    const ids = checkReport?.updates.map((update) => update.id) ?? [];
    if (ids.length === 0) return;
    setBatchConfirm(false);
    setBatchUpdating(true);
    setActionError(null);
    setActionMessage(null);
    setBatchFailures([]);
    let changed = 0;
    let upToDate = 0;
    const failed: string[] = [];
    const done: string[] = [];
    for (const id of ids) {
      try {
        const outcome = await api.updateClaudePlugin(id);
        if (outcome.changed) changed += 1;
        else upToDate += 1;
        done.push(id);
      } catch (cause) {
        failed.push(`${id}：${String(cause)}`);
      }
    }
    if (done.length > 0) {
      setCheckReport((previous) =>
        previous
          ? {
              ...previous,
              updates: previous.updates.filter((update) => !done.includes(update.id)),
              upToDate: [...previous.upToDate, ...done],
            }
          : previous,
      );
    }
    setActionMessage(
      `更新完成：已更新 ${changed} 个${upToDate ? `，已是最新 ${upToDate} 个` : ""}${
        failed.length ? `，失败 ${failed.length} 个` : ""
      }。重启 Claude Code 后生效。`,
    );
    setBatchFailures(failed);
    setBatchUpdating(false);
    await reload();
  };

  const confirmAction = async () => {
    if (!confirm) return;
    const { kind, id } = confirm;
    setConfirm(null);
    switch (kind) {
      case "install":
        await run(id, () => api.installClaudePlugin(id));
        break;
      case "uninstall":
        // 卸载成功后把「可更新」条目一起摘掉，页头计数不会停在旧值。
        if (await run(id, () => api.uninstallClaudePlugin(id))) {
          setCheckReport((previous) =>
            previous
              ? {
                  ...previous,
                  updates: previous.updates.filter((update) => update.id !== id),
                }
              : previous,
          );
        }
        break;
      case "add-market":
        await run(`market:${id}`, () => api.addClaudePluginMarketplace(id));
        break;
      case "remove-market":
        await run(`market:${id}`, () => api.removeClaudePluginMarketplace(id));
        break;
    }
  };

  const confirmDialog = confirm ? confirmCopy(confirm) : null;
  // 检查要刷新市场、批量更新要逐个跑 CLI，两者进行中都不允许同一批插件再被操作。
  const busy = busyId !== null || batchUpdating || checking;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <PageHeader
        icon={Puzzle}
        title="插件"
        description="Claude Code 插件与市场（user 范围）。插件由 Claude Code 管理，这里只读写 user 范围。"
        actions={
          <>
            {updatesCount > 0 && !checking && (
              <Button
                variant="primary"
                onClick={() => setBatchConfirm(true)}
                disabled={busy || batchUpdating}
              >
                全部更新（{updatesCount} 个）
              </Button>
            )}
            <Button
              onClick={() => void checkUpdates()}
              loading={checking}
              disabled={plugins.length === 0 || busy || loading || batchUpdating}
            >
              检查更新
            </Button>
            <Button onClick={reloadAll} disabled={loading || busy || checking || batchUpdating}>
              <RefreshCw size={14} className={loading ? "animate-spin" : undefined} />
              刷新
            </Button>
          </>
        }
      />

      <div className="min-h-0 flex-1 overflow-auto px-6 pb-6">
        {(error || actionError) && (
          <Notice tone="danger" className="mb-4">
            {error && <p>读取插件失败：{error}</p>}
            {actionError && <p>操作失败：{actionError}</p>}
            <div className="mt-2">
              <Button size="sm" onClick={reloadAll} disabled={busy}>
                重新读取
              </Button>
            </div>
          </Notice>
        )}
        {actionMessage && (
          <Notice tone="success" className="mb-4">
            {actionMessage}
          </Notice>
        )}
        {checking && (
          <Notice tone="info" className="mb-4">
            正在刷新市场并比对版本…
          </Notice>
        )}
        {batchUpdating && (
          <Notice tone="info" className="mb-4">
            正在逐个更新插件…完成后需要重启 Claude Code 生效。
          </Notice>
        )}
        {checkReport && !checking && (
          <Notice tone={updatesCount > 0 ? "warning" : "success"} className="mb-4">
            {updatesCount > 0
              ? `发现 ${updatesCount} 个可更新${
                  checkReport.unknown.length
                    ? `，${checkReport.unknown.length} 个无法判断`
                    : ""
                }。`
              : checkReport.unknown.length > 0
                ? `没有发现可更新；${checkReport.unknown.length} 个无法判断。`
                : "已安装的插件都是最新版本。"}
          </Notice>
        )}
        {checkReport && checkReport.unknown.length > 0 && (
          <Notice tone="info" className="mb-4">
            {checkReport.unknown
              .map((item) => `${item.name}：${item.note ?? "无法判断"}`)
              .join("；")}
          </Notice>
        )}
        {checkError && (
          <Notice tone="warning" className="mb-4">
            {checkError}
          </Notice>
        )}
        {batchFailures.length > 0 && (
          <Notice tone="danger" className="mb-4">
            更新失败 {batchFailures.length} 个：{batchFailures.join("；")}。可再点「全部更新」重试。
          </Notice>
        )}

        {error && plugins.length === 0 ? null : loading && plugins.length === 0 ? (
          <p className="py-10 text-center text-caption text-fg-3">正在读取插件…</p>
        ) : (
          <div className="space-y-6">
            <section className="rounded-panel border border-border bg-surface p-4">
              <h2 className="text-caption font-semibold text-fg-2">安装插件</h2>
              <p className="mt-1 text-caption text-fg-3">
                输入 <span className="font-mono">name@marketplace</span>，例如{" "}
                <span className="font-mono">eli5@claude-community</span>。插件可能包含会在本机执行的命令；
                需要确认时 Claude Code 会拒绝并提示，本应用不会代为同意。
              </p>
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <Input
                  className="min-w-[240px] flex-1"
                  value={installId}
                  onChange={(event) => setInstallId(event.target.value)}
                  placeholder="name@marketplace"
                  aria-label="插件 id"
                  disabled={busy}
                />
                <Button
                  onClick={() => setConfirm({ kind: "install", id: installId.trim() })}
                  disabled={busy || installId.trim().length === 0}
                >
                  安装
                </Button>
              </div>
            </section>

            <section>
              <h2 className="mb-2 text-caption font-semibold text-fg-2">
                已安装（{plugins.length}）
              </h2>
              {plugins.length === 0 ? (
                <EmptyState
                  icon={Puzzle}
                  title="没有已安装的插件"
                  description="在上面输入 name@marketplace 安装，或在 Claude Code 里用 /plugin 安装。"
                />
              ) : (
                <ul className="overflow-hidden rounded-panel border border-border bg-surface">
                  {plugins.map((plugin, index) => {
                    const update = updateById.get(plugin.id);
                    return (
                    <li
                      // 同一个插件可能同时装在多个 scope（installed_plugins.json 按 id 存数组），
                      // 只用 id 会撞 key；scope + projectPath 才能区分。
                      key={`${plugin.scope ?? "unknown"}:${plugin.projectPath ?? ""}:${plugin.id}`}
                      className="border-t border-border px-4 py-3 first:border-t-0"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-body font-medium text-fg-1">{plugin.name}</span>
                        {plugin.version && (
                          <span className="text-caption text-fg-3">v{plugin.version}</span>
                        )}
                        {update && (
                          <Badge
                            tone="warning"
                            title={`已安装 v${update.installedVersion ?? "?"}，市场目录 v${
                              update.latestVersion ?? "?"
                            }`}
                          >
                            可更新 → v{update.latestVersion ?? "?"}
                          </Badge>
                        )}
                        <Badge tone={plugin.enabled ? "success" : "neutral"}>
                          {plugin.enabled ? "已启用" : "已停用"}
                        </Badge>
                        {plugin.scope && <Badge tone="neutral">{plugin.scope}</Badge>}
                        {!plugin.manageable && (
                          <span className="text-caption text-fg-3">跟随项目，只读</span>
                        )}
                      </div>
                      <div className="mt-1 flex min-w-0 flex-wrap gap-x-3 text-caption text-fg-3">
                        <span className="font-mono">{plugin.id}</span>
                        {plugin.installPath && (
                          <button
                            type="button"
                            className="min-w-0 cursor-pointer truncate font-mono hover:text-fg-1 hover:underline"
                            title={`在资源管理器中打开：${plugin.installPath}`}
                            aria-label={`打开 ${plugin.name} 的安装目录`}
                            onClick={() =>
                              void quietly(() =>
                                api.revealClaudePluginLocation(plugin.id),
                              )
                            }
                          >
                            {plugin.installPath}
                          </button>
                        )}
                      </div>
                      {plugin.manageable && (
                        <div className="mt-2 flex flex-wrap items-center gap-3">
                          <Checkbox
                            id={`plugin-enabled-${index}`}
                            checked={plugin.enabled}
                            disabled={busy}
                            label="启用"
                            onChange={(event) =>
                              void run(plugin.id, () =>
                                api.setClaudePluginEnabled(plugin.id, event.target.checked),
                              )
                            }
                          />
                          <Button
                            size="sm"
                            loading={busyId === plugin.id}
                            disabled={busy}
                            onClick={() => void updateOne(plugin.id)}
                          >
                            更新
                          </Button>
                          <Button
                            size="sm"
                            variant="secondary"
                            disabled={busy}
                            onClick={() => setConfirm({ kind: "uninstall", id: plugin.id })}
                          >
                            卸载
                          </Button>
                        </div>
                      )}
                    </li>
                    );
                  })}
                </ul>
              )}
            </section>

            <section>
              <div className="mb-2 flex flex-wrap items-center gap-2">
                <h2 className="text-caption font-semibold text-fg-2">
                  市场（{marketplaces.length}）
                </h2>
                <div className="ml-auto flex flex-wrap items-center gap-2">
                  <Input
                    className="w-[220px]"
                    value={marketSource}
                    onChange={(event) => setMarketSource(event.target.value)}
                    placeholder="owner/repo 或 https://…"
                    aria-label="市场来源"
                    disabled={busy}
                  />
                  <Button
                    size="sm"
                    onClick={() =>
                      setConfirm({ kind: "add-market", id: marketSource.trim() })
                    }
                    disabled={busy || marketSource.trim().length === 0}
                  >
                    添加市场
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    loading={busyId === "market:all"}
                    disabled={busy || marketplaces.length === 0}
                    onClick={() =>
                      void run("market:all", () => api.refreshClaudePluginMarketplaces())
                    }
                  >
                    刷新全部
                  </Button>
                </div>
              </div>
              {marketplaces.length === 0 ? (
                <EmptyState
                  icon={Puzzle}
                  title="没有已注册的插件市场"
                  description="在上面添加 owner/repo，或在 Claude Code 里用 /plugin marketplace add 添加。"
                />
              ) : (
                <ul className="overflow-hidden rounded-panel border border-border bg-surface">
                  {marketplaces.map((marketplace, index) => (
                    <li
                      // 同名市场可能跨 scope 各有一条，用序号保证唯一。
                      key={`${marketplace.name}:${index}`}
                      className="border-t border-border px-4 py-3 first:border-t-0"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-body font-medium text-fg-1">
                          {marketplace.name}
                        </span>
                        <Badge tone="neutral">{marketplace.source || "未知来源"}</Badge>
                        <Button
                          size="sm"
                          variant="secondary"
                          className="ml-auto"
                          disabled={busy}
                          onClick={() =>
                            setConfirm({ kind: "remove-market", id: marketplace.name })
                          }
                        >
                          移除
                        </Button>
                      </div>
                      <div className="mt-1 flex min-w-0 flex-wrap gap-x-3 text-caption text-fg-3">
                        {marketplace.repo &&
                          (githubUrl(marketplace.repo) ? (
                            <button
                              type="button"
                              className="cursor-pointer font-mono hover:text-fg-1 hover:underline"
                              title={`在浏览器中打开：${githubUrl(marketplace.repo)}`}
                              aria-label={`在浏览器打开 ${marketplace.repo} 的 GitHub`}
                              onClick={() =>
                                void quietly(() =>
                                  api.openExternalUrl(
                                    `https://github.com/${marketplace.repo}`,
                                  ),
                                )
                              }
                            >
                              {marketplace.repo}
                            </button>
                          ) : (
                            <span className="font-mono">{marketplace.repo}</span>
                          ))}
                        {marketplace.installLocation && (
                          <button
                            type="button"
                            className="min-w-0 cursor-pointer truncate font-mono hover:text-fg-1 hover:underline"
                            title={`在资源管理器中打开：${marketplace.installLocation}`}
                            aria-label={`打开 ${marketplace.name} 市场的目录`}
                            onClick={() =>
                              void quietly(() =>
                                api.revealClaudeMarketplaceLocation(marketplace.name),
                              )
                            }
                          >
                            {marketplace.installLocation}
                          </button>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          </div>
        )}
      </div>

      <ConfirmDialog
        open={confirm !== null}
        title={confirmDialog?.title ?? ""}
        body={confirmDialog?.body}
        confirmLabel={confirmDialog?.confirmLabel}
        danger={confirmDialog?.danger}
        onConfirm={() => void confirmAction()}
        onCancel={() => setConfirm(null)}
      />

      <ConfirmDialog
        open={batchConfirm}
        title={`更新 ${updatesCount} 个插件？`}
        confirmLabel={`更新 ${updatesCount} 个`}
        body={
          <div className="space-y-2">
            <p>
              会逐个下载并应用市场里的最新版本，更新完成后需要重启 Claude Code 才能生效。
            </p>
            <ul
              aria-label="将要更新的插件"
              className="max-h-60 divide-y divide-border overflow-y-auto rounded-control border border-border"
            >
              {checkReport?.updates.map((update) => (
                <li key={update.id} className="flex items-baseline gap-2 px-3 py-2 text-body">
                  <span className="min-w-0 truncate font-medium text-fg-1">{update.name}</span>
                  <span className="ms-auto shrink-0 font-mono text-caption text-fg-3">
                    v{update.installedVersion ?? "?"} → v{update.latestVersion ?? "?"}
                  </span>
                </li>
              ))}
            </ul>
          </div>
        }
        onConfirm={() => void runBatchUpdate()}
        onCancel={() => setBatchConfirm(false)}
      />
    </div>
  );
}
