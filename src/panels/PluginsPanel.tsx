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
import type { PluginActionOutcome } from "../types";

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

  const run = async (id: string, action: () => Promise<PluginActionOutcome>) => {
    setBusyId(id);
    setActionError(null);
    setActionMessage(null);
    try {
      const outcome = await action();
      setActionMessage(
        outcome.message ?? (outcome.changed ? "操作已完成。" : "已是最新版本。"),
      );
      await reload();
    } catch (cause) {
      setActionError(String(cause));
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

  const confirmAction = async () => {
    if (!confirm) return;
    const { kind, id } = confirm;
    setConfirm(null);
    switch (kind) {
      case "install":
        await run(id, () => api.installClaudePlugin(id));
        break;
      case "uninstall":
        await run(id, () => api.uninstallClaudePlugin(id));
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
  const busy = busyId !== null;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <PageHeader
        icon={Puzzle}
        title="插件"
        description="Claude Code 插件与市场（user 范围）。插件由 Claude Code 管理，这里只读写 user 范围。"
        actions={
          <Button onClick={reloadAll} disabled={loading || busy}>
            <RefreshCw size={14} className={loading ? "animate-spin" : undefined} />
            刷新
          </Button>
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
                  {plugins.map((plugin, index) => (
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
                          <span className="min-w-0 truncate" title={plugin.installPath}>
                            {plugin.installPath}
                          </span>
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
                            onClick={() =>
                              void run(plugin.id, () => api.updateClaudePlugin(plugin.id))
                            }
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
                  ))}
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
                        {marketplace.repo && (
                          <span className="font-mono">{marketplace.repo}</span>
                        )}
                        {marketplace.installLocation && (
                          <span className="min-w-0 truncate" title={marketplace.installLocation}>
                            {marketplace.installLocation}
                          </span>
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
    </div>
  );
}
