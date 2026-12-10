import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CliRequest } from "./bindings/CliRequest";
import {
  APP_INFO,
  CliFailure,
  defaultHandler,
  DEST,
  makeInvoke,
  REPO,
  SNAP,
  type Handler,
} from "./test/fakeBackend";

const state: { handler: Handler; calls: CliRequest[]; info?: unknown } = {
  handler: defaultHandler(),
  calls: [],
};
const invoke = makeInvoke(state);
const pick = vi.fn<() => Promise<string | null>>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args),
  Channel: class {
    onmessage?: (p: unknown) => void;
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: () => pick(),
}));

const { App } = await import("./App");

function ops() {
  return state.calls.map((c) => c.op);
}

function text(el: Element | null | undefined): string {
  return el?.textContent ?? "";
}

function disabled(el: HTMLElement): boolean {
  return (el as HTMLButtonElement).disabled;
}

beforeEach(() => {
  state.handler = defaultHandler();
  state.calls = [];
  delete state.info;
  invoke.mockClear();
  pick.mockReset();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
});

describe("App", () => {
  it("mostra só as telas que existem", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", {
      name: "Menu principal",
    });
    const items = within(nav)
      .getAllByRole("button")
      .map((b) => b.textContent);
    expect(items).toEqual([
      "Painel",
      "Meus backups",
      "Restaurar",
      "Destinos",
      "Segurança",
      "Atividade",
      "Configurações",
      "Aparência",
    ]);
    expect(
      within(nav)
        .getByRole("button", { name: "Painel" })
        .getAttribute("aria-current"),
    ).toBe("page");
  });

  it("primeira vez: prepara o catálogo só quando o usuário pede", async () => {
    let ready = false;
    state.handler = defaultHandler({
      catalogStatus: () =>
        ready ? { state: "upToDate" } : { state: "notInitialized" },
      catalogInit: () => {
        ready = true;
        return { created: true };
      },
    });
    render(<App />);
    const btn = await screen.findByRole("button", { name: "Preparar" });
    expect(text(screen.getByRole("note"))).toContain(
      "ainda não foi auditada por especialistas independentes",
    );
    expect(ops()).not.toContain("catalogInit");
    await userEvent.click(btn);
    await screen.findByRole("heading", { name: "Painel" });
    expect(ops()).toContain("catalogInit");
  });

  it("avisa quando a CLI não está ao lado do app", async () => {
    state.info = { ...APP_INFO, cliFound: false };
    render(<App />);
    expect(text(await screen.findByRole("alert"))).toContain(
      "pandabackup-cli.exe",
    );
    expect(state.calls).toEqual([]);
  });
});

