//! Retenção e coleta de lixo (Fase 10).
//!
//! 1. **Regras** ([`evaluate`]): para cada pasta de origem (linha do
//!    tempo), quais snapshots ficam e por qual regra. O mais recente de cada
//!    pasta sempre fica; snapshot danificado (`degraded`) nunca é marcado
//!    pelas regras (a decisão é do usuário).
//! 2. **Marca** ([`apply`], [`forget`]): só no catálogo, com prazo
//!    (`eligible_at`). Até lá o snapshot continua inteiro no repositório,
//!    restaurável e enviado às cópias; [`unforget`] desfaz.
//! 3. **Coleta** ([`collect_garbage`]): sob o lock, apaga do repositório os
//!    snapshots com prazo vencido e o que nenhum outro usa; depois tira-os
//!    do catálogo e refaz os índices derivados.
//!
//! As cópias (destinos) não são podadas: elas continuam com tudo.

use crate::{ChunkIndexReport, EngineError, IndexReport, index_chunks, index_history};
use panda_catalog::{
    Catalog, NewRemoval, RemovalReason, RetentionPolicy, SnapshotRemoval, SnapshotStatus,
};
use panda_repository::{GcPlan, GcRun, Repository};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, Month, OffsetDateTime};

/// Por que um snapshot fica.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeepRule {
    /// O mais recente da pasta (sempre fica).
    Newest,
    /// O mais recente **íntegro** da pasta, quando o mais recente está
    /// danificado: a última cópia boa nunca sai pelas regras nem pela
    /// coleta.
    NewestIntact,
    /// Entre os últimos N.
    Last,
    /// O mais recente do seu dia (semana, mês, ano), entre os N mais
    /// recentes dias (semanas...) com snapshot.
    Daily,
    Weekly,
    Monthly,
    Yearly,
    /// Feito dentro dos últimos X dias.
    Within,
    /// Danificado: nunca marcado pelas regras.
    Degraded,
    /// Data ilegível: na dúvida, fica.
    UnknownDate,
    /// Data no futuro (relógio errado quando foi feito): fica e não entra
    /// na contagem, para não tomar o lugar dos backups de verdade.
    FutureDate,
    /// Gravado num ciclo com atividade suspeita (alerta aberto ou ataque
    /// confirmado, Fase 11): fica e não entra na contagem, para cópias
    /// cifradas não empurrarem os backups bons para fora.
    Suspect,
}

/// Datas até este tanto à frente do relógio ainda contam como normais.
pub const FUTURE_TOLERANCE: Duration = Duration::minutes(10);

/// Decisão das regras para um snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionDecision {
    pub snapshot_id: String,
    /// Linha do tempo (pasta de origem).
    pub line: String,
    pub source_label: Option<String>,
    pub committed_at: String,
    pub degraded: bool,
    /// Fica (alguma regra o mantém).
    pub keep: bool,
    pub rules: Vec<KeepRule>,
    /// Já marcado antes: a partir de quando pode ser removido.
    pub marked_until: Option<String>,
}

/// Um snapshot que as regras avaliam.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub line: String,
    pub source_label: Option<String>,
    pub committed_at: String,
    pub degraded: bool,
    /// De um alerta de atividade aberto ou confirmado (Fase 11).
    pub suspect: bool,
}

/// Formato de data/hora do catálogo. Falha (ano fora de 0000–9999) é
/// erro: nunca uma data inventada (um prazo errado poderia vencer antes).
pub fn utc_text(t: OffsetDateTime) -> Result<String, EngineError> {
    let fmt = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    t.to_offset(time::UtcOffset::UTC).format(&fmt).map_err(|e| {
        EngineError::Retention("retention.bad_time", format!("data/hora inválida: {e}"))
    })
}

fn parse_utc(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).ok()
}

/// Dia do calendário local do Windows (fuso e horário de verão daquela
/// data) de uma data/hora UTC do catálogo.
pub fn local_date(utc: &str) -> Option<Date> {
    let (y, m, d) = panda_fs_windows::localtime::utc_text_local_date(utc)?;
    let month = Month::try_from(u8::try_from(m).ok()?).ok()?;
    Date::from_calendar_date(i32::from(y), month, u8::try_from(d).ok()?).ok()
}

type BucketKey = (i32, u32);

fn bucket(rule: KeepRule, d: Date) -> BucketKey {
    match rule {
        KeepRule::Daily => (d.year(), u32::from(d.ordinal())),
        KeepRule::Weekly => {
            let (y, w, _) = d.to_iso_week_date();
            (y, u32::from(w))
        }
        KeepRule::Monthly => (d.year(), u32::from(u8::from(d.month()))),
        _ => (d.year(), 0),
    }
}

