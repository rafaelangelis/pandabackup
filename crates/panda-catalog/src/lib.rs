//! Catálogo operacional do PANDA BACKUP (DATABASE.md, ADR-002, ADR-007).
//!
//! - SQLite cifrado com SQLCipher; chave aleatória de 256 bits protegida por
//!   DPAPI ([`panda_keystore`]). A chave entra via `sqlite3_key_v2`, a partir
//!   de buffer zerado após o uso — nunca é montada em texto SQL.
//! - `journal_mode=WAL`, `synchronous=FULL`, `foreign_keys=ON`,
//!   `trusted_schema=OFF`, `cell_size_check=ON`.
//! - `quick_check` ao abrir um catálogo existente; verificação completa em
//!   [`Catalog::verify`].
//! - Cópia consistente e verificada antes de qualquer migração de um
//!   catálogo existente. Cópias nunca são apagadas automaticamente.
//! - Abertura/criação/migração sob lock exclusivo entre processos.
//!
//! O catálogo **não** é a única fonte da verdade: nas próximas fases ele
//! deverá poder ser reconstruído a partir dos manifests do repositório.

mod chunks;
mod destinations;
mod history;
pub mod migrations;
mod monitor;
mod records;
mod retention;
mod schedules;
mod security;

pub use chunks::{ChunkPending, ChunkRow, ChunkSummary, SnapshotMetrics};
pub use destinations::{
    DestinationLock, DestinationRecord, NewDestination, S3Details, SendResult, SftpDetails,
};
pub use history::{ChangeKind, ChangeRow, FileChange, HistoryLine, HistoryRecord, HistorySnapshot};
pub use monitor::{
    EnqueueOutcome, Gap, GapReason, JournalCycle, JournalState, MonitorState, MonitoredFolder,
    NewMonitoredFolder, QueuedEvent, RemovedFolder,
};
pub use records::{RepositoryRecord, SnapshotRecord, SnapshotStatus};
pub use retention::{
    DEFAULT_SAFETY_DAYS, NewRemoval, RemovalReason, RetentionPolicy, SnapshotRemoval,
};
pub use schedules::{DAY_MINUTES, Schedule, TaskKind, TaskOutcome, TaskState};
pub use security::{
    AlertKind, AlertStatus, Evidence, ExclusionKind, FolderSecurity, FreezeState,
    MAX_EVIDENCE_PER_SIGNAL, MonitorPause, NewAlert, OpenedAlert, PauseReason, SecurityAlert,
    Sensitivity, Signal,
};

use migrations::{MIGRATIONS, Migration};
use panda_keystore::CatalogKey;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use ts_rs::TS;

pub const DB_FILE: &str = "catalog.db";
pub const KEY_FILE: &str = "catalog.key";
pub const LOCK_FILE: &str = "catalog.lock";
pub const BACKUP_DIR: &str = "backups";
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Compatibilidade fixada do SQLCipher (formato 4). Mudar exige migração de
/// formato (CLAUDE.md, regra 13).
const SQLCIPHER_COMPATIBILITY: u32 = 4;

/// Caminhos dos arquivos do catálogo dentro de uma pasta.
#[derive(Debug, Clone)]
pub struct CatalogPaths {
    pub dir: PathBuf,
    pub db: PathBuf,
    pub key: PathBuf,
    pub lock: PathBuf,
    pub backups: PathBuf,
}

