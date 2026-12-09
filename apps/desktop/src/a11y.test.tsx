// Revisão de acessibilidade (Fase 12c2): o axe-core (só nos testes) roda
// em cada tela do menu e nas janelas mais usadas. Contraste de cor não dá
// para medir no jsdom: fica com contrast.test.ts.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import type { CliRequest } from "./bindings/CliRequest";
import { PAGES } from "./components/Sidebar";
import {
  CliFailure,
  defaultHandler,
  FOLDER,
  makeInvoke,
  REPO,
  SNAP,
  type Handler,
} from "./test/fakeBackend";

const state: { handler: Handler; calls: CliRequest[] } = {
  handler: defaultHandler(),
  calls: [],
};
const invoke = makeInvoke(state);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args),
  Channel: class {
    onmessage?: (p: unknown) => void;
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: () => null,
  save: () => null,
}));

const { App } = await import("./App");

const ALERT = {
  id: "5e1f0c3a-0000-4000-8000-00000000a1e7",
  repositoryId: REPO.id,
  kind: "activity",
  folderId: FOLDER.folder.id,
  folderPath: "C:\\Docs",
  snapshotId: SNAP.id,
  openedAt: "2026-12-09T12:00:00Z",
  summary: JSON.stringify({
    reasons: ["40 arquivo(s) de texto com conteúdo aleatório"],
  }),
  status: "open",
  resolvedAt: null,
  evidence: [{ signal: "textRandom", item: "nota.txt", detail: null }],
  lastBefore: SNAP.id,
  lastBeforeAt: SNAP.committedAt,
};

/** Dados com um pouco de tudo, para as telas não ficarem vazias. */
function rich(): Handler {
  const sec = {
    alerts: [ALERT],
    pauses: [
      {
        folderId: FOLDER.folder.id,
        reason: "alert",
        alertId: ALERT.id,
        since: "2026-12-09T12:00:00Z",
        folder: "C:\\Docs",
      },
    ],
    frozen: [],
  };
  return defaultHandler({
    securityStatus: () => sec,
    securityStatusAll: () => sec,
    securityConfigShow: () => ({
      sensitivity: "medium",
      excludedExtensions: ["hc"],
      excludedSubfolders: [],
    }),
    auditList: () => [
      {
        id: "e1",
        occurredAt: "2026-12-09T10:00:00Z",
        kind: "snapshot.committed",
        outcome: "success",
        detail: SNAP.id,
      },
      {
        id: "e2",
        occurredAt: "2026-12-09T11:00:00Z",
        kind: "task.send",
        outcome: "failure",
        detail: "falhou",
      },
    ],
    scheduleShow: () => ({ agendas: [], estados: [] }),
    historyTimeline: () => ({
      resolved: {
        line: {
          sourcePath: "C:/Docs",
          sourceLabel: "Docs",
          snapshots: 1,
          firstAt: null,
          lastAt: null,
        },
        relText: "",
      },
      changes: [
        {
          number: null,
          restorable: true,
          path: "a.txt",
          otherPath: null,
          snapshotId: SNAP.id,
          committedAt: SNAP.committedAt,
          status: "committed",
          change: "added",
          isDir: false,
          size: 10,
          reason: null,
          detail: null,
        },
      ],
      truncated: false,
      gaps: [],
      pending: [],
    }),
    retentionShow: () => ({
      policy: null,
      removals: [],
    }),
    vssState: () => {
      throw new CliFailure("agent.not_installed", "sem serviço");
    },
  });
}

async function check(what: string) {
  const r = await axe.run(document.body, {
    rules: { "color-contrast": { enabled: false } },
  });
  const found = r.violations.map(
    (v) =>
      `${what}: ${v.id} (${v.help}) em ${v.nodes
        .map((n) => n.target.join(" "))
        .join(", ")}`,
  );
  expect(found).toEqual([]);
}

beforeEach(() => {
  state.calls = [];
  state.handler = rich();
  invoke.mockClear();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
});

describe("acessibilidade (axe-core)", () => {
  it("o axe acusa um problema plantado (o teste não passa à toa)", async () => {
    render(
      <main>
        <img src="x.png" />
        <button type="button" />
      </main>,
    );
    const r = await axe.run(document.body);
    const ids = r.violations.map((v) => v.id);
    expect(ids).toContain("image-alt");
    expect(ids).toContain("button-name");
  });

  it.each(PAGES.map((p) => p.label))("tela %s", async (label) => {
    render(<App />);
    const nav = await screen.findByRole("navigation", {
      name: "Menu principal",
    });
    await userEvent.click(within(nav).getByRole("button", { name: label }));
    await screen.findByRole("heading", { level: 1 });
    // Espera os dados chegarem (nenhum "Carregando…" na tela).
    await vi.waitFor(() => {
      expect(screen.queryByText("Carregando…")).toBeNull();
    });
    await check(label);
  });

  it("janelas: confirmar ataque, detecção e senha", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", {
      name: "Menu principal",
    });
    await userEvent.click(
      within(nav).getByRole("button", { name: "Segurança" }),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "É ataque…" }),
    );
    await screen.findByRole("dialog", { name: "Confirmar o ataque" });
    await check("Confirmar o ataque");
    await userEvent.keyboard("{Escape}");

    await userEvent.click(
      screen.getByRole("button", {
        name: "Sensibilidade e exceções: C:\\Docs",
      }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Sensibilidade e exceções",
    });
    await within(dlg).findByText(".hc");
    await check("Sensibilidade e exceções");
    await userEvent.keyboard("{Escape}");

    state.handler = defaultHandler({
      ...{},
      securityStatusAll: () => ({ alerts: [], pauses: [], frozen: [] }),
      securityFreeze: () => ({}),
      securityUnfreeze: () => {
        throw new CliFailure("cli.secret_missing", "falta a senha");
      },
    });
    cleanup();
    render(<App />);
    await userEvent.click(
      within(
        await screen.findByRole("navigation", { name: "Menu principal" }),
      ).getByRole("button", { name: "Configurações" }),
    );
    await screen.findByRole("heading", { level: 1, name: "Configurações" });
    await check("Configurações (aba Tarefas)");
  });

  it("o foco fica preso na janela e volta ao botão que a abriu", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", {
      name: "Menu principal",
    });
    await userEvent.click(
      within(nav).getByRole("button", { name: "Segurança" }),
    );
    const opener = await screen.findByRole("button", { name: "É ataque…" });
    await userEvent.click(opener);
    const dlg = await screen.findByRole("dialog", {
      name: "Confirmar o ataque",
    });
    for (let i = 0; i < 6; i += 1) {
      await userEvent.tab();
      expect(dlg.contains(document.activeElement)).toBe(true);
    }
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(opener);
  });
});
