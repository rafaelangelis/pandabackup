//! Segurança (Fase 11): `seguranca ...`, `auditoria ...` e a pausa manual
//! do monitor.

use crate::repo_cmds::{open_catalog, open_repo};
use crate::{CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{
    AlertKind, AlertStatus, Catalog, Evidence, ExclusionKind, MonitorPause, MonitoredFolder,
    PauseReason, SecurityAlert, Sensitivity, Signal, SnapshotStatus,
};
use panda_engine::{EngineError, security};
use panda_fs_windows::AppDirs;
use panda_fs_windows::localtime::utc_text_local;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Err = (&'static str, String);

fn eng_err(e: EngineError) -> Err {
    (e.code(), e.to_string())
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SensArg {
    Baixa,
    Media,
    Alta,
}

#[derive(Subcommand, Debug)]
pub enum SegurancaCmd {
    /// Alertas abertos, pastas pausadas e repositórios congelados.
    Status {
        /// Inclui os alertas já resolvidos.
        #[arg(long)]
        todos: bool,
    },
    /// Decide um alerta aberto. Abre o repositório (senha ou chave
    /// lembrada).
    Resolver {
        alerta: String,
        /// Foi você (ou já sabia): o snapshot volta ao normal, a pasta
        /// retoma e as exclusões descongelam (se não houver outro alerta).
        #[arg(long, conflicts_with = "ataque", required_unless_present = "ataque")]
        fui_eu: bool,
        /// Ataque confirmado: os snapshots marcados ficam fora da contagem
        /// da retenção para sempre e a pasta segue pausada até `monitor
        /// retomar` (depois de restaurar).
        #[arg(long)]
        ataque: bool,
    },
    /// Congela as exclusões (retenção e coleta) de um repositório.
    Congelar { repo: PathBuf },
    /// Desfaz o congelamento manual. Abre o repositório (senha).
    Descongelar { repo: PathBuf },
    /// Sensibilidade e exceções da detecção numa pasta monitorada
    /// (identificador ou caminho, de `monitor status`). Sem opções, mostra.
    Config {
        pasta: String,
        #[arg(long, value_enum)]
        sensibilidade: Option<SensArg>,
        /// Extensão que a detecção não conta (ex.: hc). Pode repetir.
        #[arg(long, value_name = "EXT")]
        excluir_extensao: Vec<String>,
        /// Subpasta (relativa à monitorada) que a detecção não conta.
        #[arg(long, value_name = "SUBPASTA")]
        excluir_subpasta: Vec<String>,
        #[arg(long, value_name = "EXT")]
        remover_extensao: Vec<String>,
        #[arg(long, value_name = "SUBPASTA")]
        remover_subpasta: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuditoriaCmd {
    /// Últimos eventos da auditoria (neste computador, com os detalhes).
    Listar {
        #[arg(long, default_value_t = 50)]
        limite: u32,
    },
    /// Exporta para um arquivo novo (uma linha JSON por evento). Caminhos e
    /// endereços saem trocados por `<caminho>`/`<endereço>`, a não ser com
    /// `--com-caminhos`.
    Exportar {
        arquivo: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        limite: u32,
        #[arg(long)]
        com_caminhos: bool,
    },
}

/// Pasta monitorada pelo identificador ou pelo caminho (sem maiúsculas).
pub(crate) fn find_folder(cat: &Catalog, s: &str) -> Result<MonitoredFolder, Err> {
    let all = cat.monitored_folders().map_err(cat_err)?;
    let wanted = s.trim_end_matches(['\\', '/']).to_lowercase();
    all.into_iter()
        .find(|f| f.id == s || f.source_path.trim_end_matches(['\\', '/']).to_lowercase() == wanted)
        .ok_or_else(|| {
            (
                "monitor.not_found",
                format!("pasta {s} não cadastrada (veja `monitor status`)"),
            )
        })
}

fn repo_location(cat: &Catalog, repository_id: &str) -> Result<PathBuf, Err> {
    cat.repositories()
        .map_err(cat_err)?
        .into_iter()
        .find(|r| r.id == repository_id)
        .map(|r| PathBuf::from(r.location))
        .ok_or_else(|| {
            (
                "security.repository_unknown",
                "o repositório do alerta não está registrado neste computador".into(),
            )
        })
}

pub fn run_seguranca(json: bool, dirs: &AppDirs, cmd: &SegurancaCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        SegurancaCmd::Status { todos } => status(json, &cat, *todos),
        SegurancaCmd::Resolver {
            alerta,
            fui_eu: _,
            ataque,
        } => {
            let a = cat
                .security_alert(alerta)
                .map_err(cat_err)?
                .ok_or_else(|| {
                    (
                        "security.alert_unknown",
                        format!("alerta {alerta} não existe"),
                    )
                })?;
            let path = repo_location(&cat, &a.repository_id)?;
            let o = open_repo(json, &cat, &path)?;
            let resumed = security::resolve_alert(&cat, &o, alerta, *ataque).map_err(eng_err)?;
            let frozen = cat.freeze_state(o.repo.id()).map_err(cat_err)?;
            if json {
                print_json(&serde_json::json!({
                    "alertId": alerta,
                    "result": if *ataque { "confirmed" } else { "false_positive" },
                    "resumedFolders": resumed,
                    "stillFrozen": frozen.is_frozen(),
                }));
            } else if *ataque && a.kind == AlertKind::Repository {
                println!("Alerta {alerta}: dano no repositório confirmado.");
                println!(
                    "Confira o repositório (`repo verify --full`) e restaure o que precisar a partir de uma cópia (destino) ou de um snapshot íntegro."
                );
            } else if *ataque {
                println!("Alerta {alerta}: ataque confirmado.");
                println!(
                    "Os snapshots marcados ficam guardados e fora da contagem da retenção. A pasta segue pausada."
                );
                println!(
                    "Restaure a partir do último snapshot antes do alerta (veja `seguranca status --todos`) e depois retome com `monitor retomar`."
                );
            } else {
                println!("Alerta {alerta}: marcado como falso positivo.");
                if !resumed.is_empty() {
                    println!(
                        "{} pasta(s) retomada(s): as mudanças da fila entram no próximo backup.",
                        resumed.len()
                    );
                }
            }
            if !json {
                if frozen.is_frozen() {
                    println!(
                        "As exclusões do repositório continuam congeladas (outro alerta aberto ou congelamento manual)."
                    );
                } else {
                    println!("As exclusões do repositório voltaram a valer.");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        SegurancaCmd::Congelar { repo } => {
            let id = crate::retention_cmds::registered_id(&cat, repo)?;
            let changed = cat.set_manual_freeze(&id, true).map_err(cat_err)?;
            if json {
                print_json(
                    &serde_json::json!({ "repositoryId": id, "frozen": true, "changed": changed }),
                );
            } else if changed {
                println!(
                    "Exclusões congeladas: nenhuma regra de retenção, marca ou coleta roda neste repositório até `seguranca descongelar`."
                );
            } else {
                println!("O repositório já estava congelado.");
            }
            Ok(ExitCode::SUCCESS)
        }
        SegurancaCmd::Descongelar { repo } => {
            let o = open_repo(json, &cat, repo)?;
            let changed = security::unfreeze(&cat, &o.repo).map_err(eng_err)?;
            let f = cat.freeze_state(o.repo.id()).map_err(cat_err)?;
            if json {
                print_json(&serde_json::json!({
                    "repositoryId": o.repo.id(),
                    "changed": changed,
                    "stillFrozen": f.is_frozen(),
                    "openAlerts": f.open_alerts,
                }));
            } else {
                if changed {
                    println!("Congelamento manual desfeito.");
                } else {
                    println!("Não havia congelamento manual.");
                }
                if f.is_frozen() {
                    println!(
                        "Continua congelado por {} alerta(s) aberto(s): veja `seguranca status`.",
                        f.open_alerts.len()
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        SegurancaCmd::Config {
            pasta,
            sensibilidade,
            excluir_extensao,
            excluir_subpasta,
            remover_extensao,
            remover_subpasta,
        } => {
            let f = find_folder(&cat, pasta)?;
            if let Some(s) = sensibilidade {
                let s = match s {
                    SensArg::Baixa => Sensitivity::Low,
                    SensArg::Media => Sensitivity::Medium,
                    SensArg::Alta => Sensitivity::High,
                };
                cat.set_sensitivity(&f.id, s).map_err(cat_err)?;
            }
            let ext = |e: &String| e.trim().trim_start_matches('.').to_lowercase();
            let sub = |s: &String| s.trim().trim_matches(['\\', '/']).replace('/', "\\");
            for (list, kind, add, norm) in [
                (
                    excluir_extensao,
                    ExclusionKind::Extension,
                    true,
                    &ext as &dyn Fn(&String) -> String,
                ),
                (remover_extensao, ExclusionKind::Extension, false, &ext),
                (excluir_subpasta, ExclusionKind::Subfolder, true, &sub),
                (remover_subpasta, ExclusionKind::Subfolder, false, &sub),
            ] {
                for v in list {
                    let v = norm(v);
                    if v.is_empty() {
                        return Err(("security.settings", "exceção vazia".into()));
                    }
                    cat.set_exclusion(&f.id, kind, &v, add).map_err(cat_err)?;
                }
            }
            let s = cat.folder_security(&f.id).map_err(cat_err)?;
            if json {
                print_json(&s);
            } else {
                println!("Pasta: {}", f.source_path);
                println!("Sensibilidade: {}", sens_pt(s.sensitivity));
                println!(
                    "Extensões ignoradas pela detecção: {}",
                    list_or_none(&s.excluded_extensions)
                );
                println!(
                    "Subpastas ignoradas pela detecção: {}",
                    list_or_none(&s.excluded_subfolders)
                );
                println!("(As exceções continuam tendo backup; só não contam como suspeitas.)");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn list_or_none(v: &[String]) -> String {
    if v.is_empty() {
        "nenhuma".into()
    } else {
        v.join(", ")
    }
}

fn sens_pt(s: Sensitivity) -> &'static str {
    match s {
        Sensitivity::Low => "baixa (≥ 50 arquivos e ≥ 25% dos lidos)",
        Sensitivity::Medium => "média (≥ 20 arquivos e ≥ 10% dos lidos)",
        Sensitivity::High => "alta (≥ 10 arquivos e ≥ 5% dos lidos)",
    }
}

fn signal_pt(s: Signal) -> &'static str {
    match s {
        Signal::TypeMismatch => "tipo não confere",
        Signal::TextRandom => "texto aleatório",
        Signal::NewExtension => "extensão nova",
        Signal::RansomNote => "mesmo arquivo em várias pastas",
        Signal::RepositoryDamage => "snapshot com problema",
        Signal::RepositoryFile => "arquivo do repositório alterado",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AlertOut {
    #[serde(flatten)]
    alert: SecurityAlert,
    evidence: Vec<Evidence>,
    /// Último snapshot concluído da pasta antes do alerta (para restaurar).
    last_before: Option<String>,
    last_before_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PauseOut {
    #[serde(flatten)]
    pause: MonitorPause,
    folder: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrozenOut {
    repository_id: String,
    location: String,
    manual_since: Option<String>,
    open_alerts: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOut {
    alerts: Vec<AlertOut>,
    pauses: Vec<PauseOut>,
    frozen: Vec<FrozenOut>,
}

/// Último snapshot concluído da mesma pasta antes do snapshot do alerta.
fn last_before(cat: &Catalog, a: &SecurityAlert) -> Result<Option<(String, String)>, Err> {
    let (Some(snap), Some(folder)) = (&a.snapshot_id, &a.folder_path) else {
        return Ok(None);
    };
    let all = cat.snapshots(&a.repository_id).map_err(cat_err)?;
    let limit = all
        .iter()
        .find(|s| &s.id == snap)
        .and_then(|s| s.committed_at.clone())
        .unwrap_or_else(|| a.opened_at.clone());
    let suspect = cat.suspect_snapshots(&a.repository_id).map_err(cat_err)?;
    Ok(all
        .into_iter()
        .filter(|s| {
            s.status == SnapshotStatus::Committed
                && !suspect.contains(&s.id)
                && s.source_path
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(folder))
        })
        .filter_map(|s| s.committed_at.clone().map(|t| (s.id, t)))
        .filter(|(_, t)| *t < limit)
        .max_by(|a, b| a.1.cmp(&b.1)))
}

fn status(json: bool, cat: &Catalog, all: bool) -> CmdResult {
    let alerts = cat.security_alerts(None, !all).map_err(cat_err)?;
    let mut out = StatusOut {
        alerts: Vec::new(),
        pauses: Vec::new(),
        frozen: Vec::new(),
    };
    for a in alerts {
        let evidence = cat.alert_evidence(&a.id).map_err(cat_err)?;
        let lb = last_before(cat, &a)?;
        out.alerts.push(AlertOut {
            last_before: lb.as_ref().map(|x| x.0.clone()),
            last_before_at: lb.map(|x| x.1),
            alert: a,
            evidence,
        });
    }
    let folders = cat.monitored_folders().map_err(cat_err)?;
    for p in cat.monitor_pauses().map_err(cat_err)? {
        let folder = folders
            .iter()
            .find(|f| f.id == p.folder_id)
            .map(|f| f.source_path.clone());
        out.pauses.push(PauseOut { pause: p, folder });
    }
    for r in cat.repositories().map_err(cat_err)? {
        let f = cat.freeze_state(&r.id).map_err(cat_err)?;
        if f.is_frozen() {
            out.frozen.push(FrozenOut {
                repository_id: r.id,
                location: r.location,
                manual_since: f.manual_since,
                open_alerts: f.open_alerts,
            });
        }
    }
    if json {
        print_json(&out);
        let open = out
            .alerts
            .iter()
            .any(|a| a.alert.status == AlertStatus::Open);
        return Ok(if open {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        });
    }
    let open = out
        .alerts
        .iter()
        .filter(|a| a.alert.status == AlertStatus::Open)
        .count();
    if out.alerts.is_empty() {
        println!("Nenhum alerta{}.", if all { "" } else { " aberto" });
    }
    for a in &out.alerts {
        print_alert(cat, a)?;
    }
    if !out.pauses.is_empty() {
        println!();
        println!("Pastas pausadas (mudanças na fila, sem backup):");
        for p in &out.pauses {
            let why = match p.pause.reason {
                PauseReason::Manual => "pedido manual".to_owned(),
                PauseReason::Alert => {
                    format!("alerta {}", p.pause.alert_id.as_deref().unwrap_or("?"))
                }
            };
            println!(
                "  {} — desde {} ({why})",
                p.folder.as_deref().unwrap_or(&p.pause.folder_id),
                utc_text_local(&p.pause.since)
            );
        }
    }
    if !out.frozen.is_empty() {
        println!();
        println!("Repositórios com exclusões congeladas (retenção e coleta não rodam):");
        for f in &out.frozen {
            let mut why = Vec::new();
            if !f.open_alerts.is_empty() {
                why.push(format!("{} alerta(s) aberto(s)", f.open_alerts.len()));
            }
            if f.manual_since.is_some() {
                why.push("congelamento manual".into());
            }
            println!("  {} ({})", f.location, why.join(", "));
        }
    }
    if open > 0 {
        return Ok(ExitCode::from(2));
    }
    Ok(ExitCode::SUCCESS)
}

fn print_alert(cat: &Catalog, a: &AlertOut) -> Result<(), Err> {
    let al = &a.alert;
    println!();
    let what = match al.kind {
        AlertKind::Activity => format!(
            "ATIVIDADE SUSPEITA em {}",
            al.folder_path.as_deref().unwrap_or("?")
        ),
        AlertKind::Repository => "ARQUIVOS DO REPOSITÓRIO SUMIRAM OU MUDARAM".into(),
    };
    let state = match al.status {
        AlertStatus::Open => "ABERTO".to_owned(),
        AlertStatus::FalsePositive => format!(
            "resolvido como falso positivo em {}",
            al.resolved_at
                .as_deref()
                .map(utc_text_local)
                .unwrap_or_default()
        ),
        AlertStatus::Confirmed => format!(
            "ataque confirmado em {}",
            al.resolved_at
                .as_deref()
                .map(utc_text_local)
                .unwrap_or_default()
        ),
    };
    println!("Alerta {} — {what}", al.id);
    println!("  Aberto em {} — {state}", utc_text_local(&al.opened_at));
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&al.summary)
        && let Some(reasons) = v.get("reasons").and_then(|r| r.as_array())
    {
        let r: Vec<&str> = reasons.iter().filter_map(|x| x.as_str()).collect();
        if !r.is_empty() {
            println!("  Medido: {}", r.join("; "));
        }
    }
    if let Some(s) = &al.snapshot_id {
        println!(
            "  Snapshot gravado nesse ciclo: {s} (fica guardado; fora da contagem da retenção)"
        );
    }
    if !a.evidence.is_empty() {
        println!("  Exemplos:");
        for e in &a.evidence {
            match &e.detail {
                Some(d) => println!("    [{}] {} — {d}", signal_pt(e.signal), e.item),
                None => println!("    [{}] {}", signal_pt(e.signal), e.item),
            }
        }
    }
    if let (Some(id), Some(at)) = (&a.last_before, &a.last_before_at) {
        let repo = repo_location(cat, &al.repository_id)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "<repositório>".into());
        println!(
            "  Último backup antes do alerta: {id} ({})",
            utc_text_local(at)
        );
        println!(
            "    Restaurar numa pasta nova: pandabackup-cli restore \"{repo}\" {id} --to \"<pasta nova>\""
        );
    }
    if al.status == AlertStatus::Open {
        println!(
            "  Decidir: seguranca resolver {} --fui-eu   |   seguranca resolver {} --ataque",
            al.id, al.id
        );
    }
    Ok(())
}

pub fn run_auditoria(json: bool, dirs: &AppDirs, cmd: &AuditoriaCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        AuditoriaCmd::Listar { limite } => {
            let events = cat.recent_audit_events(*limite).map_err(cat_err)?;
            if json {
                print_json(&events);
            } else {
                for e in events.iter().rev() {
                    println!(
                        "{}  {:<8} {}  {}",
                        utc_text_local(&e.occurred_at),
                        if e.outcome == "success" {
                            "ok"
                        } else {
                            "FALHA"
                        },
                        e.kind,
                        e.detail.as_deref().unwrap_or("")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AuditoriaCmd::Exportar {
            arquivo,
            limite,
            com_caminhos,
        } => export(json, &cat, arquivo, *limite, *com_caminhos),
    }
}

fn export(json: bool, cat: &Catalog, path: &Path, limit: u32, with_paths: bool) -> CmdResult {
    let events = cat.recent_audit_events(limit).map_err(cat_err)?;
    let io = |e: std::io::Error| ("audit.export", format!("{}: {e}", path.display()));
    // Arquivo novo: nunca sobrescreve.
    // Pelo serviço, o arquivo é criado como o usuário (nunca com os
    // direitos do serviço numa pasta escolhida pelo cliente).
    let file = panda_fs_windows::token::as_client_io(|| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    })
    .map_err(io)?;
    let mut w = std::io::BufWriter::new(file);
    let header = serde_json::json!({
        "export": "pandabackup-auditoria",
        "generatedAt": panda_repository::now_utc(),
        "events": events.len(),
        "pathsRedacted": !with_paths,
    });
    writeln!(w, "{header}").map_err(io)?;
    for e in events.iter().rev() {
        let detail = e
            .detail
            .as_deref()
            .map(|d| if with_paths { d.to_owned() } else { redact(d) });
        let line = serde_json::json!({
            "occurredAt": e.occurred_at,
            "kind": e.kind,
            "outcome": e.outcome,
            "detail": detail,
        });
        writeln!(w, "{line}").map_err(io)?;
    }
    w.flush().map_err(io)?;
    w.into_inner()
        .map_err(|e| io(e.into_error()))?
        .sync_all()
        .map_err(io)?;
    if json {
        print_json(&serde_json::json!({
            "file": path.display().to_string(),
            "events": events.len(),
            "pathsRedacted": !with_paths,
        }));
    } else {
        println!(
            "{} evento(s) exportado(s) para {}{}.",
            events.len(),
            path.display(),
            if with_paths {
                " (com caminhos)"
            } else {
                "; caminhos e endereços trocados por marcadores"
            }
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Troca caminhos (`C:\...`, `\\servidor\...`, `//servidor/...`) e
/// endereços (`https://`, `sftp://`, `usuario@servidor`) por marcadores.
/// Um caminho vai até aspas, fim de linha ou o próximo ` chave=` (nomes de
/// pasta podem ter espaço, vírgula, `;` e parênteses): some texto a mais,
/// nunca caminho a menos.
pub(crate) fn redact(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let boundary = |i: usize| i == 0 || !chars[i - 1].is_alphanumeric();
    let path_end = |mut j: usize| {
        while j < chars.len() {
            let c = chars[j];
            if matches!(c, '"' | '\'' | '\n' | '\r' | '\t' | '|') {
                break;
            }
            if c == ' ' {
                // " chave=" começa outro campo.
                let mut k = j + 1;
                while k < chars.len() && (chars[k].is_ascii_alphanumeric() || chars[k] == '_') {
                    k += 1;
                }
                if k > j + 1 && k < chars.len() && chars[k] == '=' {
                    break;
                }
            }
            j += 1;
        }
        j
    };
    while i < chars.len() {
        let rest: String = chars[i..chars.len().min(i + 8)].iter().collect();
        let drive = boundary(i)
            && chars[i].is_ascii_alphabetic()
            && chars.get(i + 1) == Some(&':')
            && matches!(chars.get(i + 2), Some('\\' | '/'));
        let unc = (chars[i] == '\\' && chars.get(i + 1) == Some(&'\\'))
            || (chars[i] == '/'
                && chars.get(i + 1) == Some(&'/')
                && (i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '='));
        if drive || unc {
            out.push_str("<caminho>");
            i = path_end(i);
            continue;
        }
        let lower = rest.to_ascii_lowercase();
        if boundary(i)
            && ["https://", "http://", "sftp://", "s3://"]
                .iter()
                .any(|p| lower.starts_with(p))
        {
            out.push_str("<endereço>");
            while i < chars.len()
                && !chars[i].is_whitespace()
                && !matches!(chars[i], ';' | ',' | ')')
            {
                i += 1;
            }
            continue;
        }
        // usuario@servidor (SFTP): troca a palavra inteira.
        if chars[i] == '@' && i > 0 && chars[i - 1].is_alphanumeric() {
            let start = out
                .char_indices()
                .rev()
                .find(|(_, c)| c.is_whitespace() || matches!(c, '(' | '=' | ','))
                .map_or(0, |(p, c)| p + c.len_utf8());
            out.truncate(start);
            out.push_str("<endereço>");
            while i < chars.len()
                && !chars[i].is_whitespace()
                && !matches!(chars[i], ';' | ',' | ')')
            {
                i += 1;
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `monitor pausar`.
pub fn pause(json: bool, dirs: &AppDirs, pasta: &str) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let f = find_folder(&cat, pasta)?;
    let created = cat.pause_folder(&f.id).map_err(cat_err)?;
    if json {
        print_json(&serde_json::json!({ "folderId": f.id, "paused": true, "changed": created }));
    } else if created {
        println!(
            "{} pausada: as mudanças continuam indo para a fila, sem backup, até `monitor retomar`.",
            f.source_path
        );
        println!("(Um monitor rodando percebe em alguns segundos.)");
    } else {
        println!("{} já estava pausada.", f.source_path);
    }
    Ok(ExitCode::SUCCESS)
}

/// `monitor retomar`. Pausa por alerta: exige o alerta resolvido e o
/// repositório aberto.
pub fn resume(json: bool, dirs: &AppDirs, pasta: &str) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let f = find_folder(&cat, pasta)?;
    let pause = cat.folder_pause(&f.id).map_err(cat_err)?;
    let opened = match &pause {
        Some(p) if p.reason == PauseReason::Alert => {
            // Conferência antes de pedir a senha.
            if let Some(a) = p
                .alert_id
                .as_deref()
                .map(|id| cat.security_alert(id))
                .transpose()
                .map_err(cat_err)?
                .flatten()
                && a.status == AlertStatus::Open
            {
                return Err((
                    "security.alert_open",
                    format!(
                        "a pasta foi pausada pelo alerta {} (ainda aberto); decida com `seguranca resolver` primeiro",
                        a.id
                    ),
                ));
            }
            let path = repo_location(&cat, &f.repository_id)?;
            Some(open_repo(json, &cat, &path)?)
        }
        _ => None,
    };
    let resumed =
        security::resume_folder(&cat, &f.id, opened.as_ref().map(|o| &o.repo)).map_err(eng_err)?;
    if json {
        print_json(&serde_json::json!({ "folderId": f.id, "resumed": resumed }));
    } else if resumed {
        println!(
            "{} retomada: as mudanças da fila entram no próximo backup.",
            f.source_path
        );
    } else {
        println!("{} não estava pausada.", f.source_path);
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn paths_and_addresses_are_redacted() {
        assert_eq!(
            redact(r"pasta=C:\Users\Ana\Meus Documentos eventos=3"),
            "pasta=<caminho> eventos=3"
        );
        assert_eq!(redact(r"de \\nas\backup\copia; ok"), "de <caminho>");
        assert_eq!(redact("de //nas/backup/copia"), "de <caminho>");
        // Nomes de pasta com espaço, vírgula, ponto e vírgula e parênteses.
        assert_eq!(
            redact(r"origem=C:\Users\Ana\Nova pasta (2)\contrato.pdf"),
            "origem=<caminho>"
        );
        assert_eq!(
            redact(r"C:\Clientes\Silva, João; 2026\x tipo=a"),
            "<caminho> tipo=a"
        );
        assert_eq!(
            redact("abc (s3, https://s3.exemplo/balde/x)"),
            "abc (s3, <endereço>)"
        );
        assert_eq!(
            redact("destino ana@servidor:22/pasta ok"),
            "destino <endereço> ok"
        );
        assert_eq!(redact(r"C:\Program Files (x86)\App\x.txt"), "<caminho>");
        assert_eq!(
            redact("alerta=abc tipo=activity novo=true"),
            "alerta=abc tipo=activity novo=true"
        );
        assert_eq!(
            redact("sem caminho: 3 snapshots"),
            "sem caminho: 3 snapshots"
        );
    }
}
