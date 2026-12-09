// Telas Segurança e Atividade (Fase 12c2) com a ponte simulada. O formato
// do JSON e os argumentos são conferidos contra a CLI de verdade nos testes
// da ponte em Rust (inclusive com um ataque simulado pelo monitor).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CliRequest } from "./bindings/CliRequest";
import type { SecurityAlert, SecurityStatus } from "./cliTypes";
import {
  CliFailure,
  defaultHandler,
  FOLDER,
  makeInvoke,
  REPO,
  SNAP,
  type Handler,
} from "./test/fakeBackend";

const state: {
  handler: Handler;
  calls: CliRequest[];
  elevated: string[];
  saveAnswer: string | null;
} = { handler: defaultHandler(), calls: [], elevated: [], saveAnswer: null };
const invoke = makeInvoke(state);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args),
  Channel: class {
    onmessage?: (p: unknown) => void;
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: () => null,
  save: () => Promise.resolve(state.saveAnswer),
}));

const { App } = await import("./App");

const ALERT_ID = "5e1f0c3a-0000-4000-8000-00000000a1e7";
const SUSPECT = "7a7a7a7a-0000-4000-8000-000000000bad";

function alert(over: Partial<SecurityAlert> = {}): SecurityAlert {
  return {
    id: ALERT_ID,
    repositoryId: REPO.id,
    kind: "activity",
    folderId: FOLDER.folder.id,
    folderPath: "C:\\Docs",
    snapshotId: SUSPECT,
    openedAt: "2026-12-09T12:00:00Z",
    summary: JSON.stringify({
      suspiciousFiles: 40,
      filesRead: 40,
      filesGone: 0,
      typeMismatch: 0,
      textRandom: 40,
      newExtension: null,
      noteFolders: 0,
      thresholds: {
        minFiles: 20,
        minPercent: 10,
        noteFolders: 5,
        noteMinFiles: 5,
      },
      reasons: ["40 arquivo(s) de texto com conteúdo aleatório"],
    }),
    status: "open",
    resolvedAt: null,
    evidence: [
      {
        signal: "textRandom",
        item: "nota 01.txt",
        detail: "entropia 7.9 bits/byte",
      },
    ],
    lastBefore: SNAP.id,
    lastBeforeAt: SNAP.committedAt,
    ...over,
  };
}

function status(over: Partial<SecurityStatus> = {}): SecurityStatus {
  return {
    alerts: [alert()],
    pauses: [
      {
        folderId: FOLDER.folder.id,
        reason: "alert",
        alertId: ALERT_ID,
        since: "2026-12-09T12:00:00Z",
        folder: "C:\\Docs",
      },
    ],
    frozen: [
      {
        repositoryId: REPO.id,
        location: REPO.location,
        manualSince: null,
        openAlerts: [ALERT_ID],
      },
    ],
    ...over,
  };
}

const CALM: SecurityStatus = { alerts: [], pauses: [], frozen: [] };

function last<T extends CliRequest["op"]>(op: T) {
  const c = [...state.calls].reverse().find((x) => x.op === op);
  return c as Extract<CliRequest, { op: T }> | undefined;
}

async function open(page: string) {
  render(<App />);
  const nav = await screen.findByRole("navigation", { name: "Menu principal" });
  await userEvent.click(within(nav).getByRole("button", { name: page }));
  await screen.findByRole("heading", { level: 1, name: page });
}

beforeEach(() => {
  state.calls = [];
  state.elevated = [];
  state.saveAnswer = null;
  invoke.mockClear();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
});

