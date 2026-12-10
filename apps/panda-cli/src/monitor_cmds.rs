//! Comandos de monitoramento contínuo (Fase 4).

use crate::repo_cmds::open_catalog;
use crate::{APP_VERSION, CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{AlertKind, GapReason, MonitorState, MonitoredFolder, PauseReason};
use panda_engine::warning_for;
use panda_fs_windows::AppDirs;
use panda_monitor::{FolderSettings, MonitorOptions, Notice, parse_duration};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Sinal de parada ligado pelo Ctrl+C.
static STOP: AtomicBool = AtomicBool::new(false);
pub(crate) const MONITOR_LOCK: &str = "monitor.lock";

#[derive(Subcommand, Debug)]
pub enum MonitorCmd {
    /// Cadastra uma pasta para backup automático a cada alteração.
    Add {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Pasta a monitorar (com tudo o que houver dentro).
        #[arg(long, value_name = "PASTA")]
        dir: PathBuf,
        /// Tempo sem novas alterações antes do backup (ex.: 10s).
        #[arg(long, value_name = "TEMPO", default_value = "10s")]
        estabilidade: String,
        /// Teto de espera para pasta que não para de mudar (ex.: 5m).
        #[arg(long, value_name = "TEMPO", default_value = "5m")]
        teto: String,
        /// Conferência completa periódica (ex.: 1h).
        #[arg(long, value_name = "TEMPO", default_value = "1h")]
        conferencia: String,
    },
    /// Monitora as pastas cadastradas até Ctrl+C.
    Run,
    /// Estado, fila, último backup e lacunas de cada pasta.
    Status,
    /// Deixa de monitorar uma pasta. Nenhum backup é apagado.
    Remove {
        /// Identificador da pasta (veja `monitor status`).
        id: String,
    },
    /// Pausa uma pasta: as mudanças continuam indo para a fila, sem
    /// backup, até `monitor retomar`.
    Pausar {
        /// Identificador ou caminho da pasta.
        pasta: String,
    },
    /// Retoma uma pasta pausada. Depois de um alerta, exige o alerta
    /// resolvido e abre o repositório (senha).
    Retomar {
        /// Identificador ou caminho da pasta.
        pasta: String,
    },
}

fn duration(name: &str, s: &str) -> Result<Duration, (&'static str, String)> {
    parse_duration(s).ok_or((
        "monitor.settings",
        format!("{name}: tempo inválido \"{s}\" (use ms, s, m, h ou d; ex.: 10s)"),
    ))
}

fn mon_err(e: panda_monitor::MonitorError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

pub fn run(json: bool, dirs: &AppDirs, cmd: &MonitorCmd) -> CmdResult {
    match cmd {
        MonitorCmd::Add {
            repo,
            dir,
            estabilidade,
            teto,
            conferencia,
        } => {
            let settings = FolderSettings {
                stability: duration("--estabilidade", estabilidade)?,
                max_wait: duration("--teto", teto)?,
                reconcile_interval: duration("--conferencia", conferencia)?,
            };
            let cat = open_catalog(dirs)?;
            let creds = crate::secrets::credentials_for(repo)?;
            let f =
                panda_monitor::add_folder_with(&cat, repo, dir, settings, Some(&dirs.root), &creds)
                    .map_err(mon_err)?;
            if json {
                print_json(&f);
            } else {
                println!("Pasta cadastrada: {}", f.source_path);
                println!("Identificador: {}", f.id);
                println!(
                    "Backup após {} sem alterações (no máximo a cada {}); conferência completa a cada {}.",
                    estabilidade, teto, conferencia
                );
                println!("Para começar: pandabackup-cli monitor run");
            }
            Ok(ExitCode::SUCCESS)
        }
        MonitorCmd::Run => run_monitor(json, dirs),
        MonitorCmd::Pausar { pasta } => crate::security_cmds::pause(json, dirs, pasta),
        MonitorCmd::Retomar { pasta } => crate::security_cmds::resume(json, dirs, pasta),
        MonitorCmd::Status => status(json, dirs),
        MonitorCmd::Remove { id } => {
            let cat = open_catalog(dirs)?;
            // Remover a pasta tiraria a pausa do alerta sem a senha.
            if let Some(p) = cat.folder_pause(id).map_err(cat_err)?
                && p.reason == PauseReason::Alert
            {
                return Err((
                    "security.alert_pause",
                    "a pasta está pausada por um alerta: decida (`seguranca resolver`) e retome (`monitor retomar`) antes de removê-la".into(),
                ));
            }
            match cat.remove_monitored_folder(id).map_err(cat_err)? {
                Some(r) => {
                    if json {
                        print_json(&r);
                    } else {
                        println!("Pasta não é mais monitorada. Nenhum backup foi apagado.");
                        if r.pending_events > 0 {
                            println!(
                                "{} alteração(ões) ainda não copiada(s) deixaram de ser acompanhadas.",
                                r.pending_events
                            );
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                None => Err(("monitor.not_found", format!("pasta {id} não cadastrada"))),
            }
        }
    }
}

/// Monitor rodando como administrador com cópia de sombra: as pastas vêm
/// do catálogo, que qualquer programa do usuário sem privilégio consegue
/// alterar. Sem confirmação no console, uma pasta cadastrada por um
/// programa malicioso (ex.: `C:\Windows\System32\config`) seria lida com
/// privilégio pela cópia de sombra. Com `--vss nunca`, só um aviso.
fn confirm_elevated(
    cat: &panda_catalog::Catalog,
    vss: panda_engine::VssMode,
) -> Result<(), (&'static str, String)> {
    let folders = cat.monitored_folders().map_err(cat_err)?;
    eprintln!(
        "ATENÇÃO: o monitor está rodando como ADMINISTRADOR. Estas pastas serão lidas com privilégio:"
    );
    for f in &folders {
        eprintln!("  {}", f.source_path);
    }
    if vss == panda_engine::VssMode::Never {
        eprintln!(
            "Confira se todas foram cadastradas por você. Rodar o monitor como administrador sem a cópia de sombra não traz vantagem."
        );
        return Ok(());
    }
    eprint!("Todas foram cadastradas por você? Digite SIM para continuar: ");
    let _ = std::io::Write::flush(&mut std::io::stderr());
    let answer = panda_fs_windows::console::read_line_on_console()
        .map_err(|e| ("cli.console", e.to_string()))?;
    let ok = answer
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("sim"));
    let detail = format!("{} pasta(s)", folders.len());
    if let Err(e) = cat.record_audit("monitor.elevated_confirmation", ok, Some(&detail)) {
        tracing::warn!(code = e.code(), "confirmação não registrada na auditoria");
    }
    match (answer, ok) {
        (_, true) => Ok(()),
        (None, _) => Err((
            "monitor.elevated_confirmation",
            "rodando como administrador com cópia de sombra, as pastas precisam ser confirmadas no console; abra um terminal interativo ou use --vss nunca".to_owned(),
        )),
        (Some(_), false) => Err((
            "monitor.elevated_confirmation",
            "pastas não confirmadas; nada foi feito".to_owned(),
        )),
    }
}

fn run_monitor(json: bool, dirs: &AppDirs) -> CmdResult {
    let cat = open_catalog(dirs)?;
    // Um monitor por vez (dois gravariam snapshots em dobro).
    let _lock =
        panda_fs_windows::lock::acquire(&dirs.root.join(MONITOR_LOCK), Duration::from_millis(300))
            .map_err(|_| {
                (
                    "monitor.already_running",
                    "outro `monitor run` já está rodando".to_owned(),
                )
            })?;
    if crate::agent_mode::ctx().is_some() {
        // No serviço: para quando o serviço fecha a entrada padrão (parada
        // ordenada, nunca no meio de um snapshot).
        std::thread::spawn(|| {
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            STOP.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    } else {
        panda_fs_windows::console::stop_on_ctrl_c(&STOP)
            .map_err(|e| ("monitor.ctrl_c", e.to_string()))?;
    }
    // Repositórios cifrados: chave lembrada ou senha pedida uma vez aqui;
    // a chave mestra fica só na memória enquanto o monitor roda.
    let mut opts = MonitorOptions::new(APP_VERSION);
    opts.vss = crate::vss_mode();
    // No serviço o token é "elevado" (conta de serviço), mas não é de
    // administrador: as pastas só entram com UAC ou pelo dono, que precisa
    // conseguir lê-las, e a leitura é feita com os direitos do dono.
    if crate::agent_mode::ctx().is_none() && panda_fs_windows::vss::is_elevated() {
        confirm_elevated(&cat, opts.vss)?;
    }
    let mut weakest = u16::MAX;
    let repos = cat.repositories().map_err(cat_err)?;
    let used: std::collections::HashSet<String> = cat
        .monitored_folders()
        .map_err(cat_err)?
        .into_iter()
        .map(|f| f.repository_id)
        .collect();
    for r in repos.iter().filter(|r| used.contains(&r.id)) {
        let path = std::path::PathBuf::from(&r.location);
        let creds = crate::secrets::credentials_for(&path)?;
        if let panda_repository::Credentials::None = creds {
            let on_disk = panda_repository::Repository::probe(&path)
                .map(|h| h.format_version)
                .unwrap_or(0);
            weakest = weakest.min(on_disk);
            continue;
        }
        let (repo, _) = panda_repository::Repository::open_with(&path, &creds)
            .map_err(|e| (e.code(), e.to_string()))?;
        weakest = weakest.min(repo.format_version());
        if let Some(k) = repo.master_key() {
            opts.credentials
                .insert(path, panda_repository::Credentials::Master(k.clone()));
        }
    }
    if !json {
        println!("{}", warning_for(weakest));
        println!(
            "Monitorando. O backup guarda o estado de cada arquivo depois que ele para de mudar, não cada gravação intermediária. Ctrl+C para parar."
        );
    }
    let summary =
        panda_monitor::run(&cat, &opts, &STOP, &mut |n| print_notice(json, &n)).map_err(mon_err)?;
    if !json {
        println!(
            "Monitor parado. Ciclos: {}, snapshots gravados: {}, conferências sem alteração: {}, erros: {}.",
            summary.cycles, summary.snapshots, summary.unchanged, summary.errors
        );
        if summary.events_rejected > 0 {
            println!(
                "{} aviso(s) de alteração não couberam na fila; as conferências completas cobriram essas pastas.",
                summary.events_rejected
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "notice")]
enum NoticeOut<'a> {
    Watching {
        folder: &'a str,
    },
    Unavailable {
        folder: &'a str,
        detail: &'a str,
    },
    VolumeMismatch {
        folder: &'a str,
    },
    Gap {
        folder: &'a str,
        reason: GapReason,
        since: &'a str,
    },
    Committed {
        folder: &'a str,
        snapshot_id: &'a str,
        files: u64,
        unchanged: u64,
        kept_previous: u64,
        skipped: usize,
    },
    Unchanged {
        folder: &'a str,
        files: u64,
    },
    Scan {
        folder: &'a str,
        by_journal: bool,
        listed_dirs: u64,
        records: u64,
        reason: Option<&'a str>,
    },
    RetryScheduled {
        folder: &'a str,
        after_ms: u128,
    },
    Vss {
        folder: &'a str,
        used: bool,
        detail: Option<&'a str>,
    },
    Error {
        folder: &'a str,
        code: &'a str,
        message: &'a str,
    },
    Alert {
        folder: Option<&'a str>,
        alert_id: &'a str,
        kind: AlertKind,
        reasons: &'a [String],
    },
    Paused {
        folder: &'a str,
        reason: PauseReason,
    },
    Resumed {
        folder: &'a str,
    },
}

fn print_notice(json: bool, n: &Notice) {
    let at = panda_repository::now_utc();
    if json {
        let out = match n {
            Notice::Watching { folder } => NoticeOut::Watching { folder },
            Notice::Unavailable { folder, detail } => NoticeOut::Unavailable { folder, detail },
            Notice::VolumeMismatch { folder } => NoticeOut::VolumeMismatch { folder },
            Notice::Gap {
                folder,
                reason,
                since,
            } => NoticeOut::Gap {
                folder,
                reason: *reason,
                since,
            },
            Notice::Committed {
                folder,
                snapshot_id,
                files,
                unchanged,
                kept_previous,
                skipped,
            } => NoticeOut::Committed {
                folder,
                snapshot_id,
                files: *files,
                unchanged: *unchanged,
                kept_previous: *kept_previous,
                skipped: *skipped,
            },
            Notice::Unchanged { folder, files } => NoticeOut::Unchanged {
                folder,
                files: *files,
            },
            Notice::Scan {
                folder,
                by_journal,
                listed_dirs,
                records,
                reason,
            } => NoticeOut::Scan {
                folder,
                by_journal: *by_journal,
                listed_dirs: *listed_dirs,
                records: *records,
                reason: reason.as_deref(),
            },
            Notice::RetryScheduled { folder, after } => NoticeOut::RetryScheduled {
                folder,
                after_ms: after.as_millis(),
            },
            Notice::Vss {
                folder,
                used,
                detail,
            } => NoticeOut::Vss {
                folder,
                used: *used,
                detail: detail.as_deref(),
            },
            Notice::Error {
                folder,
                code,
                message,
            } => NoticeOut::Error {
                folder,
                code,
                message,
            },
            Notice::Alert {
                folder,
                alert_id,
                kind,
                reasons,
            } => NoticeOut::Alert {
                folder: folder.as_deref(),
                alert_id,
                kind: *kind,
                reasons,
            },
            Notice::Paused { folder, reason } => NoticeOut::Paused {
                folder,
                reason: *reason,
            },
            Notice::Resumed { folder } => NoticeOut::Resumed { folder },
        };
        if let Ok(s) = serde_json::to_string(&out) {
            println!("{s}");
        }
        return;
    }
    let line = match n {
        Notice::Watching { folder } => format!("Vigiando {folder}"),
        Notice::Unavailable { folder, detail } => format!(
            "PASTA INDISPONÍVEL: {folder} ({detail}). Nada será gravado até ela voltar; isso não conta como exclusão."
        ),
        Notice::VolumeMismatch { folder } => format!(
            "ATENÇÃO: no lugar de {folder} há outro disco ou outra pasta. Nada será gravado até a pasta original voltar."
        ),
        Notice::Gap {
            folder,
            reason,
            since,
        } => format!(
            "Lacuna registrada em {folder}: {} (desde {since}). Alterações nesse período são conferidas pela reconciliação.",
            reason.describe()
        ),
        Notice::Committed {
            folder,
            snapshot_id,
            files,
            unchanged,
            kept_previous,
            skipped,
        } => {
            let mut s = format!(
                "Backup gravado de {folder}: snapshot {snapshot_id}, {files} arquivo(s) ({unchanged} sem alteração, aproveitado(s))"
            );
            if *kept_previous > 0 {
                s.push_str(&format!(
                    "; {kept_previous} item(ns) em uso ficou(aram) com a versão anterior"
                ));
            }
            if *skipped > 0 {
                s.push_str(&format!(
                    "; {skipped} item(ns) não copiado(s) (veja `snapshot show`)"
                ));
            }
            s
        }
        Notice::Unchanged { folder, files } => {
            format!("Conferido {folder}: {files} arquivo(s), nada mudou desde o último backup")
        }
        Notice::Scan {
            folder,
            by_journal: true,
            listed_dirs,
            ..
        } => format!(
            "  ({folder}: pelo registro de mudanças do Windows, {listed_dirs} pasta(s) relistada(s))"
        ),
        Notice::Scan {
            folder,
            listed_dirs,
            reason,
            ..
        } => format!(
            "  ({folder}: pasta inteira conferida, {listed_dirs} pasta(s); {})",
            reason.as_deref().unwrap_or("conferência completa")
        ),
        Notice::RetryScheduled { folder, after } => format!(
            "Nova tentativa em {folder} daqui a {} s (arquivos em uso ou erro).",
            after.as_secs().max(1)
        ),
        Notice::Vss {
            folder,
            used: true,
            detail: None,
        } => format!("{folder} lida de uma cópia de sombra (VSS)."),
        Notice::Vss {
            folder,
            used: true,
            detail: Some(d),
        } => format!(
            "{folder} lida de uma cópia de sombra (VSS), mas writer(s) relataram falha: {d}. Os arquivos desses programas podem não estar num ponto consistente."
        ),
        Notice::Vss {
            folder,
            used: false,
            detail,
        } => format!(
            "Cópia de sombra (VSS) não usada em {folder}: {}. Arquivos em uso ficam com a versão anterior.",
            detail.as_deref().unwrap_or("motivo desconhecido")
        ),
        Notice::Error {
            folder,
            code,
            message,
        } => format!("ERRO em {folder} [{code}]: {message}"),
        Notice::Alert {
            folder: Some(folder),
            alert_id,
            reasons,
            ..
        } => format!(
            "*** ATIVIDADE SUSPEITA em {folder} (alerta {alert_id}): {}. O backup deste ciclo foi gravado e marcado; a pasta foi PAUSADA e as exclusões do repositório estão CONGELADAS. Isto é uma suspeita, não uma confirmação: confira com `seguranca status` e decida com `seguranca resolver`.",
            reasons.join("; ")
        ),
        Notice::Alert {
            folder: None,
            alert_id,
            reasons,
            ..
        } => format!(
            "*** ARQUIVOS DO REPOSITÓRIO SUMIRAM OU MUDARAM (alerta {alert_id}): {}. As exclusões do repositório estão CONGELADAS. Confira com `seguranca status`.",
            reasons.join("; ")
        ),
        Notice::Paused { folder, reason } => match reason {
            PauseReason::Manual => format!(
                "{folder} está PAUSADA (pedido manual): as mudanças ficam na fila, sem backup, até `monitor retomar`."
            ),
            PauseReason::Alert => format!(
                "{folder} está PAUSADA por um alerta: as mudanças ficam na fila, sem backup, até a decisão (`seguranca status`)."
            ),
        },
        Notice::Resumed { folder } => {
            format!("{folder} retomada: as mudanças da fila entram no próximo backup.")
        }
    };
    println!("[{at}] {line}");
}

fn state_text(s: MonitorState) -> &'static str {
    match s {
        MonitorState::Stopped => "parado",
        MonitorState::Active => "monitorando",
        MonitorState::Unavailable => "pasta indisponível",
        MonitorState::VolumeMismatch => "outro disco/pasta no lugar",
    }
}

fn status(json: bool, dirs: &AppDirs) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let folders = cat.monitored_folders().map_err(cat_err)?;
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Out {
        folder: MonitoredFolder,
        gaps: Vec<panda_catalog::Gap>,
        pause: Option<panda_catalog::MonitorPause>,
        /// Último ciclo: pelo USN Journal ou pasta inteira (ADR-033).
        journal: Option<panda_catalog::JournalState>,
    }
    let mut out = Vec::new();
    for f in folders {
        let gaps = cat.monitor_gaps(&f.id, 5).map_err(cat_err)?;
        let pause = cat.folder_pause(&f.id).map_err(cat_err)?;
        let journal = cat.monitor_journal(&f.id).map_err(cat_err)?;
        out.push(Out {
            folder: f,
            gaps,
            pause,
            journal,
        });
    }
    if json {
        print_json(&out);
        return Ok(ExitCode::SUCCESS);
    }
    if out.is_empty() {
        println!("Nenhuma pasta monitorada. Cadastre com `monitor add <repo> --dir <pasta>`.");
        return Ok(ExitCode::SUCCESS);
    }
    for o in &out {
        let f = &o.folder;
        println!("{}  [{}]", f.source_path, f.id);
        let mut st = state_text(f.state).to_owned();
        if let Some(d) = &f.state_detail {
            st.push_str(&format!(" ({d})"));
        }
        println!("  Estado: {st}");
        match &o.pause {
            Some(p) if p.reason == PauseReason::Alert => println!(
                "  PAUSADA por alerta ({}) desde {}: sem backup até a decisão (`seguranca status`)",
                p.alert_id.as_deref().unwrap_or("?"),
                p.since
            ),
            Some(p) => println!(
                "  PAUSADA (manual) desde {}: sem backup até `monitor retomar`",
                p.since
            ),
            None => {}
        }
        println!("  Alterações na fila: {}", f.pending_events);
        println!(
            "  Último backup: {}",
            f.last_snapshot_id.as_deref().unwrap_or("nenhum ainda")
        );
        println!(
            "  Última conferência: {}",
            f.last_reconciled_at.as_deref().unwrap_or("nunca")
        );
        match &o.journal {
            Some(j) if j.last_by_journal => println!(
                "  Último ciclo: pelo registro de mudanças do Windows ({} pasta(s) relistada(s), {} registro(s))",
                j.last_listed_dirs, j.last_records
            ),
            Some(j) => println!(
                "  Último ciclo: pasta inteira conferida ({}; {} pasta(s))",
                panda_engine::journal::reason_text(j.last_reason.as_deref().unwrap_or("")),
                j.last_listed_dirs
            ),
            None => {}
        }
        println!(
            "  Espera: {} ms sem alterações (teto {} ms); conferência a cada {} s",
            f.stability_ms, f.max_wait_ms, f.reconcile_interval_s
        );
        if !o.gaps.is_empty() {
            println!(
                "  Lacunas recentes (períodos em que alterações podem não ter sido vistas na hora):"
            );
            for g in &o.gaps {
                println!(
                    "    - {} → {}: {}",
                    g.started_at,
                    g.ended_at.as_deref().unwrap_or("em aberto"),
                    g.reason_text
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
