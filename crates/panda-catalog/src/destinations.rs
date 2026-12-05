//! Destinos no catálogo (migração 0007): onde fica cada cópia do
//! repositório e como foi o último envio. O conteúdo da cópia é conferido
//! na própria cópia; esta tabela não decide sozinha o que existe lá.

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

/// Resultado do último envio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SendResult {
    /// Tudo enviado e conferido.
    Ok,
    /// Parte enviada (ex.: conexão caiu); o próximo envio continua.
    Partial,
    /// Nada mudou, ou erro que precisa de atenção.
    Failed,
}

impl SendResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "ok" => Self::Ok,
            "partial" => Self::Partial,
            "failed" => Self::Failed,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "resultado de envio desconhecido: {other}"
                )));
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationRecord {
    pub id: String,
    pub repository_id: String,
    pub kind: String,
    pub location: String,
    pub medium: String,
    pub created_at: String,
    pub last_attempt_at: Option<String>,
    pub last_result: Option<SendResult>,
    pub last_code: Option<String>,
    pub last_detail: Option<String>,
    pub last_success_at: Option<String>,
    pub snapshots_on_copy: Option<u64>,
}

const COLUMNS: &str = "id, repository_id, kind, location, medium, created_at, last_attempt_at,
    last_result, last_code, last_detail, last_success_at, snapshots_on_copy";

type RawRow = (DestinationRecord, Option<String>, Option<i64>);

fn from_row(r: &Row<'_>) -> rusqlite::Result<RawRow> {
    Ok((
        DestinationRecord {
            id: r.get(0)?,
            repository_id: r.get(1)?,
            kind: r.get(2)?,
            location: r.get(3)?,
            medium: r.get(4)?,
            created_at: r.get(5)?,
            last_attempt_at: r.get(6)?,
            last_result: None,
            last_code: r.get(8)?,
            last_detail: r.get(9)?,
            last_success_at: r.get(10)?,
            snapshots_on_copy: None,
        },
        r.get(7)?,
        r.get(11)?,
    ))
}

fn finish(raw: RawRow) -> Result<DestinationRecord, CatalogError> {
    let (mut d, result, count) = raw;
    d.last_result = result.as_deref().map(SendResult::parse).transpose()?;
    d.snapshots_on_copy = count
        .map(|n| u64::try_from(n).map_err(|_| CatalogError::Sqlite("contagem negativa".into())))
        .transpose()?;
    Ok(d)
}

/// Novo destino.
#[derive(Debug, Clone, Copy)]
pub struct NewDestination<'a> {
    pub repository_id: &'a str,
    pub kind: &'a str,
    pub location: &'a str,
    pub medium: &'a str,
}

impl Catalog {
    pub fn add_destination(
        &self,
        d: &NewDestination<'_>,
    ) -> Result<DestinationRecord, CatalogError> {
        let id = uuid::Uuid::new_v4().to_string();
        let r = self.conn.execute(
            "INSERT INTO destinations (id, repository_id, kind, location, medium, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, d.repository_id, d.kind, d.location, d.medium, now_utc()],
        );
        match r {
            Ok(_) => {}
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
                    && e.to_string().contains("UNIQUE") =>
            {
                return Err(CatalogError::Duplicate(
                    "este local já é destino de um repositório",
                ));
            }
            Err(e) => return Err(e.into()),
        }
        self.destination(&id)?
            .ok_or_else(|| CatalogError::Sqlite("destino recém-criado não encontrado".into()))
    }

    pub fn destination(&self, id: &str) -> Result<Option<DestinationRecord>, CatalogError> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM destinations WHERE id = ?1"),
                [id],
                from_row,
            )
            .optional()?
            .map(finish)
            .transpose()
    }

    /// Destinos (de um repositório, ou todos), na ordem de cadastro.
    pub fn destinations(
        &self,
        repository_id: Option<&str>,
    ) -> Result<Vec<DestinationRecord>, CatalogError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM destinations
             WHERE ?1 IS NULL OR repository_id = ?1
             ORDER BY created_at, id"
        ))?;
        let rows = stmt
            .query_map([repository_id], from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(finish).collect()
    }

    /// O local é destino cadastrado (sem diferenciar maiúsculas)?
    pub fn destination_at(
        &self,
        location: &str,
    ) -> Result<Option<DestinationRecord>, CatalogError> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM destinations WHERE location = ?1 COLLATE NOCASE"),
                [location],
                from_row,
            )
            .optional()?
            .map(finish)
            .transpose()
    }

    /// Remove só o cadastro (a cópia no destino não é tocada).
    pub fn remove_destination(&self, id: &str) -> Result<bool, CatalogError> {
        Ok(self
            .conn
            .execute("DELETE FROM destinations WHERE id = ?1", [id])?
            == 1)
    }

    /// Grava o resultado de um envio. `snapshots_on_copy` só em envio
    /// completo.
    pub fn record_send(
        &self,
        id: &str,
        result: SendResult,
        code: Option<&str>,
        detail: Option<&str>,
        snapshots_on_copy: Option<u64>,
    ) -> Result<(), CatalogError> {
        let now = now_utc();
        let detail = detail.map(|d| d.chars().take(1000).collect::<String>());
        let count = snapshots_on_copy
            .map(|n| {
                i64::try_from(n).map_err(|_| CatalogError::Sqlite("contagem grande demais".into()))
            })
            .transpose()?;
        let ok = result == SendResult::Ok;
        self.conn.execute(
            "UPDATE destinations SET last_attempt_at = ?2, last_result = ?3, last_code = ?4,
                 last_detail = ?5,
                 last_success_at = CASE WHEN ?6 THEN ?2 ELSE last_success_at END,
                 snapshots_on_copy = CASE WHEN ?6 THEN ?7 ELSE snapshots_on_copy END
             WHERE id = ?1",
            params![id, now, result.as_str(), code, detail, ok, count],
        )?;
        Ok(())
    }
}
