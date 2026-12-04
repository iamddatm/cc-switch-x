import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { PluginsPanel } from "../panels/PluginsPanel";
import { api } from "../lib/api";
import type { PluginActionOutcome, PluginEntry, PluginMarketplace } from "../types";

vi.mock("../lib/api", () => ({
  api: {
    listClaudePlugins: vi.fn(),
    listClaudePluginMarketplaces: vi.fn(),
    installClaudePlugin: vi.fn(),
    uninstallClaudePlugin: vi.fn(),
    setClaudePluginEnabled: vi.fn(),
    updateClaudePlugin: vi.fn(),
    addClaudePluginMarketplace: vi.fn(),
    removeClaudePluginMarketplace: vi.fn(),
    refreshClaudePluginMarketplaces: vi.fn(),
    revealClaudePluginLocation: vi.fn(),
    revealClaudeMarketplaceLocation: vi.fn(),
    openExternalUrl: vi.fn(),
    checkClaudePluginUpdates: vi.fn(),
  },
}));

function plugin(overrides: Partial<PluginEntry> = {}): PluginEntry {
  return {
    id: "claude-mem@thedotmack",
    name: "claude-mem",
    version: "15.6.0",
    enabled: true,
    scope: "user",
    projectPath: null,
    installPath: "C:/Users/me/.claude/plugins/cache/thedotmack/claude-mem/15.6.0",
    manageable: true,
    ...overrides,
  };
}

function ok(message: string): PluginActionOutcome {
  return { changed: true, message };
}

function marketplace(overrides: Partial<PluginMarketplace> = {}): PluginMarketplace {
  return {
    name: "thedotmack",
    source: "github",
    repo: "thedotmack/claude-mem",
    installLocation: "C:/Users/me/.claude/plugins/marketplaces/thedotmack",
    ...overrides,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.listClaudePlugins).mockResolvedValue([]);
  vi.mocked(api.listClaudePluginMarketplaces).mockResolvedValue([]);
  vi.mocked(api.installClaudePlugin).mockResolvedValue(ok("已安装"));
  vi.mocked(api.uninstallClaudePlugin).mockResolvedValue(ok("已卸载"));
  vi.mocked(api.setClaudePluginEnabled).mockResolvedValue(ok("已停用"));
  vi.mocked(api.updateClaudePlugin).mockResolvedValue(ok("已更新"));
  vi.mocked(api.addClaudePluginMarketplace).mockResolvedValue(ok("已添加"));
  vi.mocked(api.removeClaudePluginMarketplace).mockResolvedValue(ok("已移除"));
  vi.mocked(api.refreshClaudePluginMarketplaces).mockResolvedValue(
    ok("已刷新 1 个市场"),
  );
  vi.mocked(api.revealClaudePluginLocation).mockResolvedValue(undefined);
  vi.mocked(api.revealClaudeMarketplaceLocation).mockResolvedValue(undefined);
  vi.mocked(api.openExternalUrl).mockResolvedValue(undefined);
  vi.mocked(api.checkClaudePluginUpdates).mockResolvedValue({
    checkedAt: 1,
    updates: [],
    upToDate: [],
    unknown: [],
  });
});

afterEach(cleanup);

test("lists_installed_plugins_and_marketplaces", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.listClaudePluginMarketplaces).mockResolvedValue([marketplace()]);

  render(<PluginsPanel />);

  expect(await screen.findByText("claude-mem")).toBeInTheDocument();
  expect(screen.getByText("v15.6.0")).toBeInTheDocument();
  expect(screen.getByText("已启用")).toBeInTheDocument();
  expect(screen.getByText("已安装（1）")).toBeInTheDocument();
  expect(screen.getByText("thedotmack/claude-mem")).toBeInTheDocument();
  expect(screen.getByText("市场（1）")).toBeInTheDocument();
});

