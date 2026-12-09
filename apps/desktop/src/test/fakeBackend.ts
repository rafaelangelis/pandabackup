// Ponte simulada para os testes da interface: responde aos pedidos da
// lista fechada com JSON no mesmo formato da CLI (os testes da ponte em
// Rust conferem o formato contra a CLI de verdade).
import { vi } from "vitest";
import type { CliRequest } from "../bindings/CliRequest";
import type { Progress } from "../cliTypes";

export interface FakeChannel {
  onmessage?: (p: Progress) => void;
}

export type Handler = (
  req: CliRequest,
  progress: (p: Progress) => void,
) => unknown;

/** Erro da CLI simulado (vira `{ code, message }`, como o IPC entrega). */
export class CliFailure extends Error {
  constructor(
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

export const REPO = {
  id: "a6d191be-cdc7-4a89-b946-823e4aba8f7f",
  location: "E:\\Backups\\repo",
  formatVersion: 3,
  createdAt: "2026-12-01T10:00:00Z",
  lastOpenedAt: null,
};

export const SNAP = {
  id: "3b0310cf-5e34-46f7-ad74-5ab3e5735f5c",
  repositoryId: REPO.id,
  status: "committed",
  startedAt: "2026-12-08T10:00:00Z",
  committedAt: "2026-12-08T10:00:05Z",
  entryCount: 2,
  logicalBytes: 2048,
  sourcePath: "C:\\Docs",
  skippedCount: 0,
};

export const FOLDER = {
  folder: {
    id: "896b31df-f0e0-4b48-8512-2c236747cebc",
    repositoryId: REPO.id,
    sourcePath: "C:\\Docs",
    state: "stopped",
    stateDetail: null,
    lastSnapshotId: null,
    lastReconciledAt: null,
    lastAliveAt: null,
    pendingEvents: 3,
  },
  gaps: [],
  pause: null,
};

export const DEST = {
  id: "22c5f7af-35ca-477a-bd5e-79bcc1670275",
  repositoryId: REPO.id,
  kind: "folder",
  location: "F:\\Copia",
  medium: "fixed",
  lastAttemptAt: null,
  lastSuccessAt: null,
  lastResult: null,
  lastCode: null,
  lastDetail: null,
  snapshotsOnCopy: null,
};

/** Estado padrão: catálogo pronto, um repositório, uma pasta, um destino. */
export function defaultHandler(
  overrides: Partial<Record<CliRequest["op"], Handler>> = {},
): Handler {
  return (req, progress) => {
    const o = overrides[req.op];
    if (o) return o(req, progress);
    switch (req.op) {
      case "catalogStatus":
        return { state: "upToDate", schemaVersion: 13 };
      case "repoList":
        return [REPO];
      case "snapshotList":
        return [SNAP];
      case "monitorStatus":
        return [FOLDER];
      case "destList":
        return [DEST];
      case "summary":
        return { nivel: "ok", linhas: [], avisos: [] };
      case "serviceStatus":
        return {
          service: { installed: false, running: false, adoptedAt: null },
        };
      case "securityStatus":
        return { alerts: [], pauses: [], frozen: [] };
      default:
        return null;
    }
  };
}

export const APP_INFO = {
  appVersion: "0.1.0",
  debugBuild: false,
  dataDir: "C:\\Users\\x\\AppData\\Local\\PandaBackup",
  logDir: "C:\\Users\\x\\AppData\\Local\\PandaBackup\\logs",
  config: { theme: "system", writable: true, problem: null },
  cliFound: true,
};

/** `invoke` simulado: registra cada pedido à CLI em `calls`. */
export function makeInvoke(state: {
  handler: Handler;
  calls: CliRequest[];
  info?: unknown;
  /** Operações pedidas como administrador (UAC). */
  elevated?: string[];
}) {
  return vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    await Promise.resolve();
    if (cmd === "get_app_info") return state.info ?? APP_INFO;
    if (cmd === "set_theme") {
      return { theme: args?.["theme"], writable: true, problem: null };
    }
    if (cmd === "cli") {
      const req = args?.["request"] as CliRequest;
      const ch = args?.["onProgress"] as FakeChannel;
      state.calls.push(req);
      if (args?.["admin"] === true) state.elevated?.push(req.op);
      try {
        const data: unknown = state.handler(req, (p) => ch.onmessage?.(p));
        const resolved: unknown = await Promise.resolve(data);
        return { data: resolved, problems: false };
      } catch (e) {
        if (e instanceof CliFailure) {
          // eslint-disable-next-line @typescript-eslint/only-throw-error
          throw { code: e.code, message: e.message };
        }
        throw e;
      }
    }
    throw new Error(`comando inesperado: ${cmd}`);
  });
}