/// Aplica as regras. `local_date` converte a data UTC do catálogo no dia
/// local (testes passam uma conversão fixa). Cada linha é avaliada
/// separadamente; dentro dela, do mais recente para o mais antigo.
pub fn evaluate(
    policy: &RetentionPolicy,
    candidates: &[Candidate],
    now: OffsetDateTime,
    local_date: &dyn Fn(&str) -> Option<Date>,
) -> Vec<RetentionDecision> {
    let mut lines: BTreeMap<&str, Vec<&Candidate>> = BTreeMap::new();
    for c in candidates {
        lines.entry(c.line.as_str()).or_default().push(c);
    }
    let mut out = Vec::new();
    for (_, mut snaps) in lines {
        // Mais recente primeiro; data ilegível por último (fica de qualquer
        // jeito, por `UnknownDate`).
        snaps.sort_by(|a, b| {
            let (ta, tb) = (parse_utc(&a.committed_at), parse_utc(&b.committed_at));
            match (ta, tb) {
                (Some(x), Some(y)) => y.cmp(&x),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b.committed_at.cmp(&a.committed_at),
            }
            .then_with(|| b.id.cmp(&a.id))
        });
        let mut rules: Vec<Vec<KeepRule>> = vec![Vec::new(); snaps.len()];
        let future_limit = now + FUTURE_TOLERANCE;
        let future: Vec<bool> = snaps
            .iter()
            .map(|s| parse_utc(&s.committed_at).is_some_and(|t| t > future_limit))
            .collect();
        // O mais recente da pasta fica sempre, mesmo danificado; data no
        // futuro e snapshot suspeito não tomam o lugar dele.
        let newest = snaps
            .iter()
            .zip(&future)
            .position(|(s, f)| !f && !s.suspect)
            .unwrap_or(0);
        rules[newest].push(KeepRule::Newest);
        // Datas válidas dos que entram na contagem.
        let mut dated: Vec<(usize, OffsetDateTime, Date)> = Vec::new();
        let mut intact_seen = false;
        for (i, s) in snaps.iter().enumerate() {
            if s.suspect {
                if i != newest {
                    rules[i].push(KeepRule::Suspect);
                }
                if s.degraded {
                    rules[i].push(KeepRule::Degraded);
                }
                continue;
            }
            if future[i] {
                rules[i].push(KeepRule::FutureDate);
                if s.degraded {
                    rules[i].push(KeepRule::Degraded);
                }
                continue;
            }
            if s.degraded {
                rules[i].push(KeepRule::Degraded);
                continue;
            }
            match (parse_utc(&s.committed_at), local_date(&s.committed_at)) {
                (Some(t), Some(d)) => {
                    if !intact_seen {
                        intact_seen = true;
                        if i != newest {
                            rules[i].push(KeepRule::NewestIntact);
                        }
                    }
                    dated.push((i, t, d));
                }
                _ => rules[i].push(KeepRule::UnknownDate),
            }
        }
        if let Some(n) = policy.keep_last {
            for (i, _, _) in dated.iter().take(n as usize) {
                rules[*i].push(KeepRule::Last);
            }
        }
        for (rule, count) in [
            (KeepRule::Daily, policy.keep_daily),
            (KeepRule::Weekly, policy.keep_weekly),
            (KeepRule::Monthly, policy.keep_monthly),
            (KeepRule::Yearly, policy.keep_yearly),
        ] {
            let Some(n) = count else { continue };
            let mut last: Option<BucketKey> = None;
            let mut kept = 0;
            for (i, _, d) in &dated {
                if kept >= n {
                    break;
                }
                let key = bucket(rule, *d);
                if last != Some(key) {
                    rules[*i].push(rule);
                    last = Some(key);
                    kept += 1;
                }
            }
        }
        if let Some(days) = policy.keep_within_days {
            let limit = now - Duration::days(i64::from(days));
            for (i, t, _) in &dated {
                if *t >= limit {
                    rules[*i].push(KeepRule::Within);
                }
            }
        }
        for (s, r) in snaps.iter().zip(rules) {
            out.push(RetentionDecision {
                snapshot_id: s.id.clone(),
                line: s.line.clone(),
                source_label: s.source_label.clone(),
                committed_at: s.committed_at.clone(),
                degraded: s.degraded,
                keep: !r.is_empty(),
                rules: r,
                marked_until: None,
            });
        }
    }
    out
}

/// Snapshots do repositório no catálogo (concluídos ou danificados), com a
/// linha do tempo do índice de versões. Sem linha (manifest ilegível ou
/// índice incompleto) o snapshot vira uma linha só dele: é o mais recente
/// dela e fica.
fn candidates(catalog: &Catalog, repository_id: &str) -> Result<Vec<Candidate>, EngineError> {
    let suspect = catalog.suspect_snapshots(repository_id)?;
    Ok(catalog
        .history_snapshots(repository_id)?
        .into_iter()
        .filter_map(|h| {
            let committed_at = h.committed_at?;
            Some(Candidate {
                line: h.line.unwrap_or_else(|| format!("snap:{}", h.id)),
                suspect: suspect.contains(&h.id),
                id: h.id,
                source_label: h.source_label,
                committed_at,
                degraded: h.status == SnapshotStatus::Degraded,
            })
        })
        .collect())
}

/// Efeito de remover um conjunto de snapshots (simulação lendo os
/// manifests; nada é apagado).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalEffect {
    /// Snapshots que sairiam / que ficariam.
    pub snapshots_removed: u64,
    pub snapshots_remaining: u64,
    /// Arquivos que seriam apagados e o espaço que liberariam (tamanho real
    /// no disco), incluindo sobras de backups interrompidos.
    pub objects: u64,
    pub object_bytes: u64,
    pub manifests: u64,
    pub manifest_bytes: u64,
    /// Motivos para a coleta não poder ser feita agora.
    pub blocked: Vec<String>,
}

