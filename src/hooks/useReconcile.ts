import { useCallback, useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import type { ReconcileReport } from "../types";

/** 后端在拉取 / 云恢复完成后广播对账结果。 */
export const RECONCILE_FINISHED_EVENT = "reconcile-finished";

function hasWork(report: ReconcileReport): boolean {
  return report.deployed.length > 0 || report.blocked.length > 0 || report.failed.length > 0;
}

/**
 * 最近一次跨机同步对账。启动时查询后端存下的结果（启动对账在 setup 里已经跑过），
 * 之后由 `reconcile-finished` 事件推送；用户关掉一条后，新的结果仍会再出现。
 */
export function useReconcile() {
  const [report, setReport] = useState<ReconcileReport | null>(null);
  const [dismissedAt, setDismissedAt] = useState<number | null>(null);

  useEffect(() => {
    let cancelled = false;
    void api
      .getReconcileReport()
      .then((value) => {
        if (!cancelled) setReport(value);
      })
      .catch((error) => console.warn("读取跨机同步对账结果失败：", error));
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    void listen<ReconcileReport>(RECONCILE_FINISHED_EVENT, (event) => {
      setReport(event.payload);
    }).then((stop) => {
      if (cancelled) stop();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const dismiss = useCallback(() => {
    if (report) setDismissedAt(report.checkedAt);
  }, [report]);

  return {
    report,
    visible: report !== null && report.checkedAt !== dismissedAt && hasWork(report),
    dismiss,
  };
}