impl CatalogPaths {
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            db: dir.join(DB_FILE),
            key: dir.join(KEY_FILE),
            lock: dir.join(LOCK_FILE),
            backups: dir.join(BACKUP_DIR),
            dir,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(
        "o catálogo existe, mas o arquivo de chave não foi encontrado; uma chave nova nunca é gerada sobre um catálogo existente"
    )]
    KeyMissing,
    #[error("chave do catálogo: {0}")]
    Key(#[from] panda_keystore::KeyStoreError),
    #[error("o catálogo não pôde ser decifrado: chave incorreta ou arquivo não é um catálogo")]
    WrongKeyOrNotCatalog,
    #[error("verificação de integridade do catálogo falhou: {0}")]
    IntegrityCheckFailed(String),
    #[error(
        "o catálogo foi criado por uma versão mais nova do aplicativo (esquema {catalog_version}; esta versão entende até {app_version})"
    )]
    NewerThanApp {
        catalog_version: u32,
        app_version: u32,
    },
    #[error("histórico de migrações do catálogo foi alterado (migração {version} não confere)")]
    MigrationChecksumMismatch { version: u32 },
    #[error(
        "histórico de migrações do catálogo tem lacuna ou entrada desconhecida (versão {version})"
    )]
    MigrationHistoryGap { version: u32 },
    #[error("lista de migrações embutida é inválida (erro de build)")]
    InvalidMigrationList,
    #[error("migração {version} ({name}) falhou e foi desfeita: {reason}")]
    MigrationFailed {
        version: u32,
        name: &'static str,
        reason: String,
    },
    #[error("cópia de segurança pré-migração falhou; migração não executada: {0}")]
    BackupFailed(String),
    #[error("configuração obrigatória do banco não foi aplicada: {0}")]
    PragmaNotApplied(&'static str),
    #[error("o catálogo ainda não foi criado")]
    NotInitialized,
    #[error("outro processo está usando o catálogo; tente novamente")]
    Busy,
    #[error("{0}")]
    Duplicate(&'static str),
    #[error("erro do banco de dados: {0}")]
    Sqlite(String),
    #[error(transparent)]
    Fs(#[from] panda_fs_windows::FsError),
}

impl CatalogError {
    /// Código estável para a interface e para os logs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::KeyMissing => "catalog.key_missing",
            Self::Key(_) => "catalog.key_error",
            Self::WrongKeyOrNotCatalog => "catalog.wrong_key_or_not_catalog",
            Self::IntegrityCheckFailed(_) => "catalog.integrity_failed",
            Self::NewerThanApp { .. } => "catalog.newer_than_app",
            Self::MigrationChecksumMismatch { .. } => "catalog.migration_checksum_mismatch",
            Self::MigrationHistoryGap { .. } => "catalog.migration_history_gap",
            Self::InvalidMigrationList => "catalog.invalid_migration_list",
            Self::MigrationFailed { .. } => "catalog.migration_failed",
            Self::BackupFailed(_) => "catalog.backup_failed",
            Self::PragmaNotApplied(_) => "catalog.pragma_not_applied",
            Self::NotInitialized => "catalog.not_initialized",
            Self::Busy => "catalog.busy",
            Self::Duplicate(_) => "catalog.duplicate",
            Self::Sqlite(_) => "catalog.sqlite_error",
            Self::Fs(_) => "catalog.filesystem_error",
        }
    }
}

impl From<rusqlite::Error> for CatalogError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(ErrorCode::NotADatabase) => Self::WrongKeyOrNotCatalog,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::Busy,
            _ => Self::Sqlite(sanitize_sqlite_error(&e)),
        }
    }
}

impl From<panda_fs_windows::lock::LockError> for CatalogError {
    fn from(e: panda_fs_windows::lock::LockError) -> Self {
        match e {
            panda_fs_windows::lock::LockError::Timeout => Self::Busy,
            panda_fs_windows::lock::LockError::Fs(f) => Self::Fs(f),
        }
    }
}

/// Mensagem do SQLite sem parâmetros de consulta (que poderiam conter
/// dados) e com tamanho limitado.
pub(crate) fn sanitize_sqlite_error(e: &rusqlite::Error) -> String {
    let msg = match e {
        rusqlite::Error::SqliteFailure(err, Some(m)) => format!("{m} ({:?})", err.code),
        rusqlite::Error::SqliteFailure(err, None) => format!("{:?}", err.code),
        other => other.to_string(),
    };
    msg.chars().take(300).collect()
}