impl RemovalEffect {
    fn from_plan(p: &GcPlan) -> Self {
        Self {
            snapshots_removed: p.forgotten_snapshots,
            snapshots_remaining: p.snapshots,
            objects: p.orphan_objects.len() as u64,
            object_bytes: p.orphan_object_bytes,
            manifests: p.orphan_manifests.len() as u64,
            manifest_bytes: p.orphan_manifests.iter().map(|m| m.bytes).sum(),
            blocked: p.blocked.clone(),
        }
    }
}

/// Prévia das regras: nada é marcado.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPreview {
    pub policy: RetentionPolicy,
    pub decisions: Vec<RetentionDecision>,
    /// Seriam marcados agora (ainda sem marca).
    pub to_mark: Vec<String>,
    /// Já marcados antes (ainda no repositório).
    pub pending: Vec<SnapshotRemoval>,
    /// Efeito de remover os que seriam marcados e os já marcados.
    pub effect: RemovalEffect,
}

fn stored_policy(catalog: &Catalog, repository_id: &str) -> Result<RetentionPolicy, EngineError> {
    let policy = catalog.retention_policy(repository_id)?;
    match policy {
        Some(p) if p.has_rules() => Ok(p),
        _ => Err(EngineError::Retention(
            "retention.no_rules",
            "este repositório não tem regras de retenção; defina-as antes (nada foi marcado)"
                .into(),
        )),
    }
}

/// Prévia: o que as regras gravadas mantêm e o que marcariam.
pub fn preview(
    catalog: &Catalog,
    repo: &Repository,
    now: OffsetDateTime,
) -> Result<RetentionPreview, EngineError> {
    let policy = stored_policy(catalog, repo.id())?;
    preview_with(catalog, repo, &policy, now)
}

/// Como [`preview`], com regras dadas (ainda não gravadas).
pub fn preview_with(
    catalog: &Catalog,
    repo: &Repository,
    policy: &RetentionPolicy,
    now: OffsetDateTime,
) -> Result<RetentionPreview, EngineError> {
    let pending = catalog.pending_removals(repo.id())?;
    let marked: HashMap<&str, &str> = pending
        .iter()
        .map(|r| (r.snapshot_id.as_str(), r.eligible_at.as_str()))
        .collect();
    let mut decisions = evaluate(policy, &candidates(catalog, repo.id())?, now, &local_date);
    let mut to_mark = Vec::new();
    for d in &mut decisions {
        d.marked_until = marked.get(d.snapshot_id.as_str()).map(|s| (*s).to_owned());
        if !d.keep && d.marked_until.is_none() {
            to_mark.push(d.snapshot_id.clone());
        }
    }
    let mut forget: Vec<String> = to_mark.clone();
    forget.extend(pending.iter().map(|r| r.snapshot_id.clone()));
    let plan = repo.gc_simulate_forgetting(&forget)?;
    Ok(RetentionPreview {
        policy: *policy,
        decisions,
        to_mark,
        pending,
        effect: RemovalEffect::from_plan(&plan),
    })
}

fn eligible_at(now: OffsetDateTime, safety_days: u32) -> Result<String, EngineError> {
    utc_text(now + Duration::days(i64::from(safety_days.max(1))))
}

/// Resultado de uma marcação.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marked {
    /// Marcados agora.
    pub marked: Vec<String>,
    /// A partir de quando a coleta pode removê-los.
    pub eligible_at: String,
    pub preview: RetentionPreview,
}

/// Marca o que as regras gravadas não mantêm.
pub fn apply(
    catalog: &Catalog,
    repo: &Repository,
    now: OffsetDateTime,
) -> Result<Marked, EngineError> {
    crate::security::refuse_if_frozen(catalog, repo.id())?;
    let policy = stored_policy(catalog, repo.id())?;
    let preview = preview_with(catalog, repo, &policy, now)?;
    let marked_at = utc_text(now)?;
    let until = eligible_at(now, policy.safety_days)?;
    let marks: Vec<NewRemoval<'_>> = preview
        .to_mark
        .iter()
        .map(|id| NewRemoval {
            snapshot_id: id,
            reason: RemovalReason::Policy,
            marked_at: &marked_at,
            eligible_at: &until,
        })
        .collect();
    catalog.mark_for_removal(repo.id(), &marks)?;
    catalog.record_audit(
        "retention.marked",
        true,
        Some(&format!(
            "regras: {} snapshot(s) marcados, removíveis a partir de {until}",
            marks.len()
        )),
    )?;
    Ok(Marked {
        marked: preview.to_mark.clone(),
        eligible_at: until,
        preview,
    })
}

/// Período de segurança em vigor (o gravado, ou o padrão).
pub fn safety_days(catalog: &Catalog, repository_id: &str) -> Result<u32, EngineError> {
    Ok(catalog
        .retention_policy(repository_id)?
        .map_or(panda_catalog::DEFAULT_SAFETY_DAYS, |p| p.safety_days))
}

