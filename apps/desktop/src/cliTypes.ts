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

/** `repo abrir --json`: repositório que já existia, agora registrado. */
export interface RepoOpenResult {
  repositoryId: string;
  versions: number;
  movedFrom: string | null;
  remembered: boolean;
  warnings: string[];
}

/** `destino recuperar --json` (o mesmo relatório de `destino baixar`). */
export interface DownloadReport {
  source: string;
  target: string;
  filesDownloaded: number;
  bytesDownloaded: number;
  filesAlreadyThere: number;
  snapshots: number;
  problems: { code: string; file: string; detail: string }[];
  complete: boolean;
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

/** Um aviso do resumo (o mesmo da bandeja). */
export interface SummaryNotice {
  /** Ex.: `alerta:<id>` para um alerta de segurança. */
  id: string;
  nivel: string;
  titulo: string;
  texto: string;
}

export interface Summary {
  /** "ok" ou um nível de aviso. */
  nivel: string;
  linhas: string[];
  avisos: SummaryNotice[];
}

// Fase 12c2: segurança (formato de `seguranca status --json`).

export type AlertKind = "activity" | "repository";
export type AlertStatus = "open" | "falsePositive" | "confirmed";
export type Signal =
  | "typeMismatch"
  | "textRandom"
  | "newExtension"
  | "ransomNote"
  | "repositoryDamage"
  | "repositoryFile";

export interface Evidence {
  signal: Signal;
  /** Arquivo (relativo à pasta) ou identificador do snapshot. */
  item: string;
  detail: string | null;
}

export interface SecurityAlert {
  id: string;
  repositoryId: string;
  kind: AlertKind;
  folderId: string | null;
  folderPath: string | null;
  snapshotId: string | null;
  openedAt: string;
  /** Contagens e limites, em JSON (formato do motor). */
  summary: string;
  status: AlertStatus;
  resolvedAt: string | null;
  evidence: Evidence[];
  /** Último backup concluído da pasta antes do alerta (para restaurar). */
  lastBefore: string | null;
  lastBeforeAt: string | null;
}

export interface FolderPause {
  folderId: string;
  reason: "manual" | "alert";
  alertId: string | null;
  since: string;
  folder: string | null;
}

export interface FrozenRepo {
  repositoryId: string;
  location: string;
  manualSince: string | null;
  openAlerts: string[];
}

export interface SecurityStatus {
  alerts: SecurityAlert[];
  pauses: FolderPause[];
  frozen: FrozenRepo[];
}

export type Sensitivity = "low" | "medium" | "high";

export interface FolderSecurity {
  sensitivity: Sensitivity;
  excludedExtensions: string[];
  excludedSubfolders: string[];
}

export interface AlertDecision {
  alertId: string;
  result: "confirmed" | "false_positive";
  resumedFolders: string[];
  stillFrozen: boolean;
}

export interface AuditExported {
  file: string;
  events: number;
  pathsRedacted: boolean;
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

// Fase 12b: histórico, explorador e restauração.

export type ChangeKind =
  | "added"
  | "modified"
  | "metadata"
  | "renamed"
  | "movedOut"
  | "deleted"
  | "notCopied"
  | "returned";

/** Uma mudança (ou versão) de um item, do índice do catálogo. */
export interface Change {
  number: number | null;
  restorable: boolean;
  /** Relativo à pasta de origem, com `\`. */
  path: string;
  otherPath: string | null;
  snapshotId: string;
  committedAt: string;
  status: string;
  change: ChangeKind;
  isDir: boolean;
  size: number | null;
  reason: string | null;
  detail: string | null;
}

export interface HistoryLine {
  sourcePath: string;
  sourceLabel: string | null;
  snapshots: number;
  firstAt: string | null;
  lastAt: string | null;
}

export interface Resolved {
  line: HistoryLine;
  relText: string;
}

export interface Timeline {
  resolved: Resolved;
  changes: Change[];
  truncated: boolean;
  gaps: unknown[];
  pending: string[];
}

export interface Versions {
  resolved: Resolved;
  entries: Change[];
}

export interface DeletedGroup {
  origin: Resolved;
  deleted: {
    path: string;
    deletedAt: string;
    deletedInSnapshot: string;
    lastVersion: Change | null;
  }[];
}

export interface ExploreItem {
  name: string;
  kind: "file" | "directory";
  size: number;
  modified: string | null;
  files: number;
  bytes: number;
}

export interface Listing {
  snapshotId: string;
  committedAt: string;
  sourceLabel: string | null;
  path: string[];
  entries: ExploreItem[];
  skipped: {
    name: string;
    reason: string;
    reasonText: string;
    detail: string | null;
  }[];
}

export interface RestoreResult {
  snapshotId: string;
  destination: string;
  files: number;
  directories: number;
  bytesVerified: number;
  notInBackup: unknown[];
  previousVersion: unknown[];
  /** Restaurados sem permissões/fluxos que não puderam ser lidos (v4). */
  metadataMissing: unknown[];
  metadataWarnings: unknown[];
  /** Fluxos alternativos restaurados e conferidos (v4). */
  streams: number;
  /** Nomes recriados como hard link (v4). */
  hardLinks: number;
  /** O backup tem as permissões dos itens restaurados. */
  permissionsAvailable: boolean;
  permissionsApplied: number;
  permissionsOwnerKept: number;
}

// Fase 12c1: configurações.

export type TaskKind =
  "send" | "copyCheck" | "copyCheckFull" | "repoCheck" | "retention";

export interface Schedule {
  repositoryId: string;
  task: TaskKind;
  enabled: boolean;
  everyMinutes: number;
  /** `null` = padrão (nunca mudada). */
  updatedAt: string | null;
}

export type TaskOutcome = "ok" | "problems" | "failed" | "skipped" | "preview";

export interface TaskState {
  repositoryId: string;
  task: TaskKind;
  /** Destino (cópias) ou vazio (tarefas do repositório). */
  target: string;
  lastAttemptAt: string | null;
  lastOutcome: TaskOutcome | null;
  lastCode: string | null;
  lastDoneAt: string | null;
  failures: number;
}

export interface Schedules {
  agendas: Schedule[];
  estados: TaskState[];
}

/** Uma linha de `agenda executar-agora` (uma por destino). */
export interface TaskRunLine {
  destino: string | null;
  resultado: TaskOutcome;
  codigo: string | null;
}

export interface RetentionPolicy {
  keepLast: number | null;
  keepDaily: number | null;
  keepWeekly: number | null;
  keepMonthly: number | null;
  keepYearly: number | null;
  keepWithinDays: number | null;
  safetyDays: number;
}

export interface Removal {
  snapshotId: string;
  committedAt: string | null;
  sourceLabel: string | null;
  reason: string;
  markedAt: string;
  eligibleAt: string;
  removedAt: string | null;
}

export interface RetentionState {
  policy: RetentionPolicy | null;
  removals: Removal[];
}

export type KeepRule =
  | "newest"
  | "newestIntact"
  | "last"
  | "daily"
  | "weekly"
  | "monthly"
  | "yearly"
  | "within"
  | "degraded"
  | "unknownDate";

export interface RetentionDecision {
  snapshotId: string;
  sourceLabel: string | null;
  committedAt: string | null;
  keep: boolean;
  rules: KeepRule[];
  markedUntil: string | null;
}

export interface RemovalEffect {
  snapshotsRemoved: number;
  snapshotsRemaining: number;
  objectBytes: number;
  manifestBytes: number;
  blocked: string[];
}

export interface RetentionPreview {
  policy: RetentionPolicy;
  decisions: RetentionDecision[];
  toMark: string[];
  effect: RemovalEffect;
}

export interface RetentionApplied {
  marked: string[];
  eligibleAt: string | null;
}

export interface GcPreview {
  due: string[];
  waiting: number;
  nextEligibleAt: string | null;
  held: { snapshotId: string; rule: KeepRule }[];
  orphanObjectBytes: number;
  orphanObjects: unknown[];
  orphanManifests: unknown[];
}

export interface GcReport {
  run: {
    removedSnapshots: string[];
    remainingSnapshots: number;
    deletedObjects: number;
    deletedObjectBytes: number;
    deletedManifestBytes: number;
    /** Formato 4: pacotes novos gravados pelo reempacotamento. */
    repackedPacks?: number;
    repackedBytes?: number;
  };
  waiting: number;
  nextEligibleAt: string | null;
  reindexError: string | null;
}

export interface ServiceDetail {
  service: {
    service: string;
    installed: boolean;
    running: boolean;
    owner: string | null;
    adoptedAt: string | null;
  };
  /** Este usuário já trabalha pelo serviço (adotado). */
  thisUserRoutesToService: string | null;
}
