// Formatos do JSON que a CLI (`pandabackup-cli --json`) devolve. Só os
// campos que as telas usam; os nomes seguem a saída real (camelCase).
// Conferidos pelos testes da ponte contra a CLI de verdade.

export type Stage = "backup" | "verify" | "send" | "copyCheck" | "restore";

export interface Progress {
  stage: Stage;
  done: number;
  total: number | null;
  bytes: number;
  totalBytes: number | null;
  finished: boolean;
}

export type CatalogStatus =
  | { state: "notInitialized" }
  | {
      state: "upToDate" | "needsMigration" | "newerThanApp";
      schemaVersion?: number;
    };

export interface Repository {
  id: string;
  location: string;
  formatVersion: number;
  createdAt: string;
  lastOpenedAt: string | null;
}

export interface Snapshot {
  id: string;
  repositoryId: string;
  status: string;
  startedAt: string;
  committedAt: string | null;
  entryCount: number | null;
  logicalBytes: number | null;
  sourcePath: string | null;
  skippedCount: number | null;
}

export interface RepoInitResult {
  recoveryKey: string;
  remembered: boolean;
  warnings: string[];
}

export interface RepoStats {
  repositoryId: string;
  snapshots: number;
  logicalBytes: number;
  uniqueBytes: number;
  storedBytes: number;
  diskObjectBytes: number;
  dedupSavedBytes: number;
  compressionSavedBytes: number;
  problems: number;
}

export interface MonitoredFolder {
  folder: {
    id: string;
    repositoryId: string;
    sourcePath: string;
    state: string;
    stateDetail: string | null;
    lastSnapshotId: string | null;
    lastReconciledAt: string | null;
    lastAliveAt: string | null;
    pendingEvents: number;
  };
  gaps: unknown[];
  pause: { reason?: string; until?: string | null } | null;
}

export interface Destination {
  id: string;
  repositoryId: string;
  /** "folder", "sftp" ou "s3". */
  kind: string;
  location: string;
  medium: string | null;
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  lastResult: string | null;
  lastCode: string | null;
  lastDetail: string | null;
  snapshotsOnCopy: number | null;
}

export interface SendResult {
  result: string;
  filesSent: number;
  bytesSent: number;
  filesAlreadyThere: number;
  snapshotsOnCopy: number;
  problems: unknown[];
}

export interface CopyCheck {
  notYetSent: string[];
  sizeMismatch: string[];
  corrupt: string[];
  keysOutdated: string[];
  snapshotsOnCopy: number;
}

export interface Summary {
  /** "ok" ou um nível de aviso. */
  nivel: string;
  linhas: string[];
  avisos: string[];
}

export interface SecurityStatus {
  alerts: unknown[];
  pauses: unknown[];
  frozen: unknown[];
}

export interface ServiceStatus {
  service: {
    installed: boolean;
    running: boolean;
    adoptedAt: string | null;
  };
}

export interface SnapshotCreated {
  snapshotId: string;
}
