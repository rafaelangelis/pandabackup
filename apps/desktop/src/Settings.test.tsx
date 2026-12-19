// Tela Configurações (Fase 12c1) com a ponte simulada. O formato do JSON e
// os argumentos de cada pedido são conferidos contra a CLI de verdade nos
// testes da ponte em Rust.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CliRequest } from "./bindings/CliRequest";
import {
  CliFailure,
  defaultHandler,
  makeInvoke,
  REPO,
  type Handler,
} from "./test/fakeBackend";

const state: {
  handler: Handler;
  calls: CliRequest[];
  elevated: string[];
} = { handler: defaultHandler(), calls: [], elevated: [] };
const invoke = makeInvoke(state);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args),
  Channel: class {
    onmessage?: (p: unknown) => void;
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: () => null }));

const { App } = await import("./App");

const SNAP_OLD = "0b6a4b0e-1111-4c4c-9d9d-000000000001";
const SNAP_NEW = "0b6a4b0e-2222-4c4c-9d9d-000000000002";

function agendas(
  over: Record<
    string,
    Partial<{ enabled: boolean; everyMinutes: number }>
  > = {},
) {
  const base: [string, number, boolean][] = [
    ["send", 1440, true],
    ["copyCheck", 10080, true],
    ["copyCheckFull", 43200, true],
    ["repoCheck", 10080, true],
    ["retention", 1440, false],
  ];
  return base.map(([task, everyMinutes, enabled]) => ({
    repositoryId: REPO.id,
    task,
    enabled,
    everyMinutes,
    updatedAt: null,
    ...over[task],
  }));
}

function last<T extends CliRequest["op"]>(op: T) {
  const c = [...state.calls].reverse().find((x) => x.op === op);
  return c as Extract<CliRequest, { op: T }> | undefined;
}

async function openSettings(tab?: string) {
  render(<App />);
  const nav = await screen.findByRole("navigation", { name: "Menu principal" });
  await userEvent.click(
    within(nav).getByRole("button", { name: "Configurações" }),
  );
  await screen.findByRole("heading", { name: "Configurações" });
  if (tab) await userEvent.click(screen.getByRole("tab", { name: tab }));
}

beforeEach(() => {
  state.calls = [];
  state.elevated = [];
  invoke.mockClear();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
});

