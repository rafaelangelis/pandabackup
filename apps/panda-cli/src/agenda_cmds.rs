//! Agendas e tarefas automáticas (fase Agente B, ADR-026).
//!
//! - `agenda mostrar | definir | desligar | executar-agora`: configuração e
//!   execução manual (pelo serviço, desligar e mexer na retenção exigem
//!   administrador; ver `agent_mode`).
//! - `agente tarefas` (interno): uma rodada do serviço — confere o que
//!   venceu, roda e registra. Só existe dentro do serviço.
//! - `agente resumo` (interno): estado e avisos para o ícone da bandeja,
//!   sem caminhos nos avisos (podem aparecer na tela de bloqueio).

use crate::repo_cmds::{open_catalog, open_repo};
use crate::secrets;
use crate::{CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{
    Catalog, DAY_MINUTES, DestinationRecord, RepositoryRecord, Schedule, TaskKind, TaskOutcome,
    TaskState,
};
use panda_engine::destination::{self, KIND_SFTP, SendOptions, is_remote};
use panda_engine::retention;
use panda_fs_windows::AppDirs;
use panda_fs_windows::localtime::utc_text_local;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use time::{Duration, OffsetDateTime};

type Err = (&'static str, String);

/// Tarefa, como o usuário escreve.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tarefa {
    /// Envio às cópias.
    Envio,
    /// Conferência das cópias sem senha.
    Conferencia,
    /// Conferência das cópias em pasta decifrando tudo (chave lembrada).
    ConferenciaCompleta,
    /// Verificação do repositório.
    Verificacao,
    /// Aplicar as regras de retenção e coletar.
    Retencao,
}

impl Tarefa {
    pub(crate) const fn kind(self) -> TaskKind {
        match self {
            Self::Envio => TaskKind::Send,
            Self::Conferencia => TaskKind::CopyCheck,
            Self::ConferenciaCompleta => TaskKind::CopyCheckFull,
            Self::Verificacao => TaskKind::RepoCheck,
            Self::Retencao => TaskKind::Retention,
        }
    }
}

/// Nome da tarefa para o usuário.
pub(crate) const fn task_label(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Send => "envio",
        TaskKind::CopyCheck => "conferencia",
        TaskKind::CopyCheckFull => "conferencia-completa",
        TaskKind::RepoCheck => "verificacao",
        TaskKind::Retention => "retencao",
    }
}

#[derive(Subcommand, Debug)]
pub enum AgendaCmd {
    /// Agendas de cada repositório e como foi a última execução de cada
    /// tarefa. As tarefas só rodam sozinhas pelo serviço (`agente adotar`).
    Mostrar {
        /// Só este repositório.
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Liga uma tarefa com um intervalo (ex.: 6h, 7d). No envio, o
    /// intervalo é o prazo máximo sem enviar: ele também roda depois de
    /// cada snapshot novo (no máximo a cada 15 min). Pelo serviço, sem
    /// administrador, só vale deixar mais frequente que o padrão; retenção
    /// sempre exige administrador.
    Definir {
        /// Pasta do repositório.
        repo: PathBuf,
        #[arg(value_enum)]
        tarefa: Tarefa,
        /// Intervalo (mínimo 1m, máximo 366d).
        #[arg(long, value_name = "DURAÇÃO")]
        a_cada: String,
    },
    /// Desliga uma tarefa. Pelo serviço exige administrador (reduz a
    /// proteção).
    Desligar {
        repo: PathBuf,
        #[arg(value_enum)]
        tarefa: Tarefa,
    },
    /// Roda a tarefa agora (nas tarefas de cópia: em cada destino do
    /// repositório). Código de saída 2 se alguma falhou ou achou problema.
    ExecutarAgora {
        repo: PathBuf,
        #[arg(value_enum)]
        tarefa: Tarefa,
    },
}

// ------------------------------------------------------------ quando roda

/// Intervalo mínimo entre envios disparados por snapshot novo.
pub(crate) const SEND_MIN_GAP: Duration = Duration::minutes(15);
/// Espera depois de uma tarefa que ficou esperando uma condição.
pub(crate) const SKIP_RETRY: Duration = Duration::minutes(15);
/// Primeira espera depois de uma falha (dobra a cada falha seguida).
pub(crate) const RETRY_BASE: Duration = Duration::seconds(30);
/// Maior espera entre tentativas depois de falhas.
pub(crate) const RETRY_MAX: Duration = Duration::hours(1);
/// Quanto uma tarefa pesada espera a tomada depois de vencer.
pub(crate) const BATTERY_GRACE: Duration = Duration::hours(24);

/// Fatos do momento para decidir.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    pub now: OffsetDateTime,
    pub on_battery: bool,
    /// Commit mais recente do repositório.
    pub newest_commit: Option<OffsetDateTime>,
    /// Último envio completo ao destino (inclusive manual).
    pub last_send_ok: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Due {
    Not,
    Run,
    /// Venceu, mas é pesada e o computador está na bateria.
    WaitPower,
}

pub(crate) fn parse_time(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
}

fn time_text(t: OffsetDateTime) -> String {
    let fmt = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    t.to_offset(time::UtcOffset::UTC)
        .format(&fmt)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000000Z".to_owned())
}

/// Espera depois de `failures` falhas seguidas: 30 s, 1 min, 2 min... até
/// 1 h.
pub(crate) fn retry_wait(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    let w = RETRY_BASE * (1i32 << shift);
    if w > RETRY_MAX { RETRY_MAX } else { w }
}

/// Tarefas que leem tudo (esperam a tomada até [`BATTERY_GRACE`]).
pub(crate) const fn heavy(k: TaskKind) -> bool {
    matches!(k, TaskKind::CopyCheckFull | TaskKind::Retention)
}

/// A tarefa deve rodar agora?
pub(crate) fn due(s: &Schedule, st: &TaskState, f: &Facts) -> Due {
    if !s.enabled {
        return Due::Not;
    }
    let last_attempt = st.last_attempt_at.as_deref().and_then(parse_time);
    if let Some(at) = last_attempt {
        let wait = match st.last_outcome {
            Some(TaskOutcome::Failed) => Some(retry_wait(st.failures)),
            Some(TaskOutcome::Skipped) => Some(SKIP_RETRY),
            _ => None,
        };
        if let Some(w) = wait
            && f.now < at + w
        {
            return Due::Not;
        }
    }
    let since = parse_time(&st.since).unwrap_or(f.now);
    let done = st.last_done_at.as_deref().and_then(parse_time);
    let base = done.map_or(since, |d| d.max(since));
    let periodic_at = base + Duration::minutes(i64::from(s.every_minutes));
    let periodic = f.now >= periodic_at;
    // Envio: snapshot mais novo que o último envio (o automático, pela
    // hora em que começou; ou um manual). Na dúvida, envia de novo: um
    // envio sem nada novo não grava nada.
    let fresh = s.task == TaskKind::Send
        && f.newest_commit.is_some_and(|c| {
            done.or(f.last_send_ok)
                .is_none_or(|reference| c > reference)
        })
        && last_attempt.is_none_or(|a| f.now >= a + SEND_MIN_GAP);
    if !periodic && !fresh {
        return Due::Not;
    }
    if heavy(s.task) && f.on_battery && f.now < periodic_at + BATTERY_GRACE {
        return Due::WaitPower;
    }
    Due::Run
}

// ------------------------------------------------------------ execução

/// Resultado de uma execução: como terminou e o código (sem caminhos).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunOutcome {
    pub outcome: TaskOutcome,
    pub code: Option<String>,
}