describe("Painel", () => {
  it("mostra dados reais e 'não medido' antes de medir a economia", async () => {
    render(<App />);
    await screen.findByText("Pastas monitoradas");
    expect(text(screen.getByText("Versões guardadas").parentElement)).toContain(
      "1",
    );
    expect(text(screen.getByText("Fila local").parentElement)).toContain("3");
    expect(
      text(screen.getByText("Cópias desatualizadas").parentElement),
    ).toContain("1 de 1");
    expect(
      screen.getByText(/Deduplicação e compressão: não medido/),
    ).toBeTruthy();
    expect(ops()).not.toContain("repoStats");
  });

  it("pede a senha quando o repositório não tem a chave lembrada e mede", async () => {
    const seen: (string | null)[] = [];
    state.handler = defaultHandler({
      repoStats: (req) => {
        const pw = req.op === "repoStats" ? req.password : null;
        seen.push(pw);
        if (pw === null)
          throw new CliFailure("cli.secret_missing", "faltou a senha");
        if (pw !== "senha-certa-123")
          throw new CliFailure("repo.wrong_password", "senha incorreta");
        return {
          repositoryId: REPO.id,
          snapshots: 2,
          logicalBytes: 4096,
          uniqueBytes: 1024,
          storedBytes: 512,
          diskObjectBytes: 512,
          dedupSavedBytes: 3072,
          compressionSavedBytes: 512,
          problems: 0,
        };
      },
    });
    const user = userEvent.setup();
    render(<App />);
    await user.click(
      await screen.findByRole("button", { name: "Medir economia" }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    await user.type(within(dlg).getByLabelText("Senha"), "errada");
    await user.click(within(dlg).getByRole("button", { name: "Continuar" }));
    const again = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    expect(text(within(again).getByRole("alert"))).toContain("Senha incorreta");
    await user.type(within(again).getByLabelText("Senha"), "senha-certa-123");
    await user.click(within(again).getByRole("button", { name: "Continuar" }));
    expect(
      await screen.findByText(
        /não gravados de novo \(75% da soma das versões\)/,
      ),
    ).toBeTruthy();
    expect(
      screen.getByText(/512 bytes a menos \(50% do conteúdo único\)/),
    ).toBeTruthy();
    expect(screen.getByText(/As duas economias não se somam/)).toBeTruthy();
    expect(seen).toEqual([null, "errada", "senha-certa-123"]);
  });

  it("explica quando a criptografia soma mais do que a compressão tira", async () => {
    state.handler = defaultHandler({
      repoStats: () => ({
        repositoryId: REPO.id,
        snapshots: 1,
        logicalBytes: 12,
        uniqueBytes: 6,
        storedBytes: 102,
        diskObjectBytes: 102,
        dedupSavedBytes: 6,
        compressionSavedBytes: -96,
        problems: 0,
      }),
    });
    render(<App />);
    await userEvent.click(
      await screen.findByRole("button", { name: "Medir economia" }),
    );
    expect(
      await screen.findByText(/a criptografia somou 96 bytes/),
    ).toBeTruthy();
  });
});

describe("Meus backups", () => {
  async function open() {
    const user = userEvent.setup();
    render(<App />);
    await user.click(
      await screen.findByRole("button", { name: "Meus backups" }),
    );
    await screen.findByRole("heading", { name: "Meus backups" });
    return user;
  }

  it("cria repositório: senha duas vezes e chave de recuperação mostrada uma vez", async () => {
    state.handler = defaultHandler({
      repoInit: () => ({
        recoveryKey: "AAAA-BBBB-CCCC",
        remembered: true,
        warnings: [],
      }),
    });
    pick.mockResolvedValue("E:\\Novo");
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Novo repositório" }));
    const dlg = await screen.findByRole("dialog", { name: "Novo repositório" });
    expect(text(within(dlg).getByRole("note"))).toContain(
      "Mantenha sempre outra cópia",
    );
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    await user.type(within(dlg).getByLabelText("Senha"), "uma-senha-longa");
    await user.type(
      within(dlg).getByLabelText("Repita a senha"),
      "outra-senha-xx",
    );
    const create = within(dlg).getByRole("button", {
      name: "Criar repositório",
    });
    expect(disabled(create)).toBe(true);
    expect(
      within(dlg).getByText("As duas senhas não são iguais."),
    ).toBeTruthy();
    await user.clear(within(dlg).getByLabelText("Repita a senha"));
    await user.type(
      within(dlg).getByLabelText("Repita a senha"),
      "uma-senha-longa",
    );
    await user.click(create);
    const keyDlg = await screen.findByRole("dialog", {
      name: "Chave de recuperação",
    });
    expect(within(keyDlg).getByText("AAAA-BBBB-CCCC")).toBeTruthy();
    // Não fecha sem confirmar que guardou (nem pelo X).
    expect(within(keyDlg).queryByRole("button", { name: "Fechar" })).toBeNull();
    const done = within(keyDlg).getByRole("button", { name: "Concluir" });
    expect(disabled(done)).toBe(true);
    await user.click(within(keyDlg).getByRole("checkbox"));
    await user.click(done);
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    const req = state.calls.find((c) => c.op === "repoInit");
    expect(req).toEqual({
      op: "repoInit",
      path: "E:\\Novo",
      password: "uma-senha-longa",
      remember: true,
    });
  });

  it("abre um repositório existente pela senha ou pela chave de recuperação", async () => {
    state.handler = defaultHandler({
      repoOpen: () => ({
        repositoryId: "r-velho",
        versions: 3,
        movedFrom: null,
        remembered: true,
        warnings: [],
      }),
    });
    pick.mockResolvedValue("E:\\Velho");
    const user = await open();
    await user.click(
      screen.getByRole("button", { name: "Abrir repositório existente" }),
    );
    let dlg = await screen.findByRole("dialog", {
      name: "Abrir repositório existente",
    });
    expect(text(within(dlg).getByRole("note"))).toContain(
      "ainda não foi auditada",
    );
    const go = () => within(dlg).getByRole("button", { name: "Abrir" });
    expect(disabled(go())).toBe(true);
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    expect(disabled(go())).toBe(true);
    await user.type(
      within(dlg).getByLabelText("Senha do repositório"),
      "uma-senha-longa",
    );
    await user.click(go());
    const done = await screen.findByRole("dialog", {
      name: "Repositório aberto",
    });
    expect(within(done).getByText(/3 versões encontradas/)).toBeTruthy();
    expect(within(done).queryByText(/Esqueci a senha/)).toBeNull();
    expect(state.calls.find((c) => c.op === "repoOpen")).toEqual({
      op: "repoOpen",
      path: "E:\\Velho",
      secret: "uma-senha-longa",
      recovery: false,
      remember: true,
    });
    await user.click(within(done).getByRole("button", { name: "Concluir" }));

    // Pela chave de recuperação (espaços em volta ignorados).
    state.calls = [];
    await user.click(
      screen.getByRole("button", { name: "Abrir repositório existente" }),
    );
    dlg = await screen.findByRole("dialog", {
      name: "Abrir repositório existente",
    });
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    await user.click(within(dlg).getByLabelText(/usar a chave de recuperação/));
    await user.type(
      within(dlg).getByLabelText("Chave de recuperação"),
      "  AAAA-BBBB  ",
    );
    await user.click(within(dlg).getByRole("checkbox"));
    await user.click(go());
    const done2 = await screen.findByRole("dialog", {
      name: "Repositório aberto",
    });
    expect(within(done2).getByText(/Esqueci a senha/)).toBeTruthy();
    expect(state.calls.find((c) => c.op === "repoOpen")).toEqual({
      op: "repoOpen",
      path: "E:\\Velho",
      secret: "AAAA-BBBB",
      recovery: true,
      remember: false,
    });
  });

  it("recupera de um bucket S3 sem cadastro: baixa, confere e abre", async () => {
    let complete = false;
    let wrong = true;
    state.handler = defaultHandler({
      copyRecoverS3: () => ({
        source: "https://s3.exemplo/balde/pc1",
        target: "D:\\Baixada",
        filesDownloaded: 10,
        bytesDownloaded: 1000,
        filesAlreadyThere: 0,
        snapshots: 2,
        problems: complete
          ? []
          : [{ code: "x", file: "objects/ab", detail: "não veio" }],
        complete,
      }),
      repoOpen: () => {
        if (wrong) {
          wrong = false;
          throw new CliFailure("repo.wrong_password", "senha incorreta");
        }
        return {
          repositoryId: "r",
          versions: 2,
          movedFrom: null,
          remembered: true,
          warnings: [],
        };
      },
    });
    pick.mockResolvedValue("D:\\Baixada");
    const user = await open();
    await user.click(
      screen.getByRole("button", { name: "Abrir repositório existente" }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Abrir repositório existente",
    });
    await user.click(within(dlg).getByLabelText("Bucket S3"));
    await user.type(
      within(dlg).getByLabelText("Endereço da cópia no bucket"),
      "https://s3.exemplo/balde/pc1",
    );
    await user.type(within(dlg).getByLabelText("Região"), "sa-east-1");
    await user.type(within(dlg).getByLabelText("Chave de acesso"), "AKIA");
    await user.type(
      within(dlg).getByLabelText("Segredo da chave de acesso"),
      "segredo",
    );
    await user.type(within(dlg).getByLabelText(/Como a cópia era em/), "ontem");
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    await user.type(
      within(dlg).getByLabelText("Senha do repositório"),
      "uma-senha-longa",
    );
    const go = () =>
      within(dlg).getByRole("button", { name: /Baixar e abrir|Abrir/ });
    expect(within(dlg).getByText(/AAAA-MM-DD HH:MM \(ou deixe vazio\)/));
    expect(disabled(go())).toBe(true);
    await user.clear(within(dlg).getByLabelText(/Como a cópia era em/));
    await user.type(
      within(dlg).getByLabelText(/Como a cópia era em/),
      "2026-12-01 09:30",
    );

    // Cópia incompleta: nada é aberto.
    await user.click(go());
    expect(text(await within(dlg).findByRole("alert"))).toContain(
      "não veio inteira",
    );
    expect(ops()).not.toContain("repoOpen");
    expect(state.calls.find((c) => c.op === "copyRecoverS3")).toEqual({
      op: "copyRecoverS3",
      to: "D:\\Baixada",
      url: "https://s3.exemplo/balde/pc1",
      region: "sa-east-1",
      accessKey: "AKIA",
      addressing: null,
      at: "2026-12-01 09:30",
      secret: "segredo",
    });

    // Completa, senha errada: não baixa de novo na segunda tentativa.
    complete = true;
    await user.click(go());
    expect(text(await within(dlg).findByRole("alert"))).toContain(
      "senha incorreta",
    );
    expect(ops().filter((o) => o === "copyRecoverS3")).toHaveLength(2);
    expect(go().textContent).toBe("Abrir");
    await user.click(go());
    const done = await screen.findByRole("dialog", {
      name: "Repositório aberto",
    });
    expect(within(done).getByText(/2 versões encontradas/)).toBeTruthy();
    expect(ops().filter((o) => o === "copyRecoverS3")).toHaveLength(2);
    expect(state.calls.filter((c) => c.op === "repoOpen").at(-1)).toEqual({
      op: "repoOpen",
      path: "D:\\Baixada",
      secret: "uma-senha-longa",
      recovery: false,
      remember: true,
    });
  });

  it("recupera de um servidor SFTP com a impressão digital conferida", async () => {
    state.handler = defaultHandler({
      copyRecoverSftp: () => ({
        source: "ana@srv:22/b",
        target: "D:\\Baixada",
        filesDownloaded: 3,
        bytesDownloaded: 10,
        filesAlreadyThere: 0,
        snapshots: 1,
        problems: [],
        complete: true,
      }),
      repoOpen: () => ({
        repositoryId: "r",
        versions: 1,
        movedFrom: null,
        remembered: false,
        warnings: [],
      }),
    });
    pick.mockResolvedValue("D:\\Baixada");
    const user = await open();
    await user.click(
      screen.getByRole("button", { name: "Abrir repositório existente" }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Abrir repositório existente",
    });
    await user.click(within(dlg).getByLabelText("Servidor SFTP"));
    await user.type(
      within(dlg).getByLabelText("Endereço da cópia"),
      "ana@srv:22/b",
    );
    await user.type(
      within(dlg).getByLabelText(/Impressão digital do servidor/),
      "SHA256:abc",
    );
    await user.type(within(dlg).getByLabelText("Senha do servidor"), "pw-srv");
    const folderPick = within(dlg)
      .getAllByRole("button", { name: "Escolher…" })
      .at(-1);
    if (!folderPick) throw new Error("sem botão de pasta");
    await user.click(folderPick);
    await user.click(within(dlg).getByLabelText(/usar a chave de recuperação/));
    await user.type(
      within(dlg).getByLabelText("Chave de recuperação"),
      "AAAA-BBBB",
    );
    await user.click(within(dlg).getByRole("checkbox"));
    await user.click(
      within(dlg).getByRole("button", { name: "Baixar e abrir" }),
    );
    await screen.findByRole("dialog", { name: "Repositório aberto" });
    expect(state.calls.find((c) => c.op === "copyRecoverSftp")).toEqual({
      op: "copyRecoverSftp",
      to: "D:\\Baixada",
      target: "ana@srv:22/b",
      fingerprint: "SHA256:abc",
      keyFile: null,
      secret: "pw-srv",
    });
    expect(state.calls.find((c) => c.op === "repoOpen")).toMatchObject({
      path: "D:\\Baixada",
      secret: "AAAA-BBBB",
      recovery: true,
      remember: false,
    });
  });

  it("senha errada ao abrir aparece na janela, sem fechar", async () => {
    state.handler = defaultHandler({
      repoOpen: () => {
        throw new CliFailure("repo.wrong_password", "senha incorreta");
      },
    });
    pick.mockResolvedValue("E:\\Velho");
    const user = await open();
    await user.click(
      screen.getByRole("button", { name: "Abrir repositório existente" }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Abrir repositório existente",
    });
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    await user.type(
      within(dlg).getByLabelText("Senha do repositório"),
      "errada-errada",
    );
    await user.click(within(dlg).getByRole("button", { name: "Abrir" }));
    expect(text(await within(dlg).findByRole("alert"))).toContain(
      "senha incorreta",
    );
  });

  it("backup agora mostra o progresso real e o resultado", async () => {
    let finish: (() => void) | undefined;
    state.handler = defaultHandler({
      snapshotCreate: (_req, progress) =>
        new Promise((resolve) => {
          progress({
            stage: "backup",
            done: 7,
            total: null,
            bytes: 2048,
            totalBytes: null,
            finished: false,
          });
          finish = () => {
            resolve({ snapshotId: "0123456789abcdef" });
          };
        }),
    });
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Backup agora" }));
    const bar = await screen.findByRole("progressbar", {
      name: "Fazendo backup",
    });
    expect(bar.getAttribute("aria-valuetext")).toBe("7 arquivo(s) · 2 KB");
    // Sem total conhecido: nenhuma porcentagem inventada.
    expect(bar.hasAttribute("aria-valuenow")).toBe(false);
    finish?.();
    expect(
      await screen.findByText(
        /Backup concluído e confirmado \(snapshot 01234567\)/,
      ),
    ).toBeTruthy();
  });

  it("pausar e parar de monitorar (com confirmação)", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Pausar" }));
    await waitFor(() => {
      expect(ops()).toContain("monitorPause");
    });
    await user.click(
      screen.getByRole("button", { name: /Parar de monitorar C:\\Docs/ }),
    );
    const dlg = await screen.findByRole("dialog", {
      name: "Parar de monitorar?",
    });
    expect(text(dlg)).toContain("Nenhum backup já feito é apagado");
    await user.click(within(dlg).getByRole("button", { name: "Cancelar" }));
    expect(ops()).not.toContain("monitorRemove");
    await user.click(
      screen.getByRole("button", { name: /Parar de monitorar C:\\Docs/ }),
    );
    await user.click(
      within(await screen.findByRole("dialog")).getByRole("button", {
        name: "Parar de monitorar",
      }),
    );
    await waitFor(() => {
      expect(ops()).toContain("monitorRemove");
    });
  });
});

describe("Destinos", () => {
  async function open() {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Destinos" }));
    await screen.findByRole("heading", { name: "Destinos" });
    return user;
  }

  it("envia e mostra o resultado", async () => {
    state.handler = defaultHandler({
      destSend: (_req, progress) => {
        progress({
          stage: "send",
          done: 5,
          total: 10,
          bytes: 0,
          totalBytes: null,
          finished: false,
        });
        return {
          result: "ok",
          filesSent: 10,
          bytesSent: 3000,
          filesAlreadyThere: 0,
          snapshotsOnCopy: 1,
          problems: [],
        };
      },
    });
    const user = await open();
    expect(screen.getByText("Nunca enviado")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Enviar agora" }));
    expect(
      await screen.findByText(/Cópia em dia: 10 arquivo\(s\) enviado\(s\)/),
    ).toBeTruthy();
    expect(state.calls).toContainEqual({ op: "destSend", id: DEST.id });
  });

  it("conferência que acha arquivo danificado vira erro visível", async () => {
    state.handler = defaultHandler({
      destVerify: () => ({
        notYetSent: [],
        sizeMismatch: [],
        corrupt: ["objects/ab/abcd"],
        keysOutdated: [],
        snapshotsOnCopy: 1,
      }),
    });
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Conferir" }));
    expect(
      await screen.findByText(/1 arquivo\(s\) danificado\(s\)/),
    ).toBeTruthy();
    expect(state.calls).toContainEqual({
      op: "destVerify",
      id: DEST.id,
      full: false,
      password: null,
      downloadTo: null,
    });
  });

  it.each(["sftp", "s3"])(
    "conferência completa de cópia %s pede onde baixar; cancelar não roda nada",
    async (kind) => {
      state.handler = defaultHandler({
        destList: () => [{ ...DEST, kind, location: "srv:/backup" }],
        destVerify: () => ({
          notYetSent: [],
          sizeMismatch: [],
          corrupt: [],
          keysOutdated: [],
          snapshotsOnCopy: 1,
        }),
      });
      const user = await open();
      const full = screen.getByRole("button", { name: "Conferir completo" });
      pick.mockResolvedValueOnce(null);
      await user.click(full);
      expect(state.calls.some((c) => c.op === "destVerify")).toBe(false);
      pick.mockResolvedValueOnce("D:\\Baixar");
      await user.click(full);
      await screen.findByText(/Cópia em dia|íntegra/);
      expect(state.calls.find((c) => c.op === "destVerify")).toMatchObject({
        full: true,
        downloadTo: "D:\\Baixar",
      });
    },
  );

  it("cadastra destino S3 só com os campos completos", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Novo destino" }));
    const dlg = await screen.findByRole("dialog", { name: "Novo destino" });
    await user.click(within(dlg).getByRole("radio", { name: "Bucket S3" }));
    const save = within(dlg).getByRole("button", { name: "Cadastrar" });
    await user.type(
      within(dlg).getByLabelText("Endereço do bucket"),
      "http://inseguro",
    );
    expect(disabled(save)).toBe(true);
    await user.clear(within(dlg).getByLabelText("Endereço do bucket"));
    await user.type(
      within(dlg).getByLabelText("Endereço do bucket"),
      "https://s3.exemplo.com/b/pc1",
    );
    await user.type(within(dlg).getByLabelText("Região"), "us-east-1");
    await user.type(within(dlg).getByLabelText("Chave de acesso"), "AKIA123");
    await user.type(
      within(dlg).getByLabelText("Segredo da chave de acesso"),
      "segredo",
    );
    await user.type(
      within(dlg).getByLabelText(/Imutável por quantos dias/),
      "30",
    );
    await user.click(save);
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(state.calls).toContainEqual({
      op: "destAddS3",
      repo: REPO.location,
      url: "https://s3.exemplo.com/b/pc1",
      region: "us-east-1",
      accessKey: "AKIA123",
      addressing: null,
      immutableDays: 30,
      secret: "segredo",
    });
  });

  it("remover pede confirmação e diz que a cópia não é apagada", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: /Remover o destino/ }));
    const dlg = await screen.findByRole("dialog", { name: "Remover destino?" });
    expect(text(dlg)).toContain("A cópia que já está lá não é apagada");
    await user.click(
      within(dlg).getByRole("button", { name: "Remover cadastro" }),
    );
    await waitFor(() => {
      expect(state.calls).toContainEqual({ op: "destRemove", id: DEST.id });
    });
  });
});