test("clicking a plugin or marketplace path reveals its folder", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.listClaudePluginMarketplaces).mockResolvedValue([marketplace()]);

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "打开 claude-mem 的安装目录" }));
  await waitFor(() =>
    expect(api.revealClaudePluginLocation).toHaveBeenCalledWith("claude-mem@thedotmack"),
  );

  fireEvent.click(screen.getByRole("button", { name: "打开 thedotmack 市场的目录" }));
  await waitFor(() =>
    expect(api.revealClaudeMarketplaceLocation).toHaveBeenCalledWith("thedotmack"),
  );

  fireEvent.click(
    screen.getByRole("button", { name: "在浏览器打开 thedotmack/claude-mem 的 GitHub" }),
  );
  await waitFor(() =>
    expect(api.openExternalUrl).toHaveBeenCalledWith(
      "https://github.com/thedotmack/claude-mem",
    ),
  );
});

test("reveal failures are shown", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.revealClaudePluginLocation).mockRejectedValue("目录不存在");

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "打开 claude-mem 的安装目录" }));
  expect(await screen.findByText(/目录不存在/)).toBeInTheDocument();
});

test("checking updates refreshes marketplaces and marks available versions", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.checkClaudePluginUpdates).mockResolvedValue({
    checkedAt: 1,
    updates: [
      {
        id: "claude-mem@thedotmack",
        name: "claude-mem",
        installedVersion: "15.6.0",
        latestVersion: "15.7.0",
        updateAvailable: true,
      },
    ],
    upToDate: [],
    unknown: [],
  });

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "检查更新" }));
  await waitFor(() =>
    expect(api.refreshClaudePluginMarketplaces).toHaveBeenCalledTimes(1),
  );
  expect(await screen.findByText(/发现 1 个可更新/)).toBeInTheDocument();
  expect(screen.getByText("可更新 → v15.7.0")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "全部更新（1 个）" })).toBeInTheDocument();
});

test("a marketplace refresh failure still compares the cached catalog", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.refreshClaudePluginMarketplaces).mockRejectedValue("连不上 GitHub");
  vi.mocked(api.checkClaudePluginUpdates).mockResolvedValue({
    checkedAt: 1,
    updates: [],
    upToDate: ["claude-mem@thedotmack"],
    unknown: [],
  });

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "检查更新" }));
  expect(await screen.findByText(/市场刷新失败，以下按本地目录比对/)).toBeInTheDocument();
  expect(await screen.findByText("已安装的插件都是最新版本。")).toBeInTheDocument();
});

test("batch update applies every available plugin and clears the badges", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.checkClaudePluginUpdates).mockResolvedValue({
    checkedAt: 1,
    updates: [
      {
        id: "claude-mem@thedotmack",
        name: "claude-mem",
        installedVersion: "15.6.0",
        latestVersion: "15.7.0",
        updateAvailable: true,
      },
    ],
    upToDate: [],
    unknown: [],
  });
  vi.mocked(api.updateClaudePlugin).mockResolvedValue(ok("已更新"));

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "检查更新" }));
  fireEvent.click(await screen.findByRole("button", { name: "全部更新（1 个）" }));
  fireEvent.click(await screen.findByRole("button", { name: "更新 1 个" }));

  await waitFor(() =>
    expect(api.updateClaudePlugin).toHaveBeenCalledWith("claude-mem@thedotmack"),
  );
  expect(await screen.findByText(/更新完成：已更新 1 个/)).toBeInTheDocument();
  expect(screen.queryByText("可更新 → v15.7.0")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: /^全部更新/ })).not.toBeInTheDocument();
});

test("project_scoped_plugins_are_marked_read_only", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([
    plugin({
      id: "local@market",
      name: "local",
      scope: "project",
      projectPath: "D:/work/app",
      manageable: false,
    }),
  ]);

  render(<PluginsPanel />);

  expect(await screen.findByText("跟随项目，只读")).toBeInTheDocument();
});

