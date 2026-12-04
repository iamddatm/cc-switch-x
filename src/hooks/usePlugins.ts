import { useCallback, useEffect, useState } from "react";
import { api } from "../lib/api";
import type { PluginEntry, PluginMarketplace } from "../types";

export interface PluginsState {
  plugins: PluginEntry[];
  marketplaces: PluginMarketplace[];
  loading: boolean;
  error: string | null;
  reload: () => Promise<void>;
}

/** Claude Code 插件与市场：只读，挂载时拉一次，由用户手动刷新。 */
export function usePlugins(): PluginsState {
  const [plugins, setPlugins] = useState<PluginEntry[]>([]);
  const [marketplaces, setMarketplaces] = useState<PluginMarketplace[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(async () => {
    setLoading(true);
    setError(null);
    // 两个列表各自独立：一个失败时保留另一个已读到的数据，不能整块丢弃。
    const [pluginsResult, marketplacesResult] = await Promise.allSettled([
      api.listClaudePlugins(),
      api.listClaudePluginMarketplaces(),
    ]);
    if (pluginsResult.status === "fulfilled") setPlugins(pluginsResult.value);
    if (marketplacesResult.status === "fulfilled") {
      setMarketplaces(marketplacesResult.value);
    }
    const failures = [pluginsResult, marketplacesResult]
      .filter((result): result is PromiseRejectedResult => result.status === "rejected")
      .map((result) => String(result.reason));
    if (failures.length > 0) setError(failures.join("；"));
    setLoading(false);
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  return { plugins, marketplaces, loading, error, reload };
}
