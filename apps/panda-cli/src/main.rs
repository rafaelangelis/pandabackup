//! `pandabackup-cli`: catálogo, repositório, snapshots, restauração e
//! monitoramento.
//!
//! Nenhum comando apaga ou sobrescreve dados (a restauração só grava em
//! pasta nova). `catalog init` só cria o
//! que falta e aplica migrações (com cópia prévia verificada). Abrir um
//! repositório pode concluir ou abandonar operações interrompidas (journal)
//! e remover temporários de gravações incompletas; objetos nunca são
//! apagados.
#![allow(clippy::print_stdout)]

mod agenda_cmds;
mod agent_mode;
mod agente_cmds;
mod channel;
mod dest_cmds;
mod explore;
mod history_cmds;
mod monitor_cmds;
mod repo_cmds;
mod retention_cmds;
mod secrets;
mod security_cmds;

use clap::{Parser, Subcommand};
use panda_catalog::{Catalog, CatalogError, CatalogPaths, CatalogStatus};
use panda_fs_windows::AppDirs;
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

pub(crate) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser, Debug)]
#[command(
    name = "pandabackup-cli",
    version,
    about = "PANDA BACKUP - ferramenta de linha de comando"
)]
struct Cli {
    /// Pasta base dos dados (padrão: %LOCALAPPDATA%). Os dados ficam em
    /// <base>\PandaBackup.
    #[arg(long, global = true, value_name = "PASTA")]
    data_dir: Option<PathBuf>,
    /// Saída em JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Lê a senha (e a nova senha, e a confirmação) da entrada padrão, uma
    /// por linha, em vez de pedir no console. Para scripts e testes; a
    /// senha nunca é aceita como argumento.
    #[arg(long, global = true)]
    senha_stdin: bool,
    /// Abre o repositório com a chave de recuperação em vez da senha.
    #[arg(long, global = true)]
    chave_recuperacao: bool,
    /// Cópia de sombra (VSS) no backup de pasta e no monitor: lê arquivos
    /// em uso e tudo do mesmo instante. Exige terminal aberto como
    /// administrador; pelo serviço, que um administrador tenha rodado
    /// `agente vss ligar`. auto: usa quando possível (no monitor, só na nova
    /// tentativa de arquivos em uso); sempre: sem VSS, nada é gravado;
    /// nunca: não usa.
    #[arg(long, global = true, value_enum, default_value_t = VssArg::Auto)]
    vss: VssArg,
    /// Progresso das operações longas (backup, verificação, envio,
    /// conferência, restauração) em linhas JSON na saída de erro:
    /// `{"progress":{"stage":...,"done":...,"total":...,"bytes":...}}`.
    /// Só contagens, nunca caminhos. Para a interface.
    #[arg(long, global = true)]
    progresso: bool,
    /// Não usa o serviço (`agente`) mesmo depois da adoção: trabalha com o
    /// catálogo local, como antes.
    #[arg(long, global = true)]
    local: bool,
    /// Canal com a janela quando ela roda a CLI como administrador (uso
    /// interno da interface; lido antes de tudo em `channel.rs`).
    #[arg(long = "canal", global = true, hide = true)]
    _canal: Option<String>,
    #[arg(long = "canal-pid", global = true, hide = true)]
    _canal_pid: Option<u32>,
    #[arg(long = "canal-usuario", global = true, hide = true)]
    _canal_usuario: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum VssArg {
    Auto,
    Sempre,
    Nunca,
}

static VSS_MODE: std::sync::OnceLock<panda_engine::VssMode> = std::sync::OnceLock::new();

/// Modo de cópia de sombra pedido na linha de comando.
pub(crate) fn vss_mode() -> panda_engine::VssMode {
    VSS_MODE
        .get()
        .copied()
        .unwrap_or(panda_engine::VssMode::Auto)
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Mostra as pastas usadas pelo aplicativo.
    Paths,
    /// Operações do catálogo.
    #[command(subcommand)]
    Catalog(CatalogCmd),
    /// Repositórios (novos: formato 3, cifrado e protegido por senha).
    #[command(subcommand)]
    Repo(repo_cmds::RepoCmd),
    /// Snapshots de um repositório.
    #[command(subcommand)]
    Snapshot(repo_cmds::SnapshotCmd),
    /// Restaura um snapshot (ou parte dele) numa pasta nova, conferindo
    /// cada arquivo. Nunca sobrescreve nada.
    Restore(repo_cmds::RestoreArgs),
    /// Monitoramento contínuo: backup automático depois de cada alteração.
    #[command(subcommand)]
    Monitor(monitor_cmds::MonitorCmd),
    /// Versões por arquivo, linha do tempo de pastas e arquivos excluídos.
    #[command(subcommand)]
    History(history_cmds::HistoryCmd),
    /// Cópias do repositório em outro lugar (disco local, removível ou
    /// pasta de rede).
    #[command(subcommand)]
    Destino(dest_cmds::DestCmd),
    /// Alertas de atividade suspeita, congelamento das exclusões e
    /// ajustes da detecção.
    #[command(subcommand)]
    Seguranca(security_cmds::SegurancaCmd),
    /// Registro de auditoria deste computador.
    #[command(subcommand)]
    Auditoria(security_cmds::AuditoriaCmd),
    /// Serviço do Windows: backup contínuo sem depender da sessão do
    /// usuário e repositórios que só o serviço grava.
    #[command(subcommand)]
    Agente(agente_cmds::AgenteCmd),
    /// Tarefas automáticas do serviço: envio às cópias, conferências,
    /// verificação e retenção (quando rodam e como foi a última vez).
    #[command(subcommand)]
    Agenda(agenda_cmds::AgendaCmd),
}

#[derive(Subcommand, Debug)]
enum CatalogCmd {
    /// Estado do catálogo, sem criar nem alterar nada.
    Status,
    /// Cria o catálogo se não existir e aplica migrações pendentes.
    Init,
    /// Verificação completa (integridade, HMAC das páginas, chaves
    /// estrangeiras, histórico de migrações). Código de saída 2 se houver
    /// problemas.
    Verify,
    /// Corrige o catálogo a partir do que o repositório realmente contém
    /// (reconstrói o índice se o catálogo foi perdido).
    Sync {
        /// Pasta do repositório.
        repo: PathBuf,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorOut<'a> {
    error: &'a str,
    message: String,
}

fn main() -> ExitCode {
    // Antes de tudo (até da leitura dos argumentos): pedido da janela como
    // administrador, com entrada e saídas pelos pipes dela.
    if let Err((code, m)) = channel::attach_if_requested() {
        return fail(true, code, &m);
    }
    let cli = Cli::parse();
    // O Windows inicia o serviço: nada das pastas de usuário.
    if let Command::Agente(agente_cmds::AgenteCmd::Servico { nome }) = &cli.command {
        return match panda_agent::service::run(nome) {
            Ok(()) => ExitCode::SUCCESS,
            Err(m) => fail(cli.json, "agent.service", &m),
        };
    }
    // Ajuda de teste: roda com uma cópia restrita do próprio token
    // (Administradores só para negar, sem privilégios). Só reduz direitos.
    let _restricted = match restrict_for_tests() {
        Ok(g) => g,
        Err(e) => return fail(cli.json, "cli.restricted_token", &e),
    };
    let child = match panda_agent::child::ChildContext::from_env() {
        None => None,
        Some(Ok(c)) => Some(c),
        Some(Err(m)) => return fail(cli.json, "agent.child_env", &m),
    };
    let policy = match &child {
        None => None,
        Some(c) => match agent_mode::policy(c, &cli.command) {
            Ok(p) => Some(p),
            Err((code, m)) => return fail(cli.json, code, &m),
        },
    };
    let dirs = match &child {
        Some(c) => {
            if cli.data_dir.is_some() || cli.local {
                return fail(
                    cli.json,
                    "agent.bad_request",
                    "--data-dir e --local não valem dentro do serviço",
                );
            }
            let d = AppDirs::under(&c.base);
            if let Err(e) = d.ensure() {
                return fail(cli.json, "fs.ensure_dirs", &e.to_string());
            }
            d
        }
        None => match &cli.data_dir {
            Some(base) => AppDirs::under(base),
            None => match AppDirs::for_current_user() {
                Ok(d) => d,
                Err(e) => return fail(cli.json, "fs.app_dirs", &e.to_string()),
            },
        },
    };
    let _log = init_logging(&dirs);
    let vss = match cli.vss {
        VssArg::Nunca => panda_engine::VssMode::Never,
        VssArg::Auto => panda_engine::VssMode::Auto,
        VssArg::Sempre => panda_engine::VssMode::Always,
    };
    if child.is_some() {
        // Pelo serviço (Agente B2): só com a permissão dada pelo
        // administrador (`agente vss ligar`); sem ela, `auto` segue sem
        // cópia de sombra e `sempre` recusa, com o motivo.
        panda_fs_windows::vss::use_service_account();
    }
    let _ = VSS_MODE.set(vss);
    if cli.progresso {
        panda_repository::progress::set_sink(|p| {
            if let Ok(line) = serde_json::to_string(&serde_json::json!({ "progress": p })) {
                let mut err = std::io::stderr().lock();
                let _ = std::io::Write::write_all(&mut err, line.as_bytes());
                let _ = std::io::Write::write_all(&mut err, b"\n");
                let _ = std::io::Write::flush(&mut err);
            }
        });
    }
    secrets::configure(secrets::SecretOpts {
        stdin: cli.senha_stdin,
        recovery: cli.chave_recuperacao,
        keys_dir: dirs.keys.clone(),
        ignore_remembered: policy.is_some_and(|p| p.admin),
    });
    if let (Some(c), Some(p)) = (child, policy) {
        if let Err((code, m)) = agent_mode::enter(c, &cli.command, p) {
            return fail(cli.json, code, &m);
        }
    } else if let Some(service) = forward_to(&cli, &dirs) {
        return match agente_cmds::forward(&service) {
            Ok(code) => code,
            Err((code, msg)) => fail(cli.json, code, &msg),
        };
    }
    let result = run(&cli, &dirs);
    // Conexões de pasta de rede abertas pelo serviço (Agente B2).
    secrets::release_network();
    report_perf();
    match result {
        Ok(code) => {
            if code == ExitCode::SUCCESS
                && policy.is_some_and(|p| p.monitor)
                && let Some(c) = agent_mode::ctx()
            {
                c.monitor_changed();
            }
            code
        }
        Err((code, msg)) => fail(cli.json, code, &msg),
    }
}

/// Tempo por etapa (R124), só com `PANDA_PERFIL=1`: uma linha JSON
/// `{"perfil": [...]}` na saída de erros, só com somas e contagens.
fn report_perf() {
    if !panda_fs_windows::perf::enabled() {
        return;
    }
    let stages: Vec<_> = panda_fs_windows::perf::totals()
        .into_iter()
        .map(|t| serde_json::json!({ "etapa": t.name, "vezes": t.count, "ms": t.total_ms }))
        .collect();
    if let Ok(line) = serde_json::to_string(&serde_json::json!({ "perfil": stages })) {
        let mut err = std::io::stderr().lock();
        let _ = std::io::Write::write_all(&mut err, line.as_bytes());
        let _ = std::io::Write::write_all(&mut err, b"\n");
    }
}

/// Serviço para onde este comando vai: só depois da adoção, sem `--local`
/// nem `--data-dir`, e nunca os comandos `agente` (rodam aqui).
fn forward_to(cli: &Cli, dirs: &AppDirs) -> Option<String> {
    if cli.local || cli.data_dir.is_some() || matches!(cli.command, Command::Agente(_)) {
        return None;
    }
    panda_agent::UserMarker::load(&dirs.root).map(|m| m.servico)
}

type Restricted = Option<(
    panda_fs_windows::token::Token,
    panda_fs_windows::token::Impersonation,
)>;

fn restrict_for_tests() -> Result<Restricted, String> {
    if std::env::var("PANDA_RESTRINGIR_TOKEN").ok().as_deref() != Some("1") {
        return Ok(None);
    }
    let tok = panda_fs_windows::token::restricted_process_token().map_err(|e| e.to_string())?;
    let guard = tok.impersonate().map_err(|e| e.to_string())?;
    Ok(Some((tok, guard)))
}

/// Logs só existem se a pasta já existir (comandos de leitura não criam
/// pastas). Falha de log nunca impede o comando.
fn init_logging(dirs: &AppDirs) -> Option<panda_logging::LogGuard> {
    if !dirs.logs.is_dir() {
        return None;
    }
    let cfg = panda_config::load(&dirs.config_file())
        .ok()
        .flatten()
        .unwrap_or_default();
    let level = match cfg.logging.level {
        panda_config::LogLevel::Error => panda_logging::Level::ERROR,
        panda_config::LogLevel::Warn => panda_logging::Level::WARN,
        panda_config::LogLevel::Info => panda_logging::Level::INFO,
        panda_config::LogLevel::Debug => panda_logging::Level::DEBUG,
        panda_config::LogLevel::Trace => panda_logging::Level::TRACE,
    };
    panda_logging::init(&panda_logging::LogOptions {
        dir: dirs.logs.clone(),
        file_prefix: "cli".into(),
        level,
        max_files: usize::from(cfg.logging.max_files),
        also_stderr: false,
    })
    .ok()
}

pub(crate) type CmdResult = Result<ExitCode, (&'static str, String)>;

pub(crate) fn cat_err(e: CatalogError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

fn run(cli: &Cli, dirs: &AppDirs) -> CmdResult {
    let paths = CatalogPaths::in_dir(&dirs.catalog);
    match &cli.command {
        Command::Repo(cmd) => repo_cmds::run_repo(cli.json, dirs, cmd),
        Command::Snapshot(cmd) => repo_cmds::run_snapshot(cli.json, dirs, cmd),
        Command::Restore(args) => repo_cmds::run_restore(cli.json, dirs, args),
        Command::Monitor(cmd) => monitor_cmds::run(cli.json, dirs, cmd),
        Command::History(cmd) => history_cmds::run(cli.json, dirs, cmd),
        Command::Destino(cmd) => dest_cmds::run(cli.json, dirs, cmd),
        Command::Seguranca(cmd) => security_cmds::run_seguranca(cli.json, dirs, cmd),
        Command::Auditoria(cmd) => security_cmds::run_auditoria(cli.json, dirs, cmd),
        Command::Agente(cmd) => agente_cmds::run(cli.json, dirs, cmd),
        Command::Agenda(cmd) => agenda_cmds::run(cli.json, dirs, cmd),
        Command::Catalog(CatalogCmd::Sync { repo }) => repo_cmds::run_sync(cli.json, dirs, repo),
        Command::Paths => {
            #[derive(Serialize)]
            struct P<'a> {
                root: &'a std::path::Path,
                catalog: &'a std::path::Path,
                config: &'a std::path::Path,
                logs: &'a std::path::Path,
            }
            let p = P {
                root: &dirs.root,
                catalog: &dirs.catalog,
                config: &dirs.config,
                logs: &dirs.logs,
            };
            if cli.json {
                print_json(&p);
            } else {
                println!("Raiz:      {}", p.root.display());
                println!("Catálogo:  {}", p.catalog.display());
                println!("Config:    {}", p.config.display());
                println!("Logs:      {}", p.logs.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Catalog(CatalogCmd::Status) => {
            let status = panda_catalog::inspect(&paths).map_err(cat_err)?;
            if cli.json {
                print_json(&status);
            } else {
                match &status {
                    CatalogStatus::NotInitialized => println!("Catálogo: não inicializado"),
                    CatalogStatus::UpToDate {
                        schema_version,
                        info,
                    } => {
                        println!("Catálogo: atualizado (esquema v{schema_version})");
                        if let Some(i) = info {
                            println!("ID:       {}", i.catalog_id);
                            println!(
                                "Criado:   {} (app {})",
                                i.created_at, i.created_by_app_version
                            );
                        }
                    }
                    CatalogStatus::NeedsMigration {
                        schema_version,
                        app_version,
                    } => println!(
                        "Catálogo: precisa de migração (esquema v{schema_version} -> v{app_version}); rode `catalog init`"
                    ),
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Catalog(CatalogCmd::Init) => {
            dirs.ensure()
                .map_err(|e| ("fs.ensure_dirs", e.to_string()))?;
            let (cat, report) = Catalog::open_or_create(&paths, APP_VERSION).map_err(cat_err)?;
            if cli.json {
                #[derive(Serialize)]
                #[serde(rename_all = "camelCase")]
                struct Out<'a> {
                    report: &'a panda_catalog::OpenReport,
                    info: &'a panda_catalog::CatalogInfo,
                }
                print_json(&Out {
                    report: &report,
                    info: cat.info(),
                });
            } else {
                println!(
                    "Catálogo {} (esquema v{})",
                    if report.created { "criado" } else { "aberto" },
                    report.schema_version
                );
                println!("ID: {}", cat.info().catalog_id);
                if !report.migrations_applied.is_empty() {
                    println!("Migrações aplicadas: {:?}", report.migrations_applied);
                }
                if let Some(b) = &report.pre_migration_backup {
                    println!("Cópia pré-migração: {b}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Catalog(CatalogCmd::Verify) => {
            if !paths.db.exists() {
                return Err(cat_err(CatalogError::NotInitialized));
            }
            let (cat, _) = Catalog::open_or_create(&paths, APP_VERSION).map_err(cat_err)?;
            let report = cat.verify().map_err(cat_err)?;
            let _ = cat.record_audit("catalog.verified", report.is_ok(), None);
            if cli.json {
                print_json(&report);
            } else if report.is_ok() {
                println!(
                    "Verificação completa: OK (integridade, HMAC das páginas, chaves estrangeiras, migrações)"
                );
            } else {
                println!("Verificação encontrou problemas:");
                for p in report
                    .integrity_problems
                    .iter()
                    .chain(&report.cipher_problems)
                {
                    println!("  - {p}");
                }
                if report.foreign_key_violations > 0 {
                    println!(
                        "  - {} violações de chave estrangeira",
                        report.foreign_key_violations
                    );
                }
                if let Some(m) = &report.migration_problem {
                    println!("  - {m}");
                }
            }
            Ok(if report.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
    }
}

pub(crate) fn print_json<T: Serialize>(v: &T) {
    match serde_json::to_string_pretty(v) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("erro ao serializar saída: {e}"),
    }
}

fn fail(json: bool, code: &str, message: &str) -> ExitCode {
    if json {
        let out = ErrorOut {
            error: code,
            message: message.to_owned(),
        };
        if let Ok(s) = serde_json::to_string(&out) {
            eprintln!("{s}");
        }
    } else {
        eprintln!("Erro [{code}]: {message}");
    }
    ExitCode::FAILURE
}
