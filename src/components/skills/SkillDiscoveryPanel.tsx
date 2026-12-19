import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useState,
} from "react";
import { CircleHelp, Download, ExternalLink, RefreshCw, Sparkles } from "lucide-react";
import { api } from "../../lib/api";
import type {
  AssetSummary,
  DiscoverableSkill,
  SkillDiscoveryReport,
  SkillRepo,
  SkillsShSkill,
} from "../../types";
import type { SkillDeployTarget, SkillScope } from "./skillScope";
import { AgentGlyph } from "../agents/AgentGlyph";
import { Badge } from "../ui/Badge";
import { Button } from "../ui/Button";
import { Checkbox } from "../ui/Checkbox";
import { CheckOption } from "../ui/CheckPopover";
import { EmptyState } from "../ui/EmptyState";
import { IconButton } from "../ui/IconButton";
import { Notice } from "../ui/Notice";
import { Popover } from "../ui/Popover";
import { RepoManagerSheet } from "./RepoManagerSheet";

/**
 * 发现页的三个来源。它们已提升为 Skills 面板的一级页签；这里保留来源值用来
 * 决定加载与渲染哪一份数据。趋势榜单独占一个：它要真的去抓 skills.sh，
 * 不能因为是「默认视图」就在用户只是想搜索时被拉一次。
 */
export type SkillDiscoverySource = "repos" | "skillssh" | "trend";

/**
 * 搜索框属于视图级操作，由面板放在页签行右侧统一渲染；
 * 发现页只持有来源与关键词，便于搜索框在已安装/发现来源两处位置一致。
 */
export interface SkillDiscoverySearch {
  source: SkillDiscoverySource;
  onSourceChange: (source: SkillDiscoverySource) => void;
  query: string;
  onQueryChange: (query: string) => void;
}

/** 搜索框在页签行、提交在组件内：按 Enter 时由面板转发到这里。 */
export interface SkillDiscoveryHandle {
  submitSearch: () => void;
}

function repoKey(repo: SkillRepo): string {
  return `${repo.owner}/${repo.name}`.toLowerCase();
}

function formatInstalls(count: number): string {
  if (count >= 1000) return `${(count / 1000).toFixed(1)}k`;
  return String(count);
}

/** 仓库发现行的 GitHub 目录链接；路径段逐段编码，避免空格/中文把 URL 打断。 */
function githubSkillUrl(skill: DiscoverableSkill): string {
  const base = `https://github.com/${skill.repo}/tree/${encodeURIComponent(skill.branch)}`;
  if (!skill.relativePath || skill.relativePath === ".") return base;
  const path = skill.relativePath.split("/").map(encodeURIComponent).join("/");
  return `${base}/${path}`;
}


/** 翻页结果合并：第 0 页直接替换，后续页按 key 去重追加。 */
function mergeShPage(
  previous: SkillsShSkill[],
  page: SkillsShSkill[],
  replace: boolean,
): SkillsShSkill[] {
  if (replace) return page;
  const seen = new Set(previous.map((item) => item.key));
  return [...previous, ...page.filter((item) => !seen.has(item.key))];
}

export const SkillDiscoveryPanel = forwardRef<
  SkillDiscoveryHandle,
  {
    installedItems: AssetSummary[];
    /** 装到哪、怎么铺开、落点选择器怎么措辞，都由作用域适配器给；组件不判断全局还是项目。 */
    scope: SkillScope;
    targets: {
      options: SkillDeployTarget[];
      /** 触发器上的已选摘要。 */
      label: (selected: SkillDeployTarget[]) => string;
      emptyHint: string;
    };
    search: SkillDiscoverySearch;
    onInstalled: () => void;
    onShowInstalled: () => void;
  }
