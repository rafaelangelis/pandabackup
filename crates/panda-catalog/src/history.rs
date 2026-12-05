//! Índice de versões por arquivo e linha do tempo (migração 0005, Fase 5).
//!
//! Só índice: as linhas são calculadas a partir dos manifests (que são a
//! verdade) e podem ser apagadas e refeitas a qualquer momento. Uma "linha
//! do tempo" é a sequência de snapshots da mesma pasta de origem; cada
//! snapshot guarda só o que mudou em relação ao anterior da mesma linha.

use crate::records::SnapshotStatus;
use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{Row, params};
use serde::Serialize;

/// O que aconteceu com um item num snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    /// Apareceu (ou voltou depois de excluído).
    Added,
    /// Conteúdo diferente.
    Modified,
    /// Mesmo conteúdo; datas ou atributos diferentes.
    Metadata,
    /// Chegou de outro caminho (mesmo ID de arquivo).
    Renamed,
    /// Saiu deste caminho para outro (mesmo ID de arquivo).
    MovedOut,
    /// Não existe mais na origem (snapshot feito com a pasta disponível).
    Deleted,
    /// Estava na origem mas não pôde ser copiado neste snapshot.
    NotCopied,
    /// Copiado de novo depois de "não copiado", igual à última versão
    /// guardada (não é versão nova, mas o item voltou a existir no backup).
    Returned,
}

impl ChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Metadata => "metadata",
            Self::Renamed => "renamed",
            Self::MovedOut => "moved_out",
            Self::Deleted => "deleted",
            Self::NotCopied => "not_copied",
            Self::Returned => "returned",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "added" => Self::Added,
            "modified" => Self::Modified,
            "metadata" => Self::Metadata,
            "renamed" => Self::Renamed,
            "moved_out" => Self::MovedOut,
            "deleted" => Self::Deleted,
            "not_copied" => Self::NotCopied,
            "returned" => Self::Returned,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "tipo de mudança desconhecido: {other}"
                )));
            }
        })
    }

    /// O item existe (com conteúdo) neste snapshot: é uma versão.
    pub const fn is_version(self) -> bool {
        matches!(
            self,
            Self::Added | Self::Modified | Self::Metadata | Self::Renamed
        )
    }

    /// O item existe no backup deste snapshot (versão ou volta sem mudança).
    pub const fn is_present(self) -> bool {
        self.is_version() || matches!(self, Self::Returned)
    }

    /// Texto para o usuário.
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Added => "criado",
            Self::Modified => "conteúdo alterado",
            Self::Metadata => "só datas/atributos alterados",
            Self::Renamed => "renomeado/movido para cá",
            Self::MovedOut => "renomeado/movido para outro lugar",
            Self::Deleted => "excluído",
            Self::NotCopied => "não copiado neste backup",
            Self::Returned => "copiado de novo, sem mudança",
        }
    }
}

/// Uma mudança, como o índice a guarda. Caminhos em UTF-16 com `\`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    #[serde(skip)]
    pub path: Vec<u16>,
    #[serde(skip)]
    pub path_key: Vec<u16>,
    pub change: ChangeKind,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub content_hash: Option<String>,
    /// FILETIME (UTC).
    pub created: Option<u64>,
    pub modified: Option<u64>,
    pub attributes: Option<u32>,
    pub file_id: Option<String>,
    #[serde(skip)]
    pub other_path: Option<Vec<u16>>,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

impl FileChange {
    pub fn path_text(&self) -> String {
        String::from_utf16_lossy(&self.path)
    }

    pub fn other_path_text(&self) -> Option<String> {
        self.other_path.as_deref().map(String::from_utf16_lossy)
    }
}

/// Snapshot visto pelo indexador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySnapshot {
    pub id: String,
    pub committed_at: Option<String>,
    pub status: SnapshotStatus,
    pub manifest_id: Option<String>,
    pub source_path: Option<String>,
    pub source_identity: Option<String>,
    pub source_label: Option<String>,
    /// `None` = ainda não indexado.
    pub state: Option<String>,
    pub line: Option<String>,
    pub previous: Option<String>,
}

/// Resultado da indexação de um snapshot.
#[derive(Debug, Clone, Copy)]
pub struct HistoryRecord<'a> {
    pub snapshot_id: &'a str,
    pub line: &'a str,
    pub previous: Option<&'a str>,
    pub source_identity: Option<&'a str>,
    pub source_label: Option<&'a str>,
}

/// Mudança com os dados do snapshot em que aconteceu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRow {
    pub snapshot_id: String,
    pub committed_at: String,
    pub status: SnapshotStatus,
    #[serde(flatten)]
    pub change: FileChange,
}

/// Uma linha do tempo (pasta de origem) de um repositório.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryLine {
    pub repository_id: String,
    pub line: String,
    /// Último caminho completo conhecido (só o catálogo o guarda).
    pub source_path: Option<String>,
    pub source_identity: Option<String>,
    pub source_label: Option<String>,
    pub snapshots: u64,
    pub first_at: String,
    pub last_at: String,
}

