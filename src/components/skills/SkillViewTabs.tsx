import type { ReactNode } from "react";
import { cn } from "../../lib/cn";
import type { SkillDiscoverySource } from "./SkillDiscoveryPanel";

/**
 * Skills 面板的视图：已安装、发现页的三个来源（仓库 / skills.sh / 趋势）、未纳管。
 * 发现来源直接作为一级页签，不再在发现页里再套一层来源切换。
 * `unmanaged` 只有用户级面板有：项目级的「未跟踪」走的是另一套台账，不在这里出现。
 */
export type SkillView = "installed" | SkillDiscoverySource | "unmanaged";

/** 当前视图是否属于发现来源（对应 SkillDiscoveryPanel 的 source）。 */
export function isDiscoveryView(view: SkillView): view is SkillDiscoverySource {
  return view === "repos" || view === "skillssh" || view === "trend";
}

const DISCOVERY_TABS: { value: SkillDiscoverySource; label: string }[] = [
  { value: "repos", label: "仓库" },
  { value: "skillssh", label: "skills.sh" },
  { value: "trend", label: "趋势" },
];

/**
 * Skills 面板的视图切换。用户级与项目级两处形状一致，
 * 只有已安装条数与是否有「未纳管」页签来自各自的数据，所以标签收在这里。
 */
export function SkillViewTabs({
  view,
  installedCount,
  unmanagedCount,
  onSelect,
  trailing,
}: {
  view: SkillView;
  installedCount: number;
  /** 传了才渲染「未纳管」页签；数字是本次扫描的待处理条数。 */
  unmanagedCount?: number;
  onSelect: (next: SkillView) => void;
  /** 视图级操作（主要是搜索）：放在页签行右侧，切换视图时位置不变。 */
  trailing?: ReactNode;
}) {
  const tabClass = (active: boolean) =>
    cn(
      "relative flex h-full items-center px-2 text-body transition-colors",
      active
        ? "font-medium text-fg-1 after:absolute after:inset-x-1 after:bottom-0 after:h-0.5 after:bg-action"
        : "text-fg-2 hover:text-fg-1",
    );

  return (
    <div
      role="tablist"
      aria-label="Skills 视图"
      className="flex h-10 shrink-0 items-center gap-1 border-b border-border px-6"
    >
      <button
        type="button"
        role="tab"
        aria-selected={view === "installed"}
        onClick={() => onSelect("installed")}
        className={tabClass(view === "installed")}
      >
        已安装
        <span className="ms-1.5 text-caption text-fg-3">{installedCount}</span>
      </button>
      {DISCOVERY_TABS.map((tab) => (
        <button
          key={tab.value}
          type="button"
          role="tab"
          aria-selected={view === tab.value}
          onClick={() => onSelect(tab.value)}
          className={tabClass(view === tab.value)}
        >
          {tab.label}
        </button>
      ))}
      {unmanagedCount !== undefined && (
        <button
          type="button"
          role="tab"
          aria-selected={view === "unmanaged"}
          onClick={() => onSelect("unmanaged")}
          className={tabClass(view === "unmanaged")}
        >
          未纳管
          <span className="ms-1.5 text-caption text-fg-3">{unmanagedCount}</span>
        </button>
      )}
      {trailing && <div className="ms-auto flex items-center gap-2">{trailing}</div>}
    </div>
  );
}