test("cli_errors_are_shown_instead_of_an_empty_list", async () => {
  vi.mocked(api.listClaudePlugins).mockRejectedValue("没找到 claude 命令");
  vi.mocked(api.listClaudePluginMarketplaces).mockRejectedValue("没找到 claude 命令");

  render(<PluginsPanel />);

  expect(await screen.findByText(/没找到 claude 命令/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "重新读取" })).toBeInTheDocument();
  expect(screen.queryByText("已安装（0）")).not.toBeInTheDocument();
});

test("partial_read_failure_keeps_the_successful_list", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.listClaudePluginMarketplaces).mockRejectedValue("市场读取失败");

  render(<PluginsPanel />);

  expect(await screen.findByText("claude-mem")).toBeInTheDocument();
  expect(await screen.findByText(/市场读取失败/)).toBeInTheDocument();
});

test("empty_state_explains_how_to_install_plugins", async () => {
  render(<PluginsPanel />);

  expect(await screen.findByText("没有已安装的插件")).toBeInTheDocument();
  expect(screen.getByText(/用 \/plugin 安装/)).toBeInTheDocument();
});

test("toggling_a_plugin_calls_the_cli_wrapper", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByLabelText("启用"));

  await waitFor(() =>
    expect(api.setClaudePluginEnabled).toHaveBeenCalledWith("claude-mem@thedotmack", false),
  );
  expect(await screen.findByText("已停用")).toBeInTheDocument();
});

test("uninstalling_asks_for_confirmation", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "卸载" }));
  expect(api.uninstallClaudePlugin).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "确认卸载" }));

  await waitFor(() =>
    expect(api.uninstallClaudePlugin).toHaveBeenCalledWith("claude-mem@thedotmack"),
  );
});

test("installing_requires_an_id_and_explicit_confirmation", async () => {
  render(<PluginsPanel />);

  const install = await screen.findByRole("button", { name: "安装" });
  expect(install).toBeDisabled();

  fireEvent.change(screen.getByLabelText("插件 id"), {
    target: { value: "eli5@claude-community" },
  });
  fireEvent.click(screen.getByRole("button", { name: "安装" }));
  expect(api.installClaudePlugin).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "确认安装" }));

  await waitFor(() =>
    expect(api.installClaudePlugin).toHaveBeenCalledWith("eli5@claude-community"),
  );
});

test("adding_a_marketplace_requires_confirmation", async () => {
  render(<PluginsPanel />);

  fireEvent.change(await screen.findByLabelText("市场来源"), {
    target: { value: "anthropics/claude-plugins-official" },
  });
  fireEvent.click(screen.getByRole("button", { name: "添加市场" }));
  expect(api.addClaudePluginMarketplace).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "确认添加" }));

  await waitFor(() =>
    expect(api.addClaudePluginMarketplace).toHaveBeenCalledWith(
      "anthropics/claude-plugins-official",
    ),
  );
});

test("removing_a_marketplace_requires_confirmation", async () => {
  vi.mocked(api.listClaudePluginMarketplaces).mockResolvedValue([marketplace()]);

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "移除" }));
  expect(api.removeClaudePluginMarketplace).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "确认移除" }));

  await waitFor(() =>
    expect(api.removeClaudePluginMarketplace).toHaveBeenCalledWith("thedotmack"),
  );
});

test("refreshing_marketplaces_updates_all_sources", async () => {
  vi.mocked(api.listClaudePluginMarketplaces).mockResolvedValue([marketplace()]);

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "刷新全部" }));

  await waitFor(() =>
    expect(api.refreshClaudePluginMarketplaces).toHaveBeenCalledTimes(1),
  );
});

test("action_errors_are_shown", async () => {
  vi.mocked(api.listClaudePlugins).mockResolvedValue([plugin()]);
  vi.mocked(api.updateClaudePlugin).mockRejectedValue("需要终端确认");

  render(<PluginsPanel />);

  fireEvent.click(await screen.findByRole("button", { name: "更新" }));

  expect(await screen.findByText(/需要终端确认/)).toBeInTheDocument();
});
