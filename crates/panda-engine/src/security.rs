//! Alertas, congelamento e pausas (Fase 11).
//!
//! - Alerta de **atividade**: o monitor mede sinais num backup incremental
//!   ([`crate::activity`]); acima dos limites, o snapshot daquele ciclo fica
//!   gravado e marcado, a pasta é pausada e as exclusões do repositório
//!   congelam.
//! - Alerta de **repositório**: um snapshot que estava íntegro passa a ter
//!   problema (arquivo sumido ou alterado), achado na sincronização ao abrir
//!   o repositório ou na conferência de arquivos tocados (monitor).
//! - Resolver um alerta, descongelar e retomar uma pasta pausada por alerta
//!   exigem o repositório aberto (senha ou chave lembrada).

use crate::EngineError;
use crate::OpenedRepository;
use crate::activity::Assessment;
use panda_catalog::{
    AlertKind, AlertStatus, Catalog, Evidence, NewAlert, OpenedAlert, PauseReason, Signal,
};
use panda_repository::Repository;
use serde::Serialize;

fn err(code: &'static str, msg: impl Into<String>) -> EngineError {
    EngineError::Security(code, msg.into())
}

/// Recusa exclusões (marcar, aplicar regras, coletar) num repositório
/// congelado. Nada é marcado nem apagado.
pub fn refuse_if_frozen(catalog: &Catalog, repository_id: &str) -> Result<(), EngineError> {
    let f = catalog.freeze_state(repository_id)?;
    if !f.is_frozen() {
        return Ok(());
    }
    let mut why = Vec::new();
    if !f.open_alerts.is_empty() {
        why.push(format!(
            "{} alerta(s) aberto(s) ({}); confira com `seguranca status` e resolva com `seguranca resolver`",
            f.open_alerts.len(),
            f.open_alerts.join(", ")
        ));
    }
    if f.manual_since.is_some() {
        why.push("congelamento manual; desfaça com `seguranca descongelar`".into());
    }
    Err(err(
        "security.frozen",
        format!(
            "exclusões congeladas neste repositório: {}. Nada foi marcado nem apagado",
            why.join("; ")
        ),
    ))
}

/// Resumo gravado no alerta de atividade (só contagens; os caminhos vão
/// nas evidências).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActivitySummary<'a> {
    suspicious_files: u64,
    files_read: u64,
    files_gone: u64,
    type_mismatch: u64,
    text_random: u64,
    new_extension: Option<(&'a str, u64, u64)>,
    note_folders: u64,
    thresholds: crate::activity::Thresholds,
    reasons: &'a [String],
    /// Commit do snapshot-base: snapshots da pasta gravados entre ele e o
    /// do alerta também são suspeitos (ciclo que caiu antes do alerta).
    #[serde(skip_serializing_if = "Option::is_none")]
    base_committed_at: Option<&'a str>,
}

/// Abre o alerta de atividade, com a pausa da pasta e o fechamento do
/// ciclo do monitor (fila até `watermark`) na mesma transação.
/// `base_committed_at` = commit do snapshot-base do ciclo.
#[allow(clippy::too_many_arguments)]
pub fn record_activity_alert(
    catalog: &Catalog,
    repository_id: &str,
    folder_id: &str,
    folder_path: &str,
    snapshot_id: &str,
    base_committed_at: Option<&str>,
    watermark: Option<i64>,
    a: &Assessment,
) -> Result<OpenedAlert, EngineError> {
    let s = &a.signals;
    let summary = ActivitySummary {
        suspicious_files: a.suspicious_files,
        files_read: s.files_read,
        files_gone: s.files_gone,
        type_mismatch: s.type_mismatch,
        text_random: s.text_random,
        new_extension: s
            .new_extension
            .as_ref()
            .map(|g| (g.extension.as_str(), g.appended, g.unseen)),
        note_folders: s.note_folders,
        thresholds: a.thresholds,
        reasons: &a.reasons,
        base_committed_at,
    };
    let summary = serde_json::to_string(&summary)
        .map_err(|e| err("security.summary", format!("resumo do alerta: {e}")))?;
    let mut evidence = Vec::new();
    let mut add = |signal, list: &[crate::activity::Example]| {
        for e in list {
            evidence.push(Evidence {
                signal,
                item: e.path.clone(),
                detail: Some(e.detail.clone()),
            });
        }
    };
    add(Signal::TypeMismatch, &s.type_mismatch_examples);
    add(Signal::TextRandom, &s.text_random_examples);
    if let Some(g) = &s.new_extension {
        add(Signal::NewExtension, &g.examples);
    }
    if let Some(n) = &s.note_example {
        add(Signal::RansomNote, std::slice::from_ref(n));
    }
    let opened = catalog.open_alert(&NewAlert {
        repository_id,
        kind: AlertKind::Activity,
        folder_id: Some(folder_id),
        folder_path: Some(folder_path),
        snapshot_id: Some(snapshot_id),
        summary: &summary,
        evidence: &evidence,
        pause_folder: true,
        close_cycle: true,
        watermark,
    })?;
    tracing::warn!(
        alert = %opened.id,
        suspicious = a.suspicious_files,
        files_read = s.files_read,
        "atividade suspeita: pasta pausada e exclusões congeladas"
    );
    Ok(opened)
}

