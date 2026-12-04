import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Diagnostics } from "./bindings/Diagnostics";
import type { CatalogDiag } from "./bindings/CatalogDiag";
import type { ConfigDiag } from "./bindings/ConfigDiag";
import type { VerifyReport } from "./bindings/VerifyReport";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invoke(cmd, args) as Promise<unknown>,
}));

const { App, OPENING_POLL_MS } = await import("./App");

const READY: CatalogDiag = {
  state: "ready",
  catalogId: "8d1e5f3a-6b2c-4e0f-9a7d-1c2b3d4e5f60",
  createdAt: "2026-12-04T03:00:00.000000Z",
  schemaVersion: 1,
  report: {
    created: true,
    keyCreated: true,
    migrationsApplied: [1],
    preMigrationBackup: null,
    schemaVersion: 1,
  },
};

function diag(catalog: CatalogDiag, config: Partial<ConfigDiag> = {}): Diagnostics {
  return {
    appVersion: "0.1.0",
    targetOs: "windows",
    targetArch: "x86_64",
    debugBuild: false,
    dataDir: "C:\\Dados\\PandaBackup",
    logDir: "C:\\Dados\\PandaBackup\\logs",
    config: { theme: "system", writable: true, problem: null, ...config },
    catalog,
  };
}

const OK_REPORT: VerifyReport = {
  integrityProblems: [],
  cipherProblems: [],
  foreignKeyViolations: 0,
  migrationProblem: null,
};

beforeEach(() => {
  invoke.mockReset();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("App", () => {
  it("consulta de novo enquanto o catálogo abre e mostra o estado real ao final", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    invoke
      .mockResolvedValueOnce(diag({ state: "opening" }))
      .mockResolvedValueOnce(diag(READY));

    render(<App />);
    expect(await screen.findByText("Abrindo")).toBeTruthy();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(OPENING_POLL_MS + 10);
    });
    expect(await screen.findByText("Pronto")).toBeTruthy();
    expect(screen.getByText(READY.catalogId)).toBeTruthy();
    expect(screen.getByText("Catálogo criado agora.")).toBeTruthy();

    // Parou de consultar depois de pronto.
    const calls = invoke.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(OPENING_POLL_MS * 5);
    });
    expect(invoke.mock.calls.length).toBe(calls);
  });

  it("mostra erro do catálogo com código", async () => {
    invoke.mockResolvedValueOnce(
      diag({ state: "failed", code: "catalog.key_missing", message: "chave não encontrada" }),
    );
    render(<App />);
    expect(await screen.findByText("chave não encontrada")).toBeTruthy();
    expect(screen.getByText("Código: catalog.key_missing")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /verificar/i })).toBeNull();
  });

  it("mostra falha ao consultar o aplicativo", async () => {
    invoke.mockRejectedValueOnce({ code: "x.y", message: "IPC indisponível" });
    render(<App />);
    expect(await screen.findByText(/IPC indisponível \[x\.y\]/)).toBeTruthy();
  });

  it("executa a verificação real e exibe o resultado", async () => {
    invoke.mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "verify_catalog" ? OK_REPORT : diag(READY)),
    );
    render(<App />);
    const button = await screen.findByRole("button", { name: "Verificar integridade agora" });
    await userEvent.click(button);
    expect(await screen.findByText(/sem problemas/)).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith("verify_catalog", undefined);
  });

  it("lista os problemas encontrados pela verificação", async () => {
    invoke.mockImplementation((cmd: string) =>
      Promise.resolve(
        cmd === "verify_catalog"
          ? { ...OK_REPORT, cipherProblems: ["HMAC inválido na página 3"] }
          : diag(READY),
      ),
    );
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: /verificar/i }));
    expect(await screen.findByText("HMAC inválido na página 3")).toBeTruthy();
  });

  it("altera o tema chamando o comando e aplica no documento", async () => {
    invoke.mockImplementation((cmd: string, args?: { theme?: string }) =>
      Promise.resolve(
        cmd === "set_theme"
          ? { theme: args?.theme, writable: true, problem: null }
          : diag(READY, { theme: "light" }),
      ),
    );
    render(<App />);
    await waitFor(() => {
      expect(document.documentElement.dataset["theme"]).toBe("light");
    });
    await userEvent.click(await screen.findByLabelText("Escuro"));
    expect(invoke).toHaveBeenCalledWith("set_theme", { theme: "dark" });
    await waitFor(() => {
      expect(document.documentElement.dataset["theme"]).toBe("dark");
    });
  });

  it("bloqueia a troca de tema quando a configuração é inválida", async () => {
    invoke.mockResolvedValueOnce(
      diag(READY, { writable: false, problem: "arquivo inválido: linha 2" }),
    );
    render(<App />);
    expect(await screen.findByText("arquivo inválido: linha 2")).toBeTruthy();
    const dark = screen.getByLabelText<HTMLInputElement>("Escuro");
    // Desabilitado via <fieldset disabled>.
    expect(dark.matches(":disabled")).toBe(true);
  });
});