/// Data/hora UTC, RFC 3339 com microssegundos, ordenável como texto.
pub(crate) fn now_utc() -> String {
    let fmt = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    time::OffsetDateTime::now_utc()
        .format(&fmt)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000000Z".to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CatalogInfo {
    pub catalog_id: String,
    pub created_at: String,
    pub created_by_app_version: String,
}

/// O que aconteceu na abertura.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OpenReport {
    pub created: bool,
    pub key_created: bool,
    pub migrations_applied: Vec<u32>,
    /// Nome do arquivo da cópia pré-migração (sem a pasta), se houve.
    pub pre_migration_backup: Option<String>,
    pub schema_version: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct VerifyReport {
    /// Linhas de `PRAGMA integrity_check` diferentes de "ok".
    pub integrity_problems: Vec<String>,
    /// Linhas de `PRAGMA cipher_integrity_check` (HMAC das páginas).
    pub cipher_problems: Vec<String>,
    pub foreign_key_violations: u32,
    /// Problema no histórico de migrações, se houver.
    pub migration_problem: Option<String>,
}

impl VerifyReport {
    pub fn is_ok(&self) -> bool {
        self.integrity_problems.is_empty()
            && self.cipher_problems.is_empty()
            && self.foreign_key_violations == 0
            && self.migration_problem.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AuditEvent {
    pub id: String,
    pub occurred_at: String,
    pub kind: String,
    pub outcome: String,
    pub detail: Option<String>,
}

#[derive(Debug)]
pub struct Catalog {
    conn: Connection,
    info: CatalogInfo,
}

impl Catalog {
    /// Abre o catálogo, criando-o (com chave nova) se não existir e
    /// aplicando migrações pendentes (com cópia prévia verificada).
    pub fn open_or_create(
        paths: &CatalogPaths,
        app_version: &str,
    ) -> Result<(Self, OpenReport), CatalogError> {
        open_or_create_with(paths, app_version, MIGRATIONS)
    }

    pub fn info(&self) -> &CatalogInfo {
        &self.info
    }

    /// Fecha a conexão explicitamente, reportando erro (o `Drop` não
    /// reporta). Sendo a última conexão, o SQLite faz checkpoint do WAL.
    pub fn close(self) -> Result<(), CatalogError> {
        self.conn.close().map_err(|(_, e)| CatalogError::from(e))
    }

    pub fn schema_version(&self) -> Result<u32, CatalogError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    /// Verificação completa: integridade do SQLite, HMAC de todas as páginas,
    /// chaves estrangeiras e histórico de migrações.
    pub fn verify(&self) -> Result<VerifyReport, CatalogError> {
        verify_conn(&self.conn, MIGRATIONS)
    }

    pub fn record_audit(
        &self,
        kind: &str,
        success: bool,
        detail: Option<&str>,
    ) -> Result<(), CatalogError> {
        record_audit(&self.conn, kind, success, detail)
    }

    pub fn recent_audit_events(&self, limit: u32) -> Result<Vec<AuditEvent>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, occurred_at, kind, outcome, detail FROM audit_events
             ORDER BY occurred_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([limit], |r| {
                Ok(AuditEvent {
                    id: r.get(0)?,
                    occurred_at: r.get(1)?,
                    kind: r.get(2)?,
                    outcome: r.get(3)?,
                    detail: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Eventos de auditoria de um tipo, do mais antigo ao mais novo.
    pub fn audit_events_of_kind(&self, kind: &str) -> Result<Vec<AuditEvent>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, occurred_at, kind, outcome, detail FROM audit_events
             WHERE kind = ?1 ORDER BY occurred_at",
        )?;
        let rows = stmt
            .query_map([kind], |r| {
                Ok(AuditEvent {
                    id: r.get(0)?,
                    occurred_at: r.get(1)?,
                    kind: r.get(2)?,
                    outcome: r.get(3)?,
                    detail: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// Estado do catálogo sem alterá-lo (somente leitura lógica).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "state", rename_all = "camelCase")]
#[ts(export)]
pub enum CatalogStatus {
    NotInitialized,
    #[serde(rename_all = "camelCase")]
    UpToDate {
        schema_version: u32,
        info: Option<CatalogInfo>,
    },
    #[serde(rename_all = "camelCase")]
    NeedsMigration {
        schema_version: u32,
        app_version: u32,
    },
}

/// Inspeciona sem criar, migrar ou escrever (`query_only`).
pub fn inspect(paths: &CatalogPaths) -> Result<CatalogStatus, CatalogError> {
    inspect_with(paths, MIGRATIONS)
}

pub(crate) fn inspect_with(
    paths: &CatalogPaths,
    list: &[Migration],
) -> Result<CatalogStatus, CatalogError> {
    if !paths.db.exists() {
        return Ok(CatalogStatus::NotInitialized);
    }
    if !paths.key.exists() {
        return Err(CatalogError::KeyMissing);
    }
    let key = panda_keystore::load(&paths.key)?;
    let conn = open_keyed(&paths.db, &key, false)?;
    conn.pragma_update(None, "query_only", true)?;
    let applied = migrations::applied(&conn)?;
    let pending = migrations::plan(&applied, list)?;
    let schema_version = u32::try_from(applied.len()).unwrap_or(u32::MAX);
    if pending.is_empty() {
        Ok(CatalogStatus::UpToDate {
            schema_version,
            info: read_info(&conn)?,
        })
    } else {
        Ok(CatalogStatus::NeedsMigration {
            schema_version,
            app_version: migrations::latest_version(list),
        })
    }
}

pub(crate) fn open_or_create_with(
    paths: &CatalogPaths,
    app_version: &str,
    list: &[Migration],
) -> Result<(Catalog, OpenReport), CatalogError> {
    migrations::validate_list(list)?;
    if !paths.dir.is_dir() {
        return Err(panda_fs_windows::FsError::InvalidPath("pasta do catálogo não existe").into());
    }
    let _lock = panda_fs_windows::lock::acquire(&paths.lock, LOCK_TIMEOUT)?;

    let db_existed = paths.db.exists();
    let mut key_created = false;
    let key = match (db_existed, paths.key.exists()) {
        (true, false) => return Err(CatalogError::KeyMissing),
        (_, true) => panda_keystore::load(&paths.key)?,
        (false, false) => {
            key_created = true;
            panda_keystore::create_new(&paths.key)?
        }
    };

    let mut conn = open_keyed(&paths.db, &key, true)?;
    configure(&conn)?;
    if db_existed {
        quick_check(&conn)?;
    }

    let applied_before = migrations::applied(&conn)?;
    let pending = migrations::plan(&applied_before, list)?;
    let from = u32::try_from(applied_before.len()).unwrap_or(u32::MAX);
    let to = migrations::latest_version(list);

    let mut backup_name = None;
    if !pending.is_empty() && from > 0 {
        let path = backup_before_migration(&conn, &key, &paths.backups, from, to)?;
        backup_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        record_audit(
            &conn,
            "catalog.backup_created",
            true,
            backup_name.as_deref(),
        )?;
    }

    let applied_now = if pending.is_empty() {
        Vec::new()
    } else {
        match migrations::apply_pending(&mut conn, list, app_version) {
            Ok(v) => v,
            Err(e) => {
                // A transação da migração já foi desfeita; registra a falha
                // somente se o catálogo já tem a tabela de auditoria.
                if from > 0 {
                    let _ = record_audit(&conn, "catalog.migration_failed", false, Some(e.code()));
                }
                return Err(e);
            }
        }
    };

    let fk: u32 = conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
        r.get(0)
    })?;
    if fk != 0 {
        return Err(CatalogError::IntegrityCheckFailed(format!(
            "{fk} violações de chave estrangeira"
        )));
    }

    let (info, created) = ensure_info(&conn, app_version)?;
    if created {
        record_audit(&conn, "catalog.created", true, None)?;
    }
    if !applied_now.is_empty() && from > 0 {
        let detail = format!(
            "v{from} -> v{}",
            applied_now.last().copied().unwrap_or(from)
        );
        record_audit(&conn, "catalog.migrated", true, Some(&detail))?;
    }

    let schema_version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let report = OpenReport {
        created: created || !db_existed,
        key_created,
        migrations_applied: applied_now,
        pre_migration_backup: backup_name,
        schema_version,
    };
    tracing::info!(
        created = report.created,
        key_created = report.key_created,
        schema_version,
        migrations = ?report.migrations_applied,
        "catálogo aberto"
    );
    Ok((Catalog { conn, info }, report))
}

/// Abre a conexão e aplica a chave. Não lê nada antes da chave.
fn open_keyed(db: &Path, key: &CatalogKey, create: bool) -> Result<Connection, CatalogError> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(db, flags)?;
    apply_key(&conn, key)?;
    // O SQLCipher liga um log próprio em stderr (nível WARN) na primeira
    // ativação; desligamos para que nada escape do pipeline com redaction.
    conn.pragma_update(None, "cipher_log_level", "NONE")?;
    conn.pragma_update(None, "cipher_compatibility", SQLCIPHER_COMPATIBILITY)?;
    // Primeira leitura: falha aqui = chave errada ou arquivo não é catálogo.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(conn)
}

#[allow(unsafe_code)]
fn apply_key(conn: &Connection, key: &CatalogKey) -> Result<(), CatalogError> {
    let raw = key.sqlcipher_raw_key();
    let len =
        std::ffi::c_int::try_from(raw.len()).map_err(|_| CatalogError::PragmaNotApplied("key"))?;
    // SAFETY: `handle()` é a conexão viva de `conn`; `raw` permanece vivo e
    // inalterado durante a chamada; o SQLCipher copia a chave internamente.
    let rc = unsafe {
        rusqlite::ffi::sqlite3_key_v2(conn.handle(), c"main".as_ptr(), raw.as_ptr().cast(), len)
    };
    if rc != rusqlite::ffi::SQLITE_OK {
        return Err(CatalogError::PragmaNotApplied("key"));
    }
    Ok(())
}

fn configure(conn: &Connection) -> Result<(), CatalogError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(CatalogError::PragmaNotApplied("journal_mode=WAL"));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    conn.pragma_update(None, "cell_size_check", true)?;
    let checks: [(&'static str, i64); 3] = [
        ("synchronous", 2),
        ("foreign_keys", 1),
        ("trusted_schema", 0),
    ];
    for (name, expected) in checks {
        let v: i64 = conn.pragma_query_value(None, name, |r| r.get(0))?;
        if v != expected {
            return Err(CatalogError::PragmaNotApplied(name));
        }
    }
    Ok(())
}

fn quick_check(conn: &Connection) -> Result<(), CatalogError> {
    let mut stmt = conn.prepare("PRAGMA quick_check")?;
    let lines: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if lines.len() == 1 && lines[0] == "ok" {
        Ok(())
    } else {
        Err(CatalogError::IntegrityCheckFailed(summarize(&lines)))
    }
}

fn summarize(lines: &[String]) -> String {
    let mut s = lines.iter().take(5).cloned().collect::<Vec<_>>().join("; ");
    if lines.len() > 5 {
        s.push_str(&format!("; (+{} linhas)", lines.len() - 5));
    }
    s.chars().take(500).collect()
}

fn verify_conn(conn: &Connection, list: &[Migration]) -> Result<VerifyReport, CatalogError> {
    let collect = |sql: &str| -> Result<Vec<String>, CatalogError> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    };
    let integrity: Vec<String> = collect("PRAGMA integrity_check")?
        .into_iter()
        .filter(|l| l != "ok")
        .collect();
    let cipher = collect("PRAGMA cipher_integrity_check")?;
    let fk: u32 = conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
        r.get(0)
    })?;
    let migration_problem = match migrations::applied(conn).and_then(|a| migrations::plan(&a, list))
    {
        Ok(pending) if pending.is_empty() => None,
        Ok(pending) => Some(format!("{} migração(ões) pendente(s)", pending.len())),
        Err(e) => Some(e.to_string()),
    };
    Ok(VerifyReport {
        integrity_problems: integrity,
        cipher_problems: cipher,
        foreign_key_violations: fk,
        migration_problem,
    })
}

fn read_info(conn: &Connection) -> Result<Option<CatalogInfo>, CatalogError> {
    let has_table: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='catalog_info'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if has_table.is_none() {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT catalog_id, created_at, created_by_app_version FROM catalog_info WHERE singleton = 1",
            [],
            |r| {
                Ok(CatalogInfo {
                    catalog_id: r.get(0)?,
                    created_at: r.get(1)?,
                    created_by_app_version: r.get(2)?,
                })
            },
        )
        .optional()?)
}

fn ensure_info(conn: &Connection, app_version: &str) -> Result<(CatalogInfo, bool), CatalogError> {
    if let Some(info) = read_info(conn)? {
        return Ok((info, false));
    }
    let info = CatalogInfo {
        catalog_id: uuid::Uuid::new_v4().to_string(),
        created_at: now_utc(),
        created_by_app_version: app_version.to_owned(),
    };
    conn.execute(
        "INSERT INTO catalog_info (singleton, catalog_id, created_at, created_by_app_version)
         VALUES (1, ?1, ?2, ?3)",
        rusqlite::params![
            info.catalog_id,
            info.created_at,
            info.created_by_app_version
        ],
    )?;
    Ok((info, true))
}

fn record_audit(
    conn: &Connection,
    kind: &str,
    success: bool,
    detail: Option<&str>,
) -> Result<(), CatalogError> {
    conn.execute(
        "INSERT INTO audit_events (id, occurred_at, kind, outcome, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            uuid::Uuid::new_v4().to_string(),
            now_utc(),
            kind,
            if success { "success" } else { "failure" },
            detail.map(|d| d.chars().take(1024).collect::<String>()),
        ],
    )?;
    Ok(())
}

/// Cópia consistente do catálogo (API de backup do SQLite) para
/// `backups/`, cifrada com a mesma chave, verificada antes de ser publicada
/// com o nome final. Nunca sobrescreve.
fn backup_before_migration(
    conn: &Connection,
    key: &CatalogKey,
    dir: &Path,
    from: u32,
    to: u32,
) -> Result<PathBuf, CatalogError> {
    let fail = |m: String| CatalogError::BackupFailed(m);
    match std::fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
        Err(e) => return Err(fail(format!("criar pasta de cópias: {e}"))),
    }
    if panda_fs_windows::reparse::is_reparse_point(dir).map_err(|e| fail(e.to_string()))? {
        return Err(fail("pasta de cópias é reparse point".into()));
    }
    let stamp = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))
        .unwrap_or_default();
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let final_name = format!("catalog-v{from}-pre-v{to}-{stamp}-{}.db", &unique[..8]);
    let tmp = dir.join(format!(".{final_name}.partial"));
    let dest = dir.join(&final_name);

    let result = (|| -> Result<(), CatalogError> {
        let mut out = open_keyed(&tmp, key, true)?;
        out.pragma_update(None, "synchronous", "FULL")?;
        {
            let backup = rusqlite::backup::Backup::new(conn, &mut out)?;
            backup.run_to_completion(256, Duration::ZERO, None)?;
        }
        quick_check(&out)?;
        let v: u32 = out.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if v != from {
            return Err(fail(format!(
                "versão da cópia {v} difere da original {from}"
            )));
        }
        out.close().map_err(|(_, e)| CatalogError::from(e))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(match e {
            CatalogError::BackupFailed(m) => CatalogError::BackupFailed(m),
            other => fail(other.to_string()),
        });
    }
    panda_fs_windows::atomic::rename_no_replace(&tmp, &dest).map_err(|e| fail(e.to_string()))?;
    tracing::info!(from, to, "cópia pré-migração criada e verificada");
    Ok(dest)
}