/// Abre (ou completa) o alerta de repositório. `damaged` = snapshots que
/// passaram a ter problema; `files` = arquivos do repositório alterados.
pub fn record_repository_alert(
    catalog: &Catalog,
    repository_id: &str,
    damaged: &[(String, String)],
    files: &[(String, String)],
) -> Result<Option<OpenedAlert>, EngineError> {
    if damaged.is_empty() && files.is_empty() {
        return Ok(None);
    }
    let evidence: Vec<Evidence> = damaged
        .iter()
        .map(|(id, d)| (Signal::RepositoryDamage, id, d))
        .chain(files.iter().map(|(n, d)| (Signal::RepositoryFile, n, d)))
        .map(|(signal, item, detail)| Evidence {
            signal,
            item: item.clone(),
            detail: Some(detail.chars().take(1024).collect()),
        })
        .collect();
    let summary = serde_json::json!({
        "damagedSnapshots": damaged.len(),
        "changedFiles": files.len(),
    })
    .to_string();
    let opened = catalog.open_alert(&NewAlert {
        repository_id,
        kind: AlertKind::Repository,
        folder_id: None,
        folder_path: None,
        snapshot_id: None,
        summary: &summary,
        evidence: &evidence,
        pause_folder: false,
        close_cycle: false,
        watermark: None,
    })?;
    tracing::warn!(
        alert = %opened.id,
        damaged = damaged.len(),
        files = files.len(),
        "arquivos do repositório sumiram ou mudaram: exclusões congeladas"
    );
    Ok(Some(opened))
}

/// Resolve um alerta aberto do repositório aberto em `opened`. Devolve as
/// pastas retomadas (falso positivo). Se esta abertura acabou de juntar
/// dano novo ao alerta, recusa: o usuário decide depois de ver.
pub fn resolve_alert(
    catalog: &Catalog,
    opened: &OpenedRepository,
    alert_id: &str,
    confirmed: bool,
) -> Result<Vec<String>, EngineError> {
    let repo = &opened.repo;
    let a = catalog.security_alert(alert_id)?.ok_or_else(|| {
        err(
            "security.alert_unknown",
            format!("alerta {alert_id} não existe"),
        )
    })?;
    if a.repository_id != repo.id() {
        return Err(err(
            "security.wrong_repository",
            "o alerta é de outro repositório; abra o repositório dele",
        ));
    }
    if opened.sync.alert_id.as_deref() == Some(alert_id) && !opened.sync.newly_damaged.is_empty() {
        return Err(err(
            "security.alert_changed",
            format!(
                "ao abrir o repositório agora, {} snapshot(s) passaram a ter problema e entraram neste alerta ({}); confira com `seguranca status` e decida de novo",
                opened.sync.newly_damaged.len(),
                opened.sync.newly_damaged.join(", ")
            ),
        ));
    }
    let status = if confirmed {
        AlertStatus::Confirmed
    } else {
        AlertStatus::FalsePositive
    };
    catalog.resolve_alert(alert_id, status)?.ok_or_else(|| {
        err(
            "security.alert_not_open",
            format!("o alerta {alert_id} já foi resolvido"),
        )
    })
}

/// Desliga o congelamento manual do repositório aberto em `repo`.
pub fn unfreeze(catalog: &Catalog, repo: &Repository) -> Result<bool, EngineError> {
    Ok(catalog.set_manual_freeze(repo.id(), false)?)
}

/// Retoma uma pasta pausada. Pausa manual: livre. Pausa por alerta: o
/// alerta precisa estar resolvido, e o repositório aberto (`repo`).
pub fn resume_folder(
    catalog: &Catalog,
    folder_id: &str,
    repo: Option<&Repository>,
) -> Result<bool, EngineError> {
    let Some(p) = catalog.folder_pause(folder_id)? else {
        return Ok(false);
    };
    if p.reason == PauseReason::Alert {
        let alert = match &p.alert_id {
            Some(id) => catalog.security_alert(id)?,
            None => None,
        };
        if alert
            .as_ref()
            .is_some_and(|a| a.status == AlertStatus::Open)
        {
            return Err(err(
                "security.alert_open",
                "a pasta foi pausada por um alerta ainda aberto; resolva-o primeiro com `seguranca resolver`",
            ));
        }
        let Some(repo) = repo else {
            return Err(err(
                "security.repository_required",
                "retomar depois de um alerta exige abrir o repositório (senha)",
            ));
        };
        let folder = catalog
            .monitored_folder(folder_id)?
            .ok_or_else(|| err("security.folder_unknown", "pasta não cadastrada"))?;
        if folder.repository_id != repo.id() {
            return Err(err(
                "security.wrong_repository",
                "a pasta grava em outro repositório; abra o repositório dela",
            ));
        }
    }
    // Só desfaz a pausa conferida acima (outra gravada nesse meio-tempo
    // fica).
    Ok(catalog.resume_folder(&p)?)
}