/// Marca um snapshot pelo nome. O mais recente de uma pasta só com
/// `include_newest`. Já marcado: nada muda (o prazo antigo vale).
pub fn forget(
    catalog: &Catalog,
    repo: &Repository,
    snapshot_id: &str,
    include_newest: bool,
    now: OffsetDateTime,
) -> Result<Marked, EngineError> {
    crate::security::refuse_if_frozen(catalog, repo.id())?;
    let all = candidates(catalog, repo.id())?;
    let Some(target) = all.iter().find(|c| c.id == snapshot_id) else {
        return Err(EngineError::Retention(
            "retention.unknown_snapshot",
            format!("o snapshot {snapshot_id} não é um snapshot concluído deste repositório"),
        ));
    };
    // Confere no próprio repositório (o catálogo é só índice).
    repo.read_commit(snapshot_id)?;
    // Mesmo critério das regras.
    let line: Vec<Candidate> = all
        .iter()
        .filter(|c| c.line == target.line)
        .cloned()
        .collect();
    let protection = evaluate(&RetentionPolicy::default(), &line, now, &local_date)
        .into_iter()
        .find(|d| d.snapshot_id == snapshot_id)
        .map(|d| d.rules)
        .unwrap_or_default();
    if protection.contains(&KeepRule::NewestIntact) {
        return Err(EngineError::Retention(
            "retention.last_intact_of_folder",
            format!(
                "o snapshot {snapshot_id} é o último íntegro da sua pasta de origem (o mais recente está danificado); resolva o danificado antes (nada foi marcado)"
            ),
        ));
    }
    let newest = protection.contains(&KeepRule::Newest);
    if newest && !include_newest {
        return Err(EngineError::Retention(
            "retention.newest_of_folder",
            format!(
                "o snapshot {snapshot_id} é o mais recente da sua pasta de origem; para marcá-lo mesmo assim, use --incluir-mais-recente"
            ),
        ));
    }
    let marked_at = utc_text(now)?;
    let until = eligible_at(now, safety_days(catalog, repo.id())?)?;
    let n = catalog.mark_for_removal(
        repo.id(),
        &[NewRemoval {
            snapshot_id,
            reason: RemovalReason::Manual,
            marked_at: &marked_at,
            eligible_at: &until,
        }],
    )?;
    let pending = catalog.pending_removals(repo.id())?;
    let until = pending
        .iter()
        .find(|r| r.snapshot_id == snapshot_id)
        .map_or(until, |r| r.eligible_at.clone());
    if n > 0 {
        catalog.record_audit(
            "retention.forgotten",
            true,
            Some(&format!(
                "snapshot {snapshot_id} marcado, removível a partir de {until}"
            )),
        )?;
    }
    let forget_ids: Vec<String> = pending.iter().map(|r| r.snapshot_id.clone()).collect();
    let plan = repo.gc_simulate_forgetting(&forget_ids)?;
    Ok(Marked {
        marked: if n > 0 {
            vec![snapshot_id.to_owned()]
        } else {
            Vec::new()
        },
        eligible_at: until,
        preview: RetentionPreview {
            policy: catalog.retention_policy(repo.id())?.unwrap_or_default(),
            decisions: Vec::new(),
            to_mark: Vec::new(),
            pending,
            effect: RemovalEffect::from_plan(&plan),
        },
    })
}

/// Desfaz a marca de um snapshot ainda não removido. Precisa do
/// repositório aberto: com o lock, nenhuma coleta roda ao mesmo tempo, e a
/// marca só é desfeita se o snapshot ainda existe nele.
pub fn unforget(
    catalog: &Catalog,
    repo: &Repository,
    snapshot_id: &str,
) -> Result<(), EngineError> {
    let removed = catalog
        .removals(repo.id())?
        .into_iter()
        .any(|r| r.snapshot_id == snapshot_id && r.removed_at.is_some());
    let gone = match repo.read_commit(snapshot_id) {
        Ok(_) => false,
        Err(e) if e.code() == "repo.snapshot_not_found" => true,
        Err(e) => return Err(e.into()),
    };
    if removed || gone {
        return Err(EngineError::Retention(
            "retention.already_removed",
            format!(
                "o snapshot {snapshot_id} não existe mais no repositório; a marca não pode ser desfeita"
            ),
        ));
    }
    if !catalog.unmark_removal(repo.id(), snapshot_id)? {
        return Err(EngineError::Retention(
            "retention.not_marked",
            format!("o snapshot {snapshot_id} não está marcado"),
        ));
    }
    catalog.record_audit(
        "retention.unforgotten",
        true,
        Some(&format!("marca do snapshot {snapshot_id} desfeita")),
    )?;
    Ok(())
}