describe("Segurança", () => {
  it("sem nada aberto, explica o que a detecção faz", async () => {
    state.handler = defaultHandler({ securityStatusAll: () => CALM });
    await open("Segurança");
    expect(screen.getByRole("heading", { name: "Tudo certo" })).toBeTruthy();
    expect(screen.getByText(/nada é apagado e você decide aqui/)).toBeTruthy();
    expect(screen.getByText("Normal")).toBeTruthy();
  });

  it("mostra o alerta com os motivos, os exemplos e o backup bom de antes; restaurar abre esse backup", async () => {
    state.handler = defaultHandler({
      securityStatusAll: () => status(),
      snapshotExplore: () => ({
        snapshotId: SNAP.id,
        committedAt: SNAP.committedAt,
        sourceLabel: "C:\\Docs",
        path: [],
        entries: [],
        skipped: [],
      }),
    });
    await open("Segurança");
    const card = screen.getByRole("region", {
      name: "Atividade suspeita em C:\\Docs",
    });
    expect(
      within(card).getByText("40 arquivo(s) de texto com conteúdo aleatório"),
    ).toBeTruthy();
    expect(within(card).getByText(/40 de 40 arquivo\(s\) lidos/)).toBeTruthy();
    expect(within(card).getByText("nota 01.txt")).toBeTruthy();
    expect(
      within(card).getByText(/Último backup bom antes do alerta/),
    ).toBeTruthy();
    // Pausada pelo alerta aberto: retomar só depois de decidir.
    expect(
      screen.getByRole<HTMLButtonElement>("button", {
        name: "Retomar: C:\\Docs",
      }).disabled,
    ).toBe(true);
    expect(screen.getByText("Congelado")).toBeTruthy();

    await userEvent.click(
      within(card).getByRole("button", {
        name: "Restaurar a versão de antes…",
      }),
    );
    await screen.findByRole("heading", { level: 1, name: "Restaurar" });
    expect(
      screen
        .getByRole("tab", { name: "Explorar um backup" })
        .getAttribute("aria-selected"),
    ).toBe("true");
    expect(screen.getByText(/Explorando o último backup bom/)).toBeTruthy();
  });

  it("“foi eu” pede confirmação e, se a CLI exigir, administrador", async () => {
    let decided = false;
    let first = true;
    state.handler = defaultHandler({
      securityStatusAll: () => (decided ? CALM : status()),
      securityResolve: () => {
        if (first) {
          first = false;
          throw new CliFailure("agent.needs_admin", "rode como administrador");
        }
        decided = true;
        return {
          alertId: ALERT_ID,
          result: "false_positive",
          resumedFolders: [FOLDER.folder.id],
          stillFrozen: false,
        };
      },
    });
    await open("Segurança");
    await userEvent.click(screen.getByRole("button", { name: "Foi eu…" }));
    const dlg = await screen.findByRole("dialog", { name: "Foi você?" });
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Sim, foi eu" }),
    );
    const ask = await screen.findByRole("dialog", {
      name: "Precisa de administrador",
    });
    await userEvent.click(
      within(ask).getByRole("button", {
        name: "Continuar como administrador",
      }),
    );
    expect(await screen.findByText(/Marcado como alarme falso/)).toBeTruthy();
    expect(last("securityResolve")).toMatchObject({
      alert: ALERT_ID,
      attack: false,
    });
    expect(state.elevated).toEqual(["securityResolve"]);
    expect(
      await screen.findByRole("heading", { name: "Tudo certo" }),
    ).toBeTruthy();
  });

  it("“é ataque” só confirma depois de digitar o nome da pasta", async () => {
    state.handler = defaultHandler({
      securityStatusAll: () => status(),
      securityResolve: () => ({
        alertId: ALERT_ID,
        result: "confirmed",
        resumedFolders: [],
        stillFrozen: false,
      }),
    });
    await open("Segurança");
    await userEvent.click(screen.getByRole("button", { name: "É ataque…" }));
    const dlg = await screen.findByRole("dialog", {
      name: "Confirmar o ataque",
    });
    expect(within(dlg).getByText(/ficam guardados para sempre/)).toBeTruthy();
    const confirm = within(dlg).getByRole<HTMLButtonElement>("button", {
      name: "Confirmar o ataque",
    });
    expect(confirm.disabled).toBe(true);
    const input = within(dlg).getByLabelText(/digite o nome da pasta/);
    await userEvent.type(input, "Doc");
    expect(confirm.disabled).toBe(true);
    await userEvent.type(input, "s");
    expect(confirm.disabled).toBe(false);
    await userEvent.click(confirm);
    expect(await screen.findByText(/Ataque confirmado/)).toBeTruthy();
    expect(last("securityResolve")).toMatchObject({ attack: true });
    expect(state.elevated).toEqual([]);
  });

  it("retomar uma pasta atacada avisa para restaurar antes", async () => {
    state.handler = defaultHandler({
      securityStatusAll: () =>
        status({
          alerts: [
            alert({ status: "confirmed", resolvedAt: "2026-12-09T13:00:00Z" }),
          ],
          frozen: [],
        }),
      monitorResume: () => ({ resumed: true }),
    });
    await open("Segurança");
    expect(screen.getByText("Ataque confirmado")).toBeTruthy();
    await userEvent.click(
      screen.getByRole("button", { name: "Retomar: C:\\Docs" }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Retomar a pasta" });
    expect(within(dlg).getByText(/Esta pasta foi atacada/)).toBeTruthy();
    await userEvent.click(within(dlg).getByRole("button", { name: "Retomar" }));
    expect(await screen.findByText(/Pasta retomada/)).toBeTruthy();
    expect(last("monitorResume")).toMatchObject({ folder: FOLDER.folder.id });
  });

  it("congela e descongela (descongelar pede a senha)", async () => {
    let frozen = false;
    let asked = 0;
    state.handler = defaultHandler({
      securityStatusAll: () =>
        frozen
          ? {
              ...CALM,
              frozen: [
                {
                  repositoryId: REPO.id,
                  location: REPO.location,
                  manualSince: "2026-12-09T12:00:00Z",
                  openAlerts: [],
                },
              ],
            }
          : CALM,
      securityFreeze: () => {
        frozen = true;
        return { repositoryId: REPO.id, frozen: true, changed: true };
      },
      securityUnfreeze: (req) => {
        if (req.op === "securityUnfreeze" && req.password === null) {
          asked += 1;
          throw new CliFailure("cli.secret_missing", "falta a senha");
        }
        frozen = false;
        return { repositoryId: REPO.id, changed: true, stillFrozen: false };
      },
    });
    await open("Segurança");
    await userEvent.click(
      screen.getByRole("button", { name: `Congelar: ${REPO.location}` }),
    );
    let dlg = await screen.findByRole("dialog", {
      name: "Congelar as exclusões",
    });
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Congelar" }),
    );
    expect(await screen.findByText(/Exclusões congeladas/)).toBeTruthy();
    expect(screen.getByText(/Congelado à mão desde/)).toBeTruthy();

    await userEvent.click(
      screen.getByRole("button", { name: `Descongelar: ${REPO.location}` }),
    );
    dlg = await screen.findByRole("dialog", {
      name: "Descongelar as exclusões",
    });
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Descongelar" }),
    );
    const pw = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    await userEvent.type(within(pw).getByLabelText("Senha"), "segredo-123");
    await userEvent.click(
      within(pw).getByRole("button", { name: "Continuar" }),
    );
    expect(await screen.findByText(/Descongelado/)).toBeTruthy();
    expect(asked).toBe(1);
    expect(last("securityUnfreeze")).toMatchObject({ password: "segredo-123" });
  });

  it("sensibilidade e exceções: confere o que foi digitado e manda só a diferença", async () => {
    state.handler = defaultHandler({
      securityStatusAll: () => CALM,
      securityConfigShow: () => ({
        sensitivity: "medium",
        excludedExtensions: ["hc"],
        excludedSubfolders: ["Cofre"],
      }),
      securityConfigSet: () => ({
        sensitivity: "high",
        excludedExtensions: ["kdbx"],
        excludedSubfolders: ["Cofre", "Cache\\Temp"],
      }),
    });
    await open("Segurança");
    await userEvent.click(
      screen.getByRole("button", {
        name: "Sensibilidade e exceções: C:\\Docs",
      }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Sensibilidade e exceções",
    });
    await within(dlg).findByText(".hc");
    const save = within(dlg).getByRole<HTMLButtonElement>("button", {
      name: "Salvar",
    });
    expect(save.disabled).toBe(true);
    await userEvent.click(within(dlg).getByLabelText(/^Alta/));
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Tirar .hc" }),
    );
    await userEvent.type(
      within(dlg).getByLabelText(/Ignorar também estas extensões/),
      ".KDBX, hc",
    );
    const sub = within(dlg).getByLabelText(/Ignorar também estas subpastas/);
    await userEvent.type(sub, "..\\fora");
    expect(within(dlg).getByText(/sem “.” ou “..”/)).toBeTruthy();
    expect(save.disabled).toBe(true);
    await userEvent.clear(sub);
    await userEvent.type(sub, "Cache/Temp");
    expect(save.disabled).toBe(false);
    await userEvent.click(save);
    expect(
      await screen.findByText(/Detecção de C:\\Docs atualizada/),
    ).toBeTruthy();
    expect(last("securityConfigSet")).toEqual({
      op: "securityConfigSet",
      folder: FOLDER.folder.id,
      sensitivity: "high",
      addExtensions: ["kdbx"],
      addSubfolders: ["Cache/Temp"],
      removeExtensions: ["hc"],
      removeSubfolders: [],
    });
  });

  it("Painel: o aviso do alerta é legível, conta uma vez e leva à tela Segurança", async () => {
    state.handler = defaultHandler({
      securityStatus: () => status(),
      securityStatusAll: () => status(),
      summary: () => ({
        nivel: "alerta",
        linhas: [],
        avisos: [
          {
            id: `alerta:${ALERT_ID}`,
            nivel: "alerta",
            titulo: "Atividade suspeita",
            texto: "Veja com `pandabackup-cli seguranca status`.",
          },
        ],
      }),
    });
    render(<App />);
    expect(await screen.findByText("Atividade suspeita")).toBeTruthy();
    expect(screen.queryByText(/object Object/)).toBeNull();
    expect(screen.queryByText(/pandabackup-cli/)).toBeNull();
    // Um alerta que congelou o repositório é um problema só.
    const tile = screen.getByText("Alertas de segurança").closest(".tile");
    expect(tile?.querySelector(".tile-value")?.textContent).toBe("1");
    await userEvent.click(
      screen.getByRole("button", { name: "Ver e decidir" }),
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Segurança" }),
    ).toBeTruthy();
    await userEvent.click(
      within(
        screen.getByRole("navigation", { name: "Menu principal" }),
      ).getByRole("button", { name: "Painel" }),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "Abrir a tela Segurança" }),
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Segurança" }),
    ).toBeTruthy();
  });
});