impl RunOutcome {
    fn ok() -> Self {
        Self {
            outcome: TaskOutcome::Ok,
            code: None,
        }
    }

    fn with(outcome: TaskOutcome, code: &str) -> Self {
        Self {
            outcome,
            code: Some(code.chars().take(100).collect()),
        }
    }

    /// Erro de um passo: esperar (falta chave, usuário ausente, congelado)
    /// ou falha.
    fn from_err((code, _): &Err) -> Self {
        let wait = matches!(
            *code,
            "agent.no_remembered_key" | "agent.user_absent" | "security.frozen"
        );
        Self::with(
            if wait {
                TaskOutcome::Skipped
            } else {
                TaskOutcome::Failed
            },
            code,
        )
    }
}

/// A tarefa neste destino grava ou lê no lado do usuário (cópia em pasta;
/// chave SSH num arquivo): pelo serviço, só com o token dele. Pasta de rede
/// com usuário cadastrado pelo administrador (Agente B2): o serviço entra
/// com esse usuário, sem o token do dono.
fn needs_user(cat: &Catalog, d: &DestinationRecord) -> Result<bool, Err> {
    if !is_remote(&d.kind) {
        return Ok(!secrets::has_network_credential(d));
    }
    if d.kind == KIND_SFTP {
        let auth = cat.sftp_details(&d.id).map_err(cat_err)?;
        return Ok(auth.is_some_and(|a| a.auth == "key"));
    }
    Ok(false)
}

/// Destinos em que a tarefa roda (conferência completa: só cópias em
/// pasta; a de servidor precisa baixar tudo antes).
fn targets(cat: &Catalog, repo_id: &str, k: TaskKind) -> Result<Vec<DestinationRecord>, Err> {
    let all = cat.destinations(Some(repo_id)).map_err(cat_err)?;
    Ok(match k {
        TaskKind::CopyCheckFull => all.into_iter().filter(|d| !is_remote(&d.kind)).collect(),
        _ => all,
    })
}

/// Senha ausente, errada ou ilegível na entrada.
const fn credential_error(code: &str) -> bool {
    matches!(
        code.as_bytes(),
        b"cli.secret_missing" | b"repo.wrong_password" | b"repo.wrong_recovery_key" | b"cli.stdin"
    )
}

/// Roda uma tarefa. `preview`: retenção só como prévia.
fn execute(
    cat: &Catalog,
    repo: &RepositoryRecord,
    k: TaskKind,
    d: Option<&DestinationRecord>,
    preview: bool,
) -> RunOutcome {
    match execute_inner(cat, repo, k, d, preview) {
        Ok(o) => o,
        Err(e) => RunOutcome::from_err(&e),
    }
}