describe("Aparência", () => {
  it("troca tema e intensidade das animações", async () => {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Aparência" }));
    await user.click(await screen.findByRole("radio", { name: "Escuro" }));
    await waitFor(() => {
      expect(document.documentElement.dataset["theme"]).toBe("dark");
    });
    await user.click(screen.getByRole("radio", { name: "Sem animações" }));
    expect(document.documentElement.dataset["motion"]).toBe("none");
    expect(window.localStorage.getItem("panda.motion")).toBe("none");
  });
});

describe("Falha parcial", () => {
  it("versões de um repositório ilegíveis viram aviso, não zero nem tela vazia", async () => {
    state.handler = defaultHandler({
      snapshotList: () => {
        throw new CliFailure("cli.repo_not_registered", "não está cadastrado");
      },
    });
    render(<App />);
    expect(
      await screen.findByText(/Versões não lidas: não está cadastrado/),
    ).toBeTruthy();
    expect(screen.getByText("Pastas monitoradas")).toBeTruthy();
  });
});

describe("Restaurar", () => {
  const OLD = "11111111-2222-3333-4444-555555555555";
  const change = (
    path: string,
    kind: string,
    snapshotId: string,
    committedAt: string,
    number: number | null = null,
  ) => ({
    number,
    restorable: true,
    path,
    otherPath: null,
    snapshotId,
    committedAt,
    status: "committed",
    change: kind,
    isDir: false,
    size: 10,
    reason: null,
    detail: null,
  });
  const line = {
    sourcePath: "C:/Docs",
    sourceLabel: "Docs",
    snapshots: 2,
    firstAt: null,
    lastAt: null,
  };
  const restored = (req: CliRequest) => ({
    snapshotId: SNAP.id,
    destination:
      req.op === "restore" || req.op === "restoreVersion" ? req.to : "",
    files: 2,
    directories: 1,
    bytesVerified: 2048,
    notInBackup: [],
    previousVersion: [],
    metadataMissing: [],
    metadataWarnings: [{}],
    streams: 1,
    hardLinks: 0,
    permissionsAvailable: true,
    permissionsApplied: req.op === "restore" && req.permissions ? 3 : 0,
    permissionsOwnerKept: 0,
  });

  function backend(extra: Parameters<typeof defaultHandler>[0] = {}) {
    state.handler = defaultHandler({
      historyTimeline: () => ({
        resolved: { line, relText: "" },
        changes: [
          change("a.txt", "added", OLD, "2026-12-07T10:00:00Z"),
          change("b.txt", "added", OLD, "2026-12-07T10:00:00Z"),
          change("a.txt", "modified", SNAP.id, SNAP.committedAt),
          change("b.txt", "deleted", SNAP.id, SNAP.committedAt),
        ],
        truncated: false,
        gaps: [],
        pending: ["c.txt"],
      }),
      restore: (req, progress) => {
        progress({
          stage: "restore",
          done: 2,
          total: 2,
          bytes: 2048,
          totalBytes: 2048,
          finished: true,
        });
        return restored(req);
      },
      restoreVersion: (req) => restored(req),
      ...extra,
    });
  }

  async function open() {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Restaurar" }));
    await screen.findByRole("heading", { name: "Restaurar" });
    return user;
  }

  it("linha do tempo agrupa por backup e restaura tudo numa pasta nova", async () => {
    backend();
    pick.mockResolvedValue("D:\\");
    const user = await open();
    const summary = await screen.findByText("1 alterado · 1 excluído");
    const first = summary.closest("li");
    expect(
      screen.getByText(/1 alteração\(ões\) detectada\(s\) e ainda sem backup/),
    ).toBeTruthy();
    if (!first) throw new Error("sem item");
    await user.click(
      within(first).getByRole("button", { name: "Restaurar tudo" }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Restaurar" });
    const go = within(dlg).getByRole("button", { name: "Restaurar" });
    expect(disabled(go)).toBe(true);
    await user.click(within(dlg).getByRole("button", { name: "Escolher…" }));
    const name = within(dlg).getByLabelText("Nome da pasta nova");
    await user.clear(name);
    await user.type(name, "ruim?");
    expect(text(dlg)).toContain("O nome não pode ter");
    expect(disabled(go)).toBe(true);
    await user.clear(name);
    await user.type(name, "Volta");
    expect(text(dlg)).toContain("D:\\Volta");
    // Permissões: desmarcado por padrão; marcar mostra o cuidado.
    const perms = within(dlg).getByRole("checkbox", {
      name: "Restaurar também as permissões",
    });
    expect((perms as HTMLInputElement).checked).toBe(false);
    expect(text(dlg)).toContain("Recomendado deixar desmarcado");
    await user.click(perms);
    expect(text(dlg)).toContain("você pode ficar sem acesso");
    await user.click(perms);
    await user.click(go);
    expect(await within(dlg).findByText(/Pronto:/)).toBeTruthy();
    expect(text(dlg)).toContain(
      "2 arquivo(s) e 1 pasta(s) restaurados e conferidos",
    );
    expect(text(dlg)).toContain(
      "sem as datas, atributos, permissões ou informações extra originais",
    );
    expect(text(dlg)).toContain("1 informação(ões) extra dos arquivos");
    expect(text(dlg)).toContain("As permissões originais não foram aplicadas");
    const req = state.calls.find((c) => c.op === "restore");
    expect(req).toEqual({
      op: "restore",
      repo: REPO.location,
      snapshot: SNAP.id,
      to: "D:\\Volta",
      path: null,
      copy: null,
      downloadTo: null,
      permissions: false,
      password: null,
    });
  });

  it("explorar pede a senha uma vez, navega e restaura um item", async () => {
    const seen: (string | null)[] = [];
    backend({
      snapshotExplore: (req) => {
        if (req.op !== "snapshotExplore") return null;
        seen.push(req.password);
        if (req.password !== "senha-certa-123")
          throw new CliFailure("cli.secret_missing", "faltou a senha");
        const inSub = req.folder.length > 0;
        return {
          snapshotId: SNAP.id,
          committedAt: SNAP.committedAt,
          sourceLabel: "Docs",
          path: req.folder,
          entries: inSub
            ? [
                {
                  name: "foto.jpg",
                  kind: "file",
                  size: 2048,
                  modified: null,
                  files: 0,
                  bytes: 0,
                },
              ]
            : [
                {
                  name: "Fotos",
                  kind: "directory",
                  size: 0,
                  modified: null,
                  files: 3,
                  bytes: 4096,
                },
              ],
          skipped: inSub
            ? []
            : [
                {
                  name: "aberto.pst",
                  reason: "inUse",
                  reasonText: "em uso por outro programa",
                  detail: null,
                },
              ],
        };
      },
    });
    pick.mockResolvedValue("D:\\Volta");
    const user = await open();
    await user.click(screen.getByRole("tab", { name: "Explorar um backup" }));
    const dlg = await screen.findByRole("dialog", {
      name: "Senha do repositório",
    });
    await user.type(within(dlg).getByLabelText("Senha"), "senha-certa-123");
    await user.click(within(dlg).getByRole("button", { name: "Continuar" }));
    const table = await screen.findByRole("table");
    expect(text(table)).toContain("3 arquivo(s) · 4 KB");
    expect(screen.getByText(/aberto.pst/)).toBeTruthy();
    await user.click(within(table).getByRole("button", { name: "Fotos" }));
    // Mesma senha, sem perguntar de novo.
    const inner = await screen.findByText("foto.jpg");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(seen.slice(-1)).toEqual(["senha-certa-123"]);
    const row = inner.closest("tr");
    if (!row) throw new Error("sem linha");
    await user.click(
      within(row).getByRole("button", { name: "Restaurar foto.jpg" }),
    );
    const r = await screen.findByRole("dialog", { name: "Restaurar" });
    expect(text(r)).toContain("Fotos\\foto.jpg");
    await user.click(within(r).getByRole("button", { name: "Escolher…" }));
    await user.click(within(r).getByRole("button", { name: "Restaurar" }));
    await within(r).findByText(/Pronto:/);
    const req = state.calls.find((c) => c.op === "restore");
    expect(req).toMatchObject({
      path: ["Fotos", "foto.jpg"],
      password: "senha-certa-123",
    });
  });

  it("versões de um arquivo restauram a versão escolhida", async () => {
    backend({
      snapshotExplore: () => ({
        snapshotId: SNAP.id,
        committedAt: SNAP.committedAt,
        sourceLabel: "Docs",
        path: [],
        entries: [
          {
            name: "a.txt",
            kind: "file",
            size: 10,
            modified: null,
            files: 0,
            bytes: 0,
          },
        ],
        skipped: [],
      }),
      historyVersions: () => ({
        resolved: { line, relText: "a.txt" },
        entries: [
          change("a.txt", "added", OLD, "2026-12-07T10:00:00Z", 1),
          change("a.txt", "modified", SNAP.id, SNAP.committedAt, 2),
        ],
      }),
    });
    pick.mockResolvedValue("D:\\Volta");
    const user = await open();
    await user.click(screen.getByRole("tab", { name: "Explorar um backup" }));
    await user.click(await screen.findByRole("button", { name: "Versões" }));
    const v = await screen.findByRole("dialog", { name: "Versões do arquivo" });
    expect(text(v)).toContain("C:\\Docs\\a.txt");
    const one = (await within(v).findByText("Versão 1")).closest("li");
    if (!one) throw new Error("sem versão");
    await user.click(
      within(one).getByRole("button", { name: "Restaurar esta versão" }),
    );
    const r = await screen.findByRole("dialog", { name: "Restaurar" });
    await user.click(within(r).getByRole("button", { name: "Escolher…" }));
    await user.click(within(r).getByRole("button", { name: "Restaurar" }));
    await within(r).findByText(/Pronto:/);
    expect(state.calls.find((c) => c.op === "restoreVersion")).toMatchObject({
      file: "C:\\Docs\\a.txt",
      version: 1,
    });
    expect(state.calls.find((c) => c.op === "historyVersions")).toMatchObject({
      file: "C:\\Docs\\a.txt",
    });
  });

  it.each(["sftp", "s3"])(
    "excluídos restauram a última versão; cópia %s pede onde baixar",
    async (kind) => {
      backend({
        destList: () => [
          { ...DEST, id: "abcd", kind, location: "srv:/backup" },
        ],
        historyDeleted: () => [
          {
            origin: { line, relText: "" },
            deleted: [
              {
                path: "sub\\velho.txt",
                deletedAt: SNAP.committedAt,
                deletedInSnapshot: SNAP.id,
                lastVersion: change(
                  "sub\\velho.txt",
                  "added",
                  OLD,
                  "2026-12-07T10:00:00Z",
                ),
              },
            ],
          },
        ],
      });
      pick.mockResolvedValue("D:\\Volta");
      const user = await open();
      await user.click(screen.getByRole("tab", { name: "Arquivos excluídos" }));
      const item = (await screen.findByText("sub\\velho.txt")).closest("li");
      if (!item) throw new Error("sem item");
      await user.click(within(item).getByRole("button", { name: "Restaurar" }));
      const r = await screen.findByRole("dialog", { name: "Restaurar" });
      const [where] = within(r).getAllByRole("button", { name: "Escolher…" });
      if (!where) throw new Error("sem botão");
      await user.click(where);
      await user.selectOptions(
        within(r).getByLabelText("Restaurar de"),
        "abcd",
      );
      const go = within(r).getByRole("button", { name: "Restaurar" });
      expect(disabled(go)).toBe(true);
      const picks = within(r).getAllByRole("button", { name: "Escolher…" });
      const download = picks[1];
      if (!download) throw new Error("sem botão");
      await user.click(download);
      expect(disabled(go)).toBe(false);
      await user.click(go);
      await within(r).findByText(/Pronto:/);
      expect(state.calls.find((c) => c.op === "restore")).toMatchObject({
        snapshot: OLD,
        path: ["sub", "velho.txt"],
        copy: "abcd",
        downloadTo: "D:\\Volta",
      });
    },
  );
});
