import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { PluginsPanel } from "../panels/PluginsPanel";
import { api } from "../lib/api";
import type { PluginEntry, PluginMarketplace } from "../types";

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
  },
}));

function plugin(overrides: Partial<PluginEntry> = {}): PluginEntry {
  return {
    id: "claude-mem@thedotmack",
    name: "claude-mem",
    marketplace: "thedotmack",
    version: "15.6.0",
    enabled: true,
    scope: "user",
    projectPath: null,
    installPath: "C:/Users/me/.claude/plugins/cache/thedotmack/claude-mem/15.6.0",
    updatedAt: "2026-10-30T01:54:06.132Z",
    manageable: true,
    ...overrides,
  };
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
  vi.mocked(api.installClaudePlugin).mockResolvedValue({
    id: "eli5@claude-community",
    changed: true,
    message: "已安装",
  });
  vi.mocked(api.uninstallClaudePlugin).mockResolvedValue({
    id: "claude-mem@thedotmack",
    changed: true,
    message: "已卸载",
  });
  vi.mocked(api.setClaudePluginEnabled).mockResolvedValue({
    id: "claude-mem@thedotmack",
    changed: true,
    message: "已停用",
  });
  vi.mocked(api.updateClaudePlugin).mockResolvedValue({
    id: "claude-mem@thedotmack",
    changed: true,
    message: "已更新",
  });
  vi.mocked(api.addClaudePluginMarketplace).mockResolvedValue({
    id: "anthropics/claude-plugins-official",
    changed: true,
    message: "已添加",
  });
  vi.mocked(api.removeClaudePluginMarketplace).mockResolvedValue({
    id: "thedotmack",
    changed: true,
    message: "已移除",
  });
  vi.mocked(api.refreshClaudePluginMarketplaces).mockResolvedValue({
    id: "marketplaces",
    changed: true,
    message: "已刷新 1 个市场",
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
