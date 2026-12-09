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
    expect(items).toEqual(["Painel", "Meus backups", "Destinos", "Aparência"]);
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
    });
  });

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
