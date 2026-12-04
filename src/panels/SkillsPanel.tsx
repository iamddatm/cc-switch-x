import { useEffect, useMemo, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderInput, Plus, RefreshCw, Sparkles } from "lucide-react";
import { AgentColumnCells } from "../components/assets/AgentColumnCells";
import { AgentColumnsHeader } from "../components/assets/AgentColumnsHeader";
import { AssetRow } from "../components/assets/AssetRow";
import { ImportDialog } from "../components/ImportDialog";
import { SkillBatchBar } from "../components/skills/SkillBatchBar";
import { SkillDetailSheet } from "../components/skills/SkillDetailSheet";
import {
  SkillDiscoveryPanel,
  type SkillDiscoveryHandle,
  type SkillDiscoverySource,
} from "../components/skills/SkillDiscoveryPanel";
import { SkillDeploymentNotice } from "../components/skills/SkillDeploymentNotice";
import { SkillInstallSheet } from "../components/skills/SkillInstallSheet";
import { SkillUnmanagedPanel } from "../components/skills/SkillUnmanagedPanel";
import { originRepoLabel, skillSourceUrl, SkillSourceBadge } from "../components/skills/SkillSourceBadge";
import { SkillFormSheet } from "../components/skills/SkillFormSheet";
import { SkillRepoFilter } from "../components/skills/SkillRepoFilter";
import { SkillViewTabs, type SkillView } from "../components/skills/SkillViewTabs";
import { useSkillFilters } from "../components/skills/useSkillFilters";
import { storeScope } from "../components/skills/skillScope";
import { checkFailureLines } from "../components/skills/skillFilters";
import { Badge } from "../components/ui/Badge";
import { Button } from "../components/ui/Button";
import { Checkbox } from "../components/ui/Checkbox";
import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { ContextMenu } from "../components/ui/ContextMenu";
import { EmptyState } from "../components/ui/EmptyState";
import { FeedbackBar } from "../components/ui/FeedbackBar";
import { FilterMenu } from "../components/ui/FilterMenu";
import { Menu, type MenuItem } from "../components/ui/Menu";
import { Notice } from "../components/ui/Notice";
import { PageHeader } from "../components/ui/PageHeader";
import { SearchField } from "../components/ui/SearchField";
import { useAgents } from "../hooks/useAgents";
import { useAssets } from "../hooks/useAssets";
import { useDrift } from "../hooks/useDrift";
import { useSkillUpdateCheck } from "../hooks/useSkillUpdateCheck";
import { useSkillUpdateJob } from "../hooks/useSkillUpdateJob";
import { api } from "../lib/api";
import { parseSkill, type SkillForm } from "../lib/canonical";
import { formatRelativeTime } from "../lib/format";
import {
  enabledFor,
  supported,
  type AssetSummary,
  type SkillRepairItem,
  type SkillUsageStat,
  type UnmanagedSkillReport,
} from "../types";

type Editing =
  | { mode: "create"; id: string; form: SkillForm }
  | { mode: "edit"; id: string; form: SkillForm };

type SkillSort = "default" | "usageDesc" | "usageAsc";

const SORT_OPTIONS: { value: SkillSort; label: string }[] = [
  { value: "default", label: "默认排序" },
  { value: "usageDesc", label: "调用次数从高到低" },
  { value: "usageAsc", label: "调用次数从低到高" },
];

/** 当日是否已经自动刷新过调用统计；存本地日期，跨天首次进入再刷一次。 */
export const SKILL_USAGE_REFRESH_DAY_KEY = "cc-switch-x:skill-usage:lastAutoRefreshDay";

/** 后端会话扫描结束事件：扫描分批落库，中途读索引只能拿到半成品。 */
export const SESSIONS_SCANNED_EVENT = "sessions-scanned";

/** 用户级中央库在后台更新任务里的作用域标识；项目级用项目 id。 */
const UPDATE_SCOPE = "store";

