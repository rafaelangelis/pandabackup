import { useCallback, useEffect, useRef, useState } from "react";
import { api, describeError } from "./api";
import type {
  Destination,
  MonitoredFolder,
  Repository,
  SecurityStatus,
  ServiceStatus,
  Snapshot,
  Summary,
} from "./cliTypes";

/** Tudo o que as telas mostram, lido do catálogo pela CLI. */
export interface Overview {
  repos: Repository[];
  snapshots: Record<string, Snapshot[]>;
  /** Repositórios cujas versões não deu para ler (mostrado, nunca zero). */
  snapshotErrors: Record<string, string>;
  folders: MonitoredFolder[];
  destinations: Destination[];
}

export interface DashboardData extends Overview {
  summary: Summary | null;
  service: ServiceStatus | null;
  security: SecurityStatus | null;
}

async function data<T>(p: ReturnType<typeof api.cli>): Promise<T> {
  return (await p).data as T;
}

export async function loadOverview(): Promise<Overview> {
  const [repos, folders, destinations] = await Promise.all([
    data<Repository[]>(api.cli({ op: "repoList" })),
    data<MonitoredFolder[]>(api.cli({ op: "monitorStatus" })),
    data<Destination[]>(api.cli({ op: "destList" })),
  ]);
  const snapshots: Record<string, Snapshot[]> = {};
  const snapshotErrors: Record<string, string> = {};
  await Promise.all(
    repos.map(async (r) => {
      try {
        snapshots[r.id] = await data<Snapshot[]>(
          api.cli({ op: "snapshotList", repo: r.location }),
        );
      } catch (e) {
        snapshotErrors[r.id] = describeError(e);
      }
    }),
  );
  return { repos, snapshots, snapshotErrors, folders, destinations };
}

/** Partes que só o painel usa; uma falha aqui não esconde o resto. */
export async function loadDashboard(): Promise<DashboardData> {
  const ov = await loadOverview();
  const soft = <T>(p: ReturnType<typeof api.cli>) =>
    data<T>(p).catch(() => null);
  const [summary, service, security] = await Promise.all([
    soft<Summary>(api.cli({ op: "summary" })),
    soft<ServiceStatus>(api.cli({ op: "serviceStatus" })),
    soft<SecurityStatus>(api.cli({ op: "securityStatus" })),
  ]);
  return { ...ov, summary, service, security };
}

/**
 * Carrega com `load` e, se `refreshMs` for dado, recarrega nesse intervalo
 * enquanto a tela estiver aberta e a janela visível (R109).
 */
export function useLoad<T>(load: () => Promise<T>, refreshMs?: number) {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const loadRef = useRef(load);
  useEffect(() => {
    loadRef.current = load;
  });
  const reload = useCallback(async () => {
    try {
      const v = await loadRef.current();
      setValue(v);
      setError(null);
    } catch (e) {
      setError(describeError(e));
    }
  }, []);
  useEffect(() => {
    void reload();
    if (!refreshMs) return;
    const t = window.setInterval(() => {
      if (document.visibilityState === "visible") void reload();
    }, refreshMs);
    return () => {
      window.clearInterval(t);
    };
  }, [reload, refreshMs]);
  return { value, error, reload };
}

export function committed(list: Snapshot[] | undefined): Snapshot[] {
  return (list ?? []).filter((s) => s.status === "committed");
}

export function lastCommitted(list: Snapshot[] | undefined): Snapshot | null {
  let best: Snapshot | null = null;
  for (const s of committed(list)) {
    if (!best || (s.committedAt ?? "") > (best.committedAt ?? "")) best = s;
  }
  return best;
}

export const FOLDER_STATE: Record<string, string> = {
  active: "Monitorando",
  stopped: "Parada",
  unavailable: "Indisponível",
  volume_mismatch: "Disco trocado",
};

export function folderState(f: MonitoredFolder): {
  label: string;
  tone: "ok" | "warn" | "error" | "muted";
} {
  if (f.pause) return { label: "Pausada", tone: "warn" };
  const s = f.folder.state;
  if (s === "active") return { label: FOLDER_STATE[s] ?? s, tone: "ok" };
  if (s === "stopped") return { label: FOLDER_STATE[s] ?? s, tone: "muted" };
  return { label: FOLDER_STATE[s] ?? s, tone: "error" };
}

export const KIND_LABEL: Record<string, string> = {
  folder: "Pasta",
  sftp: "Servidor SFTP",
  s3: "Bucket S3",
};