fn blob(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|u| u.to_le_bytes()).collect()
}

fn units(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

fn to_i64(v: Option<u64>) -> Option<i64> {
    v.and_then(|x| i64::try_from(x).ok())
}

fn to_u64(v: Option<i64>) -> Option<u64> {
    v.and_then(|x| u64::try_from(x).ok())
}

const CHANGE_COLUMNS: &str = "s.id, s.committed_at, s.status, c.path, c.path_key, c.change, c.is_dir, c.size, \
     c.content_hash, c.created, c.modified, c.attributes, c.file_id, c.other_path, c.reason, c.detail";

fn change_row(r: &Row<'_>) -> rusqlite::Result<(ChangeRow, String, String)> {
    let path: Vec<u8> = r.get(3)?;
    let key: Vec<u8> = r.get(4)?;
    let other: Option<Vec<u8>> = r.get(13)?;
    let attributes: Option<i64> = r.get(11)?;
    Ok((
        ChangeRow {
            snapshot_id: r.get(0)?,
            committed_at: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            status: SnapshotStatus::Pending, // substituído abaixo
            change: FileChange {
                path: units(&path),
                path_key: units(&key),
                change: ChangeKind::Added, // substituído abaixo
                is_dir: r.get::<_, i64>(6)? != 0,
                size: to_u64(r.get(7)?),
                content_hash: r.get(8)?,
                created: to_u64(r.get(9)?),
                modified: to_u64(r.get(10)?),
                attributes: attributes.and_then(|a| u32::try_from(a).ok()),
                file_id: r.get(12)?,
                other_path: other.as_deref().map(units),
                reason: r.get(14)?,
                detail: r.get(15)?,
            },
        },
        r.get(2)?,
        r.get(5)?,
    ))
}

fn finish_rows(rows: Vec<(ChangeRow, String, String)>) -> Result<Vec<ChangeRow>, CatalogError> {
    rows.into_iter()
        .map(|(mut row, status, change)| {
            row.status = SnapshotStatus::parse(&status)?;
            row.change.change = ChangeKind::parse(&change)?;
            Ok(row)
        })
        .collect()
}

impl Catalog {
    /// Snapshots concluídos ou degradados do repositório, do mais antigo ao
    /// mais recente (ordem da linha do tempo).
    pub fn history_snapshots(
        &self,
        repository_id: &str,
    ) -> Result<Vec<HistorySnapshot>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, committed_at, status, manifest_id, source_path, source_identity, source_label,
                    history_state, history_line, history_previous
             FROM snapshots
             WHERE repository_id = ?1 AND status IN ('committed', 'degraded') AND committed_at IS NOT NULL
             ORDER BY committed_at, id",
        )?;
        let rows = stmt
            .query_map([repository_id], |r| {
                Ok((
                    HistorySnapshot {
                        id: r.get(0)?,
                        committed_at: r.get(1)?,
                        status: SnapshotStatus::Pending,
                        manifest_id: r.get(3)?,
                        source_path: r.get(4)?,
                        source_identity: r.get(5)?,
                        source_label: r.get(6)?,
                        state: r.get(7)?,
                        line: r.get(8)?,
                        previous: r.get(9)?,
                    },
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(mut h, status)| {
                h.status = SnapshotStatus::parse(&status)?;
                Ok(h)
            })
            .collect()
    }

    /// Grava as mudanças de um snapshot e o marca como indexado, numa
    /// transação (refazer substitui o que havia).
    pub fn record_snapshot_history(
        &self,
        rec: &HistoryRecord<'_>,
        changes: &[FileChange],
    ) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM file_changes WHERE snapshot_id = ?1",
            [rec.snapshot_id],
        )?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO file_changes (snapshot_id, path, path_key, change, is_dir, size, content_hash,
                                           created, modified, attributes, file_id, other_path, reason, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for c in changes {
                ins.execute(params![
                    rec.snapshot_id,
                    blob(&c.path),
                    blob(&c.path_key),
                    c.change.as_str(),
                    i64::from(c.is_dir),
                    to_i64(c.size),
                    c.content_hash,
                    to_i64(c.created),
                    to_i64(c.modified),
                    c.attributes.map(i64::from),
                    c.file_id,
                    c.other_path.as_deref().map(blob),
                    c.reason,
                    c.detail
                        .as_ref()
                        .map(|d| d.chars().take(1024).collect::<String>()),
                ])?;
            }
        }
        let n = tx.execute(
            "UPDATE snapshots SET history_state = 'indexed', history_line = ?2, history_previous = ?3,
                    history_indexed_at = ?4,
                    source_identity = COALESCE(?5, source_identity),
                    source_label = COALESCE(?6, source_label)
             WHERE id = ?1",
            params![
                rec.snapshot_id,
                rec.line,
                rec.previous,
                now_utc(),
                rec.source_identity,
                rec.source_label
                    .map(|l| l.chars().take(1024).collect::<String>()),
            ],
        )?;
        if n != 1 {
            return Err(CatalogError::Sqlite(format!(
                "snapshot {} não está no catálogo",
                rec.snapshot_id
            )));
        }
        tx.commit()?;
        Ok(())
    }

    /// Manifest ilegível: o snapshot fica fora da linha do tempo (até um
    /// novo índice completo).
    pub fn mark_history_unreadable(&self, snapshot_id: &str) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM file_changes WHERE snapshot_id = ?1",
            [snapshot_id],
        )?;
        tx.execute(
            "UPDATE snapshots SET history_state = 'unreadable', history_line = NULL,
                    history_previous = NULL, history_indexed_at = ?2
             WHERE id = ?1",
            params![snapshot_id, now_utc()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Apaga todo o índice do repositório (será refeito dos manifests).
    pub fn clear_history(&self, repository_id: &str) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM file_changes WHERE snapshot_id IN
                (SELECT id FROM snapshots WHERE repository_id = ?1)",
            [repository_id],
        )?;
        tx.execute(
            "UPDATE snapshots SET history_state = NULL, history_line = NULL, history_previous = NULL,
                    history_indexed_at = NULL
             WHERE repository_id = ?1",
            [repository_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Linhas do tempo do repositório.
    pub fn history_lines(&self, repository_id: &str) -> Result<Vec<HistoryLine>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT history_line, COUNT(*), MIN(committed_at), MAX(committed_at)
             FROM snapshots
             WHERE repository_id = ?1 AND history_state = 'indexed'
             GROUP BY history_line ORDER BY MIN(committed_at)",
        )?;
        let lines = stmt
            .query_map([repository_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let latest = |col: &str, line: &str| -> Result<Option<String>, CatalogError> {
            Ok(self
                .conn
                .query_row(
                    &format!(
                        "SELECT {col} FROM snapshots
                         WHERE repository_id = ?1 AND history_line = ?2 AND {col} IS NOT NULL
                         ORDER BY committed_at DESC LIMIT 1"
                    ),
                    params![repository_id, line],
                    |r| r.get(0),
                )
                .ok())
        };
        let mut out = Vec::with_capacity(lines.len());
        for (line, count, first, last) in lines {
            out.push(HistoryLine {
                repository_id: repository_id.to_owned(),
                source_path: latest("source_path", &line)?,
                source_identity: latest("source_identity", &line)?,
                source_label: latest("source_label", &line)?,
                snapshots: u64::try_from(count).unwrap_or(0),
                first_at: first,
                last_at: last,
                line,
            });
        }
        Ok(out)
    }

    /// Todas as mudanças de um caminho (chave sem maiúsculas) numa linha,
    /// em ordem de tempo.
    pub fn changes_for_path(
        &self,
        repository_id: &str,
        line: &str,
        path_key: &[u16],
    ) -> Result<Vec<ChangeRow>, CatalogError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CHANGE_COLUMNS} FROM file_changes c JOIN snapshots s ON s.id = c.snapshot_id
             WHERE s.repository_id = ?1 AND s.history_line = ?2 AND c.path_key = ?3
             ORDER BY s.committed_at, s.id"
        ))?;
        let rows = stmt
            .query_map(params![repository_id, line, blob(path_key)], change_row)?
            .collect::<Result<Vec<_>, _>>()?;
        finish_rows(rows)
    }

    /// Mudanças de um item e de tudo dentro dele (`prefix` vazio = a linha
    /// inteira), entre `since` e `until` (UTC, inclusive), em ordem de
    /// tempo. No máximo `limit` linhas.
    pub fn changes_under(
        &self,
        repository_id: &str,
        line: &str,
        prefix_key: &[u16],
        since: Option<&str>,
        until: Option<&str>,
        limit: u32,
    ) -> Result<Vec<ChangeRow>, CatalogError> {
        let mut inside = prefix_key.to_vec();
        if !inside.is_empty() {
            inside.push(u16::from(b'\\'));
        }
        let inside = blob(&inside);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CHANGE_COLUMNS} FROM file_changes c JOIN snapshots s ON s.id = c.snapshot_id
             WHERE s.repository_id = ?1 AND s.history_line = ?2
               AND (c.path_key = ?3 OR substr(c.path_key, 1, ?4) = ?5)
               AND (?6 IS NULL OR s.committed_at >= ?6)
               AND (?7 IS NULL OR s.committed_at <= ?7)
             ORDER BY s.committed_at, s.id, c.path_key
             LIMIT ?8"
        ))?;
        let rows = stmt
            .query_map(
                params![
                    repository_id,
                    line,
                    blob(prefix_key),
                    i64::try_from(inside.len()).unwrap_or(i64::MAX),
                    inside,
                    since,
                    until,
                    limit
                ],
                change_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        finish_rows(rows)
    }
}