function localDayKey(date = new Date()): string {
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${date.getFullYear()}-${month}-${day}`;
}

const EMPTY_FORM: SkillForm = { name: "", description: "", body: "", extraFrontmatter: "" };

const SOURCE_FILTERS = [
  { value: "all", label: "全部来源" },
  { value: "github", label: "GitHub 安装" },
  { value: "zip", label: "ZIP 安装" },
  { value: "local", label: "本地目录" },
  { value: "cc-switch", label: "cc-switch 导入" },
] as const;

/** 一键处理的结局分档：`refused` 不是执行出错，是按纪律没动它（后端会说明原因）。 */
const REPAIR_LABELS: Record<SkillRepairItem["status"], string> = {
  redeployed: "重刷落点",
  reclaimed: "抢回落点",
  already: "本来一致",
  detached: "取消勾选",
  refused: "未处理",
};

export function SkillsPanel() {
  const { items, error, loading, refresh } = useAssets("skill");
  const { agents, enabledAgents, refresh: refreshAgents } = useAgents();
  const skillCheck = useSkillUpdateCheck();
  const updateJob = useSkillUpdateJob();
  const deployment = useDrift();
  const [view, setView] = useState<SkillView>("installed");
  const [discoverMounted, setDiscoverMounted] = useState(false);
  // 发现页的搜索框与已安装同在页签行右侧；关键词与来源各视图独立，避免切页签时互相干扰。
  const [discoverSource, setDiscoverSource] = useState<SkillDiscoverySource>("repos");
  const [discoverQuery, setDiscoverQuery] = useState("");
  const discoveryRef = useRef<SkillDiscoveryHandle>(null);
  const [unmanagedMounted, setUnmanagedMounted] = useState(false);
  // 未纳管扫描是只读的本地目录遍历：进面板时扫一次即可，结果同时供页签计数与横幅使用。
  const [unmanaged, setUnmanaged] = useState<UnmanagedSkillReport | null>(null);
  const [unmanagedLoading, setUnmanagedLoading] = useState(false);
  const [unmanagedError, setUnmanagedError] = useState<string | null>(null);
  const [dismissedUnmanaged, setDismissedUnmanaged] = useState<number | null>(null);
  const [agentFilter, setAgentFilter] = useState("all");
  const [statusFilter, setStatusFilter] = useState<"all" | "on" | "off">("all");
  const [sortOrder, setSortOrder] = useState<SkillSort>("usageDesc");
  // 调用次数按 Skill 调用名聚合；详情数据由本地会话索引派生。
  const [usage, setUsage] = useState<Record<string, number>>({});
  const [usageLoading, setUsageLoading] = useState(false);
  const [editing, setEditing] = useState<Editing | null>(null);
  const [viewing, setViewing] = useState<{ item: AssetSummary; form: SkillForm } | null>(null);
  const [loadingEdit, setLoadingEdit] = useState(false);
  const [deleting, setDeleting] = useState<AssetSummary[] | null>(null);
  // 右键菜单记下指针位置，弹出与「⋯」相同的操作。
  const [contextMenu, setContextMenu] = useState<{
    item: AssetSummary;
    x: number;
    y: number;
  } | null>(null);
  const [pendingDelete, setPendingDelete] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [updateTargets, setUpdateTargets] = useState<string[] | null>(null);
  /** 上次更新失败的项：留在页面里给出「重试」，不必重新走一遍检查与确认。 */
  const [updateFailure, setUpdateFailure] = useState<{
    ids: string[];
    message: string;
  } | null>(null);
  const [batchBusy, setBatchBusy] = useState(false);
  const [pendingRepair, setPendingRepair] = useState(false);
  const [repairing, setRepairing] = useState(false);

  const {
    report: checkReport,
    checking,
    error: checkError,
    prompt: checkPrompt,
    check: runCheck,
    consumePrompt,
    dropUpdates,
  } = skillCheck;

  const agentsForType = useMemo(
    () => enabledAgents.filter((agent) => supported(agent, "skill")),
    [enabledAgents],
  );
  const scope = useMemo(() => storeScope(agentsForType), [agentsForType]);
  const {
    query,
    setQuery,
    sourceFilter,
    setSourceFilter,
    repoChoices,
    repoKeys,
    allReposSelected,
    matched,
    selected,
    selectedItems,
    selectedIds,
    toggleRepo,
    toggleAllRepos,
    toggleOne,
    toggleAll,
    allVisibleSelected,
    drop,
    clear,
  } = useSkillFilters(items);
  const refreshAll = () => {
    void refresh();
    void refreshAgents();
    // 勾选就是磁盘事实的一部分：任何一次开关（含外来落点退账）之后都要重读盘并广播，
    // 否则横幅会停在改动前的计数上，继续点名已经处理好的那条。
    void deployment.rescan();
  };
  const updateRunning = updateJob.running && updateJob.scopeKey === UPDATE_SCOPE;

  // 后台更新可能在面板卸载后跑完：结果留在模块缓存里，回到本页时一次性结算与播报。
  const handledUpdateResult = useRef(0);
  useEffect(() => {
    const result = updateJob.result;
    if (!result || result.scopeKey !== UPDATE_SCOPE) return;
    if (handledUpdateResult.current === result.seq) return;
    handledUpdateResult.current = result.seq;
    updateJob.consume(UPDATE_SCOPE);
    if (result.error) {
      // 整批没有返回报告（网络、锁、写台账失败等）：原样保留目标，允许整批重试。
      setUpdateFailure({ ids: result.ids, message: `更新失败：${result.error}` });
    } else if (result.report) {
      const report = result.report;
      const failed = report.outcomes.filter((outcome) => outcome.status === "failed");
      const succeeded = report.outcomes.length - failed.length;
      setActionMessage(
        `更新完成：成功 ${succeeded} 个${failed.length ? `，失败 ${failed.length} 个` : ""}。旧版本已备份到 backups/skills（保留最近 20 份）。`,
      );
      setUpdateFailure(
        failed.length > 0
          ? {
              ids: failed.map((outcome) => outcome.id),
              message: `更新失败 ${failed.length} 个：${failed
                .map((outcome) => `${outcome.name}：${outcome.error ?? "更新失败"}`)
                .join("；")}`,
            }
          : null,
      );
      dropUpdates(
        report.outcomes
          .filter((outcome) => outcome.status !== "failed")
          .map((outcome) => outcome.id),
      );
      clear();
    }
    refreshAll();
  }, [updateJob.result]);

  const rescanUnmanaged = async () => {
    setUnmanagedLoading(true);
    setUnmanagedError(null);
    try {
      setUnmanaged(await api.scanUnmanagedSkills());
    } catch (reason) {
      setUnmanagedError(String(reason));
    } finally {
      setUnmanagedLoading(false);
    }
  };

  useEffect(() => {
    // 与上游同一时机：进 Skills 页就发现一次，用户不必先点某个按钮才知道有漏管。
    void rescanUnmanaged();
  }, []);

  // 统计只读会话索引；跨天首次进入时自动增量扫描一次，其余情况只在
  // 「刷新调用统计」里显式扫描，避免每次进页面都重扫本机会话。
  const loadUsage = async (scan = false): Promise<boolean> => {
    setUsageLoading(true);
    setActionError(null);
    let scanned = true;
    try {
      if (scan) {
        try {
          await api.scanSessions();
        } catch (reason) {
          // 扫描失败也把旧索引里的次数显示出来，只是不记录「今天已刷新」。
          scanned = false;
          setActionError(String(reason));
        }
      }
      const stats: SkillUsageStat[] = await api.skillUsageStats();
      setUsage(Object.fromEntries(stats.map((stat) => [stat.name, stat.calls])));
      return scanned;
    } catch (reason) {
      setActionError(String(reason));
      return false;
    } finally {
      setUsageLoading(false);
    }
  };

  // 扫描可能由会话页或上一次挂载在后台发起；本页在扫描中途读到的是半成品索引，
  // 扫描真正结束后必须再重读一次统计，否则次数会停在旧值直到重进页面。
  useEffect(() => {
    if (!isTauri()) return;
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    void listen(SESSIONS_SCANNED_EVENT, () => {
      void loadUsage();
    }).then((stop) => {
      if (cancelled) stop();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // StrictMode 会重复执行挂载 effect；用 ref 保证一次进入只自动刷一次。
  const autoUsageChecked = useRef(false);
  useEffect(() => {
    if (autoUsageChecked.current) return;
    autoUsageChecked.current = true;
    const today = localDayKey();
    if (localStorage.getItem(SKILL_USAGE_REFRESH_DAY_KEY) === today) {
      void loadUsage();
      return;
    }
    void loadUsage(true).then((ok) => {
      if (ok) localStorage.setItem(SKILL_USAGE_REFRESH_DAY_KEY, today);
    });
  }, []);

  const unmanagedCount =
    (unmanaged?.skills.length ?? 0) + (unmanaged?.conflicts.length ?? 0);

  useEffect(() => {
    if (agentFilter === "all") return;
    const stillAvailable = agents.some(
      (agent) => agent.id === agentFilter && agent.enabled && supported(agent, "skill"),
    );
    if (!stillAvailable) setAgentFilter("all");
  }, [agentFilter, agents]);

  // 检查可能在别的页面里结束；回来时把「发现更新」的确认弹出来（只在弹一次）。
  useEffect(() => {
    if (!checkPrompt) return;
    consumePrompt();
    setUpdateTargets(checkReport?.updates.map((update) => update.id) ?? []);
  }, [checkPrompt, checkReport, consumePrompt]);

  const statusAgents = useMemo(
    () =>
      agentFilter === "all"
        ? agentsForType
        : agentsForType.filter((agent) => agent.id === agentFilter),
    [agentFilter, agentsForType],
  );
  // 会话里的 Skill 调用名有两种：部署目录名（资产 id）和 SKILL.md 的 frontmatter name。
  // 模型在不同会话里会分别使用，统计要把两者相加；id 与 name 相同时只算一次。
  // 没部署到任何 agent 的资产不可能被本应用调用，不把同名内置 Skill 的调用算到它头上。
  const usageCount = (item: AssetSummary) => {
    const deployed = agentsForType.some((agent) =>
      enabledFor(agent, "skill").includes(item.id),
    );
    if (!deployed) return 0;
    return (usage[item.id] ?? 0) + (item.name === item.id ? 0 : (usage[item.name] ?? 0));
  };

  // 搜索 / 来源 / 仓库三轴在 useSkillFilters 里；「启用状态」这一轴是用户级特有的。
  // 这条要 memo：每个搜索字符都会带着整张启用表重跑一遍谓词。
  const visible = useMemo(() => {
    const filtered = matched.filter((item) => {
      if (statusFilter === "all") return true;
      const enabled = statusAgents.some((agent) => enabledFor(agent, "skill").includes(item.id));
      return statusFilter === "on" ? enabled : !enabled;
    });
    if (sortOrder === "default") return filtered;
    const direction = sortOrder === "usageDesc" ? -1 : 1;
    return [...filtered].sort((left, right) => {
      const calls = usageCount(left);
      const other = usageCount(right);
      return calls === other ? left.name.localeCompare(right.name) : direction * (calls - other);
    });
  }, [matched, statusAgents, statusFilter, sortOrder, usage, agentsForType]);
  const updateIds = checkReport?.updates.map((update) => update.id) ?? [];
  const updatesCount = updateIds.length;

  const enabledAgentsForSelected = agentsForType.filter((agent) =>
    selectedItems.some((item) => agent.enabledSkills.includes(item.id)),
  );
  const updatableSelected = selectedItems.filter((item) => item.origin?.updatable).length;

  // 查看与编辑都要先读真源；失败时统一报错并返回 null。
  const readSkill = async (item: AssetSummary): Promise<string | null> => {
    setLoadingEdit(true);
    setActionError(null);
    try {
      return await scope.readBody(item.id);
    } catch (e) {
      setActionError(String(e));
      return null;
    } finally {
      setLoadingEdit(false);
    }
  };

  const openView = async (item: AssetSummary) => {
    const text = await readSkill(item);
    if (text === null) return;
    setEditing(null);
    setViewing({ item, form: parseSkill(text) });
  };

  const openEdit = async (item: AssetSummary) => {
    const text = await readSkill(item);
    if (text === null) return;
    setViewing(null);
    setEditing({ mode: "edit", id: item.id, form: parseSkill(text) });
  };

  const editViewed = () => {
    if (!viewing) return;
    setEditing({ mode: "edit", id: viewing.item.id, form: viewing.form });
    setViewing(null);
  };

  const create = () => {
    setEditing({ mode: "create", id: "", form: EMPTY_FORM });
  };

  const importDirectory = async () => {
    setActionError(null);
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择包含 SKILL.md 的目录",
      });
      if (typeof picked !== "string") return;
      await scope.importDir(picked);
      refreshAll();
    } catch (e) {
      setActionError(String(e));
    }
  };

  const checkUpdates = async (ids?: string[]) => {
    setActionError(null);
    setActionMessage(null);
    await runCheck(ids);
    refreshAll();
  };

  const askUpdate = (ids: string[]) => {
    if (ids.length > 0 && !updateRunning) setUpdateTargets(ids);
  };

  /** 确认即收起对话框；下载与落盘在后台继续，结果由上面的 effect 统一结算。 */
  const runUpdate = () => {
    if (!updateTargets) return;
    const ids = updateTargets;
    setUpdateTargets(null);
    setActionError(null);
    setActionMessage(null);
    setUpdateFailure(null);
    updateJob.start(UPDATE_SCOPE, ids, () => api.updateSkills(ids));
  };

  /** 重试只重跑上次失败的那几项：用户已经确认过这次的替换意图，不再二次弹框。 */
  const retryUpdate = () => {
    if (!updateFailure || updateRunning) return;
    const ids = updateFailure.ids;
    setUpdateFailure(null);
    setActionError(null);
    setActionMessage(null);
    updateJob.start(UPDATE_SCOPE, ids, () => api.updateSkills(ids));
  };

  const confirmDelete = async () => {
    if (!deleting) return;
    setPendingDelete(true);
    setActionError(null);
    setActionMessage(null);
    const ids = deleting.map((item) => item.id);
    try {
      const report = await api.uninstallSkills(ids);
      const failed = report.outcomes.filter((outcome) => outcome.error);
      const succeeded = report.outcomes.length - failed.length;
      setActionMessage(
        `已删除 ${succeeded} 个 Skill，旧版本备份在 backups/skills（保留最近 20 份）。`,
      );
      if (failed.length > 0) {
        setActionError(
          failed.map((outcome) => `${outcome.id}：${outcome.error}`).join("；"),
        );
      }
      drop(ids);
      dropUpdates(ids);
      setDeleting(null);
      refreshAll();
    } catch (e) {
      setActionError(String(e));
    } finally {
      setPendingDelete(false);
    }
  };

  /** 一批 Skill 启停到某个 agent。批量条（选中项）与列头（整列可见项）共用这条路径与它的播报。 */
  const applyBatch = async (agentId: string, ids: string[], enabled: boolean) => {
    if (ids.length === 0) return;
    setBatchBusy(true);
    setActionError(null);
    setActionMessage(null);
    try {
      const report = await api.setSkillsEnabled(ids, agentId, enabled);
      const label = enabled ? "启用" : "停用";
      setActionMessage(
        `${label}完成：成功 ${report.ok.length} 个${report.failed.length ? `，失败 ${report.failed.length} 个` : ""}。`,
      );
      if (report.failed.length > 0) {
        setActionError(
          report.failed.map((item) => `${item.id}：${item.error}`).join("；"),
        );
      }
      refreshAll();
    } catch (e) {
      setActionError(String(e));
    } finally {
      setBatchBusy(false);
    }
  };

  // 列头批量的作用范围跟着筛选走：收窄过就只动看得见的那些，脚注必须把这件事说明白，
  // 否则用户以为点的是整个库。
  const narrowed =
    query.trim() !== "" ||
    sourceFilter !== "all" ||
    agentFilter !== "all" ||
    statusFilter !== "all" ||
    (repoChoices.allKeys.length > 0 && !allReposSelected);
  // 批量条与列头是同一件事的两个入口，忙碌口径必须一致：任一检查或更新在飞时两边都不给点。
  const bulkBusy = batchBusy || checking || updateRunning;
  const bulkColumn = {
    busy: bulkBusy,
    scopeNote: narrowed
      ? `仅当前筛选结果 · ${visible.length} 个`
      : `全部 Skill · ${visible.length} 个`,
    onBulk: (agentId: string, ids: string[], enabled: boolean) =>
      void applyBatch(agentId, ids, enabled),
  };

  // 一键处理前要把话说清：三档动作里只有「解链」会碰对侧工具在落点上留的东西，
  // 而那份东西的真身在别处，一个字节都不会少 —— 这句话说错了用户就不敢点。
  const repairPlan = useMemo(() => {
    const counts = { missing: 0, foreign: 0, sourceGone: 0 };
    for (const issue of deployment.skillIssues) {
      counts[issue.status] += 1;
    }
    return counts;
  }, [deployment.skillIssues]);

  const runRepair = async () => {
    setRepairing(true);
    setActionError(null);
    setActionMessage(null);
    try {
      const report = await deployment.repair();
      const counted = new Map<SkillRepairItem["status"], number>();
      for (const item of report.items) {
        counted.set(item.status, (counted.get(item.status) ?? 0) + 1);
      }
      // 按 REPAIR_LABELS 的固定顺序播报，避免同一份结果每次措辞顺序都不同
      const summary = (Object.keys(REPAIR_LABELS) as SkillRepairItem["status"][])
        .filter((status) => counted.has(status))
        .map((status) => `${REPAIR_LABELS[status]} ${counted.get(status)} 个`);
      setActionMessage(
        summary.length > 0
          ? `处理完成：${summary.join("、")}。`
          : "核对清单已经空了，没有需要处理的差异。",
      );
      const refused = report.items.filter((item) => item.status === "refused");
      if (refused.length > 0) {
        setActionError(
          refused.map((item) => `${item.agentId} / ${item.skillId}：${item.detail}`).join("；"),
        );
      }
      setPendingRepair(false);
    } catch (e) {
      setActionError(String(e));
    } finally {
      setRepairing(false);
    }
  };

  const openSource = async (item: AssetSummary) => {
    const url = skillSourceUrl(item.origin);
    if (!url) return;
    setActionError(null);
    try {
      await api.openExternalUrl(url);
    } catch (e) {
      setActionError(String(e));
    }
  };

  const rowMenuItems = (item: AssetSummary): MenuItem[] => {
    const menu: MenuItem[] = [
      { label: "查看", onSelect: () => void openView(item) },
      { label: "编辑", onSelect: () => void openEdit(item) },
    ];
    if (skillSourceUrl(item.origin)) {
      menu.push({ label: "在浏览器打开来源", onSelect: () => void openSource(item) });
    }
    if (item.origin?.updatable) {
      menu.push(
        { label: "检查更新", onSelect: () => void checkUpdates([item.id]) },
        { label: "更新", onSelect: () => askUpdate([item.id]) },
      );
    }
    menu.push({ label: "删除", danger: true, onSelect: () => setDeleting([item]) });
    return menu;
  };

  const deployedTo = deleting
    ? agents.filter((agent) => deleting.some((item) => agent.enabledSkills.includes(item.id)))
    : [];

  const checkFailures = checkFailureLines(checkReport);

  const updateEntries = (updateTargets ?? []).map((id) => {
    const info = checkReport?.updates.find((update) => update.id === id);
    const item = items.find((entry) => entry.id === id);
    return {
      id,
      name: info?.name ?? item?.name ?? id,
      repo: originRepoLabel(item?.origin),
    };
  });

  return (
    <div className="relative flex h-full min-h-0 flex-col">
      <PageHeader
        icon={Sparkles}
        title="Skills"
        actions={
          <>
            {updatesCount > 0 && !checking && (
              <Button
                variant="primary"
                onClick={() => askUpdate(updateIds)}
                disabled={updateRunning || pendingDelete}
              >
                全部更新（{updatesCount} 个）
              </Button>
            )}
            {/* 检查更新常驻：查到更新后它不能被「全部更新」顶掉，否则重检只剩菜单里一个入口 */}
            <Button
              onClick={() => void checkUpdates()}
              loading={checking}
              disabled={items.length === 0 || updateRunning || pendingDelete}
            >
              <RefreshCw size={14} aria-hidden />
              检查更新
            </Button>
            <Menu
              label="添加 Skill"
              trigger={
                <>
                  <Plus size={14} aria-hidden />
                  添加 Skill
                </>
              }
              buttonClassName="h-8 w-auto whitespace-nowrap bg-action px-3 text-body font-medium text-action-fg hover:bg-action-hover hover:text-action-fg"
              items={[
                { label: "新建 Skill", onSelect: create },
                { label: "从文件夹导入", onSelect: () => void importDirectory() },
                { label: "从来源安装…", onSelect: () => setInstalling(true) },
              ]}
            />
            <Menu
              label="Skills 的更多操作"
              items={[
                { label: "从 cc-switch 导入", onSelect: () => setImporting(true) },
                {
                  label: usageLoading ? "正在刷新调用统计…" : "刷新调用统计",
                  onSelect: () => void loadUsage(true),
                  disabled: usageLoading,
                },
                { label: "刷新列表", onSelect: refreshAll },
              ]}
            />
          </>
        }
      />

      <SkillViewTabs
        view={view}
        installedCount={items.length}
        unmanagedCount={unmanagedCount}
        onSelect={(next) => {
          setView(next);
          if (next === "discover") setDiscoverMounted(true);
          if (next === "unmanaged") setUnmanagedMounted(true);
        }}
        trailing={
          view === "installed" ? (
            <SearchField
              className="w-[240px]"
              value={query}
              onValueChange={setQuery}
              placeholder="搜索名称、描述、来源或仓库…"
              ariaLabel="搜索 Skill"
            />
          ) : view === "discover" && discoverSource !== "trend" ? (
            <SearchField
              className="w-[240px]"
              value={discoverQuery}
              onValueChange={setDiscoverQuery}
              placeholder={
                discoverSource === "skillssh" ? "搜索 skills.sh…" : "搜索 Skill 或仓库…"
              }
              ariaLabel="搜索可发现的 Skill"
              onKeyDown={(event) => {
                if (event.key === "Enter" && discoverSource === "skillssh") {
                  discoveryRef.current?.submitSearch();
                }
              }}
            />
          ) : null
        }
      />

      <div className={view === "installed" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
        <div className="flex h-12 shrink-0 items-center gap-2 px-6">
          <SkillRepoFilter
            variant="quiet"
            repoChoices={repoChoices}
            repoKeys={repoKeys}
            allReposSelected={allReposSelected}
            onToggleRepo={toggleRepo}
            onToggleAllRepos={toggleAllRepos}
          />
          <FilterMenu
            groups={[
              {
                key: "agent",
                title: "Agent",
                value: agentFilter,
                active: agentFilter !== "all",
                options: [
                  { value: "all", label: "全部 Agent" },
                  ...agentsForType.map((agent) => ({
                    value: agent.id,
                    label: agent.displayName,
                  })),
                ],
                onChange: setAgentFilter,
              },
              {
                key: "status",
                title: "启用状态",
                value: statusFilter,
                active: statusFilter !== "all",
                options: [
                  { value: "all", label: "全部状态" },
                  { value: "on", label: "已启用" },
                  { value: "off", label: "未启用" },
                ],
                onChange: (value) => setStatusFilter(value as "all" | "on" | "off"),
              },
              {
                key: "source",
                title: "来源",
                value: sourceFilter,
                active: sourceFilter !== "all",
                options: SOURCE_FILTERS.map((option) => ({
                  value: option.value,
                  label: option.label,
                })),
                onChange: setSourceFilter,
              },
            ]}
          />
          <div className="ml-auto flex items-center gap-2">
            <FilterMenu
              triggerLabel={SORT_OPTIONS.find((option) => option.value === sortOrder)?.label}
              groups={[
                {
                  key: "sort",
                  title: "排序",
                  value: sortOrder,
                  options: SORT_OPTIONS,
                  onChange: (value) => setSortOrder(value as SkillSort),
                },
              ]}
            />
            <span className="text-caption text-fg-3">
              {visible.length} / {items.length} 个 Skill
              {usageLoading && " · 统计刷新中…"}
            </span>
          </div>
        </div>

      <SkillDeploymentNotice
        issues={deployment.skillIssues}
        busy={deployment.busy}
        onRepair={() => setPendingRepair(true)}
        onRescan={deployment.rescan}
      />

      {unmanagedCount > 0 && items.length > 0 && dismissedUnmanaged !== unmanagedCount && (
        <div className="px-6 pb-3">
          <Notice tone="warning">
            <div className="flex flex-wrap items-center gap-2">
              <span>发现 {unmanagedCount} 个未纳管 Skill（含手工放的与别处装的）。</span>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setView("unmanaged");
                  setUnmanagedMounted(true);
                }}
              >
                查看并导入
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setDismissedUnmanaged(unmanagedCount)}>
                知道了
              </Button>
            </div>
          </Notice>
        </div>
      )}

      {(error || actionError || checkError || actionMessage || updateFailure) && (
        <FeedbackBar>
          {(error || actionError || checkError) && (
            <Notice tone="danger">{error ?? actionError ?? checkError}</Notice>
          )}
          {updateFailure && (
            <Notice tone="danger">
              <div className="flex flex-wrap items-center gap-2">
                <span className="min-w-0">{updateFailure.message}</span>
                <Button
                  size="sm"
                  variant="ghost"
                  className="shrink-0"
                  disabled={updateRunning}
                  onClick={retryUpdate}
                >
                  重试失败的 {updateFailure.ids.length} 个
                </Button>
              </div>
            </Notice>
          )}
          {actionMessage && <Notice tone="success">{actionMessage}</Notice>}
        </FeedbackBar>
      )}

      <div className="min-h-0 flex-1 overflow-auto px-6 pb-5">
        {checking && (
          <Notice tone="info" className="mb-3">
            正在读取上游仓库并比对内容…
          </Notice>
        )}
        {updateRunning && (
          <Notice tone="info" className="mb-3">
            正在后台更新 {updateJob.ids.length} 个 Skill…可以继续使用其他页面，完成后会在这里提示结果。
          </Notice>
        )}
        {checkReport && (
          <div className="mb-3 space-y-2">
            {checkReport.updates.length > 0 ? (
              <Notice tone="warning">
                发现 {checkReport.updates.length} 个可更新
                {checkReport.upToDate.length > 0
                  ? `，${checkReport.upToDate.length} 个已是最新`
                  : ""}
                。
              </Notice>
            ) : checkFailures.length === 0 ? (
              <Notice tone="success">
                已检查 {checkReport.upToDate.length} 个，全部是最新。
              </Notice>
            ) : (
              <Notice tone="warning">本次没有发现可更新项，但有检查失败。</Notice>
            )}
            {checkReport.skipped.length > 0 && (
              <Notice tone="info">
                {checkReport.skipped.length} 个 Skill 没有可检查的 GitHub 上游，已跳过。
              </Notice>
            )}
            {checkFailures.length > 0 && (
              <Notice tone="danger">{checkFailures.join("；")}</Notice>
            )}
          </div>
        )}
        {selectedItems.length > 0 && (
          <div className="mb-3">
            <SkillBatchBar
              count={selectedItems.length}
              targets={scope.deployTargets}
              enabledTargets={enabledAgentsForSelected.map((agent) => ({
                key: agent.id,
                label: agent.displayName,
              }))}
              updatableCount={updatableSelected}
              busy={bulkBusy}
              wording={scope.wording}
              noneEnabledLabel="没有已启用的 Agent"
              onCheck={() => void checkUpdates(selectedIds)}
              onUpdate={() =>
                askUpdate(
                  selectedItems
                    .filter((item) => item.origin?.updatable)
                    .map((item) => item.id),
                )
              }
              onEnable={(agentId) => void applyBatch(agentId, selectedIds, true)}
              onDisable={(agentId) => void applyBatch(agentId, selectedIds, false)}
              onDelete={() => setDeleting(selectedItems)}
              onClear={clear}
            />
          </div>
        )}
        {enabledAgents.length === 0 && (
          <Notice tone="warning" className="mb-3">
            还没有启用任何 Agent，右侧不会出现勾选列。去左侧 Agents 页选择要管理的 Agent。
          </Notice>
        )}
        {loadingEdit && <p className="mb-2 text-caption text-fg-3">正在读取 SKILL.md…</p>}

        {loading && items.length === 0 ? (
          <p className="py-10 text-center text-caption text-fg-3">正在读取 Skill…</p>
        ) : items.length === 0 ? (
          <EmptyState
            icon={Sparkles}
            title="还没有 Skill"
            description="可以从本地目录导入、从来源安装，或新建一个 SKILL.md。"
            actions={
              <>
                <Button variant="primary" onClick={create}>
                  新建 Skill
                </Button>
                <Button onClick={() => void importDirectory()}>
                  <FolderInput size={14} aria-hidden />
                  从文件夹导入
                </Button>
                <Button onClick={() => setInstalling(true)}>从来源安装</Button>
                <Button onClick={() => setImporting(true)}>从 cc-switch 导入</Button>
              </>
            }
          />
        ) : visible.length === 0 ? (
          <EmptyState icon={Sparkles} title="没有匹配的 Skill" description="换个关键词或筛选条件。" />
        ) : (
          <div className="overflow-hidden rounded-panel border border-border bg-surface">
            <div className="flex h-11 items-center bg-subtle ps-4">
              <span className="flex w-6 shrink-0 items-center">
                <Checkbox
                  aria-label="全选当前列表"
                  checked={allVisibleSelected(visible)}
                  onChange={() => toggleAll(visible)}
                />
              </span>
              <span className="flex-1 text-caption font-semibold text-fg-2">名称</span>
              <AgentColumnsHeader
                assetType="skill"
                agents={agentsForType}
                items={visible}
                bulk={bulkColumn}
              />
              <span className="w-12" />
            </div>
            <ul>
              {visible.map((item) => {
                const detail = [
                  item.description,
                  item.origin?.lastCheckedAt
                    ? `检查于 ${formatRelativeTime(item.origin.lastCheckedAt)}`
                    : null,
                ]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <AssetRow
                    key={item.id}
                    title={item.name}
                    subtitle={
                      item.mtime ? `更新于 ${formatRelativeTime(item.mtime)}` : undefined
                    }
                    description={detail || undefined}
                    leading={
                      <Checkbox
                        aria-label={`选择 ${item.name}`}
                        checked={selected.has(item.id)}
                        onChange={(event) => toggleOne(item.id, event.target.checked)}
                      />
                    }
                    selected={selected.has(item.id)}
                    titleBadges={
                      <>
                        {item.origin?.updateAvailable && <Badge tone="warning">可更新</Badge>}
                        <Badge
                          tone={usageCount(item) > 0 ? "brand" : "neutral"}
                          title="近 30 天本地会话中的调用次数（部署目录名 + frontmatter 名合并）；在「更多操作 → 刷新调用统计」里更新"
                        >
                          近30天 {usageCount(item)} 次
                        </Badge>
                      </>
                    }
                    badges={
                      <SkillSourceBadge
                        item={item}
                        onOpen={
                          skillSourceUrl(item.origin)
                            ? () => void openSource(item)
                            : undefined
                        }
                      />
                    }
                    agentCells={
                      <AgentColumnCells
                        assetType="skill"
                        id={item.id}
                        agents={agentsForType}
                        onChanged={refreshAll}
                        onError={setActionError}
                        onOutcome={(label) => {
                          setActionError(null);
                          setActionMessage(`实测：${label}`);
                        }}
                      />
                    }
                    actions={
                      <Menu
                        label={`${item.name} 的更多操作`}
                        items={rowMenuItems(item)}
                      />
                    }
                    footer={
                      item.origin?.lastCheckError
                        ? `上次检查失败：${item.origin.lastCheckError}`
                        : undefined
                    }
                    footerTone="warning"
                    openLabel={`查看 ${item.name}`}
                    onOpen={() => void openView(item)}
                    onContextMenu={(event) => {
                      event.preventDefault();
                      setContextMenu({
                        item,
                        x: event.clientX,
                        y: event.clientY,
                      });
                    }}
                  />
                );
              })}
            </ul>
          </div>
        )}
        </div>
      </div>

      {discoverMounted && (
        <div className={view === "discover" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
          <SkillDiscoveryPanel
            ref={discoveryRef}
            installedItems={items}
            scope={scope}
            targets={{
              options: scope.deployTargets,
              label: (selected) =>
                scope.deployTargets.length === 0
                  ? "未启用 Agent"
                  : selected.length === scope.deployTargets.length
                    ? `全部 Agent（${scope.deployTargets.length}）`
                    : selected.length === 0
                      ? "未选择 Agent"
                      : selected.map((target) => target.label).join("、"),
              emptyHint: "没有启用支持 Skills 的 Agent。",
            }}
            search={{
              source: discoverSource,
              onSourceChange: setDiscoverSource,
              query: discoverQuery,
              onQueryChange: setDiscoverQuery,
            }}
            onInstalled={refreshAll}
            onShowInstalled={() => setView("installed")}
          />
        </div>
      )}

      {unmanagedMounted && (
        <div className={view === "unmanaged" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
          <SkillUnmanagedPanel
            report={unmanaged}
            scanning={unmanagedLoading}
            error={unmanagedError}
            onRescan={() => void rescanUnmanaged()}
            onImported={() => {
              refreshAll();
              void rescanUnmanaged();
            }}
            onDeleted={() => void rescanUnmanaged()}
          />
        </div>
      )}

      {contextMenu && (
        <ContextMenu
          label={`${contextMenu.item.name} 的操作`}
          x={contextMenu.x}
          y={contextMenu.y}
          items={rowMenuItems(contextMenu.item)}
          onClose={() => setContextMenu(null)}
        />
      )}

      {viewing && (
        <SkillDetailSheet
          item={viewing.item}
          form={viewing.form}
          onEdit={editViewed}
          onClose={() => setViewing(null)}
        />
      )}

      {editing && (
        <SkillFormSheet
          mode={editing.mode}
          id={editing.id}
          initial={editing.form}
          scope={scope}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            refreshAll();
          }}
        />
      )}

      {installing && (
        <SkillInstallSheet
          scope={scope}
          onClose={() => setInstalling(false)}
          onInstalled={refreshAll}
        />
      )}

      {importing && (
        <ImportDialog
          onClose={() => {
            setImporting(false);
            refreshAll();
          }}
        />
      )}

      <ConfirmDialog
        open={updateTargets !== null}
        title={`后台更新 ${updateTargets?.length ?? 0} 个 Skill？`}
        confirmLabel={`后台更新 ${updateTargets?.length ?? 0} 个`}
        body={
          <div className="space-y-2">
            <p>
              确认后对话框立即关闭，更新在后台继续，可以接着用其他页面；完成后会在这里提示结果。
            </p>
            <p>
              更新会用仓库里的内容整目录替换，本地改过的地方只保留在备份里
              （backups/skills，保留最近 20 份）。失败的项可以直接重试。
            </p>
            {updateEntries.length > 0 && (
              <ul
                aria-label="将要更新的 Skill"
                className="max-h-60 divide-y divide-border overflow-y-auto rounded-control border border-border"
              >
                {updateEntries.map((entry) => (
                  <li
                    key={entry.id}
                    className="flex items-baseline gap-2 px-3 py-2 text-body"
                  >
                    <span className="min-w-0 truncate font-medium text-fg-1">
                      {entry.name}
                    </span>
                    {entry.repo && (
                      <span className="ms-auto shrink-0 font-mono text-caption text-fg-3">
                        {entry.repo}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        }
        onConfirm={() => void runUpdate()}
        onCancel={() => setUpdateTargets(null)}
      />

      <ConfirmDialog
        open={deleting !== null}
        title={
          deleting && deleting.length > 1
            ? `删除 ${deleting.length} 个 Skill？`
            : `删除 ${deleting?.[0]?.name ?? ""}？`
        }
        danger
        pending={pendingDelete}
        confirmLabel="删除 Skill"
        body={
          <div className="space-y-2">
            <p>
              会先整目录备份到 backups/skills（保留最近 20 份），再从已启用的 agent 撤下并删除真源。
            </p>
            {deployedTo.length > 0 && (
              <p>
                将从 {deployedTo.map((agent) => agent.displayName).join("、")} 撤下。
              </p>
            )}
          </div>
        }
        onConfirm={() => void confirmDelete()}
        onCancel={() => setDeleting(null)}
      />

      <ConfirmDialog
        open={pendingRepair}
        title={`处理 ${deployment.skillIssues.length} 处勾选与落点不符？`}
        pending={repairing}
        confirmLabel="确认处理"
        body={
          <div className="space-y-2">
            {repairPlan.missing > 0 && (
              <p>重刷 {repairPlan.missing} 个空落点：按现有真源重新部署，不覆盖任何东西。</p>
            )}
            {repairPlan.foreign > 0 && (
              <p>
                抢回 {repairPlan.foreign} 个被别处接走的落点：落点是对侧链接的只解链再换成我们的，
                对侧目录本身不动（对侧工具之后可能因此报它自己的漂移）；落点是一份与真源内容不同的
                外来目录的原样保留，只报告。
              </p>
            )}
            {repairPlan.sourceGone > 0 && (
              <p>清掉 {repairPlan.sourceGone} 条真源已删的悬空勾选：只退账，盘上不留我们的残留。</p>
            )}
            <p>清单以点下去那一刻的磁盘为准，与这份预览不一致时按实际处置。</p>
          </div>
        }
        onConfirm={() => void runRepair()}
        onCancel={() => setPendingRepair(false)}
      />
    </div>
  );
}
