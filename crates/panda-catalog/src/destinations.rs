//! Destinos no catálogo (migrações 0007, 0008 e 0009): onde fica cada cópia do
//! repositório, como conectar (SFTP) e como foi o último envio. O conteúdo
//! da cópia é conferido na própria cópia; estas tabelas não decidem
//! sozinhas o que existe lá. Nenhum segredo fica aqui.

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

/// Como conectar a um destino SFTP (migração 0008). Sem segredos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpDetails {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub remote_path: String,
    pub host_key_algorithm: String,
    /// `SHA256:<base64>`.
    pub host_key_fingerprint: String,
    pub host_key_confirmed_at: String,
    /// `key` (chave SSH em `key_path`) ou `password`.
    pub auth: String,
    pub key_path: Option<String>,
}

/// Como conectar a um destino S3 (migração 0009). Sem segredos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct S3Details {
    /// `https://servidor[:porta]`.
    pub endpoint: String,
    pub bucket: String,
    /// Pasta dentro do bucket (`""` = raiz).
    pub prefix: String,
    pub region: String,
    /// `path` ou `virtual-host`.
    pub addressing: String,
    /// Identificador da chave de acesso (o segredo fica fora do catálogo).
    pub access_key_id: String,
}

/// Destino S3 imutável (Fase 11b): a trava provada no cadastro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationLock {
    /// Retenção mínima exigida de cada objeto enviado (dias).
    pub min_days: u32,
    /// `COMPLIANCE` ou `GOVERNANCE`.
    pub mode: String,
    /// A credencial do app consegue criar marca de exclusão.
    pub credential_can_delete: bool,
    /// Quando a trava foi provada (UTC, RFC 3339).
    pub proven_at: String,
    /// Menor data de retenção garantida para todos os arquivos da cópia
    /// (`None` = desconhecida).
    pub renewed_until: Option<String>,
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

    /// Cadastra um destino SFTP (destino + dados de conexão, juntos).
    /// `host_key_confirmed_at` do `s` é ignorado (agora).
    pub fn add_sftp_destination(
        &self,
        d: &NewDestination<'_>,
        s: &SftpDetails,
    ) -> Result<DestinationRecord, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let rec = self.add_destination(d)?;
        tx.execute(
            "INSERT INTO destination_sftp (destination_id, host, port, username, remote_path,
                 host_key_algorithm, host_key_fingerprint, host_key_confirmed_at, auth, key_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                rec.id,
                s.host,
                s.port,
                s.username,
                s.remote_path,
                s.host_key_algorithm,
                s.host_key_fingerprint,
                now_utc(),
                s.auth,
                s.key_path
            ],
        )?;
        tx.commit()?;
        Ok(rec)
    }

    /// Cadastra um destino S3 (destino + dados de conexão, juntos).
    pub fn add_s3_destination(
        &self,
        d: &NewDestination<'_>,
        s: &S3Details,
    ) -> Result<DestinationRecord, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let rec = self.add_destination(d)?;
        tx.execute(
            "INSERT INTO destination_s3 (destination_id, endpoint, bucket, prefix, region,
                 addressing, access_key_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.id,
                s.endpoint,
                s.bucket,
                s.prefix,
                s.region,
                s.addressing,
                s.access_key_id
            ],
        )?;
        tx.commit()?;
        Ok(rec)
    }

    /// Dados de conexão de um destino S3.
    pub fn s3_details(&self, id: &str) -> Result<Option<S3Details>, CatalogError> {
        Ok(self
            .conn
            .query_row(
                "SELECT endpoint, bucket, prefix, region, addressing, access_key_id
                 FROM destination_s3 WHERE destination_id = ?1",
                [id],
                |r| {
                    Ok(S3Details {
                        endpoint: r.get(0)?,
                        bucket: r.get(1)?,
                        prefix: r.get(2)?,
                        region: r.get(3)?,
                        addressing: r.get(4)?,
                        access_key_id: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// Liga (ou atualiza) a imutabilidade de um destino S3.
    pub fn set_destination_lock(
        &self,
        id: &str,
        lock: &DestinationLock,
    ) -> Result<(), CatalogError> {
        self.conn.execute(
            "INSERT INTO destination_lock (destination_id, min_days, mode,
                 credential_can_delete, proven_at, renewed_until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (destination_id) DO UPDATE SET
                 min_days = excluded.min_days, mode = excluded.mode,
                 credential_can_delete = excluded.credential_can_delete,
                 proven_at = excluded.proven_at,
                 renewed_until = excluded.renewed_until",
            params![
                id,
                lock.min_days,
                lock.mode,
                lock.credential_can_delete,
                lock.proven_at,
                lock.renewed_until
            ],
        )?;
        Ok(())
    }

    /// Trava de um destino imutável (`None` = destino comum).
    pub fn destination_lock(&self, id: &str) -> Result<Option<DestinationLock>, CatalogError> {
        Ok(self
            .conn
            .query_row(
                "SELECT min_days, mode, credential_can_delete, proven_at, renewed_until
                 FROM destination_lock WHERE destination_id = ?1",
                [id],
                |r| {
                    Ok(DestinationLock {
                        min_days: r.get(0)?,
                        mode: r.get(1)?,
                        credential_can_delete: r.get(2)?,
                        proven_at: r.get(3)?,
                        renewed_until: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Grava a menor data de retenção garantida da cópia de um destino
    /// imutável (depois de um envio ou de estender a trava).
    pub fn set_lock_renewed_until(&self, id: &str, until: &str) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE destination_lock SET renewed_until = ?2 WHERE destination_id = ?1",
            params![id, until],
        )?;
        Ok(())
    }

    /// Dados de conexão de um destino SFTP.
    pub fn sftp_details(&self, id: &str) -> Result<Option<SftpDetails>, CatalogError> {
        Ok(self
            .conn
            .query_row(
                "SELECT host, port, username, remote_path, host_key_algorithm,
                     host_key_fingerprint, host_key_confirmed_at, auth, key_path
                 FROM destination_sftp WHERE destination_id = ?1",
                [id],
                |r| {
                    Ok(SftpDetails {
                        host: r.get(0)?,
                        port: r.get(1)?,
                        username: r.get(2)?,
                        remote_path: r.get(3)?,
                        host_key_algorithm: r.get(4)?,
                        host_key_fingerprint: r.get(5)?,
                        host_key_confirmed_at: r.get(6)?,
                        auth: r.get(7)?,
                        key_path: r.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    /// Passa a confiar numa nova chave do servidor (troca confirmada pelo
    /// usuário).
    pub fn trust_host_key(
        &self,
        id: &str,
        algorithm: &str,
        fingerprint: &str,
    ) -> Result<bool, CatalogError> {
        Ok(self.conn.execute(
            "UPDATE destination_sftp SET host_key_algorithm = ?2, host_key_fingerprint = ?3,
                 host_key_confirmed_at = ?4
             WHERE destination_id = ?1",
            params![id, algorithm, fingerprint, now_utc()],
        )? == 1)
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

    /// Remove só o cadastro (a cópia no destino não é tocada). O estado das
    /// tarefas automáticas do destino sai junto.
    pub fn remove_destination(&self, id: &str) -> Result<bool, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM task_state WHERE target = ?1", [id])?;
        let n = tx.execute("DELETE FROM destinations WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(n == 1)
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
