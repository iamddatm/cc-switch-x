import { useEffect, useState } from "react";
import { AgentMatrix } from "../components/AgentMatrix";
import { AssetDriftHeader } from "../components/assets/AssetDriftHeader";
import {
  AssetEditorLayout,
  AssetEditorPane,
  AssetSourceList,
} from "../components/assets/AssetEditor";
import { useFileAssetEditor } from "../components/assets/useFileAssetEditor";
import { useSourceScan } from "../components/assets/useSourceScan";
import { Button } from "../components/ui/Button";
import { Textarea } from "../components/ui/Input";
import { Notice } from "../components/ui/Notice";
import { useAgents } from "../hooks/useAgents";
import { useAssets } from "../hooks/useAssets";
import { useDrift } from "../hooks/useDrift";
import { api } from "../lib/api";
import type { UnmanagedCommandReport } from "../types";

/** 命令的真源就是整份 markdown：frontmatter 与正文一起原样编辑。 */
interface CommandForm {
  name: string;
  body: string;
}

const EMPTY: CommandForm = { name: "", body: "" };

const parseCommand = (text: string): CommandForm => ({ name: "", body: text });
const renderCommand = (form: CommandForm) => form.body;

export function CommandsPanel() {
  const { items, error, refresh } = useAssets("command");
  const { agents, refresh: refreshAgents } = useAgents();
  const drift = useDrift();
  const scan = useSourceScan("command", agents, (agentId) => api.scanCommands(agentId), refresh);
  const { selected, setSelected, form, setForm, newId, setNewId, formError, create, save, remove } =
    useFileAssetEditor<CommandForm>({
      assetType: "command",
      items,
      refresh,
      empty: EMPTY,
      parse: parseCommand,
      render: renderCommand,
      removeConfirm: (id) =>
        `删除真源里的命令 ${id}？已落盘的文件要先在下面取消勾选。`,
    });

  // 进面板就做一次只读比对：agent 目录里有、真源里没有的命令列出来，
  // 用户确认后才写（与 Skills 的「未纳管」发现同一时机与纪律）。
  const [unmanaged, setUnmanaged] = useState<UnmanagedCommandReport | null>(null);
  const [unmanagedError, setUnmanagedError] = useState<string | null>(null);
  const [importingUnmanaged, setImportingUnmanaged] = useState(false);
  const [importMessage, setImportMessage] = useState<string | null>(null);
  const [dismissedUnmanaged, setDismissedUnmanaged] = useState<number | null>(null);

  const rescanUnmanaged = async () => {
    try {
      setUnmanaged(await api.scanUnmanagedCommands());
    } catch (reason) {
      setUnmanagedError(String(reason));
    }
  };

  useEffect(() => {
    void rescanUnmanaged();
  }, []);

  const unmanagedCount = unmanaged?.commands.length ?? 0;
  const unmanagedNames = unmanaged?.commands.map((command) => command.id) ?? [];

  const importUnmanaged = async () => {
    if (!unmanaged || unmanaged.commands.length === 0) return;
    setImportingUnmanaged(true);
    setUnmanagedError(null);
    try {
      const report = await api.importUnmanagedCommands(
        unmanaged.commands.map((command) => command.id),
      );
      setImportMessage(
        `已导入 ${report.imported} 个命令${
          report.skipped.length > 0 ? `，跳过 ${report.skipped.length} 个` : ""
        }。`,
      );
      await refresh();
      await rescanUnmanaged();
    } catch (reason) {
      setUnmanagedError(String(reason));
    } finally {
      setImportingUnmanaged(false);
    }
  };

  const hasUnmanagedNotice =
    Boolean(unmanagedError) ||
    (unmanagedCount > 0 && dismissedUnmanaged !== unmanagedCount) ||
    Boolean(importMessage);

  return (
    <AssetEditorLayout>
      <AssetSourceList
        title="命令"
        items={items}
        selected={selected}
        onSelect={setSelected}
        listError={error}
        emptyHint="真源里还没有命令。可以在下面新建，或从 Claude Code 的 commands 目录扫描进来。"
        newIdLabel="新命令 ID"
        newIdValue={newId}
        onNewIdChange={setNewId}
        onCreate={create}
        scan={scan}
        notice={
          hasUnmanagedNotice ? (
            <div className="space-y-2">
              {unmanagedError && <Notice tone="danger">{unmanagedError}</Notice>}
              {unmanagedCount > 0 && dismissedUnmanaged !== unmanagedCount && (
                <Notice tone="warning">
                  <p>
                    发现 {unmanagedCount} 个命令在 agent 目录里、真源里还没有：
                    {unmanagedNames.slice(0, 3).join("、")}
                    {unmanagedCount > 3 ? ` 等 ${unmanagedCount} 个` : ""}。
                  </p>
                  <div className="mt-2 flex gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      loading={importingUnmanaged}
                      onClick={() => void importUnmanaged()}
                    >
                      导入
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setDismissedUnmanaged(unmanagedCount)}
                    >
                      忽略
                    </Button>
                  </div>
                </Notice>
              )}
              {importMessage && <Notice tone="success">{importMessage}</Notice>}
            </div>
          ) : null
        }
      />
      <AssetEditorPane
        selected={selected}
        formError={formError}
        onSave={() => void save()}
        onDelete={() => void remove()}
        notSelectedHint="选择左侧命令进行编辑。"
        header={<AssetDriftHeader assetType="command" selected={selected} drift={drift} />}
      >
        <label className="block text-body">
          文件内容（markdown，可带 frontmatter）
          <Textarea
            aria-label="命令内容"
            rows={16}
            className="mt-1 font-mono text-caption"
            value={form.body}
            onChange={(e) => setForm({ ...form, body: e.target.value })}
          />
        </label>
        <p className="mt-2 text-caption text-fg-3">
          文件名就是命令名（例如 review.md → /review）。内容按原字节写入目标工具，
          不重排 frontmatter；工具侧的任何手改都算漂移，先裁决再同步。
        </p>
        {selected && (
          <AgentMatrix
            assetType="command"
            id={selected}
            agents={agents}
            onChanged={() => {
              void refresh();
              void refreshAgents();
              void drift.refresh();
            }}
          />
        )}
      </AssetEditorPane>
    </AssetEditorLayout>
  );
}
