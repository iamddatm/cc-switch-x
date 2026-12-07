import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import App from "../App";
import { api } from "../lib/api";
import type { DriftRecord } from "../types";

vi.mock("../lib/api", () => ({
  api: {
    getSettings: vi.fn().mockResolvedValue({
      storeRoot: "C:/Users/me/.ccswitchx",
      theme: "system",
      enabledAgents: null,
      agentOrder: null,
      closeToTray: true,
      autoUpdate: true,
      proxy: { url: null, username: null },
      skillRepos: null,
      backup: { intervalHours: 24, retainCount: 10, git: { enabled: false, autoCommit: true, autoPull: true, remote: null, branch: "main" } },
      cloud: { enabled: false, autoUpload: false, autoDownload: false, uploadDelayHours: 1, baseUrl: "", username: "", remoteDir: "ccswitchx" },
    }),
    listAgents: vi.fn().mockResolvedValue([]),
    listAssets: vi.fn().mockResolvedValue([]),
    listProjects: vi.fn().mockResolvedValue([]),
    sessionProviders: vi.fn().mockResolvedValue([]),
    listSessions: vi.fn().mockResolvedValue([]),
    listDrifts: vi.fn().mockResolvedValue([]),
    rescanDrift: vi.fn().mockResolvedValue([]),
    verifySkillDeployments: vi.fn().mockResolvedValue([]),
    getAutostart: vi.fn().mockResolvedValue(false),
    getReconcileReport: vi.fn().mockResolvedValue(null),
  },
}));

test("renders all sidebar entries and switches panes", () => {
  render(<App />);
  for (const label of [
    "MCP",
    "Skills",
    "提示词",
    "命令",
    "Rules",
    "Subagents",
    "Hooks",
    "会话",
    "插件",
    "Agents",
    "网络",
    "备份",
    "Settings",
  ]) {
    expect(screen.getByRole("button", { name: label })).toBeInTheDocument();
  }

  const nav = screen.getByRole("navigation", { name: "主导航" });
  expect(within(nav).getByText("资产")).toBeInTheDocument();
  expect(within(nav).getByText("工具")).toBeInTheDocument();
  expect(within(nav).getByText("管理")).toBeInTheDocument();
  expect(within(nav).getAllByRole("button").map((item) => item.textContent)).toEqual([
    "全局配置",
    "Skills",
    "MCP",
    "提示词",
    "命令",
    "Rules",
    "Subagents",
    "Hooks",
    "会话",
    "插件",
    "Agents",
    "网络",
    "备份",
    "Settings",
  ]);

  fireEvent.click(screen.getByRole("button", { name: "Rules" }));
  expect(screen.getByRole("heading", { name: "Rules" })).toBeInTheDocument();
});

test("一致时隐藏状态条，重扫入口在设置面板", async () => {
  const drift: DriftRecord = {
    id: 1,
    assetType: "rule",
    assetId: "style",
    agentId: "claude",
    kind: "modified",
    detectedAt: 1,
    targetPath: "C:/x/.claude/rules/style.md",
  };
  render(<App />);
  await waitFor(() => expect(api.listDrifts).toHaveBeenCalled());
  expect(screen.queryByText("落盘与真源一致")).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Settings" }));
  expect(await screen.findByText("落盘与真源一致。")).toBeInTheDocument();

  vi.mocked(api.rescanDrift).mockResolvedValue([drift]);
  fireEvent.click(screen.getByRole("button", { name: "重扫落盘" }));

  expect(await screen.findByText(/落盘有 1 处与真源不一致/)).toBeInTheDocument();
  expect(
    screen.getByText("发现 1 处与真源不一致，请到对应面板逐条处置。"),
  ).toBeInTheDocument();
  expect(api.rescanDrift).toHaveBeenCalledTimes(1);
});

test("跨机同步对账有结果时提示，并可以关闭", async () => {
  vi.mocked(api.getReconcileReport).mockResolvedValue({
    deployed: [
      {
        agentId: "claude",
        assetType: "command",
        assetId: "review-fix",
        path: "C:/x/.claude/commands/review-fix.md",
      },
    ],
    blocked: [],
    skipped: [],
    failed: [],
    checkedAt: 1,
  });

  render(<App />);

  expect(await screen.findByText(/已按同步的启用状态补齐 1 项/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "知道了" }));
  expect(screen.queryByText(/已按同步的启用状态补齐/)).not.toBeInTheDocument();
});