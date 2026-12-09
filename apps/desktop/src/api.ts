// Fachada tipada dos comandos Tauri (ADR-009, ADR-028). Os tipos dos
// comandos vêm de src/bindings/ (gerados do Rust pelo ts-rs); os formatos
// do JSON da CLI estão em ./cliTypes.ts.
import { Channel, invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import type { AppInfo } from "./bindings/AppInfo";
import type { CliRequest } from "./bindings/CliRequest";
import type { CliResult } from "./bindings/CliResult";
import type { CommandError } from "./bindings/CommandError";
import type { ConfigDiag } from "./bindings/ConfigDiag";
import type { Theme } from "./bindings/Theme";
import type { Progress } from "./cliTypes";

export const api = {
  getAppInfo: () => invoke<AppInfo>("get_app_info"),
  setTheme: (theme: Theme) => invoke<ConfigDiag>("set_theme", { theme }),
  /**
   * Pedido da lista fechada à CLI; o progresso chega enquanto roda. Com
   * `admin`, roda como administrador: o Windows pede a confirmação (UAC).
   */
  cli: (
    request: CliRequest,
    onProgress?: (p: Progress) => void,
    admin = false,
  ) => {
    const channel = new Channel<Progress>();
    if (onProgress) channel.onmessage = onProgress;
    return invoke<CliResult>("cli", { request, admin, onProgress: channel });
  },
  /** Janela nativa de escolher pasta; `null` se cancelada. */
  pickFolder: async (title: string): Promise<string | null> => {
    const r = await open({ directory: true, multiple: false, title });
    return typeof r === "string" ? r : null;
  },
  /**
   * Janela nativa de salvar (só para escolher o nome de um arquivo novo; quem
   * grava é a CLI, que nunca sobrescreve). `null` se cancelada.
   */
  pickSaveFile: async (
    title: string,
    defaultName: string,
  ): Promise<string | null> => {
    const r = await save({
      title,
      defaultPath: defaultName,
      filters: [
        {
          name: "Auditoria (JSON, uma linha por evento)",
          extensions: ["jsonl"],
        },
      ],
    });
    return typeof r === "string" ? r : null;
  },
  /** Janela nativa de escolher arquivo; `null` se cancelada. */
  pickFile: async (title: string): Promise<string | null> => {
    const r = await open({ directory: false, multiple: false, title });
    return typeof r === "string" ? r : null;
  },
};

export function isCommandError(e: unknown): e is CommandError {
  return (
    typeof e === "object" &&
    e !== null &&
    typeof (e as Record<string, unknown>)["code"] === "string" &&
    typeof (e as Record<string, unknown>)["message"] === "string"
  );
}

/** Mensagem legível para qualquer erro vindo do IPC. */
export function describeError(e: unknown): string {
  if (isCommandError(e)) return `${e.message} [${e.code}]`;
  if (e instanceof Error) return e.message;
  return String(e);
}

/** A operação precisa da senha do repositório (não lembrada ou errada). */
export function needsPassword(e: unknown): boolean {
  return (
    isCommandError(e) &&
    (e.code === "cli.secret_missing" || e.code === "repo.wrong_password")
  );
}

/** A ação exige administrador (a CLI ou o serviço recusou sem). */
export function needsAdmin(e: unknown): boolean {
  return isCommandError(e) && e.code === "agent.needs_admin";
}