fn execute_inner(
    cat: &Catalog,
    repo: &RepositoryRecord,
    k: TaskKind,
    d: Option<&DestinationRecord>,
    preview: bool,
) -> Result<RunOutcome, Err> {
    if let Some(d) = d
        && crate::agent_mode::ctx().is_some()
        && !panda_fs_windows::token::has_client()
        && needs_user(cat, d)?
    {
        return Ok(RunOutcome::with(TaskOutcome::Skipped, "agent.user_absent"));
    }
    let now = OffsetDateTime::now_utc();
    match (k, d) {
        (TaskKind::Send, Some(d)) => {
            #[allow(clippy::needless_update)]
            let opts = SendOptions {
                access: secrets::destination_access(d)?,
                ..Default::default()
            };
            match destination::send_with(cat, &d.id, &opts) {
                Ok(r) if r.result == panda_catalog::SendResult::Ok => Ok(RunOutcome::ok()),
                Ok(_) => Ok(RunOutcome::with(TaskOutcome::Failed, "destination.partial")),
                Err(f) => Err(crate::dest_cmds::eng_err_for(d, f.error)),
            }
        }
        (TaskKind::CopyCheck | TaskKind::CopyCheckFull, Some(d)) => {
            let access = secrets::destination_access(d)?;
            let creds = if k == TaskKind::CopyCheckFull {
                Some(secrets::credentials_for(Path::new(&d.location))?)
            } else {
                None
            };
            let c = destination::verify_copy_with(cat, &d.id, &access, creds.as_ref(), None)
                .map_err(|e| crate::dest_cmds::eng_err_for(d, e))?;
            Ok(if c.is_ok() {
                RunOutcome::ok()
            } else {
                RunOutcome::with(TaskOutcome::Problems, "destination.verify_failed")
            })
        }
        (TaskKind::RepoCheck, None) => {
            let opened = open_repo(true, cat, Path::new(&repo.location))?;
            let level = panda_repository::VerifyLevel::Quick;
            let report = opened
                .repo
                .verify(level)
                .map_err(|e| (e.code(), e.to_string()))?;
            if let Err(e) =
                panda_engine::sync_catalog_with(cat, &opened.repo, &report.snapshots, level)
            {
                tracing::warn!(
                    code = e.code(),
                    "catálogo não sincronizado após verificação"
                );
            }
            Ok(if report.is_ok() {
                RunOutcome::ok()
            } else {
                RunOutcome::with(TaskOutcome::Problems, "repository.verify_failed")
            })
        }
        (TaskKind::Retention, None) => {
            // Congelado ou sem regras: espera (nada é marcado nem apagado).
            if cat.freeze_state(&repo.id).map_err(cat_err)?.is_frozen() {
                return Ok(RunOutcome::with(TaskOutcome::Skipped, "security.frozen"));
            }
            if !cat
                .retention_policy(&repo.id)
                .map_err(cat_err)?
                .is_some_and(|p| p.has_rules())
            {
                return Ok(RunOutcome::with(
                    TaskOutcome::Skipped,
                    "retention.no_policy",
                ));
            }
            let mut o = open_repo(true, cat, Path::new(&repo.location))?;
            let e = |e: panda_engine::EngineError| (e.code(), e.to_string());
            if preview {
                retention::preview(cat, &o.repo, now).map_err(e)?;
                retention::gc_preview(cat, &o.repo, now).map_err(e)?;
                let _ = cat.record_audit("repository.gc_simulated", true, Some(&repo.id));
                return Ok(RunOutcome {
                    outcome: TaskOutcome::Preview,
                    code: None,
                });
            }
            retention::apply(cat, &o.repo, now).map_err(e)?;
            retention::collect_garbage(cat, &mut o, now).map_err(e)?;
            Ok(RunOutcome::ok())
        }
        _ => Ok(RunOutcome::with(TaskOutcome::Failed, "task.bad_target")),
    }
}

/// Uma linha do registro de uma execução (vai para o log do serviço; sem
/// caminhos).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunLine<'a> {
    repositorio: &'a str,
    tarefa: &'static str,
    destino: Option<&'a str>,
    resultado: &'static str,
    codigo: Option<&'a str>,
    automatica: bool,
}

/// Roda, registra no estado e na auditoria.
fn run_and_record(
    cat: &Catalog,
    repo: &RepositoryRecord,
    k: TaskKind,
    d: Option<&DestinationRecord>,
    st: &TaskState,
    automatic: bool,
    print_line: bool,
) -> Result<RunOutcome, Err> {
    let started = time_text(OffsetDateTime::now_utc());
    // Retenção automática: a primeira depois de ligar é só prévia.
    let preview = automatic && k == TaskKind::Retention && st.last_done_at.is_none();
    let r = execute(cat, repo, k, d, preview);
    record(cat, repo, k, d, &r, &started, automatic, print_line)?;
    Ok(r)
}

#[allow(clippy::too_many_arguments)]
fn record(
    cat: &Catalog,
    repo: &RepositoryRecord,
    k: TaskKind,
    d: Option<&DestinationRecord>,
    r: &RunOutcome,
    at: &str,
    automatic: bool,
    print_line: bool,
) -> Result<(), Err> {
    let target = d.map_or("", |d| d.id.as_str());
    cat.record_task_run(&repo.id, k, target, r.outcome, r.code.as_deref(), at)
        .map_err(cat_err)?;
    let detail = format!(
        "{} {}{}",
        if target.is_empty() { &repo.id } else { target },
        r.outcome.as_str(),
        r.code
            .as_deref()
            .map(|c| format!(" {c}"))
            .unwrap_or_default()
    );
    if r.outcome != TaskOutcome::Skipped
        && let Err(e) = cat.record_audit(
            &format!("task.{}", k.as_str()),
            matches!(r.outcome, TaskOutcome::Ok | TaskOutcome::Preview),
            Some(&detail),
        )
    {
        tracing::warn!(code = e.code(), "auditoria não registrada");
    }
    let line = RunLine {
        repositorio: &repo.id,
        tarefa: task_label(k),
        destino: d.map(|d| d.id.as_str()),
        resultado: r.outcome.as_str(),
        codigo: r.code.as_deref(),
        automatica: automatic,
    };
    if print_line && let Ok(s) = serde_json::to_string(&line) {
        println!("{s}");
    }
    Ok(())
}

/// Pedido de parada (o serviço fechou a entrada deste processo).
static STOP: AtomicBool = AtomicBool::new(false);

