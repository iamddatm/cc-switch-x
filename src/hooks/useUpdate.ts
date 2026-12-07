import { useCallback, useEffect, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import type { UpdateDownloadProgress, UpdateInfo } from "../types";

const DISMISSED_VERSION_KEY = "cc-switch-x:update:dismissedVersion";
const AUTO_CHECK_DELAY_MS = 1000;

/** 距下一次本地 0 点的毫秒数；定时检查放在凌晨，避开使用高峰。 */
function msUntilNextMidnight(now = new Date()): number {
  const next = new Date(now);
  next.setHours(24, 0, 0, 0);
  return next.getTime() - now.getTime();
}

export interface UpdateController {
  currentVersion: string | null;
  autoUpdate: boolean;
  available: UpdateInfo | null;
  checking: boolean;
  installing: boolean;
  installStarted: boolean;
  progress: UpdateDownloadProgress | null;
  error: string | null;
  dismissed: boolean;
  hasUpdate: boolean;
  check: (options?: { silent?: boolean }) => Promise<UpdateInfo | null>;
  install: () => Promise<void>;
  dismiss: () => void;
  resetDismiss: () => void;
  setAutoUpdate: (enabled: boolean) => Promise<void>;
}

function readDismissedVersion(): string | null {
  try {
    return localStorage.getItem(DISMISSED_VERSION_KEY);
  } catch {
    return null;
  }
}

function hasDismissed(version: string): boolean {
  return readDismissedVersion() === version;
}

export function useUpdate(): UpdateController {
  const [currentVersion, setCurrentVersion] = useState<string | null>(null);
  // 后端设置默认开启；设置读到之前先按关闭处理，避免拿着未加载的默认值误自动重启。
  const [autoUpdate, setAutoUpdateState] = useState(false);
  const [available, setAvailable] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [installStarted, setInstallStarted] = useState(false);
  const [progress, setProgress] = useState<UpdateDownloadProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState(false);
  const checkInFlightRef = useRef(false);
  const installInFlightRef = useRef(false);
  // install 供定时检查和手动按钮共用，从 ref 读当前版本，避免闭包拿到旧状态。
  const availableRef = useRef<UpdateInfo | null>(null);

  useEffect(() => {
    if (!isTauri()) return;
    let cancelled = false;
    void getVersion()
      .then((version) => {
        if (!cancelled) setCurrentVersion(version);
      })
      .catch(() => {
        // 版本号只用于展示，读不到就显示未知，不打扰用户。
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    let cancelled = false;
    void api
      .getSettings()
      .then((settings) => {
        if (!cancelled) setAutoUpdateState(settings.autoUpdate);
      })
      .catch((e) => {
        console.warn("读取自动更新设置失败，本次不自动安装：", e);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const applyAvailable = useCallback((info: UpdateInfo | null) => {
    availableRef.current = info;
    setAvailable(info);
  }, []);

  const install = useCallback(async () => {
    if (!isTauri() || !availableRef.current || installInFlightRef.current) return;
    installInFlightRef.current = true;
    setInstalling(true);
    setInstallStarted(false);
    setProgress(null);
    setError(null);

    let unlistenProgress: UnlistenFn | undefined;
    let unlistenStarted: UnlistenFn | undefined;
    try {
      [unlistenProgress, unlistenStarted] = await Promise.all([
        listen<UpdateDownloadProgress>("update-download-progress", (event) => {
          setProgress(event.payload);
        }),
        listen<string>("update-install-started", () => {
          setInstallStarted(true);
          setProgress(null);
        }),
      ]);

      const installed = await api.installAppUpdate();
      if (!installed) {
        applyAvailable(null);
        setInstalling(false);
        installInFlightRef.current = false;
      }
      // installed=true 时应用即将重启（Windows 上进程会直接退出），保持安装态。
    } catch (e) {
      setError(String(e));
      setInstalling(false);
      installInFlightRef.current = false;
    } finally {
      unlistenProgress?.();
      unlistenStarted?.();
    }
  }, [applyAvailable]);

  const check = useCallback(
    async (options?: { silent?: boolean }) => {
      if (!isTauri() || checkInFlightRef.current) return null;
      checkInFlightRef.current = true;
      setChecking(true);
      if (!options?.silent) setError(null);

      try {
        const result = await api.checkAppUpdate();
        applyAvailable(result);
        if (!result) {
          setProgress(null);
          setInstallStarted(false);
        }
        if (!options?.silent) setError(null);
        // 自动更新：每次检查最多尝试一次；用户点过「忽略此版本」的不打扰。
        // 安装失败时错误留在面板上，下一轮定时检查会再试。
        if (result && autoUpdate && !hasDismissed(result.version)) {
          await install();
        }
        return result;
      } catch (e) {
        if (options?.silent) {
          console.warn("自动检查更新失败：", e);
        } else {
          setError(String(e));
        }
        return null;
      } finally {
        checkInFlightRef.current = false;
        setChecking(false);
      }
    },
    [applyAvailable, autoUpdate, install],
  );

  const setAutoUpdate = useCallback(
    async (enabled: boolean) => {
      const previous = autoUpdate;
      setAutoUpdateState(enabled);
      try {
        const updated = await api.setAutoUpdate(enabled);
        setAutoUpdateState(updated.autoUpdate);
        setError(null);
      } catch (e) {
        setAutoUpdateState(previous);
        setError(String(e));
      }
    },
    [autoUpdate],
  );

  // 启动检查只排一次定时器；用 ref 取最新的 check，等设置加载完再决定是否自动安装。
  const checkRef = useRef(check);
  useEffect(() => {
    checkRef.current = check;
  }, [check]);

  useEffect(() => {
    if (!isTauri()) return;
    const timer = window.setTimeout(() => {
      void checkRef.current({ silent: true });
    }, AUTO_CHECK_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, []);

  // 无人值守的机器常被要求把更新放在凌晨：启动检查一次后，每天本地 0 点再查。
  useEffect(() => {
    if (!isTauri() || !autoUpdate) return;
    let cancelled = false;
    let timer: number | undefined;
    const schedule = () => {
      timer = window.setTimeout(() => {
        void checkRef.current({ silent: true });
        if (!cancelled) schedule();
      }, msUntilNextMidnight());
    };
    schedule();
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [autoUpdate]);

  useEffect(() => {
    setDismissed(available !== null && hasDismissed(available.version));
  }, [available]);

  const dismiss = useCallback(() => {
    if (!available) return;
    try {
      localStorage.setItem(DISMISSED_VERSION_KEY, available.version);
    } catch {
      // 存不下就只在本次会话里隐藏。
    }
    setDismissed(true);
  }, [available]);

  const resetDismiss = useCallback(() => {
    try {
      localStorage.removeItem(DISMISSED_VERSION_KEY);
    } catch {
      // 清理失败不影响本次会话恢复提示。
    }
    setDismissed(false);
  }, []);

  return {
    currentVersion,
    autoUpdate,
    available,
    checking,
    installing,
    installStarted,
    progress,
    error,
    dismissed,
    hasUpdate: available !== null && !dismissed,
    check,
    install,
    dismiss,
    resetDismiss,
    setAutoUpdate,
  };
}