/// A pasta aberta pode ser uma cópia? Se esta abertura mudou o local
/// registrado e o local antigo ainda tem o mesmo repositório, um dos dois é
/// cópia (ex.: disco da cópia montado em outra letra): a coleta não roda,
/// porque podaria a cópia.
fn refuse_two_places(opened: &crate::OpenedRepository) -> Result<(), EngineError> {
    let Some(old) = &opened.moved_from else {
        return Ok(());
    };
    let same = Repository::probe(std::path::Path::new(old))
        .is_ok_and(|h| h.repository_id == opened.repo.id());
    if same {
        return Err(EngineError::Retention(
            "retention.repository_in_two_places",
            format!(
                "este repositório também existe em {old}; uma das pastas é cópia da outra. A coleta de lixo não foi feita (nada foi apagado). Rode-a na pasta do repositório principal"
            ),
        ));
    }
    Ok(())
}

/// Marcas vencidas que a coleta segura: o snapshot hoje é protegido (o
/// último íntegro da pasta, ou o mais recente e marcado pelas regras).
/// Ficam marcadas; saem quando deixarem de ser protegidas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldMark {
    pub snapshot_id: String,
    pub rule: KeepRule,
}

/// Separa das marcas vencidas as que hoje são protegidas.
fn hold_protected(
    catalog: &Catalog,
    repository_id: &str,
    pending: &[SnapshotRemoval],
    due_ids: Vec<String>,
    now: OffsetDateTime,
) -> Result<(Vec<String>, Vec<HeldMark>), EngineError> {
    let decisions = evaluate(
        &RetentionPolicy::default(),
        &candidates(catalog, repository_id)?,
        now,
        &local_date,
    );
    let rules: HashMap<&str, &[KeepRule]> = decisions
        .iter()
        .map(|d| (d.snapshot_id.as_str(), d.rules.as_slice()))
        .collect();
    let reason: HashMap<&str, RemovalReason> = pending
        .iter()
        .map(|r| (r.snapshot_id.as_str(), r.reason))
        .collect();
    let mut go = Vec::new();
    let mut held = Vec::new();
    for id in due_ids {
        let r = rules.get(id.as_str()).copied().unwrap_or(&[]);
        let rule = if r.contains(&KeepRule::NewestIntact) {
            Some(KeepRule::NewestIntact)
        } else if r.contains(&KeepRule::Newest)
            && reason.get(id.as_str()) == Some(&RemovalReason::Policy)
        {
            // Pedido manual do mais recente (--incluir-mais-recente) vale.
            Some(KeepRule::Newest)
        } else {
            None
        };
        match rule {
            Some(rule) => held.push(HeldMark {
                snapshot_id: id,
                rule,
            }),
            None => go.push(id),
        }
    }
    Ok((go, held))
}

/// Marcas com prazo vencido em `now`.
fn due(pending: &[SnapshotRemoval], now: OffsetDateTime) -> (Vec<String>, Option<String>) {
    let mut ids = Vec::new();
    let mut next: Option<String> = None;
    for r in pending {
        match parse_utc(&r.eligible_at) {
            Some(t) if t <= now => ids.push(r.snapshot_id.clone()),
            _ => {
                if next.as_ref().is_none_or(|n| r.eligible_at < *n) {
                    next = Some(r.eligible_at.clone());
                }
            }
        }
    }
    (ids, next)
}

/// Prévia da coleta: o que ela apagaria agora (marcas vencidas e sobras).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcPreview {
    /// Marcas vencidas: estes snapshots sairiam.
    pub due: Vec<String>,
    /// Marcas ainda no prazo (não saem) e o prazo mais próximo.
    pub waiting: u32,
    pub next_eligible_at: Option<String>,
    /// Vencidas, mas seguras porque hoje o snapshot é protegido.
    pub held: Vec<HeldMark>,
    /// No nível de cima do JSON, como o `repo gc --simular` das fases
    /// anteriores (scripts continuam lendo `orphanObjects` etc.).
    #[serde(flatten)]
    pub plan: GcPlan,
}

pub fn gc_preview(
    catalog: &Catalog,
    repo: &Repository,
    now: OffsetDateTime,
) -> Result<GcPreview, EngineError> {
    let pending = catalog.pending_removals(repo.id())?;
    let (due_ids, next) = due(&pending, now);
    let waiting = u32::try_from(pending.len() - due_ids.len()).unwrap_or(u32::MAX);
    let (due_ids, held) = hold_protected(catalog, repo.id(), &pending, due_ids, now)?;
    let plan = repo.gc_simulate_forgetting(&due_ids)?;
    Ok(GcPreview {
        waiting,
        due: due_ids,
        next_eligible_at: next,
        held,
        plan,
    })
}

/// Resultado de uma coleta de lixo.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcReport {
    pub run: GcRun,
    /// Marcas ainda no prazo (não saíram) e o prazo mais próximo.
    pub waiting: u32,
    pub next_eligible_at: Option<String>,
    /// Vencidas, mas seguras porque hoje o snapshot é protegido.
    pub held: Vec<HeldMark>,
    /// Reconstrução da história e do índice de pedaços. `None` com
    /// `reindex_error` = a coleta foi feita, mas a reconstrução falhou; ela
    /// é refeita na próxima abertura do repositório.
    pub history: Option<IndexReport>,
    pub chunks: Option<ChunkIndexReport>,
    pub reindex_error: Option<String>,
}