describe("Configurações: tarefas automáticas", () => {
  it("mostra cada tarefa, e mudar o intervalo pede administrador só quando a CLI exige", async () => {
    let first = true;
    state.handler = defaultHandler({
      scheduleShow: () => ({
        agendas: agendas(),
        estados: [
          {
            repositoryId: REPO.id,
            task: "repoCheck",
            target: "",
            since: "2026-12-01T00:00:00Z",
            lastAttemptAt: "2026-12-08T10:00:00Z",
            lastOutcome: "problems",
            lastCode: "verify.problems",
            lastDoneAt: null,
            failures: 1,
          },
        ],
      }),
      scheduleSet: () => {
        if (first) {
          first = false;
          throw new CliFailure("agent.needs_admin", "rode como administrador");
        }
        return { enabled: true, everyMinutes: 360 };
      },
    });
    await openSettings();
    expect(await screen.findByText("a cada 1 dia")).toBeTruthy();
    expect(screen.getByText("a cada 30 dias")).toBeTruthy();
    expect(screen.getByText("desligada")).toBeTruthy();
    expect(screen.getByText("Encontrou problema")).toBeTruthy();
    expect(screen.getByText(/só rodam sozinhas pelo serviço/)).toBeTruthy();

    await userEvent.click(
      screen.getByRole("button", { name: "Mudar: Enviar às cópias" }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Enviar às cópias" });
    const n = within(dlg).getByLabelText("Rodar a cada");
    await userEvent.clear(n);
    await userEvent.type(n, "6");
    await userEvent.selectOptions(within(dlg).getByLabelText("Unidade"), "h");
    await userEvent.click(within(dlg).getByRole("button", { name: "Salvar" }));
    // A CLI recusou sem administrador: a tela explica e pergunta.
    const ask = await screen.findByRole("dialog", {
      name: "Precisa de administrador",
    });
    expect(state.elevated).toEqual([]);
    await userEvent.click(
      within(ask).getByRole("button", { name: "Continuar como administrador" }),
    );
    expect(await screen.findByText("Enviar às cópias: ligada.")).toBeTruthy();
    expect(last("scheduleSet")).toMatchObject({ task: "send", every: "6h" });
    expect(state.elevated).toEqual(["scheduleSet"]);
  });

  it("recusar o administrador não roda nada como administrador", async () => {
    state.handler = defaultHandler({
      scheduleShow: () => ({ agendas: agendas(), estados: [] }),
      scheduleOff: () => {
        throw new CliFailure("agent.needs_admin", "rode como administrador");
      },
    });
    await openSettings();
    await userEvent.click(
      await screen.findByRole("button", {
        name: "Mudar: Verificar o repositório",
      }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Verificar o repositório",
    });
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Desligar" }),
    );
    const ask = await screen.findByRole("dialog", {
      name: "Precisa de administrador",
    });
    await userEvent.click(
      within(ask).getByRole("button", { name: "Cancelar" }),
    );
    expect(state.elevated).toEqual([]);
    expect(state.calls.filter((c) => c.op === "scheduleOff")).toHaveLength(1);
  });

  it("rodar agora pede a senha quando precisa e resume o resultado", async () => {
    state.handler = defaultHandler({
      scheduleShow: () => ({ agendas: agendas(), estados: [] }),
      scheduleRunNow: (req) => {
        const r = req as Extract<CliRequest, { op: "scheduleRunNow" }>;
        if (!r.password)
          throw new CliFailure("cli.secret_missing", "falta a senha");
        return [{ destino: null, resultado: "ok", codigo: null }];
      },
    });
    await openSettings();
    await userEvent.click(
      await screen.findByRole("button", {
        name: "Rodar agora: Verificar o repositório",
      }),
    );
    const pw = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    await userEvent.type(within(pw).getByLabelText("Senha"), "minha-senha-1");
    await userEvent.click(
      within(pw).getByRole("button", { name: "Continuar" }),
    );
    expect(
      await screen.findByText("Verificar o repositório: tudo certo."),
    ).toBeTruthy();
    expect(last("scheduleRunNow")).toMatchObject({
      task: "repoCheck",
      password: "minha-senha-1",
    });
  });
});

describe("Configurações: retenção e limpeza", () => {
  it("define regras pela sugestão; a prévia pede a senha uma vez e marcar usa a mesma", async () => {
    let policy: unknown = null;
    let marked = false;
    state.handler = defaultHandler({
      retentionShow: () => ({
        policy,
        removals: marked
          ? [
              {
                snapshotId: SNAP_OLD,
                committedAt: "2026-11-01T10:00:00Z",
                sourceLabel: "Docs",
                reason: "policy",
                markedAt: "2026-12-09T10:00:00Z",
                eligibleAt: "2026-12-16T10:00:00Z",
                removedAt: null,
              },
            ]
          : [],
      }),
      retentionSet: (req) => {
        const r = req as Extract<CliRequest, { op: "retentionSet" }>;
        policy = r.rules;
        return r.rules;
      },
      retentionPreview: (req) => {
        const r = req as Extract<CliRequest, { op: "retentionPreview" }>;
        if (!r.password)
          throw new CliFailure("cli.secret_missing", "falta a senha");
        return {
          policy,
          decisions: [
            {
              snapshotId: SNAP_NEW,
              sourceLabel: "Docs",
              committedAt: "2026-12-09T10:00:00Z",
              keep: true,
              rules: ["newest", "daily"],
              markedUntil: null,
            },
            {
              snapshotId: SNAP_OLD,
              sourceLabel: "Docs",
              committedAt: "2026-11-01T10:00:00Z",
              keep: false,
              rules: [],
              markedUntil: null,
            },
          ],
          toMark: [SNAP_OLD],
          effect: {
            snapshotsRemoved: 1,
            snapshotsRemaining: 1,
            objectBytes: 2048,
            manifestBytes: 0,
            blocked: [],
          },
        };
      },
      retentionApply: () => {
        marked = true;
        return { marked: [SNAP_OLD], eligibleAt: "2026-12-16T10:00:00Z" };
      },
    });
    await openSettings("Retenção e limpeza");
    expect(await screen.findByText(/nenhum backup é removido/)).toBeTruthy();
    expect(
      screen.getByRole<HTMLButtonElement>("button", { name: "Ver prévia…" })
        .disabled,
    ).toBe(true);

    await userEvent.click(
      screen.getByRole("button", { name: "Definir regras…" }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Regras de retenção",
    });
    // Sem nenhuma regra: não salva.
    expect(
      within(dlg).getByRole<HTMLButtonElement>("button", { name: "Salvar" })
        .disabled,
    ).toBe(true);
    await userEvent.click(
      within(dlg).getByRole("button", { name: "Usar a sugestão" }),
    );
    // Período de segurança zero não existe (a CLI exige pelo menos 1 dia).
    const safety = within(dlg).getByLabelText(/Período de segurança/);
    await userEvent.clear(safety);
    await userEvent.type(safety, "0");
    expect(within(dlg).getByText(/de 1 a 3650 dias/)).toBeTruthy();
    expect(
      within(dlg).getByRole<HTMLButtonElement>("button", { name: "Salvar" })
        .disabled,
    ).toBe(true);
    await userEvent.clear(safety);
    await userEvent.type(safety, "7");
    await userEvent.click(within(dlg).getByRole("button", { name: "Salvar" }));
    expect(
      await screen.findByText(/Regras salvas. Nada foi marcado ainda/),
    ).toBeTruthy();
    expect(last("retentionSet")?.rules).toEqual({
      keepLast: null,
      keepDaily: 7,
      keepWeekly: 4,
      keepMonthly: 12,
      keepYearly: 2,
      keepWithinDays: null,
      safetyDays: 7,
    });
    expect(await screen.findByText("Um por dia, de 7 dias")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Ver prévia…" }));
    const pw = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    await userEvent.type(within(pw).getByLabelText("Senha"), "senha-da-aba");
    await userEvent.click(
      within(pw).getByRole("button", { name: "Continuar" }),
    );
    const prev = await screen.findByRole("dialog", {
      name: "Prévia da retenção",
    });
    expect(within(prev).getByText("Sai")).toBeTruthy();
    expect(
      within(prev).getByText(/o mais recente de cada pasta, um por dia/),
    ).toBeTruthy();
    expect(within(prev).getByText("Nada foi marcado ainda.")).toBeTruthy();
    expect(state.calls.some((c) => c.op === "retentionApply")).toBe(false);
    await userEvent.click(
      within(prev).getByRole("button", { name: "Marcar para remoção…" }),
    );
    const conf = await screen.findByRole("dialog", {
      name: "Marcar para remoção",
    });
    expect(within(conf).getByText(/continuam restauráveis/)).toBeTruthy();
    await userEvent.click(
      within(conf).getByRole("button", { name: "Marcar 1 backup(s)" }),
    );
    expect(await screen.findByText(/1 backup\(s\) marcado\(s\)/)).toBeTruthy();
    // A senha da prévia foi reaproveitada: não perguntou de novo.
    expect(last("retentionApply")?.password).toBe("senha-da-aba");
    expect(
      screen.queryByRole("dialog", { name: "Senha do repositório" }),
    ).toBeNull();
    expect(
      await screen.findByRole("button", { name: "Desfazer a marca" }),
    ).toBeTruthy();
  });

  it("desfaz uma marca e limpa só depois de mostrar o que sai", async () => {
    state.handler = defaultHandler({
      retentionShow: () => ({
        policy: {
          keepLast: 3,
          keepDaily: null,
          keepWeekly: null,
          keepMonthly: null,
          keepYearly: null,
          keepWithinDays: null,
          safetyDays: 7,
        },
        removals: [
          {
            snapshotId: SNAP_OLD,
            committedAt: "2026-11-01T10:00:00Z",
            sourceLabel: "Docs",
            reason: "policy",
            markedAt: "2026-11-02T10:00:00Z",
            eligibleAt: "2026-11-09T10:00:00Z",
            removedAt: null,
          },
        ],
      }),
      snapshotUnmark: () => ({ snapshotId: SNAP_OLD }),
      gcPreview: () => ({
        due: [SNAP_OLD],
        waiting: 0,
        nextEligibleAt: null,
        held: [],
        orphanObjects: [{ id: "x", bytes: 4096 }],
        orphanObjectBytes: 4096,
        orphanManifests: [],
      }),
      gcRun: () => ({
        run: {
          removedSnapshots: [SNAP_OLD],
          remainingSnapshots: 3,
          deletedObjects: 1,
          deletedObjectBytes: 4096,
          deletedManifestBytes: 0,
        },
        waiting: 0,
        nextEligibleAt: null,
        reindexError: null,
      }),
    });
    await openSettings("Retenção e limpeza");
    expect(await screen.findByText("Os 3 últimos backups")).toBeTruthy();
    await userEvent.click(
      screen.getByRole("button", { name: "Desfazer a marca" }),
    );
    expect(
      await screen.findByText("Marca desfeita: esse backup fica."),
    ).toBeTruthy();
    expect(last("snapshotUnmark")?.snapshot).toBe(SNAP_OLD);

    await userEvent.click(
      screen.getByRole("button", { name: "Limpar agora…" }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Limpeza" });
    expect(within(dlg).getByText(/liberando cerca/)).toBeTruthy();
    expect(state.calls.some((c) => c.op === "gcRun")).toBe(false);
    await userEvent.click(within(dlg).getByRole("button", { name: "Apagar…" }));
    const conf = await screen.findByRole("dialog", {
      name: "Apagar definitivamente",
    });
    expect(within(conf).getByText(/não tem volta/)).toBeTruthy();
    await userEvent.click(within(conf).getByRole("button", { name: "Apagar" }));
    expect(
      await screen.findByText(/Limpeza feita: 1 backup\(s\) apagado\(s\)/),
    ).toBeTruthy();
  });

  it("oferece refazer o índice quando a limpeza é bloqueada por ele", async () => {
    let blocked = true;
    state.handler = defaultHandler({
      retentionShow: () => ({
        policy: {
          keepLast: 3,
          keepDaily: null,
          keepWeekly: null,
          keepMonthly: null,
          keepYearly: null,
          keepWithinDays: null,
          safetyDays: 7,
        },
        removals: [
          {
            snapshotId: SNAP_OLD,
            committedAt: "2026-11-01T10:00:00Z",
            sourceLabel: "Docs",
            reason: "policy",
            markedAt: "2026-11-02T10:00:00Z",
            eligibleAt: "2026-11-09T10:00:00Z",
            removedAt: null,
          },
        ],
      }),
      gcPreview: () => {
        if (blocked) {
          throw new CliFailure(
            "repo.gc_blocked",
            "coleta bloqueada; nada foi apagado: 1 arquivo(s) do índice do repositório não puderam ser usados; refaça o índice (repo indice --refazer)",
          );
        }
        return {
          due: [],
          waiting: 0,
          nextEligibleAt: null,
          held: [],
          orphanObjects: [],
          orphanObjectBytes: 0,
          orphanManifests: [],
        };
      },
      repoIndexRebuild: () => {
        blocked = false;
        return { packs: 3, chunks: 10, indexFilesWritten: 1 };
      },
    });
    await openSettings("Retenção e limpeza");
    await userEvent.click(
      await screen.findByRole("button", { name: "Limpar agora…" }),
    );
    const fix = await screen.findByRole("button", { name: "Refazer o índice" });
    await userEvent.click(fix);
    expect(
      await screen.findByText(/Índice do repositório refeito/),
    ).toBeTruthy();
    expect(last("repoIndexRebuild")?.repo).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Refazer o índice" }),
    ).toBeNull();
  });
});

describe("Configurações: senha", () => {
  it("confere a senha nova antes e não pede a senha de novo quando a atual está errada", async () => {
    let attempt = 0;
    state.handler = defaultHandler({
      passwordChange: () => {
        attempt += 1;
        if (attempt === 1)
          throw new CliFailure("repo.wrong_password", "senha incorreta");
        return { action: "password_changed" };
      },
    });
    await openSettings("Senha");
    await userEvent.click(screen.getByRole("button", { name: "Trocar…" }));
    const dlg = await screen.findByRole("dialog", { name: "Trocar a senha" });
    await userEvent.type(
      within(dlg).getByLabelText("Senha atual"),
      "velha-errada",
    );
    await userEvent.type(within(dlg).getByLabelText("Senha nova"), "curta");
    expect(within(dlg).getByText(/pelo menos 10 caracteres/)).toBeTruthy();
    await userEvent.type(
      within(dlg).getByLabelText("Senha nova"),
      "-mas-agora-longa",
    );
    await userEvent.type(
      within(dlg).getByLabelText("Repita a senha nova"),
      "outra-coisa-qualquer",
    );
    expect(within(dlg).getByText("As duas senhas não conferem.")).toBeTruthy();
    const again = within(dlg).getByLabelText("Repita a senha nova");
    await userEvent.clear(again);
    await userEvent.type(again, "curta-mas-agora-longa");
    await userEvent.click(within(dlg).getByRole("button", { name: "Trocar" }));
    expect(await within(dlg).findByText(/senha incorreta/)).toBeTruthy();
    expect(
      screen.queryByRole("dialog", { name: "Senha do repositório" }),
    ).toBeNull();
    await userEvent.click(within(dlg).getByRole("button", { name: "Trocar" }));
    expect(await screen.findByText(/Senha trocada/)).toBeTruthy();
    expect(last("passwordChange")).toMatchObject({
      current: "velha-errada",
      new: "curta-mas-agora-longa",
    });
  });

  it("esquecer a chave pergunta antes", async () => {
    state.handler = defaultHandler({
      passwordForget: () => ({ action: "key_forgotten" }),
    });
    await openSettings("Senha");
    await userEvent.click(screen.getByRole("button", { name: "Esquecer…" }));
    const conf = await screen.findByRole("dialog", {
      name: "Esquecer a chave neste computador",
    });
    expect(state.calls.some((c) => c.op === "passwordForget")).toBe(false);
    await userEvent.click(
      within(conf).getByRole("button", { name: "Esquecer" }),
    );
    expect(
      await screen.findByText(/Chave esquecida neste computador/),
    ).toBeTruthy();
  });
});

describe("Configurações: serviço", () => {
  it("entregar os backups recomenda o BitLocker antes de pedir administrador (R139)", async () => {
    state.handler = defaultHandler({
      serviceStatus: () => ({
        service: {
          service: "PandaBackup",
          installed: true,
          running: true,
          owner: null,
          adoptedAt: null,
        },
        thisUserRoutesToService: null,
      }),
      vssState: () => ({ service: "PandaBackup", vss: false }),
    });
    await openSettings("Serviço");
    await userEvent.click(
      await screen.findByRole("button", {
        name: "Entregar os backups ao serviço…",
      }),
    );
    const conf = await screen.findByRole("dialog", {
      name: "Entregar os backups ao serviço",
    });
    expect(within(conf).getByText(/ligue o BitLocker/)).toBeTruthy();
    expect(within(conf).getByText(/quem levar o disco/)).toBeTruthy();
    expect(state.calls.some((c) => c.op === "agentAdopt")).toBe(false);
  });

  it("instalar explica, roda como administrador e mostra a recusa do UAC", async () => {
    let installed = false;
    let refuse = true;
    state.handler = defaultHandler({
      serviceStatus: () => ({
        service: {
          service: "PandaBackup",
          installed,
          running: installed,
          owner: null,
          adoptedAt: null,
        },
        thisUserRoutesToService: null,
      }),
      agentInstall: () => {
        if (refuse) {
          refuse = false;
          throw new CliFailure(
            "ui.admin_cancelled",
            "a permissão de administrador não foi dada; nada foi feito",
          );
        }
        installed = true;
        return { service: "PandaBackup" };
      },
      vssState: () => ({ service: "PandaBackup", vss: false }),
    });
    await openSettings("Serviço");
    expect(await screen.findByText("Não instalado")).toBeTruthy();
    const install = async () => {
      await userEvent.click(
        screen.getByRole("button", { name: "Instalar o serviço…" }),
      );
      const conf = await screen.findByRole("dialog", {
        name: "Instalar o serviço",
      });
      // Nada roda antes do "sim" na explicação.
      expect(state.calls.filter((c) => c.op === "agentInstall")).toHaveLength(
        state.elevated.length,
      );
      await userEvent.click(
        within(conf).getByRole("button", {
          name: "Instalar (pede administrador)",
        }),
      );
    };
    await install();
    expect(await screen.findByText(/nada foi feito/)).toBeTruthy();
    await install();
    expect(await screen.findByText(/Serviço instalado e rodando/)).toBeTruthy();
    expect(state.elevated).toEqual(["agentInstall", "agentInstall"]);
    expect(await screen.findByText("Rodando")).toBeTruthy();
    expect(
      await screen.findByRole("button", {
        name: "Entregar os backups ao serviço…",
      }),
    ).toBeTruthy();
    expect(await screen.findByText("Desligada")).toBeTruthy();
  });
});
