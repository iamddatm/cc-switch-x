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
    try {
      const [nextPlugins, nextMarketplaces] = await Promise.all([
        api.listClaudePlugins(),
        api.listClaudePluginMarketplaces(),
      ]);
      setPlugins(nextPlugins);
      setMarketplaces(nextMarketplaces);
    } catch (cause) {
      setError(String(cause));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  return { plugins, marketplaces, loading, error, reload };
}
