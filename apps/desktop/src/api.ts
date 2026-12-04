// Fachada tipada dos comandos Tauri (ADR-009). Os tipos vêm de
// src/bindings/, gerados do Rust pelo ts-rs — não edite à mão.
import { invoke } from "@tauri-apps/api/core";
import type { CommandError } from "./bindings/CommandError";
import type { ConfigDiag } from "./bindings/ConfigDiag";
import type { Diagnostics } from "./bindings/Diagnostics";
import type { Theme } from "./bindings/Theme";
import type { VerifyReport } from "./bindings/VerifyReport";

export const api = {
  getDiagnostics: () => invoke<Diagnostics>("get_diagnostics"),
  setTheme: (theme: Theme) => invoke<ConfigDiag>("set_theme", { theme }),
  verifyCatalog: () => invoke<VerifyReport>("verify_catalog"),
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