const EVENTS = [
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
    detail: `${REPO.id} failed destination.unavailable`,
  },
  {
    id: "e3",
    occurredAt: "2026-12-09T12:00:00Z",
    kind: "security.alert_opened",
    outcome: "success",
    detail: ALERT_ID,
  },
  {
    id: "e4",
    occurredAt: "2026-12-09T12:30:00Z",
    kind: "algo.novo",
    outcome: "success",
    detail: null,
  },
];

describe("Atividade", () => {
  it("lista os eventos com nomes legíveis e filtra por tipo e por falha", async () => {
    state.handler = defaultHandler({ auditList: () => EVENTS });
    await open("Atividade");
    expect(last("auditList")).toMatchObject({ limit: 500 });
    const table = screen.getByRole("table");
    const rows = within(table)
      .getAllByRole<HTMLTableRowElement>("row")
      .slice(1);
    // Do mais novo para o mais antigo; tipo desconhecido aparece com o código.
    expect(rows.map((r) => r.cells[1]?.textContent)).toEqual([
      "Outro evento (algo.novo)",
      "Alerta de segurança aberto",
      "Tarefa: enviar às cópias",
      "Backup concluído",
    ]);
    expect(screen.getByText("1 com falha")).toBeTruthy();
    await userEvent.selectOptions(screen.getByLabelText("Mostrar"), "security");
    expect(within(table).getAllByRole("row")).toHaveLength(2);
    expect(screen.getByText(/1 de 4 evento/)).toBeTruthy();
    await userEvent.selectOptions(screen.getByLabelText("Mostrar"), "all");
    await userEvent.click(screen.getByLabelText("Só falhas"));
    const only = within(screen.getByRole("table"))
      .getAllByRole<HTMLTableRowElement>("row")
      .slice(1);
    expect(only.map((r) => r.cells[1]?.textContent)).toEqual([
      "Tarefa: enviar às cópias",
    ]);
  });

  it("exporta sem caminhos por padrão; cancelar a janela não faz nada", async () => {
    state.handler = defaultHandler({
      auditList: () => EVENTS,
      auditExport: (req) => ({
        file: req.op === "auditExport" ? req.file : "",
        events: 4,
        pathsRedacted: req.op === "auditExport" && !req.withPaths,
      }),
    });
    await open("Atividade");
    await userEvent.click(screen.getByRole("button", { name: "Exportar…" }));
    expect(last("auditExport")).toBeUndefined();
    state.saveAnswer = "D:\\Suporte\\auditoria.jsonl";
    await userEvent.click(screen.getByRole("button", { name: "Exportar…" }));
    expect(
      await screen.findByText(/4 evento\(s\) exportado\(s\).*sem caminhos/),
    ).toBeTruthy();
    expect(last("auditExport")).toEqual({
      op: "auditExport",
      file: "D:\\Suporte\\auditoria.jsonl",
      withPaths: false,
    });
  });

  it("com caminhos: avisa e pede confirmação antes", async () => {
    state.saveAnswer = "D:\\Suporte\\com-caminhos.jsonl";
    state.handler = defaultHandler({
      auditList: () => EVENTS,
      auditExport: () => ({
        file: "D:\\Suporte\\com-caminhos.jsonl",
        events: 4,
        pathsRedacted: false,
      }),
    });
    await open("Atividade");
    await userEvent.click(
      screen.getByLabelText("Incluir caminhos de pastas e endereços"),
    );
    expect(screen.getByText(/Só mande para quem você confia/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Exportar…" }));
    const dlg = await screen.findByRole("dialog", {
      name: "Exportar com caminhos?",
    });
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Exportar com caminhos" }),
    );
    expect(await screen.findByText(/COM caminhos/)).toBeTruthy();
    expect(last("auditExport")).toMatchObject({ withPaths: true });
  });

  it("arquivo que já existe: explica que a exportação nunca sobrescreve", async () => {
    state.saveAnswer = "D:\\Suporte\\auditoria.jsonl";
    state.handler = defaultHandler({
      auditList: () => EVENTS,
      auditExport: () => {
        throw new CliFailure("audit.export", "arquivo já existe");
      },
    });
    await open("Atividade");
    await userEvent.click(screen.getByRole("button", { name: "Exportar…" }));
    expect(await screen.findByText(/nunca sobrescreve/)).toBeTruthy();
  });
});