/// Copia o catálogo `src_db` (chave `src_key`) para o arquivo **novo**
/// `dest_db`, cifrado com `dest_key`, e confere a cópia. Usado pela adoção
/// (fase Agente, ADR-025): o catálogo do usuário vai para o serviço sem que
/// a chave DPAPI de um saia da proteção do outro. Nunca sobrescreve.
pub fn copy_rekeyed(
    src_db: &Path,
    src_key: &CatalogKey,
    dest_db: &Path,
    dest_key: &CatalogKey,
) -> Result<(), CatalogError> {
    let fail = |m: String| CatalogError::BackupFailed(m);
    if dest_db.exists() {
        return Err(fail(format!("{} já existe", dest_db.display())));
    }
    let src = open_keyed(src_db, src_key, false)?;
    src.busy_timeout(BUSY_TIMEOUT)?;
    quick_check(&src)?;
    let from: u32 = src.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let name = dest_db
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dest_db.with_file_name(format!(".{name}.partial"));
    let result = (|| -> Result<(), CatalogError> {
        if tmp.exists() {
            return Err(fail(format!("{} já existe", tmp.display())));
        }
        let mut out = open_keyed(&tmp, dest_key, true)?;
        out.pragma_update(None, "synchronous", "FULL")?;
        {
            let backup = rusqlite::backup::Backup::new(&src, &mut out)?;
            backup.run_to_completion(256, Duration::ZERO, None)?;
        }
        quick_check(&out)?;
        let v: u32 = out.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if v != from {
            return Err(fail(format!(
                "versão da cópia {v} difere da original {from}"
            )));
        }
        out.close().map_err(|(_, e)| CatalogError::from(e))?;
        // Relê com a chave nova: a cópia só vale se abre.
        let check = open_keyed(&tmp, dest_key, false)?;
        quick_check(&check)?;
        drop(check);
        Ok(())
    })();
    drop(src);
    if let Err(e) = result {
        // Só o temporário que esta função criou.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    panda_fs_windows::atomic::rename_no_replace(&tmp, dest_db).map_err(|e| fail(e.to_string()))
}

/// Exporta o catálogo de `paths` (sob a trava do catálogo) para `dest_db`
/// cifrado com `dest_key`.
pub fn export_rekeyed(
    paths: &CatalogPaths,
    dest_db: &Path,
    dest_key: &CatalogKey,
) -> Result<(), CatalogError> {
    let _lock = panda_fs_windows::lock::acquire(&paths.lock, LOCK_TIMEOUT)?;
    if !paths.db.exists() {
        return Err(CatalogError::NotInitialized);
    }
    let key = panda_keystore::load(&paths.key)?;
    copy_rekeyed(&paths.db, &key, dest_db, dest_key)
}

/// Cria o catálogo de `paths` a partir de `src_db` (chave `src_key`), com
/// uma chave nova protegida para a conta atual. Recusa se já houver
/// catálogo ou chave em `paths`.
pub fn import_rekeyed(
    src_db: &Path,
    src_key: &CatalogKey,
    paths: &CatalogPaths,
) -> Result<(), CatalogError> {
    let _lock = panda_fs_windows::lock::acquire(&paths.lock, LOCK_TIMEOUT)?;
    if paths.db.exists() || paths.key.exists() {
        return Err(CatalogError::BackupFailed(
            "já existe um catálogo no destino; nada foi alterado".into(),
        ));
    }
    let key = panda_keystore::create_new(&paths.key)?;
    copy_rekeyed(src_db, src_key, &paths.db, &key)
}

#[cfg(test)]
mod tests;