>(function SkillDiscoveryPanel(
  { installedItems, scope, targets, search, onInstalled, onShowInstalled },
  ref,
) {
  const { source, onSourceChange, query } = search;
  const [repos, setRepos] = useState<SkillRepo[]>([]);
  const [reposLoading, setReposLoading] = useState(true);
  const [reposError, setReposError] = useState<string | null>(null);
  const [deselectedRepos, setDeselectedRepos] = useState<Set<string>>(new Set());
  /** 用户勾选的「已安装 Skill 来源仓库」：默认不读，勾选后才传回后端抓取。 */
  const [extraRepos, setExtraRepos] = useState<SkillRepo[]>([]);
  const [deselectedTargets, setDeselectedTargets] = useState<Set<string>>(new Set());
  const [report, setReport] = useState<SkillDiscoveryReport | null>(null);
  const [discoveryLoading, setDiscoveryLoading] = useState(false);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const [onlyUninstalled, setOnlyUninstalled] = useState(false);
  const [installingKey, setInstallingKey] = useState<string | null>(null);
  const [rowErrors, setRowErrors] = useState<Record<string, string>>({});
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [repoManagerOpen, setRepoManagerOpen] = useState(false);

  const [shResults, setShResults] = useState<SkillsShSkill[]>([]);
  // skills.sh 的 count 是本次返回条数，不是总数；用「本页是否装满」判断还有没有下一页。
  const [shHasMore, setShHasMore] = useState(false);
  const [shOffset, setShOffset] = useState(0);
  const [shLoading, setShLoading] = useState(false);
  const [shError, setShError] = useState<string | null>(null);
  const [shQueryDone, setShQueryDone] = useState<string | null>(null);
  const [shInstalled, setShInstalled] = useState<Set<string>>(new Set());

  // 不搜索时展示站点「Trending (24h)」榜单，等同 https://www.skills.sh/trending。
  const [shTrending, setShTrending] = useState<SkillsShSkill[]>([]);
  const [shTrendingPage, setShTrendingPage] = useState(0);
  const [shTrendingHasMore, setShTrendingHasMore] = useState(false);
  const [shTrendingLoading, setShTrendingLoading] = useState(false);
  const [shTrendingError, setShTrendingError] = useState<string | null>(null);

  const loadRepos = useCallback(async () => {
    setReposLoading(true);
    setReposError(null);
    try {
      setRepos(await api.getSkillRepos());
    } catch (e) {
      setReposError(String(e));
    } finally {
      setReposLoading(false);
    }
  }, []);

  const refreshDiscovery = useCallback(async (force = false, extras: SkillRepo[] = []) => {
    setDiscoveryLoading(true);
    setDiscoveryError(null);
    try {
      setReport(await api.discoverSkills({ force, extraRepos: extras }));
    } catch (e) {
      setDiscoveryError(String(e));
    } finally {
      setDiscoveryLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadRepos();
    // 首次只读配置仓库；已安装来源仓库由用户在筛选器里显式勾选后再抓。
    void refreshDiscovery(false, []);
  }, [loadRepos, refreshDiscovery]);

  const loadTrending = useCallback(async (page: number) => {
    setShTrendingLoading(true);
    setShTrendingError(null);
    try {
      const result = await api.listSkillsShTrending(page);
      setShTrending((previous) => mergeShPage(previous, result.skills, page === 0));
      setShTrendingPage(page);
      setShTrendingHasMore(result.hasMore);
    } catch (e) {
      setShTrendingError(String(e));
    } finally {
      setShTrendingLoading(false);
    }
  }, []);

  /**
   * 切页签。趋势榜只有点进来才抓：已有内容或正在抓的时候不重复发请求，
   * 失败交给空态里的「重试」按钮，不自动重试轰炸。
   */
  useEffect(() => {
    if (source === "trend" && shTrending.length === 0 && !shTrendingLoading) void loadTrending(0);
    // 只在切换页签时触发；失败后的重试由空态按钮负责，不随其他状态变化重发。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source]);

  // 配置仓库以设置列表为准；设置还没读回来时先用报告兜底。
  // 不能只看“数组是否为空”：用户可以把仓库全删掉，显式空列表必须原样生效。
  const configuredRepos = useMemo(
    () => (reposLoading && repos.length === 0 ? (report?.repos ?? []) : repos),
    [reposLoading, repos, report],
  );
  const enabledConfiguredRepos = useMemo(
    () => configuredRepos.filter((repo) => repo.enabled),
    [configuredRepos],
  );
  const suggestedRepos = report?.installedRepos ?? [];
  const extraRepoKeys = useMemo(() => new Set(extraRepos.map(repoKey)), [extraRepos]);
  // 可勾选的仓库：配置启用的 + 已安装来源建议 + 已勾选但还没进报告的。
  const candidateRepos = useMemo(() => {
    const seen = new Set<string>();
    const out: SkillRepo[] = [];
    for (const repo of [...enabledConfiguredRepos, ...suggestedRepos, ...extraRepos]) {
      const key = repoKey(repo);
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(repo);
    }
    return out;
  }, [enabledConfiguredRepos, suggestedRepos, extraRepos]);
  const selectedRepoKeys = useMemo(() => {
    const keys = new Set(
      enabledConfiguredRepos
        .filter((repo) => !deselectedRepos.has(repoKey(repo)))
        .map(repoKey),
    );
    for (const key of extraRepoKeys) keys.add(key);
    return keys;
  }, [enabledConfiguredRepos, deselectedRepos, extraRepoKeys]);
  const chosenTargets = targets.options.filter((target) => !deselectedTargets.has(target.key));
  const targetLabel = targets.label(chosenTargets);

  // 结果列表每行都要判断是否已安装；预先按「同名 + 仓库」和「同名 + 目录」建索引，
  // 避免每行线性扫描 installedItems。
  const installedIndex = useMemo(() => {
    const byRepo = new Set<string>();
    const byDirectory = new Set<string>();
    for (const item of installedItems) {
      const name = item.name.toLowerCase();
      const repo = item.origin?.repo?.toLowerCase();
      if (repo) byRepo.add(`${name}\u0000${repo}`);
      else byDirectory.add(`${name}\u0000${item.id.toLowerCase()}`);
    }
    return { byRepo, byDirectory };
  }, [installedItems]);

  const shIsInstalled = (skill: SkillsShSkill) => {
    if (shInstalled.has(skill.key)) return true;
    const repo = `${skill.repoOwner}/${skill.repoName}`.toLowerCase();
    const name = skill.name.toLowerCase();
    // skills.sh 的结果没有本地候选 ID，只能按「同仓库 + 同名」判断；
    // 没有来源元数据的老 Skill 才退回到目录名匹配。
    return (
      installedIndex.byRepo.has(`${name}\u0000${repo}`) ||
      installedIndex.byDirectory.has(`${name}\u0000${skill.directory.toLowerCase()}`)
    );
  };

  const normalizedQuery = query.trim().toLowerCase();
  const visibleSkills = (report?.skills ?? []).filter((skill) => {
    if (!selectedRepoKeys.has(skill.repo.toLowerCase())) return false;
    if (onlyUninstalled && skill.installed) return false;
    if (!normalizedQuery) return true;
    return [skill.name, skill.description ?? "", skill.relativePath, skill.repo].some(
      (value) => value.toLowerCase().includes(normalizedQuery),
    );
  });
  // 趋势与搜索结果各归各的页签，不再用「有没有搜索过」决定画哪一份。
  const showTrend = source === "trend";
  const visibleSh = (showTrend ? shTrending : shResults).filter(
    (skill) => !onlyUninstalled || !shIsInstalled(skill),
  );
  const failures = report?.failures ?? [];

  // 关键词由页签行的搜索框控制：清空后回到「请先搜索」的空态；
  // 趋势榜已经是独立页签，不作兜底。
  useEffect(() => {
    if (query.trim() === "") setShQueryDone(null);
  }, [query]);

  const submitSh = async (offset: number) => {
    const trimmed = query.trim();
    if (trimmed.length < 2) {
      setShError("至少输入 2 个字符再搜索");
      return;
    }
    const pageSize = 20;
    setShLoading(true);
    setShError(null);
    setMessage(null);
    try {
      const result = await api.searchSkillsSh(trimmed, pageSize, offset);
      setShOffset(offset);
      setShResults((previous) => {
        if (offset === 0) return result.skills;
        const seen = new Set(previous.map((item) => item.key));
        return [...previous, ...result.skills.filter((item) => !seen.has(item.key))];
      });
      setShHasMore(result.skills.length >= pageSize);
      setShQueryDone(trimmed);
    } catch (e) {
      setShError(String(e));
    } finally {
      setShLoading(false);
    }
  };

  // 搜索框在页签行（面板外），Enter 提交由此转发；保持提交逻辑与结果状态都在本组件内。
  useImperativeHandle(ref, () => ({ submitSearch: () => void submitSh(0) }));

  const runInstall = async (
    skill: { key: string; name: string },
    input: {
      repo: string;
      branch?: string | null;
      relativePath?: string | null;
      directory?: string | null;
    },
    markInstalled: () => void,
  ) => {
    setInstallingKey(skill.key);
    setError(null);
    setMessage(null);
    setRowErrors((previous) => {
      const next = { ...previous };
      delete next[skill.key];
      return next;
    });
    try {
      const outcome = await scope.installDiscovered({ ...input, name: skill.name }, "skip");
      if (outcome.status === "failed") {
        throw new Error(outcome.error ?? "安装失败");
      }
      const failures = await scope.deploy(
        outcome.id,
        chosenTargets.map((target) => target.key),
      );
      markInstalled();
      onInstalled();
      const targetText =
        chosenTargets.length > 0
          ? `，${scope.wording.deployed} ${chosenTargets.map((target) => target.label).join("、")}`
          : `，${scope.wording.noneDeployed}`;
      setMessage(
        `已安装 ${skill.name}${outcome.status === "overwritten" ? "（覆盖旧版本）" : ""}${targetText}。`,
      );
      if (failures.length > 0) setError(failures.join("；"));
    } catch (e) {
      setRowErrors((previous) => ({ ...previous, [skill.key]: String(e) }));
    } finally {
      setInstallingKey(null);
    }
  };

  const installRepoSkill = (skill: DiscoverableSkill) =>
    runInstall(
      skill,
      {
        repo: skill.repo,
        branch: skill.branch,
        relativePath: skill.relativePath,
      },
      () =>
        setReport((previous) =>
          previous
            ? {
                ...previous,
                skills: previous.skills.map((item) =>
                  item.key === skill.key ? { ...item, installed: true } : item,
                ),
              }
            : previous,
        ),
    );

  const installShSkill = (skill: SkillsShSkill) =>
    runInstall(
      skill,
      {
        repo: `${skill.repoOwner}/${skill.repoName}`,
        branch: skill.repoBranch,
        directory: skill.directory,
      },
      () => setShInstalled((previous) => new Set(previous).add(skill.key)),
    );

  const toggleRepo = (key: string, checked: boolean) => {
    setDeselectedRepos((previous) => {
      const next = new Set(previous);
      if (checked) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const toggleSuggestedRepo = (repo: SkillRepo, checked: boolean) => {
    const key = repoKey(repo);
    const next = checked
      ? [...extraRepos.filter((item) => repoKey(item) !== key), repo]
      : extraRepos.filter((item) => repoKey(item) !== key);
    setExtraRepos(next);
    // 首次勾选才需要下载；取消勾选只在前端过滤，没必要再拉一次。
    if (checked) void refreshDiscovery(false, next);
  };

  const toggleAllRepos = (checked: boolean) => {
    if (!checked) {
      setDeselectedRepos(new Set(candidateRepos.map(repoKey)));
      setExtraRepos([]);
      return;
    }
    setDeselectedRepos(new Set());
    setExtraRepos(suggestedRepos);
    // 全选会把已安装来源仓库也纳入读取，显式操作只触发一次批量刷新。
    if (suggestedRepos.length > 0) void refreshDiscovery(false, suggestedRepos);
  };

  const openExternal = async (url: string) => {
    try {
      await api.openExternalUrl(url);
    } catch (e) {
      setError(String(e));
    }
  };

  const toggleTarget = (id: string, checked: boolean) => {
    setDeselectedTargets((previous) => {
      const next = new Set(previous);
      if (checked) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const repoFailuresText = failures
    .map((failure) => `${failure.repo}@${failure.branch}：${failure.error}`)
    .join("；");

  const renderRepoRows = () => {
    if (visibleSkills.length === 0) {
      if (discoveryLoading && !report) {
        return <p className="py-12 text-center text-caption text-fg-3">正在读取仓库…</p>;
      }
      if (discoveryError) {
        return (
          <EmptyState
            icon={Sparkles}
            title="仓库读取失败"
            description={discoveryError}
            actions={
              <>
                <Button onClick={() => void refreshDiscovery(false, extraRepos)}>重试</Button>
                <Button onClick={() => setRepoManagerOpen(true)}>管理仓库</Button>
              </>
            }
          />
        );
      }
      if (failures.length > 0) {
        return (
          <EmptyState
            icon={Sparkles}
            title="仓库读取失败"
            description={`${failures.length} 个仓库没有读到：${repoFailuresText}`}
            actions={
              <>
                <Button onClick={() => void refreshDiscovery(false, extraRepos)}>重试</Button>
                <Button onClick={() => setRepoManagerOpen(true)}>管理仓库</Button>
              </>
            }
          />
        );
      }
      if (configuredRepos.length === 0 || enabledConfiguredRepos.length === 0) {
        return (
          <EmptyState
            icon={Sparkles}
            title="还没有可用的仓库"
            description="添加包含 SKILL.md 的 GitHub 仓库，或直接去 skills.sh 搜索。"
            actions={
              <>
                <Button onClick={() => setRepoManagerOpen(true)}>管理仓库</Button>
                <Button onClick={() => onSourceChange("skillssh")}>去 skills.sh 搜索</Button>
              </>
            }
          />
        );
      }
      return (
        <EmptyState
          icon={Sparkles}
          title={onlyUninstalled ? "全都装好了" : "没有匹配的 Skill"}
          description={
            onlyUninstalled
              ? "当前筛选下没有未安装的 Skill。"
              : "换个关键词或筛选条件，也可以刷新仓库。"
          }
          actions={
            onlyUninstalled ? (
              <Button onClick={() => setOnlyUninstalled(false)}>显示全部</Button>
            ) : undefined
          }
        />
      );
    }
    return (
      <ul className="divide-y divide-border">
        {visibleSkills.map((skill) => {
          const rowError = rowErrors[skill.key];
          return (
            <li
              key={skill.key}
              className="flex items-start gap-3 px-4 py-3 transition-colors duration-150 hover:bg-subtle"
            >
              <div className="min-w-0 flex-1">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="truncate text-body font-medium text-fg-1">
                    {skill.name}
                  </span>
                  <Badge mono className="max-w-[200px]" title={skill.repo}>
                    {skill.repo}
                  </Badge>
                  {skill.relativePath !== "." && skill.name !== skill.relativePath && (
                    <span className="truncate font-mono text-caption text-fg-3">
                      {skill.relativePath}
                    </span>
                  )}
                </div>
                <p
                  className="truncate text-caption text-fg-2"
                  title={skill.description ?? undefined}
                >
                  {skill.description || "没有描述"}
                </p>
                {rowError && (
                  <p className="mt-1 text-caption text-danger-text">{rowError}</p>
                )}
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <IconButton
                  label="在 GitHub 打开"
                  size="md"
                  onClick={() => void openExternal(githubSkillUrl(skill))}
                >
                  <ExternalLink size={15} aria-hidden />
                </IconButton>
                {skill.installed ? (
                  <Button variant="ghost" size="sm" onClick={onShowInstalled}>
                    已安装
                  </Button>
                ) : (
                  <Button
                    size="sm"
                    variant="primary"
                    loading={installingKey === skill.key}
                    disabled={installingKey !== null && installingKey !== skill.key}
                    onClick={() => void installRepoSkill(skill)}
                  >
                    安装
                  </Button>
                )}
              </div>
            </li>
          );
        })}
      </ul>
    );
  };

  const renderShRows = () => {
    if (showTrend) {
      if (shTrendingLoading && shTrending.length === 0) {
        return (
          <p className="py-12 text-center text-caption text-fg-3">正在读取 skills.sh 趋势榜…</p>
        );
      }
      if (shTrending.length === 0) {
        const failed = shTrendingError !== null;
        return (
          <EmptyState
            icon={Sparkles}
            title={failed ? "趋势榜读取失败" : "趋势榜暂时为空"}
            description={failed ? (shTrendingError ?? "") : "skills.sh 这次没有返回条目，重新加载试试。"}
            actions={
              <Button onClick={() => void loadTrending(0)}>
                {failed ? "重试" : "重新加载"}
              </Button>
            }
          />
        );
      }
    } else {
      if (shLoading && shResults.length === 0) {
        return <p className="py-12 text-center text-caption text-fg-3">正在搜索 skills.sh…</p>;
      }
      if (shError) {
        return (
          <EmptyState
            icon={Sparkles}
            title="skills.sh 搜索失败"
            description={shError}
            actions={
              <Button onClick={() => void submitSh(shOffset)}>重试</Button>
            }
          />
        );
      }
      // 不再自动抓趋势榜，所以刚进 skills.sh 时是「等你输入关键词」，不是榜单兜底。
      if (shQueryDone === null) {
        return (
          <EmptyState
            icon={Sparkles}
            title="搜索 skills.sh"
            description="输入至少 2 个字符再搜索；想看热门排行，点旁边的「趋势」页签。"
          />
        );
      }
    }
    if (visibleSh.length === 0) {
      return (
        <EmptyState
          icon={Sparkles}
          title={onlyUninstalled ? "没有未安装的结果" : `没有找到「${shQueryDone}」`}
          description={
            onlyUninstalled ? "当前结果都已安装，取消筛选可以看到全部。" : "换个关键词再试。"
          }
          actions={
            onlyUninstalled ? (
              <Button onClick={() => setOnlyUninstalled(false)}>显示全部</Button>
            ) : undefined
          }
        />
      );
    }
    const pager = showTrend
      ? {
          hasMore: shTrendingHasMore,
          loading: shTrendingLoading,
          count: shTrending.length,
          loadMore: () => void loadTrending(shTrendingPage + 1),
        }
      : {
          hasMore: shHasMore,
          loading: shLoading,
          count: shResults.length,
          loadMore: () => void submitSh(shOffset + 20),
        };
    return (
      <>
        {showTrend && (
          <div className="flex items-center justify-between border-b border-border px-4 py-2 text-caption text-fg-3">
            <span>skills.sh 趋势榜 · 近 24 小时</span>
            <span>
              已加载 {shTrending.length}
              {shTrendingHasMore ? "+" : ""}
            </span>
          </div>
        )}
        <ul className="divide-y divide-border">
          {visibleSh.map((skill) => {
            const installed = shIsInstalled(skill);
            const rowError = rowErrors[skill.key];
            return (
              <li
                key={skill.key}
                className="flex items-start gap-3 px-4 py-3 transition-colors duration-150 hover:bg-subtle"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="truncate text-body font-medium text-fg-1">
                      {skill.name}
                    </span>
                    <Badge mono className="max-w-[200px]">
                      {skill.repoOwner}/{skill.repoName}
                    </Badge>
                    <span className="inline-flex items-center gap-0.5 text-caption text-fg-3">
                      <Download size={12} aria-hidden />
                      {formatInstalls(skill.installs)}
                    </span>
                  </div>
                  <p className="truncate text-caption text-fg-2">
                    skills.sh · {skill.directory}
                  </p>
                  {rowError && (
                    <p className="mt-1 text-caption text-danger-text">{rowError}</p>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <IconButton
                    label="在 GitHub 打开仓库"
                    size="md"
                    onClick={() => void openExternal(skill.readmeUrl)}
                  >
                    <ExternalLink size={15} aria-hidden />
                  </IconButton>
                  {installed ? (
                    <Button variant="ghost" size="sm" onClick={onShowInstalled}>
                      已安装
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      variant="primary"
                      loading={installingKey === skill.key}
                      disabled={installingKey !== null && installingKey !== skill.key}
                      onClick={() => void installShSkill(skill)}
                    >
                      安装
                    </Button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
        {pager.hasMore && (
          <div className="border-t border-border p-3 text-center">
            <Button size="sm" loading={pager.loading} onClick={pager.loadMore}>
              加载更多（已加载 {pager.count}）
            </Button>
          </div>
        )}
      </>
    );
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 flex-wrap items-center gap-2 px-6 py-2">
        {source === "repos" && (
          <>
            {/* 页签已叫「仓库」，这里强调是具体仓库的勾选，避免两个同名入口。 */}
            <Popover
              variant="quiet"
              label={`选择仓库：${selectedRepoKeys.size}/${candidateRepos.length}`}
            >
              {(close) => (
                <>
                  <CheckOption
                    label="全部仓库"
                    checked={
                      candidateRepos.length > 0 &&
                      selectedRepoKeys.size === candidateRepos.length
                    }
                    onChange={toggleAllRepos}
                  />
                  {enabledConfiguredRepos.map((repo) => {
                    const key = repoKey(repo);
                    return (
                      <CheckOption
                        key={key}
                        mono
                        label={`${repo.owner}/${repo.name}`}
                        checked={selectedRepoKeys.has(key)}
                        onChange={(checked) => toggleRepo(key, checked)}
                      />
                    );
                  })}
                  {suggestedRepos.length > 0 && (
                    <>
                      <p className="px-1.5 pb-0.5 pt-2 text-caption text-fg-3">
                        来自已安装 Skill（勾选后读取）
                      </p>
                      {suggestedRepos.map((repo) => {
                        const key = repoKey(repo);
                        return (
                          <CheckOption
                            key={`suggested:${key}`}
                            mono
                            label={`${repo.owner}/${repo.name}`}
                            checked={extraRepoKeys.has(key)}
                            onChange={(checked) => toggleSuggestedRepo(repo, checked)}
                          />
                        );
                      })}
                    </>
                  )}
                  {/* 管理仓库是低频维护入口，收进列表底部，避免工具栏再占一个按钮。 */}
                  <div className="mt-1 border-t border-border pt-1">
                    <button
                      type="button"
                      className="w-full rounded-control px-1.5 py-1 text-left text-sm text-fg-1 hover:bg-subtle focus:bg-subtle focus:outline-none"
                      onClick={() => {
                        setRepoManagerOpen(true);
                        close();
                      }}
                    >
                      管理仓库…
                    </button>
                  </div>
                </>
              )}
            </Popover>
            <IconButton
              label="刷新发现"
              size="md"
              disabled={discoveryLoading}
              onClick={() => void refreshDiscovery(true, extraRepos)}
            >
              <RefreshCw
                size={15}
                className={discoveryLoading ? "animate-spin" : undefined}
                aria-hidden
              />
            </IconButton>
          </>
        )}
        <label className="flex h-8 shrink-0 cursor-pointer items-center gap-2 rounded-control px-2 text-caption text-fg-2 hover:bg-subtle">
          <Checkbox
            checked={onlyUninstalled}
            onChange={(event) => setOnlyUninstalled(event.target.checked)}
          />
          只看未安装
        </label>
        <div className="flex-1" />
        <Popover
          label={
            <span
              className="min-w-0 max-w-[260px] truncate"
              title={`安装到：${targetLabel}`}
            >
              安装到：{targetLabel}
            </span>
          }
          panelClassName="w-[300px] p-3"
        >
          {targets.options.length === 0 ? (
            <p className="px-1.5 py-1 text-caption text-fg-3">{targets.emptyHint}</p>
          ) : (
            <>
              <div className="mb-2.5 flex items-center gap-1">
                <h3 className="text-caption font-semibold text-fg-2">
                  {scope.kind === "store"
                    ? "安装后在这些应用里启用"
                    : "安装后在这些目录里渲染"}
                </h3>
                <span
                  title={
                    scope.kind === "store"
                      ? "只影响安装后自动启用的 Agent；未勾选的仍会装进中央库真源，之后可在「已安装」里调整。"
                      : "只影响安装后自动渲染的目录；未勾选的仍会装进项目真源，之后可在同步时调整。"
                  }
                  aria-label="安装到说明"
                  className="inline-flex shrink-0 items-center text-fg-3"
                >
                  <CircleHelp size={13} aria-hidden />
                </span>
              </div>
              <div className="grid grid-cols-2 gap-x-3 gap-y-2">
                {targets.options.map((target) => (
                  <label
                    key={target.key}
                    className="flex h-7 min-w-0 cursor-pointer items-center gap-2 rounded-control px-1 text-body text-fg-1 transition-colors hover:bg-subtle"
                    title={target.label}
                  >
                    <Checkbox
                      checked={!deselectedTargets.has(target.key)}
                      onChange={(event) => toggleTarget(target.key, event.target.checked)}
                    />
                    <AgentGlyph
                      agentId={target.key}
                      label={target.label}
                      size={16}
                      className="bg-surface"
                    />
                    <span className="truncate">{target.label}</span>
                  </label>
                ))}
              </div>
            </>
          )}
        </Popover>
        {source === "skillssh" && (
          <Button size="sm" loading={shLoading} onClick={() => void submitSh(0)}>
            搜索
          </Button>
        )}
      </div>

      <div className="min-h-0 flex-1 overflow-auto px-6 pb-5">
        {reposError && (
          <Notice tone="danger" className="mb-3">
            {reposError}
          </Notice>
        )}
        {message && (
          <Notice tone="success" className="mb-3">
            {message}
          </Notice>
        )}
        {error && (
          <Notice tone="danger" className="mb-3">
            {error}
          </Notice>
        )}
        {showTrend && shTrendingError && shTrending.length > 0 && (
          <Notice tone="warning" className="mb-3">
            <p>加载更多趋势条目失败：{shTrendingError}</p>
            <div className="mt-2">
              <Button size="sm" onClick={() => void loadTrending(shTrendingPage + 1)}>
                重试
              </Button>
            </div>
          </Notice>
        )}
        {source === "repos" && discoveryLoading && report && (
          <Notice tone="info" className="mb-3">
            正在刷新仓库；已显示上次结果。
          </Notice>
        )}
        {source === "repos" && failures.length > 0 && visibleSkills.length > 0 && (
          <Notice tone="warning" className="mb-3">
            <p>
              {failures.length} 个仓库没有读到：{repoFailuresText}
            </p>
            <div className="mt-2 flex gap-2">
              <Button size="sm" onClick={() => void refreshDiscovery(false, extraRepos)}>
                重试
              </Button>
              <Button size="sm" onClick={() => setRepoManagerOpen(true)}>
                管理仓库
              </Button>
            </div>
          </Notice>
        )}

        <div className="overflow-hidden rounded-panel border border-border bg-surface">
          {reposLoading && source === "repos" && !report ? (
            <p className="py-12 text-center text-caption text-fg-3">正在读取仓库配置…</p>
          ) : source === "repos" ? (
            renderRepoRows()
          ) : (
            renderShRows()
          )}
        </div>
      </div>

      {repoManagerOpen && (
        <RepoManagerSheet
          repos={repos}
          skills={report?.skills ?? []}
          onSaved={(saved) => {
            setRepos(saved);
            setDeselectedRepos(new Set());
          }}
          onClose={() => {
            setRepoManagerOpen(false);
            void refreshDiscovery(false, extraRepos);
          }}
        />
      )}
    </div>
  );
});

