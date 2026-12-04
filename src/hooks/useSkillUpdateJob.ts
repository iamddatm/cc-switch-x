import { useCallback, useSyncExternalStore } from "react";
import type { SkillUpdateReport } from "../types";

/**
 * 后台更新任务：确认后立刻关对话框，下载、备份、替换目录都在后台继续，
 * 用户可以切到别的页面。状态放在模块级缓存里，面板卸载再挂载也能拿到结果。
 *
 * 后端同一时刻只允许一个 Skill 任务（`begin_skill_job` 互斥），所以这里也只保留一个任务槽；
 * 作用域（用户级 `store` / 项目 id）只用于让对应面板认领自己发起的结果。
 */

export interface SkillUpdateJobResult {
  /** 单调递增，面板用它保证同一份结果只结算一次（含 StrictMode 的重复 effect）。 */
  seq: number;
  scopeKey: string;
  ids: string[];
  report?: SkillUpdateReport;
  error?: string;
}

interface SkillUpdateJobState {
  running: boolean;
  scopeKey: string | null;
  ids: string[];
  /** 完成结果留到对应面板取走为止；面板没挂载时也保留。 */
  result: SkillUpdateJobResult | null;
}

const EMPTY: SkillUpdateJobState = {
  running: false,
  scopeKey: null,
  ids: [],
  result: null,
};

let state = EMPTY;
let nextSeq = 1;
/** 测试重置时递增；旧任务的迟到结果不再写进新一轮缓存。 */
let generation = 0;
const listeners = new Set<() => void>();

function emit(patch: Partial<SkillUpdateJobState>) {
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useSkillUpdateJob() {
  const snapshot = useSyncExternalStore(
    subscribe,
    () => state,
    () => state,
  );

  /** 发起后台更新；已有任务在跑或没有目标时直接忽略（返回 false）。 */
  const start = useCallback(
    (scopeKey: string, ids: string[], task: () => Promise<SkillUpdateReport>): boolean => {
      if (state.running || ids.length === 0) return false;
      const targets = [...ids];
      const run = generation;
      emit({ running: true, scopeKey, ids: targets, result: null });
      const settle = (result: SkillUpdateJobResult) => {
        if (run !== generation) return;
        emit({ running: false, scopeKey: null, ids: [], result });
      };
      // Promise.resolve().then 让同步抛错也走 catch，任务不会被卡在 running。
      void Promise.resolve()
        .then(task)
        .then((report) => settle({ seq: nextSeq++, scopeKey, ids: targets, report }))
        .catch((error) =>
          settle({ seq: nextSeq++, scopeKey, ids: targets, error: String(error) }),
        );
      return true;
    },
    [],
  );

  /** 取走并清空本作用域的结果；别的作用域的结果继续留着等它的面板。 */
  const consume = useCallback((scopeKey: string) => {
    if (state.result?.scopeKey !== scopeKey) return;
    emit({ result: null });
  }, []);

  return { ...snapshot, start, consume };
}

/** 测试用：清空模块级缓存，避免用例之间互相影响。 */
export function resetSkillUpdateJob() {
  generation += 1;
  state = EMPTY;
  listeners.forEach((listener) => listener());
}