/// `agente tarefas`: uma rodada (só dentro do serviço).
pub(crate) fn run_due(dirs: &AppDirs) -> CmdResult {
    let Some(ctx) = crate::agent_mode::ctx() else {
        return Err((
            "agent.not_allowed",
            "as tarefas automáticas só rodam dentro do serviço".into(),
        ));
    };
    if !ctx.tasks {
        return Err((
            "agent.not_allowed",
            "as tarefas automáticas só rodam no processo de tarefas do serviço".into(),
        ));
    }
    std::thread::spawn(|| {
        use std::io::Read;
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        STOP.store(true, Ordering::SeqCst);
    });
    let cat = open_catalog(dirs)?;
    let now = OffsetDateTime::now_utc();
    let now_text = time_text(now);
    let on_battery = panda_fs_windows::power::on_battery().unwrap_or(false);
    let mut failed = false;
    for repo in cat.repositories().map_err(cat_err)? {
        let newest = cat
            .latest_commit_at(&repo.id)
            .map_err(cat_err)?
            .as_deref()
            .and_then(parse_time);
        for k in TaskKind::ALL {
            let s = cat.schedule(&repo.id, k).map_err(cat_err)?;
            if !s.enabled {
                continue;
            }
            let dests: Vec<Option<DestinationRecord>> = if k.per_destination() {
                targets(&cat, &repo.id, k)?.into_iter().map(Some).collect()
            } else {
                vec![None]
            };
            for d in dests {
                if STOP.load(Ordering::SeqCst) {
                    return Ok(ExitCode::SUCCESS);
                }
                let target = d.as_ref().map_or("", |d| d.id.as_str());
                let st = cat
                    .task_state(&repo.id, k, target, &now_text)
                    .map_err(cat_err)?;
                let facts = Facts {
                    now,
                    on_battery,
                    newest_commit: newest,
                    last_send_ok: d
                        .as_ref()
                        .and_then(|d| d.last_success_at.as_deref())
                        .and_then(parse_time),
                };
                match due(&s, &st, &facts) {
                    Due::Not => {}
                    Due::WaitPower => record(
                        &cat,
                        &repo,
                        k,
                        d.as_ref(),
                        &RunOutcome::with(TaskOutcome::Skipped, "power.on_battery"),
                        &now_text,
                        true,
                        true,
                    )?,
                    Due::Run => {
                        let r = run_and_record(&cat, &repo, k, d.as_ref(), &st, true, true)?;
                        failed |= r.outcome == TaskOutcome::Failed;
                    }
                }
            }
        }
    }
    Ok(if failed {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

// ------------------------------------------------------------ comandos

/// Maior intervalo que o dono (sem administrador) pode escolher pelo
/// serviço: o padrão. Mais longo que isso é quase desligar.
pub(crate) const fn user_max_minutes(k: TaskKind) -> u32 {
    k.default_every_minutes()
}

fn parse_every(text: &str) -> Result<u32, Err> {
    let bad = || {
        (
            "cli.args",
            format!("intervalo inválido: {text} (use minutos, horas ou dias, ex.: 30m, 6h, 7d)"),
        )
    };
    let d = panda_monitor::parse_duration(text).ok_or_else(bad)?;
    let secs = d.as_secs();
    if secs % 60 != 0 || d.subsec_nanos() != 0 {
        return Err(bad());
    }
    let minutes = u32::try_from(secs / 60).map_err(|_| bad())?;
    if !(1..=366 * DAY_MINUTES).contains(&minutes) {
        return Err((
            "cli.args",
            "o intervalo vai de 1 minuto a 366 dias".to_owned(),
        ));
    }
    Ok(minutes)
}

fn every_text(minutes: u32) -> String {
    if minutes.is_multiple_of(DAY_MINUTES) {
        format!("{}d", minutes / DAY_MINUTES)
    } else if minutes.is_multiple_of(60) {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

/// Fora do serviço nada roda sozinho: avisa.
fn local_note(json: bool) {
    if !json && crate::agent_mode::ctx().is_none() {
        println!(
            "Observação: as tarefas só rodam sozinhas pelo serviço do Windows (`agente adotar`); aqui a agenda fica só guardada."
        );
    }
}

pub fn run(json: bool, dirs: &AppDirs, cmd: &AgendaCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        AgendaCmd::Mostrar { repo } => show(json, &cat, repo.as_deref()),
        AgendaCmd::Definir {
            repo,
            tarefa,
            a_cada,
        } => {
            let id = crate::retention_cmds::registered_id(&cat, repo)?;
            let k = tarefa.kind();
            let minutes = parse_every(a_cada)?;
            if let Some(ctx) = crate::agent_mode::ctx()
                && !ctx.client_admin
                && minutes > user_max_minutes(k)
            {
                return Err((
                    "agent.needs_admin",
                    format!(
                        "um intervalo maior que o padrão ({}) reduz a proteção: rode num terminal aberto como administrador (UAC)",
                        every_text(user_max_minutes(k))
                    ),
                ));
            }
            cat.set_schedule(&id, k, true, minutes).map_err(cat_err)?;
            let _ = cat.record_audit(
                "schedule.set",
                true,
                Some(&format!("{id} {} {minutes}", k.as_str())),
            );
            if json {
                print_json(&cat.schedule(&id, k).map_err(cat_err)?);
            } else {
                println!(
                    "Agenda: {} a cada {} (ligada).",
                    task_label(k),
                    every_text(minutes)
                );
                if k == TaskKind::Retention {
                    println!(
                        "A primeira execução automática será só uma PRÉVIA (nada é marcado nem apagado); as seguintes aplicam as regras e coletam."
                    );
                }
            }
            local_note(json);
            Ok(ExitCode::SUCCESS)
        }
        AgendaCmd::Desligar { repo, tarefa } => {
            let id = crate::retention_cmds::registered_id(&cat, repo)?;
            let k = tarefa.kind();
            let cur = cat.schedule(&id, k).map_err(cat_err)?;
            cat.set_schedule(&id, k, false, cur.every_minutes)
                .map_err(cat_err)?;
            let _ = cat.record_audit(
                "schedule.disabled",
                true,
                Some(&format!("{id} {}", k.as_str())),
            );
            if json {
                print_json(&cat.schedule(&id, k).map_err(cat_err)?);
            } else {
                println!("Agenda: {} desligada.", task_label(k));
            }
            Ok(ExitCode::SUCCESS)
        }
        AgendaCmd::ExecutarAgora { repo, tarefa } => run_now(json, &cat, repo, tarefa.kind()),
    }
}

fn run_now(json: bool, cat: &Catalog, path: &Path, k: TaskKind) -> CmdResult {
    let id = crate::retention_cmds::registered_id(cat, path)?;
    let repo = cat
        .repositories()
        .map_err(cat_err)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(("repo.not_registered", "repositório não registrado".into()))?;
    let now = time_text(OffsetDateTime::now_utc());
    let dests: Vec<Option<DestinationRecord>> = if k.per_destination() {
        let t = targets(cat, &id, k)?;
        if t.is_empty() {
            return Err((
                "destination.none",
                "este repositório não tem destino para esta tarefa".into(),
            ));
        }
        t.into_iter().map(Some).collect()
    } else {
        vec![None]
    };
    let mut bad = false;
    for d in dests {
        let target = d.as_ref().map_or("", |d| d.id.as_str());
        cat.task_state(&id, k, target, &now).map_err(cat_err)?;
        let started = time_text(OffsetDateTime::now_utc());
        // Pedido à mão: senha ausente ou errada é erro de quem pediu (a
        // tela pede a senha e tenta de novo), não uma execução que falhou;
        // nada é registrado.
        let r = match execute_inner(cat, &repo, k, d.as_ref(), false) {
            Err(e) if credential_error(e.0) => return Err(e),
            Ok(o) => o,
            Err(e) => RunOutcome::from_err(&e),
        };
        // Com --json, a linha do registro; sem, uma frase.
        record(cat, &repo, k, d.as_ref(), &r, &started, false, json)?;
        if !json {
            println!(
                "{}{}: {}{}",
                task_label(k),
                d.as_ref()
                    .map(|d| format!(" ({})", d.location))
                    .unwrap_or_default(),
                outcome_pt(r.outcome),
                r.code
                    .as_deref()
                    .map(|c| format!(" [{c}]"))
                    .unwrap_or_default()
            );
        }
        bad |= !matches!(r.outcome, TaskOutcome::Ok | TaskOutcome::Preview);
    }
    Ok(if bad {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

const fn outcome_pt(o: TaskOutcome) -> &'static str {
    match o {
        TaskOutcome::Ok => "ok",
        TaskOutcome::Problems => "PROBLEMAS encontrados",
        TaskOutcome::Failed => "FALHOU",
        TaskOutcome::Skipped => "esperando",
        TaskOutcome::Preview => "prévia (nada apagado)",
    }
}

fn show(json: bool, cat: &Catalog, repo: Option<&Path>) -> CmdResult {
    let id = repo
        .map(|p| crate::retention_cmds::registered_id(cat, p))
        .transpose()?;
    let schedules = cat.schedules(id.as_deref()).map_err(cat_err)?;
    let states = cat.task_states(id.as_deref()).map_err(cat_err)?;
    if json {
        #[derive(Serialize)]
        struct Out<'a> {
            agendas: &'a [Schedule],
            estados: &'a [TaskState],
        }
        print_json(&Out {
            agendas: &schedules,
            estados: &states,
        });
        return Ok(ExitCode::SUCCESS);
    }
    let repos = cat.repositories().map_err(cat_err)?;
    let mut last_repo = "";
    for s in &schedules {
        if s.repository_id != last_repo {
            last_repo = &s.repository_id;
            let loc = repos
                .iter()
                .find(|r| r.id == s.repository_id)
                .map_or("?", |r| r.location.as_str());
            println!("Repositório {loc}");
        }
        println!(
            "  {:<22} {} a cada {}{}",
            task_label(s.task),
            if s.enabled { "ligada   " } else { "DESLIGADA" },
            every_text(s.every_minutes),
            if s.updated_at.is_none() {
                " (padrão)"
            } else {
                ""
            }
        );
        for st in states
            .iter()
            .filter(|st| st.repository_id == s.repository_id && st.task == s.task)
        {
            let when = st
                .last_attempt_at
                .as_deref()
                .map_or_else(|| "ainda não rodou".into(), utc_text_local);
            println!(
                "      {}última: {when} — {}{}{}",
                if st.target.is_empty() {
                    String::new()
                } else {
                    format!("destino {}: ", short(&st.target))
                },
                st.last_outcome.map_or("-", outcome_pt),
                st.last_code
                    .as_deref()
                    .map(|c| format!(" [{c}]"))
                    .unwrap_or_default(),
                if st.failures > 0 {
                    format!(" ({} falha(s) seguida(s))", st.failures)
                } else {
                    String::new()
                }
            );
        }
    }
    local_note(false);
    Ok(ExitCode::SUCCESS)
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

// ------------------------------------------------------------ resumo

/// Gravidade, em ordem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Level {
    Ok,
    Info,
    Atencao,
    Alerta,
}

/// Aviso para a bandeja: **sem caminhos** (pode aparecer na tela de
/// bloqueio). `id` muda só quando a situação muda (a bandeja não repete).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Notice {
    pub id: String,
    pub nivel: Level,
    pub titulo: &'static str,
    pub texto: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    pub nivel: Level,
    /// Texto da janela "Status" (pode ter caminhos: só o dono vê, com a
    /// sessão aberta).
    pub linhas: Vec<String>,
    pub avisos: Vec<Notice>,
}

/// Cópia sem envio completo há mais que isto vira aviso.
pub(crate) const STALE_COPY: Duration = Duration::days(3);
/// Trava S3 vencendo em menos que isto vira aviso.
pub(crate) const LOCK_SOON: Duration = Duration::days(7);
/// Falhas seguidas antes de avisar.
pub(crate) const FAILURES_TO_NOTIFY: u32 = 3;

fn failing_notice(st: &TaskState) -> Option<Notice> {
    let streak = st.last_done_at.as_deref().unwrap_or(&st.since);
    let key = format!(
        "{}:{}:{}:{streak}",
        st.repository_id,
        st.task.as_str(),
        st.target
    );
    match st.last_outcome? {
        TaskOutcome::Failed if st.failures >= FAILURES_TO_NOTIFY => Some(Notice {
            id: format!("falha:{key}"),
            nivel: Level::Atencao,
            titulo: match st.task {
                TaskKind::Send => "Envio para a cópia falhando",
                TaskKind::CopyCheck | TaskKind::CopyCheckFull => {
                    "Conferência da cópia não conseguiu rodar"
                }
                TaskKind::RepoCheck => "Verificação do repositório não conseguiu rodar",
                TaskKind::Retention => "Retenção automática não conseguiu rodar",
            },
            texto: "A tarefa falhou várias vezes seguidas e continua tentando. Veja o motivo com `pandabackup-cli agenda mostrar`.",
        }),
        TaskOutcome::Problems => Some(Notice {
            id: format!(
                "problema:{}:{}:{}:{}",
                st.repository_id,
                st.task.as_str(),
                st.target,
                st.last_done_at.as_deref().unwrap_or_default()
            ),
            nivel: Level::Alerta,
            titulo: match st.task {
                TaskKind::RepoCheck => "A verificação encontrou problemas no repositório",
                _ => "A conferência encontrou problemas na cópia",
            },
            texto: "Algo está corrompido ou foi alterado. Veja com `pandabackup-cli agenda mostrar` e confira com `repo verify` ou `destino verificar`.",
        }),
        TaskOutcome::Skipped if st.last_code.as_deref() == Some("agent.no_remembered_key") => {
            Some(Notice {
                id: format!("semchave:{key}"),
                nivel: Level::Atencao,
                titulo: "Tarefa esperando a chave do repositório",
                texto: "O serviço não tem a chave lembrada deste repositório: lembre com `pandabackup-cli repo senha lembrar`.",
            })
        }
        TaskOutcome::Preview => Some(Notice {
            id: format!("previa:{key}"),
            nivel: Level::Info,
            titulo: "Retenção automática: prévia feita",
            texto: "A primeira execução foi só uma prévia (nada foi apagado). Confira com `pandabackup-cli repo retencao previa`; as próximas aplicam as regras.",
        }),
        _ => None,
    }
}

/// Estado e avisos (para a bandeja; `agente resumo`).
pub(crate) fn summary(cat: &Catalog, now: OffsetDateTime) -> Result<Summary, Err> {
    let mut linhas = Vec::new();
    let mut avisos = Vec::new();
    let repos = cat.repositories().map_err(cat_err)?;
    if repos.is_empty() {
        linhas.push("Nenhum repositório.".into());
    }
    for r in &repos {
        let newest = cat.latest_commit_at(&r.id).map_err(cat_err)?;
        linhas.push(format!(
            "Repositório {}: último snapshot {}",
            r.location,
            newest
                .as_deref()
                .map_or_else(|| "nenhum".into(), utc_text_local)
        ));
        let send_on = cat
            .schedule(&r.id, TaskKind::Send)
            .map_err(cat_err)?
            .enabled;
        for d in cat.destinations(Some(&r.id)).map_err(cat_err)? {
            let last = d.last_success_at.as_deref();
            linhas.push(format!(
                "  Cópia {}: último envio completo {}",
                d.location,
                last.map_or_else(|| "nunca".into(), utc_text_local)
            ));
            let reference = last
                .and_then(parse_time)
                .or_else(|| parse_time(&d.created_at));
            if send_on && reference.is_some_and(|t| now - t > STALE_COPY) {
                avisos.push(Notice {
                    id: format!("atrasada:{}:{}", d.id, last.unwrap_or("nunca")),
                    nivel: Level::Atencao,
                    titulo: "Cópia atrasada",
                    texto: "Uma cópia do backup não recebe envio completo há mais de 3 dias. Confira se o disco ou o servidor está disponível.",
                });
            }
            if let Some(until) = cat
                .destination_lock(&d.id)
                .map_err(cat_err)?
                .and_then(|l| l.renewed_until)
                && parse_time(&until).is_some_and(|t| t - now < LOCK_SOON)
            {
                avisos.push(Notice {
                    id: format!("trava:{}:{until}", d.id),
                    nivel: Level::Atencao,
                    titulo: "Trava da cópia imutável vencendo",
                    texto: "A proteção contra exclusão de uma cópia S3 vence em menos de 7 dias; um envio completo a estende.",
                });
            }
        }
    }
    for f in cat.monitored_folders().map_err(cat_err)? {
        let state = match f.state {
            panda_catalog::MonitorState::Active => "ativa",
            panda_catalog::MonitorState::Stopped => "parada",
            panda_catalog::MonitorState::Unavailable => "INDISPONÍVEL",
            panda_catalog::MonitorState::VolumeMismatch => "DISCO TROCADO",
        };
        linhas.push(format!("Pasta {}: {state}", f.source_path));
        if matches!(
            f.state,
            panda_catalog::MonitorState::Unavailable | panda_catalog::MonitorState::VolumeMismatch
        ) {
            avisos.push(Notice {
                id: format!(
                    "pasta:{}:{}:{}",
                    f.id,
                    f.state.as_str(),
                    f.last_snapshot_id.as_deref().unwrap_or_default()
                ),
                nivel: Level::Atencao,
                titulo: "Pasta monitorada indisponível",
                texto: "Uma pasta monitorada não está acessível; o backup dela fica parado até ela voltar.",
            });
        }
    }
    let alerts = cat.security_alerts(None, true).map_err(cat_err)?;
    if !alerts.is_empty() {
        linhas.push(format!(
            "ALERTAS DE SEGURANÇA ABERTOS: {} (exclusões congeladas)",
            alerts.len()
        ));
    }
    for a in &alerts {
        avisos.push(Notice {
            id: format!("alerta:{}", a.id),
            nivel: Level::Alerta,
            titulo: "Atividade suspeita",
            texto: "O PANDA BACKUP abriu um alerta de segurança e congelou as exclusões do repositório. Veja com `pandabackup-cli seguranca status`.",
        });
    }
    for st in cat.task_states(None).map_err(cat_err)? {
        if let Some(n) = failing_notice(&st) {
            linhas.push(format!(
                "Tarefa {}: {}{}",
                task_label(st.task),
                st.last_outcome.map_or("-", outcome_pt),
                st.last_code
                    .as_deref()
                    .map(|c| format!(" [{c}]"))
                    .unwrap_or_default()
            ));
            avisos.push(n);
        }
    }
    let nivel = avisos
        .iter()
        .map(|a| a.nivel)
        .filter(|l| *l != Level::Info)
        .max()
        .unwrap_or(Level::Ok);
    Ok(Summary {
        nivel,
        linhas,
        avisos,
    })
}

/// `agente resumo`.
pub(crate) fn run_summary(dirs: &AppDirs) -> CmdResult {
    let cat = open_catalog(dirs)?;
    print_json(&summary(&cat, OffsetDateTime::now_utc())?);
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: &str = "2026-12-01T00:00:00.000000Z";

    fn t(s: &str) -> OffsetDateTime {
        parse_time(s).unwrap()
    }

    fn sched(k: TaskKind, every: u32) -> Schedule {
        Schedule {
            repository_id: "r".into(),
            task: k,
            enabled: true,
            every_minutes: every,
            updated_at: None,
        }
    }

    fn state(k: TaskKind) -> TaskState {
        TaskState {
            repository_id: "r".into(),
            task: k,
            target: String::new(),
            since: T0.into(),
            last_attempt_at: None,
            last_outcome: None,
            last_code: None,
            last_done_at: None,
            failures: 0,
        }
    }

    fn facts(now: &str) -> Facts {
        Facts {
            now: t(now),
            on_battery: false,
            newest_commit: None,
            last_send_ok: None,
        }
    }

    #[test]
    fn a_periodic_task_runs_one_interval_after_it_started_being_tracked() {
        let s = sched(TaskKind::RepoCheck, 7 * DAY_MINUTES);
        let st = state(TaskKind::RepoCheck);
        assert_eq!(due(&s, &st, &facts("2026-12-07T23:59:00Z")), Due::Not);
        assert_eq!(due(&s, &st, &facts("2026-12-08T00:00:00Z")), Due::Run);
        let off = Schedule {
            enabled: false,
            ..s.clone()
        };
        assert_eq!(due(&off, &st, &facts("2027-01-01T00:00:00Z")), Due::Not);
    }

    #[test]
    fn missed_runs_happen_once_when_the_computer_comes_back() {
        // Desligado por um mês: uma execução (não uma por semana perdida).
        let s = sched(TaskKind::RepoCheck, 7 * DAY_MINUTES);
        let mut st = state(TaskKind::RepoCheck);
        assert_eq!(due(&s, &st, &facts("2027-01-01T00:00:00Z")), Due::Run);
        st.last_attempt_at = Some("2027-01-01T00:00:00.000000Z".into());
        st.last_done_at = st.last_attempt_at.clone();
        st.last_outcome = Some(TaskOutcome::Ok);
        assert_eq!(due(&s, &st, &facts("2027-01-01T00:01:00Z")), Due::Not);
        assert_eq!(due(&s, &st, &facts("2027-01-08T00:00:00Z")), Due::Run);
    }

    #[test]
    fn failures_wait_longer_each_time_up_to_an_hour() {
        assert_eq!(retry_wait(1), Duration::seconds(30));
        assert_eq!(retry_wait(2), Duration::minutes(1));
        assert_eq!(retry_wait(4), Duration::minutes(4));
        assert_eq!(retry_wait(20), Duration::hours(1));
        assert_eq!(retry_wait(u32::MAX), Duration::hours(1));
        let s = sched(TaskKind::RepoCheck, 60);
        let mut st = state(TaskKind::RepoCheck);
        st.last_attempt_at = Some("2026-12-02T00:00:00.000000Z".into());
        st.last_outcome = Some(TaskOutcome::Failed);
        st.failures = 3;
        assert_eq!(due(&s, &st, &facts("2026-12-02T00:01:59Z")), Due::Not);
        assert_eq!(due(&s, &st, &facts("2026-12-02T00:02:00Z")), Due::Run);
        // Esperando uma condição: de novo em 15 min.
        st.last_outcome = Some(TaskOutcome::Skipped);
        assert_eq!(due(&s, &st, &facts("2026-12-02T00:14:59Z")), Due::Not);
        assert_eq!(due(&s, &st, &facts("2026-12-02T00:15:00Z")), Due::Run);
    }

    #[test]
    fn a_new_snapshot_triggers_a_send_at_most_every_15_minutes() {
        let s = sched(TaskKind::Send, DAY_MINUTES);
        let mut st = state(TaskKind::Send);
        let mut f = facts("2026-12-01T01:00:00Z");
        // Sem snapshot: só o prazo diário.
        assert_eq!(due(&s, &st, &f), Due::Not);
        f.newest_commit = Some(t("2026-12-01T00:59:00Z"));
        assert_eq!(due(&s, &st, &f), Due::Run);
        st.last_attempt_at = Some("2026-12-01T01:00:00.000000Z".into());
        st.last_done_at = st.last_attempt_at.clone();
        st.last_outcome = Some(TaskOutcome::Ok);
        // Nada novo desde o envio.
        f.now = t("2026-12-01T02:00:00Z");
        assert_eq!(due(&s, &st, &f), Due::Not);
        // Snapshot novo, mas o último envio foi há menos de 15 min.
        f.newest_commit = Some(t("2026-12-01T01:05:00Z"));
        f.now = t("2026-12-01T01:10:00Z");
        assert_eq!(due(&s, &st, &f), Due::Not);
        f.now = t("2026-12-01T01:15:00Z");
        assert_eq!(due(&s, &st, &f), Due::Run);
        // Um envio manual mais novo não esconde o automático antigo: na
        // dúvida, envia (um envio sem nada novo não grava nada).
        f.last_send_ok = Some(t("2026-12-01T01:06:00Z"));
        assert_eq!(due(&s, &st, &f), Due::Run);
        // Sem envio automático ainda: o manual vale de referência.
        let st0 = state(TaskKind::Send);
        assert_eq!(due(&s, &st0, &f), Due::Not);
        // Prazo máximo: um dia depois do último, mesmo sem nada novo.
        f.newest_commit = None;
        f.now = t("2026-12-02T01:00:00Z");
        assert_eq!(due(&s, &st, &f), Due::Run);
    }

    #[test]
    fn heavy_tasks_wait_for_power_for_up_to_a_day() {
        let s = sched(TaskKind::Retention, DAY_MINUTES);
        let st = state(TaskKind::Retention);
        let mut f = facts("2026-12-02T00:00:00Z");
        f.on_battery = true;
        assert_eq!(due(&s, &st, &f), Due::WaitPower);
        f.now = t("2026-12-03T00:00:00Z");
        assert_eq!(due(&s, &st, &f), Due::Run);
        // Tarefa leve não espera.
        let s = sched(TaskKind::RepoCheck, DAY_MINUTES);
        f.now = t("2026-12-02T00:00:00Z");
        assert_eq!(due(&s, &st, &f), Due::Run);
    }

    #[test]
    fn errors_that_mean_waiting_are_not_failures() {
        for c in [
            "agent.no_remembered_key",
            "agent.user_absent",
            "security.frozen",
        ] {
            let r = RunOutcome::from_err(&(c, String::new()));
            assert_eq!(r.outcome, TaskOutcome::Skipped, "{c}");
        }
        let r = RunOutcome::from_err(&("destination.unavailable", "E:\\x".into()));
        assert_eq!(r.outcome, TaskOutcome::Failed);
        // Só o código fica registrado (a mensagem pode ter caminhos).
        assert_eq!(r.code.as_deref(), Some("destination.unavailable"));
    }

    #[test]
    fn intervals_are_whole_minutes_between_one_minute_and_366_days() {
        assert_eq!(parse_every("30m"), Ok(30));
        assert_eq!(parse_every("6h"), Ok(360));
        assert_eq!(parse_every("7d"), Ok(7 * DAY_MINUTES));
        assert_eq!(parse_every("366d"), Ok(366 * DAY_MINUTES));
        for bad in ["0m", "30s", "90s", "367d", "1500ms", "x", ""] {
            assert!(parse_every(bad).is_err(), "{bad}");
        }
        assert_eq!(every_text(30), "30m");
        assert_eq!(every_text(360), "6h");
        assert_eq!(every_text(2 * DAY_MINUTES), "2d");
    }

    #[test]
    fn notices_say_nothing_about_paths_and_change_only_with_the_situation() {
        let mut st = state(TaskKind::Send);
        st.target = "d1".into();
        st.last_outcome = Some(TaskOutcome::Failed);
        st.failures = FAILURES_TO_NOTIFY - 1;
        assert_eq!(failing_notice(&st), None);
        st.failures = FAILURES_TO_NOTIFY;
        let a = failing_notice(&st).unwrap();
        st.failures += 5;
        st.last_attempt_at = Some("2026-12-09T00:00:00.000000Z".into());
        // Mesma sequência de falhas: mesmo aviso (a bandeja não repete).
        assert_eq!(failing_notice(&st).unwrap().id, a.id);
        // Depois de um envio bom e nova sequência: aviso novo.
        st.last_done_at = Some("2026-12-08T00:00:00.000000Z".into());
        assert_ne!(failing_notice(&st).unwrap().id, a.id);
        assert!(!a.texto.contains('\\') && !a.titulo.contains('\\'));
        st.last_outcome = Some(TaskOutcome::Problems);
        assert_eq!(failing_notice(&st).unwrap().nivel, Level::Alerta);
        st.last_outcome = Some(TaskOutcome::Ok);
        assert_eq!(failing_notice(&st), None);
    }
}