/// Coleta de lixo: remove os snapshots com marca vencida e tudo o que
/// nenhum outro usa (inclusive sobras de backups interrompidos). Precisa do
/// repositório aberto (lock).
pub fn collect_garbage(
    catalog: &Catalog,
    opened: &mut crate::OpenedRepository,
    now: OffsetDateTime,
) -> Result<GcReport, EngineError> {
    refuse_two_places(opened)?;
    // Congelado (alerta aberto ou pedido): nem as sobras saem. Um commit
    // apagado por um ataque deixa os dados dele como "sobra".
    crate::security::refuse_if_frozen(catalog, opened.repo.id())?;
    let repo = &mut opened.repo;
    let pending = catalog.pending_removals(repo.id())?;
    let (due_ids, next) = due(&pending, now);
    let waiting = u32::try_from(pending.len() - due_ids.len()).unwrap_or(u32::MAX);
    let (due_ids, held) = hold_protected(catalog, repo.id(), &pending, due_ids, now)?;
    if !held.is_empty() {
        catalog.record_audit(
            "retention.held",
            true,
            Some(&format!(
                "{} marca(s) vencida(s) seguras: o snapshot hoje é protegido",
                held.len()
            )),
        )?;
    }
    let run = match repo.collect_garbage(&due_ids) {
        Ok(r) => r,
        Err(e) => {
            // Interrompida depois de apagar commits: o catálogo registra
            // já o que saiu (a abertura seguinte também o faria).
            let mut detail = e.to_string();
            if let panda_repository::RepoError::GcInterrupted { removed, .. } = &e
                && !removed.is_empty()
            {
                if let Err(ce) = catalog.finish_removals(repo.id(), removed, &utc_text(now)?) {
                    detail.push_str(&format!(
                        "; catálogo não atualizado agora ({ce}), será na próxima abertura"
                    ));
                }
                detail.push_str(&format!("; removidos: {}", removed.join(", ")));
            }
            catalog.record_audit("repository.gc", false, Some(&detail))?;
            return Err(e.into());
        }
    };
    let gone: Vec<String> = run
        .removed_snapshots
        .iter()
        .chain(&run.already_absent)
        .cloned()
        .collect();
    let known: HashSet<String> = pending.iter().map(|r| r.snapshot_id.clone()).collect();
    debug_assert!(gone.iter().all(|g| known.contains(g)));
    // Se isto falhar, os commits já saíram: a próxima abertura conclui
    // (sincronização vê commit ausente com marca → removido).
    catalog.finish_removals(repo.id(), &gone, &utc_text(now)?)?;
    catalog.record_audit(
        "repository.gc",
        true,
        Some(&format!(
            "snapshots removidos={} objetos={} ({} bytes) manifests={} restantes={} reempacotados={} ({} bytes novos)",
            gone.len(),
            run.deleted_objects,
            run.deleted_object_bytes,
            run.deleted_manifests,
            run.remaining_snapshots,
            run.repacked_packs,
            run.repacked_bytes
        )),
    )?;
    // A coleta já está feita e registrada: uma falha aqui não a desfaz nem
    // vira erro dela (a abertura seguinte refaz os índices).
    let reindex =
        index_history(catalog, repo).and_then(|h| index_chunks(catalog, repo).map(|c| (h, c)));
    let (history, chunks, reindex_error) = match reindex {
        Ok((h, c)) => (Some(h), Some(c), None),
        Err(e) => {
            tracing::warn!(code = e.code(), "índices não refeitos após a coleta");
            (None, None, Some(format!("{}: {e}", e.code())))
        }
    };
    Ok(GcReport {
        waiting,
        next_eligible_at: next,
        held,
        run,
        history,
        chunks,
        reindex_error,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn utc_date(s: &str) -> Option<Date> {
        parse_utc(s).map(OffsetDateTime::date)
    }

    fn cand(id: &str, line: &str, at: &str) -> Candidate {
        Candidate {
            id: id.into(),
            line: line.into(),
            source_label: None,
            committed_at: at.into(),
            degraded: false,
            suspect: false,
        }
    }

    fn now() -> OffsetDateTime {
        parse_utc("2026-12-31T22:00:00.000000Z").unwrap()
    }

    fn kept(ds: &[RetentionDecision]) -> Vec<&str> {
        let mut v: Vec<&str> = ds
            .iter()
            .filter(|d| d.keep)
            .map(|d| d.snapshot_id.as_str())
            .collect();
        v.sort_unstable();
        v
    }

    /// Um snapshot por dia, de 1º de janeiro a 31 de dezembro de 2026, às
    /// 10h e às 22h (dois por dia).
    fn year() -> Vec<Candidate> {
        let mut v = Vec::new();
        let mut d = Date::from_calendar_date(2026, Month::January, 1).unwrap();
        while d.year() == 2026 {
            for h in ["10", "22"] {
                let at = format!("{d}T{h}:00:00.000000Z");
                v.push(cand(&format!("{d}-{h}"), "L", &at));
            }
            d = d.next_day().unwrap();
        }
        v
    }

    #[test]
    fn without_rules_only_the_newest_of_each_folder_stays() {
        let cs = vec![
            cand("a1", "A", "2026-01-01T00:00:00.000000Z"),
            cand("a2", "A", "2026-01-02T00:00:00.000000Z"),
            cand("b1", "B", "2026-01-01T00:00:00.000000Z"),
        ];
        let ds = evaluate(&RetentionPolicy::default(), &cs, now(), &utc_date);
        assert_eq!(kept(&ds), vec!["a2", "b1"]);
        assert!(
            ds.iter()
                .filter(|d| d.keep)
                .all(|d| d.rules == vec![KeepRule::Newest])
        );
    }

    #[test]
    fn keep_last_counts_per_folder() {
        let mut cs = year();
        cs.push(cand("outra", "M", "2020-01-01T00:00:00.000000Z"));
        let p = RetentionPolicy {
            keep_last: Some(3),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &cs, now(), &utc_date);
        assert_eq!(
            kept(&ds),
            vec!["2026-12-30-22", "2026-12-31-10", "2026-12-31-22", "outra"]
        );
    }

    #[test]
    fn calendar_rules_keep_the_newest_of_each_period() {
        let p = RetentionPolicy {
            keep_daily: Some(3),
            keep_weekly: Some(2),
            keep_monthly: Some(2),
            keep_yearly: Some(5),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &year(), now(), &utc_date);
        let by_id: HashMap<&str, &RetentionDecision> =
            ds.iter().map(|d| (d.snapshot_id.as_str(), d)).collect();
        // Dias: o das 22h dos três últimos dias.
        for id in ["2026-12-31-22", "2026-12-30-22", "2026-12-29-22"] {
            assert!(by_id[id].rules.contains(&KeepRule::Daily), "{id}");
        }
        assert!(!by_id["2026-12-31-10"].keep);
        // Semanas ISO: 2026-12-31 é quinta da semana 53; a anterior termina
        // no domingo 2026-12-27.
        assert!(by_id["2026-12-31-22"].rules.contains(&KeepRule::Weekly));
        assert!(by_id["2026-12-27-22"].rules.contains(&KeepRule::Weekly));
        // Meses: último de dezembro e último de novembro.
        assert!(by_id["2026-11-30-22"].rules.contains(&KeepRule::Monthly));
        // Ano: só um ano com snapshots → só o mais recente.
        assert_eq!(
            ds.iter()
                .filter(|d| d.rules.contains(&KeepRule::Yearly))
                .count(),
            1
        );
        assert_eq!(
            kept(&ds),
            vec![
                "2026-11-30-22",
                "2026-12-27-22",
                "2026-12-29-22",
                "2026-12-30-22",
                "2026-12-31-22"
            ]
        );
    }

    #[test]
    fn calendar_rules_use_the_local_day_given() {
        // 23h UTC do dia 1 é dia 2 num fuso +2: os dois caem no mesmo dia
        // local e só o mais recente fica pela regra diária.
        let cs = vec![
            cand("x", "L", "2026-06-01T23:00:00.000000Z"),
            cand("y", "L", "2026-06-02T08:00:00.000000Z"),
        ];
        let p = RetentionPolicy {
            keep_daily: Some(5),
            ..RetentionPolicy::default()
        };
        let plus2 = |s: &str| parse_utc(s).map(|t| (t + Duration::hours(2)).date());
        assert_eq!(kept(&evaluate(&p, &cs, now(), &plus2)), vec!["y"]);
        assert_eq!(kept(&evaluate(&p, &cs, now(), &utc_date)), vec!["x", "y"]);
    }

    #[test]
    fn within_keeps_everything_recent_and_the_future() {
        let p = RetentionPolicy {
            keep_within_days: Some(10),
            ..RetentionPolicy::default()
        };
        let mut cs = year();
        cs.push(cand("futuro", "L", "2027-03-01T00:00:00.000000Z"));
        let ds = evaluate(&p, &cs, now(), &utc_date);
        let k = kept(&ds);
        // 21/12 22h em diante: 21/12 22h ... 31/12 22h (21 snapshots) + o do
        // futuro (fica por `FutureDate`).
        assert_eq!(k.len(), 22, "{k:?}");
        assert!(k.contains(&"2026-12-21-22") && !k.contains(&"2026-12-21-10"));
    }

    #[test]
    fn damaged_and_undated_snapshots_are_never_marked_nor_counted() {
        let mut cs = vec![
            cand("velho", "L", "2026-01-01T00:00:00.000000Z"),
            cand("meio", "L", "2026-02-01T00:00:00.000000Z"),
            cand("sem-data", "L", "ontem"),
            cand("novo", "L", "2026-03-01T00:00:00.000000Z"),
        ];
        cs[1].degraded = true;
        let p = RetentionPolicy {
            keep_last: Some(2),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &cs, now(), &utc_date);
        let by_id: HashMap<&str, &RetentionDecision> =
            ds.iter().map(|d| (d.snapshot_id.as_str(), d)).collect();
        assert_eq!(by_id["meio"].rules, vec![KeepRule::Degraded]);
        assert!(by_id["sem-data"].keep);
        // O danificado não ocupa vaga de "últimos 2": o velho entra.
        assert!(by_id["velho"].rules.contains(&KeepRule::Last));
        assert!(by_id["novo"].rules.contains(&KeepRule::Newest));
    }

    #[test]
    fn suspect_snapshots_stay_without_counting_nor_being_the_newest() {
        let mut cs = vec![
            cand("velho", "L", "2026-01-01T00:00:00.000000Z"),
            cand("bom", "L", "2026-02-01T00:00:00.000000Z"),
            cand("atacado", "L", "2026-03-01T00:00:00.000000Z"),
        ];
        cs[2].suspect = true;
        let p = RetentionPolicy {
            keep_last: Some(1),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &cs, now(), &utc_date);
        let by_id: HashMap<&str, &RetentionDecision> =
            ds.iter().map(|d| (d.snapshot_id.as_str(), d)).collect();
        assert!(by_id["atacado"].keep);
        assert!(by_id["atacado"].rules.contains(&KeepRule::Suspect));
        assert!(!by_id["atacado"].rules.contains(&KeepRule::Newest));
        // O de antes do ataque é o "mais recente" e ocupa a vaga.
        assert!(by_id["bom"].rules.contains(&KeepRule::Newest));
        assert!(!by_id["velho"].keep);
    }

    #[test]
    fn the_newest_stays_even_when_damaged() {
        let mut cs = vec![
            cand("a", "L", "2026-01-01T00:00:00.000000Z"),
            cand("b", "L", "2026-02-01T00:00:00.000000Z"),
        ];
        cs[1].degraded = true;
        let ds = evaluate(&RetentionPolicy::default(), &cs, now(), &utc_date);
        // O danificado (mais recente) e o último íntegro.
        assert_eq!(kept(&ds), vec!["a", "b"]);
    }

    #[test]
    fn due_marks_are_split_from_waiting_ones() {
        let r = |id: &str, at: &str| SnapshotRemoval {
            snapshot_id: id.into(),
            repository_id: "r".into(),
            committed_at: None,
            source_label: None,
            reason: RemovalReason::Manual,
            marked_at: "2026-01-01T00:00:00.000000Z".into(),
            eligible_at: at.into(),
            removed_at: None,
        };
        let (ids, next) = due(
            &[
                r("a", "2026-12-31T12:00:00.000000Z"),
                r("b", "2027-01-05T00:00:00.000000Z"),
                r("c", "2027-01-02T00:00:00.000000Z"),
                r("d", "2026-12-01T00:00:00.000000Z"),
            ],
            now(),
        );
        assert_eq!(ids, vec!["a", "d"]);
        assert_eq!(next.as_deref(), Some("2027-01-02T00:00:00.000000Z"));
    }

    #[test]
    fn catalog_time_text_roundtrips() {
        let t = parse_utc("2026-12-04T23:22:08.397921Z").unwrap();
        assert_eq!(utc_text(t).unwrap(), "2026-12-04T23:22:08.397921Z");
        assert_eq!(eligible_at(t, 7).unwrap(), "2026-12-11T23:22:08.397921Z");
    }

    #[test]
    fn a_date_in_the_future_does_not_take_the_place_of_the_real_newest() {
        // Relógio adiantado num backup antigo: "2027" não é o mais recente.
        let cs = vec![
            cand("relogio-errado", "L", "2027-06-01T10:00:00.000000Z"),
            cand("real-novo", "L", "2026-12-31T11:00:00.000000Z"),
            cand("real-velho", "L", "2026-12-30T11:00:00.000000Z"),
        ];
        let p = RetentionPolicy {
            keep_last: Some(1),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &cs, now(), &utc_date);
        let by_id: HashMap<&str, &RetentionDecision> =
            ds.iter().map(|d| (d.snapshot_id.as_str(), d)).collect();
        assert_eq!(by_id["relogio-errado"].rules, vec![KeepRule::FutureDate]);
        assert_eq!(
            by_id["real-novo"].rules,
            vec![KeepRule::Newest, KeepRule::Last]
        );
        assert!(!by_id["real-velho"].keep);
        // Até 10 minutos à frente ainda é normal.
        let cs = vec![cand("quase", "L", "2026-12-31T12:05:00.000000Z")];
        let ds = evaluate(&p, &cs, now(), &utc_date);
        assert_eq!(ds[0].rules, vec![KeepRule::Newest, KeepRule::Last]);
    }

    #[test]
    fn the_newest_intact_snapshot_stays_when_the_newest_is_damaged() {
        let mut damaged = cand("danificado", "L", "2026-12-31T10:00:00.000000Z");
        damaged.degraded = true;
        let cs = vec![
            damaged,
            cand("integro", "L", "2026-11-20T10:00:00.000000Z"),
            cand("antigo", "L", "2026-11-10T10:00:00.000000Z"),
        ];
        // Só "dentro de 30 dias": o íntegro (41 dias) sairia sem a proteção.
        let p = RetentionPolicy {
            keep_within_days: Some(30),
            ..RetentionPolicy::default()
        };
        let ds = evaluate(&p, &cs, now(), &utc_date);
        assert_eq!(kept(&ds), vec!["danificado", "integro"]);
        let integro = ds.iter().find(|d| d.snapshot_id == "integro").unwrap();
        assert_eq!(integro.rules, vec![KeepRule::NewestIntact]);
    }
}
