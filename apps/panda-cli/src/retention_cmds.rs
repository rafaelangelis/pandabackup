//! Retenção e coleta de lixo (Fase 10): `repo retencao ...`, `repo
//! esquecer` e `repo gc`.

use crate::repo_cmds::{bytes_text, open_repo};
use crate::{CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{Catalog, RemovalReason, RetentionPolicy, SnapshotRemoval};
use panda_engine::EngineError;
use panda_engine::retention::{
    self, GcPreview, GcReport, KeepRule, Marked, RemovalEffect, RetentionPreview,
};
use panda_fs_windows::localtime::utc_text_local;
use panda_repository::Repository;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use time::OffsetDateTime;

#[derive(Subcommand, Debug)]
pub enum RetencaoCmd {
    /// Define as regras do repositório (substitui as anteriores). Cada
    /// regra vale para cada pasta de origem; o snapshot mais recente de
    /// cada pasta sempre fica.
    Definir {
        repo: PathBuf,
        /// Manter os N snapshots mais recentes.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        manter_ultimos: Option<u32>,
        /// Manter o mais recente de cada um dos N últimos dias com backup.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        manter_diarios: Option<u32>,
        /// Idem, por semana (segunda a domingo).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        manter_semanais: Option<u32>,
        /// Idem, por mês.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        manter_mensais: Option<u32>,
        /// Idem, por ano.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        manter_anuais: Option<u32>,
        /// Manter tudo o que foi feito nos últimos N dias.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=365_000))]
        manter_dias: Option<u32>,
        /// Dias entre a marca e a remoção de verdade (padrão 7, mínimo 1).
        /// Até lá a marca pode ser desfeita.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=3650))]
        periodo_seguranca: Option<u32>,
    },
    /// Mostra as regras, os snapshots marcados e os já removidos.
    Mostrar { repo: PathBuf },
    /// Prévia: o que as regras mantêm, o que marcariam e quanto espaço
    /// sairia. Nada é marcado.
    Previa { repo: PathBuf },
    /// Marca o que as regras não mantêm. Os marcados continuam no
    /// repositório até a coleta (`repo gc`) depois do período de segurança.
    Aplicar { repo: PathBuf },
}

type Err = (&'static str, String);

fn eng_err(e: EngineError) -> Err {
    (e.code(), e.to_string())
}

/// Identificador do repositório registrado nesta pasta (sem senha).
pub(crate) fn registered_id(cat: &Catalog, path: &Path) -> Result<String, Err> {
    let header = Repository::probe(path).map_err(|e| (e.code(), e.to_string()))?;
    let known = cat
        .repositories()
        .map_err(cat_err)?
        .into_iter()
        .any(|r| r.id == header.repository_id);
    if !known {
        return Err((
            "retention.repository_not_registered",
            "este repositório ainda não foi aberto neste computador; abra-o antes (ex.: repo verify)"
                .into(),
        ));
    }
    Ok(header.repository_id)
}

fn rule_pt(r: KeepRule) -> &'static str {
    match r {
        KeepRule::Newest => "mais recente",
        KeepRule::NewestIntact => "último íntegro",
        KeepRule::FutureDate => "data no futuro (relógio errado?)",
        KeepRule::Suspect => "atividade suspeita (alerta)",
        KeepRule::Last => "últimos",
        KeepRule::Daily => "diário",
        KeepRule::Weekly => "semanal",
        KeepRule::Monthly => "mensal",
        KeepRule::Yearly => "anual",
        KeepRule::Within => "dentro dos dias",
        KeepRule::Degraded => "danificado (decisão sua)",
        KeepRule::UnknownDate => "data ilegível",
    }
}

fn print_policy(p: &RetentionPolicy) {
    let mut parts = Vec::new();
    for (n, what) in [
        (p.keep_last, "últimos"),
        (p.keep_daily, "diários"),
        (p.keep_weekly, "semanais"),
        (p.keep_monthly, "mensais"),
        (p.keep_yearly, "anuais"),
    ] {
        if let Some(n) = n {
            parts.push(format!("{n} {what}"));
        }
    }
    if let Some(d) = p.keep_within_days {
        parts.push(format!("tudo dos últimos {d} dia(s)"));
    }
    if parts.is_empty() {
        println!("Regras: nenhuma (só o mais recente de cada pasta ficaria).");
    } else {
        println!("Regras (por pasta de origem): manter {}.", parts.join(", "));
    }
    println!(
        "Período de segurança: {} dia(s) entre a marca e a remoção.",
        p.safety_days
    );
}

fn print_effect(e: &RemovalEffect) {
    println!(
        "Efeito: saem {} snapshot(s), ficam {}; seriam apagados {} objeto(s) e {} manifest(s), liberando {}.",
        e.snapshots_removed,
        e.snapshots_remaining,
        e.objects,
        e.manifests,
        bytes_text(e.object_bytes + e.manifest_bytes)
    );
    if !e.blocked.is_empty() {
        println!("A coleta não poderia ser feita agora (nada seria apagado):");
        for b in &e.blocked {
            println!("  - {b}");
        }
    }
}

fn print_pending(pending: &[SnapshotRemoval]) {
    if pending.is_empty() {
        return;
    }
    println!("Marcados (ainda no repositório, restauráveis):");
    for r in pending {
        println!(
            "  {}  feito em {}  removível a partir de {}  ({})",
            r.snapshot_id,
            r.committed_at
                .as_deref()
                .map_or_else(|| "?".into(), utc_text_local),
            utc_text_local(&r.eligible_at),
            match r.reason {
                RemovalReason::Policy => "regras",
                RemovalReason::Manual => "pedido",
            }
        );
    }
}

fn print_preview(p: &RetentionPreview) {
    print_policy(&p.policy);
    let mut lines: BTreeMap<&str, Vec<&retention::RetentionDecision>> = BTreeMap::new();
    for d in &p.decisions {
        lines.entry(d.line.as_str()).or_default().push(d);
    }
    for ds in lines.values() {
        let label = ds
            .iter()
            .find_map(|d| d.source_label.as_deref())
            .unwrap_or("(pasta sem nome)");
        println!("Pasta {label}:");
        for d in ds {
            let state = if let Some(until) = &d.marked_until {
                format!("MARCADO, sai a partir de {}", utc_text_local(until))
            } else if d.keep {
                let why: Vec<&str> = d.rules.iter().map(|r| rule_pt(*r)).collect();
                format!("fica ({})", why.join(", "))
            } else {
                "SAI".to_owned()
            };
            println!(
                "  {}  {}  {state}",
                utc_text_local(&d.committed_at),
                d.snapshot_id
            );
        }
    }
    println!(
        "{} snapshot(s) seriam marcados agora; {} já estavam marcados.",
        p.to_mark.len(),
        p.pending.len()
    );
    print_effect(&p.effect);
}

fn print_marked(m: &Marked) {
    if m.marked.is_empty() {
        println!("Nada novo marcado.");
    } else {
        println!(
            "{} snapshot(s) marcado(s). Continuam no repositório e restauráveis até a coleta (repo gc) a partir de {}.",
            m.marked.len(),
            utc_text_local(&m.eligible_at)
        );
        println!("Para desfazer: pandabackup-cli repo esquecer <repo> <snapshot> --desfazer");
    }
    print_effect(&m.preview.effect);
}

pub fn run_retencao(json: bool, cat: &Catalog, cmd: &RetencaoCmd) -> CmdResult {
    let now = OffsetDateTime::now_utc();
    match cmd {
        RetencaoCmd::Definir {
            repo,
            manter_ultimos,
            manter_diarios,
            manter_semanais,
            manter_mensais,
            manter_anuais,
            manter_dias,
            periodo_seguranca,
        } => {
            let id = registered_id(cat, repo)?;
            let p = RetentionPolicy {
                keep_last: *manter_ultimos,
                keep_daily: *manter_diarios,
                keep_weekly: *manter_semanais,
                keep_monthly: *manter_mensais,
                keep_yearly: *manter_anuais,
                keep_within_days: *manter_dias,
                safety_days: periodo_seguranca.unwrap_or(panda_catalog::DEFAULT_SAFETY_DAYS),
            };
            if !p.has_rules() && periodo_seguranca.is_none() {
                return Err((
                    "cli.args",
                    "informe ao menos uma regra (--manter-...) ou --periodo-seguranca".into(),
                ));
            }
            cat.set_retention_policy(&id, &p).map_err(cat_err)?;
            if let Err(e) = cat.record_audit("retention.policy_set", true, Some(&id)) {
                tracing::warn!(code = e.code(), "auditoria não registrada");
                println!("Aviso: a auditoria não pôde ser registrada ({e}).");
            }
            if json {
                print_json(&p);
            } else {
                print_policy(&p);
                println!(
                    "Nada foi marcado. Veja o efeito com: pandabackup-cli repo retencao previa <repo>"
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        RetencaoCmd::Mostrar { repo } => {
            let id = registered_id(cat, repo)?;
            let policy = cat.retention_policy(&id).map_err(cat_err)?;
            let removals = cat.removals(&id).map_err(cat_err)?;
            if json {
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct Out<'a> {
                    policy: Option<RetentionPolicy>,
                    removals: &'a [SnapshotRemoval],
                }
                print_json(&Out {
                    policy,
                    removals: &removals,
                });
            } else {
                match &policy {
                    Some(p) => print_policy(p),
                    None => println!(
                        "Sem regras definidas (período de segurança padrão: {} dias).",
                        panda_catalog::DEFAULT_SAFETY_DAYS
                    ),
                }
                let (pending, done): (Vec<_>, Vec<_>) =
                    removals.into_iter().partition(|r| r.removed_at.is_none());
                if pending.is_empty() {
                    println!("Nenhum snapshot marcado.");
                }
                print_pending(&pending);
                if !done.is_empty() {
                    println!("Já removidos: {}", done.len());
                    for r in done.iter().rev().take(20) {
                        println!(
                            "  {}  feito em {}  removido em {}",
                            r.snapshot_id,
                            r.committed_at
                                .as_deref()
                                .map_or_else(|| "?".into(), utc_text_local),
                            r.removed_at
                                .as_deref()
                                .map_or_else(|| "?".into(), utc_text_local)
                        );
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        RetencaoCmd::Previa { repo } => {
            let o = open_repo(json, cat, repo)?;
            let p = retention::preview(cat, &o.repo, now).map_err(eng_err)?;
            if json {
                print_json(&p);
            } else {
                println!("PRÉVIA: nada foi marcado.");
                print_preview(&p);
                print_frozen(cat, o.repo.id())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        RetencaoCmd::Aplicar { repo } => {
            let o = open_repo(json, cat, repo)?;
            let m = retention::apply(cat, &o.repo, now).map_err(eng_err)?;
            if json {
                print_json(&m);
            } else {
                print_marked(&m);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Aviso de congelamento (prévias: nada roda enquanto durar).
fn print_frozen(cat: &Catalog, repository_id: &str) -> Result<(), Err> {
    let f = cat.freeze_state(repository_id).map_err(cat_err)?;
    if f.is_frozen() {
        println!(
            "ATENÇÃO: as exclusões deste repositório estão CONGELADAS ({}). Aplicar, marcar e coletar ficam recusados até resolver; veja `seguranca status`.",
            if f.open_alerts.is_empty() {
                "congelamento manual".to_owned()
            } else {
                format!("{} alerta(s) aberto(s)", f.open_alerts.len())
            }
        );
    }
    Ok(())
}

pub fn run_forget(
    json: bool,
    cat: &Catalog,
    repo: &Path,
    snapshot: &str,
    include_newest: bool,
    undo: bool,
) -> CmdResult {
    if undo {
        // Abre o repositório: com o lock nenhuma coleta roda junto, e só
        // desfaz se o snapshot ainda existe nele.
        let o = open_repo(json, cat, repo)?;
        retention::unforget(cat, &o.repo, snapshot).map_err(eng_err)?;
        if json {
            print_json(&serde_json::json!({ "snapshotId": snapshot, "unmarked": true }));
        } else {
            println!("Marca desfeita: o snapshot {snapshot} fica.");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let o = open_repo(json, cat, repo)?;
    let m = retention::forget(
        cat,
        &o.repo,
        snapshot,
        include_newest,
        OffsetDateTime::now_utc(),
    )
    .map_err(eng_err)?;
    if json {
        print_json(&m);
    } else {
        if m.marked.is_empty() {
            println!(
                "O snapshot {snapshot} já estava marcado (sai a partir de {}).",
                utc_text_local(&m.eligible_at)
            );
        }
        print_marked(&m);
    }
    Ok(ExitCode::SUCCESS)
}

fn print_gc_preview(p: &GcPreview) {
    println!("Coleta de lixo SIMULADA: nada foi apagado.");
    if p.due.is_empty() {
        println!("Nenhum snapshot com prazo vencido.");
    } else {
        println!("Sairiam {} snapshot(s) com prazo vencido:", p.due.len());
        for id in &p.due {
            println!("  {id}");
        }
    }
    if p.waiting > 0 {
        println!(
            "{} marcado(s) ainda no prazo (o mais próximo vence em {}).",
            p.waiting,
            p.next_eligible_at
                .as_deref()
                .map_or_else(|| "?".into(), utc_text_local)
        );
    }
    print_held(&p.held);
    crate::repo_cmds::print_gc(&p.plan);
}

fn print_held(held: &[retention::HeldMark]) {
    if held.is_empty() {
        return;
    }
    println!(
        "{} marcado(s) com prazo vencido NÃO sai(em) agora, porque hoje é(são) protegido(s):",
        held.len()
    );
    for h in held {
        println!("  {}  ({})", h.snapshot_id, rule_pt(h.rule));
    }
}

fn print_gc_report(r: &GcReport) {
    let run = &r.run;
    println!(
        "Coleta de lixo concluída: {} snapshot(s) removido(s), {} restante(s).",
        run.removed_snapshots.len() + run.already_absent.len(),
        run.remaining_snapshots
    );
    for id in &run.removed_snapshots {
        println!("  removido {id}");
    }
    println!(
        "Apagados {} objeto(s) e {} manifest(s); espaço liberado: {}.",
        run.deleted_objects,
        run.deleted_manifests,
        bytes_text(run.freed_bytes())
    );
    if run.repacked_packs > 0 {
        println!(
            "Reempacotados {} pacote(s): {} pedaço(s) em uso copiados para pacotes novos ({}).",
            run.repacked_packs,
            run.repacked_chunks,
            bytes_text(run.repacked_bytes)
        );
    }
    if r.waiting > 0 {
        println!(
            "{} marcado(s) ainda no prazo (o mais próximo vence em {}).",
            r.waiting,
            r.next_eligible_at
                .as_deref()
                .map_or_else(|| "?".into(), utc_text_local)
        );
    }
    print_held(&r.held);
    for f in &run.unexpected_files {
        println!("Arquivo inesperado (não apagado): {f}");
    }
    if let Some(e) = &r.reindex_error {
        println!(
            "Aviso: a história de versões e o índice de pedaços não foram refeitos ({e}); serão refeitos na próxima abertura do repositório."
        );
    }
    println!("As cópias (destinos) não foram alteradas: continuam com tudo.");
}

pub fn run_gc(json: bool, cat: &Catalog, repo: &Path, simulate: bool) -> CmdResult {
    let mut o = open_repo(json, cat, repo)?;
    let now = OffsetDateTime::now_utc();
    if simulate {
        let p = retention::gc_preview(cat, &o.repo, now).map_err(eng_err)?;
        if let Err(e) = cat.record_audit(
            "repository.gc_simulated",
            p.plan.blocked.is_empty(),
            Some(o.repo.id()),
        ) {
            tracing::warn!(code = e.code(), "auditoria não registrada");
        }
        if json {
            print_json(&p);
        } else {
            print_gc_preview(&p);
            print_frozen(cat, o.repo.id())?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let r = retention::collect_garbage(cat, &mut o, now).map_err(eng_err)?;
    if json {
        print_json(&r);
    } else {
        print_gc_report(&r);
    }
    Ok(ExitCode::SUCCESS)
}
