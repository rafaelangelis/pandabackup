//! Este processo roda um pedido do serviço (fase Agente, ADR-025).
//!
//! O serviço criou o processo com a conta dele, os dados dele e o token de
//! quem pediu. Aqui:
//! - liga o direito de backup (ler as pastas de origem);
//! - restringe as leituras de origem ao que **quem pediu** pode ler (o
//!   direito de backup leria tudo);
//! - passa a gravar no lado do usuário como ele (restauração, destinos em
//!   pasta, exportação);
//! - entra na pasta atual de quem pediu, como ele;
//! - decide, por comando, o que é permitido: o padrão é recusar.

use crate::agenda_cmds::{AgendaCmd, Tarefa};
use crate::{CatalogCmd, Command};
use crate::{dest_cmds::DestCmd, monitor_cmds::MonitorCmd, repo_cmds::RepoCmd};
use crate::{retention_cmds::RetencaoCmd, security_cmds::SegurancaCmd};
use panda_agent::child::ChildContext;
use std::sync::OnceLock;

type Err = (&'static str, String);

static CTX: OnceLock<ChildContext> = OnceLock::new();

/// Contexto do pedido, se este processo é filho do serviço.
pub(crate) fn ctx() -> Option<&'static ChildContext> {
    CTX.get()
}

/// O que um comando exige pelo serviço.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Policy {
    /// Exige administrador elevado (UAC) e senha (chaves lembradas são
    /// ignoradas).
    pub admin: bool,
    /// Muda o que o monitor acompanha: o serviço reinicia o monitor depois.
    pub monitor: bool,
}

const USER: Policy = Policy {
    admin: false,
    monitor: false,
};
const ADMIN: Policy = Policy {
    admin: true,
    monitor: false,
};
const USER_MON: Policy = Policy {
    admin: false,
    monitor: true,
};
const ADMIN_MON: Policy = Policy {
    admin: true,
    monitor: true,
};

fn refused(why: &str) -> Err {
    (
        "agent.not_allowed",
        format!("este comando não roda pelo serviço: {why}"),
    )
}

/// Classificação fechada: todo comando novo precisa entrar aqui (o
/// `match` sem curinga obriga).
pub(crate) fn policy(ctx: &ChildContext, cmd: &Command) -> Result<Policy, Err> {
    use crate::repo_cmds::SenhaCmd;
    // O processo do monitor só roda o monitor; pedidos nunca rodam o
    // monitor.
    if ctx.monitor {
        return match cmd {
            Command::Monitor(MonitorCmd::Run) => Ok(USER),
            _ => Err(refused("o processo do monitor só roda o monitor")),
        };
    }
    // O processo das tarefas automáticas só roda a rodada de tarefas.
    if ctx.tasks {
        return match cmd {
            Command::Agente(crate::agente_cmds::AgenteCmd::Tarefas) => Ok(USER),
            _ => Err(refused("o processo das tarefas só roda as tarefas")),
        };
    }
    Ok(match cmd {
        Command::Paths | Command::History(_) | Command::Auditoria(_) => USER,
        Command::Snapshot(_) | Command::Restore(_) => USER,
        Command::Catalog(c) => match c {
            CatalogCmd::Status | CatalogCmd::Verify => USER,
            CatalogCmd::Sync { .. } => ADMIN,
            CatalogCmd::Init => return Err(refused("o catálogo do serviço é criado na adoção")),
        },
        Command::Repo(r) => match r {
            // A pasta é criada como o administrador, já só do serviço.
            RepoCmd::Init { .. } => ADMIN,
            // Registra um repositório no catálogo do serviço (como
            // `catalog sync`).
            RepoCmd::Abrir { .. } => ADMIN,
            RepoCmd::Verify { .. } | RepoCmd::List | RepoCmd::Estatisticas { .. } => USER,
            RepoCmd::Gc { .. } => ADMIN,
            // Refazer o índice grava no repositório.
            RepoCmd::Indice { refazer, .. } => {
                if *refazer {
                    ADMIN
                } else {
                    USER
                }
            }
            RepoCmd::Esquecer { desfazer, .. } => {
                if *desfazer {
                    USER
                } else {
                    ADMIN
                }
            }
            RepoCmd::Senha(s) => match s {
                // Lembrar dá a chave ao serviço (o monitor precisa dela) e
                // pede a senha.
                SenhaCmd::Lembrar { .. } => USER,
                SenhaCmd::Trocar { .. }
                | SenhaCmd::Redefinir { .. }
                | SenhaCmd::NovaRecuperacao { .. }
                | SenhaCmd::Esquecer { .. } => ADMIN,
            },
            RepoCmd::Retencao(t) => match t {
                RetencaoCmd::Mostrar { .. } | RetencaoCmd::Previa { .. } => USER,
                RetencaoCmd::Definir { .. } | RetencaoCmd::Aplicar { .. } => ADMIN,
            },
        },
        Command::Monitor(m) => match m {
            MonitorCmd::Add { .. } => USER_MON,
            MonitorCmd::Status => USER,
            MonitorCmd::Remove { .. } | MonitorCmd::Pausar { .. } | MonitorCmd::Retomar { .. } => {
                ADMIN_MON
            }
            MonitorCmd::Run => {
                return Err(refused("o monitor já roda dentro do serviço"));
            }
        },
        Command::Destino(d) => match d {
            // Guarda um usuário da rede no serviço (Agente B2, R98).
            DestCmd::Adicionar {
                usuario_rede: Some(_),
                ..
            } => ADMIN,
            DestCmd::Adicionar { .. }
            | DestCmd::Listar { .. }
            | DestCmd::Enviar { .. }
            | DestCmd::Verificar { .. }
            | DestCmd::Baixar { .. }
            | DestCmd::Historico { .. } => USER,
            DestCmd::Confiar { .. } | DestCmd::Senha { .. } | DestCmd::Remover { .. } => ADMIN,
            // Computador novo, antes de entregar os backups ao serviço.
            DestCmd::Recuperar { .. } => {
                return Err(refused(
                    "recuperar uma cópia é feito como o usuário, antes de entregar os backups ao serviço",
                ));
            }
        },
        Command::Seguranca(s) => match s {
            SegurancaCmd::Status { .. } => USER,
            SegurancaCmd::Congelar { .. } => USER_MON,
            // Sem opções, `config` só mostra (a tela de segurança lê).
            SegurancaCmd::Config {
                sensibilidade: None,
                excluir_extensao,
                excluir_subpasta,
                remover_extensao,
                remover_subpasta,
                ..
            } if excluir_extensao.is_empty()
                && excluir_subpasta.is_empty()
                && remover_extensao.is_empty()
                && remover_subpasta.is_empty() =>
            {
                USER
            }
            SegurancaCmd::Resolver { .. }
            | SegurancaCmd::Descongelar { .. }
            | SegurancaCmd::Config { .. } => ADMIN_MON,
        },
        Command::Agenda(a) => match a {
            AgendaCmd::Mostrar { .. } => USER,
            // Desligar reduz a proteção; retenção reduz o histórico.
            AgendaCmd::Desligar { .. } => ADMIN,
            AgendaCmd::Definir { tarefa, .. } | AgendaCmd::ExecutarAgora { tarefa, .. } => {
                if *tarefa == Tarefa::Retencao {
                    ADMIN
                } else {
                    USER
                }
            }
        },
        Command::Agente(a) => match a {
            crate::agente_cmds::AgenteCmd::ReceberAdocao { .. } => ADMIN,
            crate::agente_cmds::AgenteCmd::Recarregar => ADMIN_MON,
            crate::agente_cmds::AgenteCmd::Resumo => USER,
            crate::agente_cmds::AgenteCmd::Tarefas => {
                return Err(refused("as tarefas automáticas são do próprio serviço"));
            }
            _ => return Err(refused("rode `agente` direto, não pelo serviço")),
        },
    })
}

/// Checagens que dependem dos argumentos (depois da classificação).
fn check_arguments(cmd: &Command) -> Result<(), Err> {
    match cmd {
        // A conta do serviço lê com o direito de backup; a pasta só entra
        // se o dono pode lê-la (cada arquivo é conferido de novo no backup).
        Command::Monitor(MonitorCmd::Add { dir, .. }) => {
            let ok = panda_fs_windows::authz::owner_may_read(dir)
                .map_err(|e| ("agent.folder_check", format!("{}: {e}", dir.display())))?;
            if !ok {
                return Err((
                    "agent.folder_not_readable",
                    format!(
                        "{}: você não tem permissão de leitura nesta pasta; o serviço não faz backup do que você não pode ler",
                        dir.display()
                    ),
                ));
            }
        }
        // Token de personificação local não chega à rede: o serviço entra
        // com um usuário da pasta compartilhada, cadastrado pelo
        // administrador (Agente B2, R98).
        Command::Destino(DestCmd::Adicionar {
            pasta: Some(p),
            usuario_rede,
            ..
        }) if panda_fs_windows::medium::is_network(p) => {
            if panda_fs_windows::netuse::share_root(p).is_none() {
                return Err((
                    "agent.network_folder",
                    "pelo serviço, use o caminho \\\\servidor\\pasta (letras de unidade mapeadas são do seu usuário e não existem no serviço)".into(),
                ));
            }
            if usuario_rede.is_none() {
                return Err((
                    "agent.network_folder",
                    "pasta de rede pelo serviço: informe --usuario-rede (um usuário com permissão na pasta compartilhada), num terminal de administrador".into(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Prepara o processo filho. Depois disto, gravações no lado do usuário
/// são feitas como ele.
pub(crate) fn enter(ctx: ChildContext, cmd: &Command, p: Policy) -> Result<(), Err> {
    let e = |code: &'static str| move |err: panda_fs_windows::FsError| (code, err.to_string());
    if p.admin && !ctx.client_admin {
        return Err((
            "agent.needs_admin",
            "este comando reduz a proteção ou o histórico: rode num terminal aberto como administrador (UAC); a senha do repositório será pedida".into(),
        ));
    }
    match panda_fs_windows::token::enable_privilege("SeBackupPrivilege") {
        Ok(true) => {}
        Ok(false) => {
            return Err((
                "agent.no_backup_right",
                "a conta do serviço está sem o direito de backup; reinstale o serviço".into(),
            ));
        }
        Err(err) => return Err(e("agent.no_backup_right")(err)),
    }
    let sid = panda_fs_windows::token::Sid::parse(&ctx.client_sid).map_err(e("agent.identity"))?;
    panda_fs_windows::authz::restrict_reads_to(&sid)
        .map_err(|err| ("agent.identity", err.to_string()))?;
    if let Some(raw) = ctx.token {
        // SAFETY: o serviço criou este processo com o handle herdado e o
        // número dele nesta variável; `from_raw` confere que é um token de
        // personificação.
        #[allow(unsafe_code)]
        let tok = unsafe { panda_fs_windows::token::Token::from_raw(raw) }
            .map_err(e("agent.identity"))?;
        panda_fs_windows::token::set_client(tok).map_err(e("agent.identity"))?;
    } else if !ctx.unattended() {
        return Err((
            "agent.identity",
            "pedido sem a identidade de quem pediu".into(),
        ));
    }
    if let Some(dir) = &ctx.dir {
        panda_fs_windows::token::as_client_io(|| std::env::set_current_dir(dir)).map_err(
            |err| {
                (
                    "agent.current_dir",
                    format!("a pasta atual ({dir}) não pôde ser usada: {err}"),
                )
            },
        )?;
    }
    check_arguments(cmd)?;
    let _ = CTX.set(ctx);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn ctx(monitor: bool) -> ChildContext {
        ChildContext {
            service: "T".into(),
            base: "C:/x".into(),
            client_sid: "S-1-5-21-1".into(),
            client_admin: false,
            token: None,
            nonce: "n".into(),
            monitor,
            tasks: false,
            dir: None,
        }
    }

    fn pol(args: &[&str]) -> Result<Policy, Err> {
        let mut v = vec!["pandabackup-cli"];
        v.extend_from_slice(args);
        let cli = crate::Cli::try_parse_from(v).unwrap();
        policy(&ctx(false), &cli.command)
    }

    #[test]
    fn what_reduces_protection_or_history_needs_admin() {
        for a in [
            &["repo", "gc", "R"][..],
            &["repo", "esquecer", "R", "S"],
            &["repo", "retencao", "aplicar", "R"],
            &["repo", "senha", "trocar", "R"],
            &["repo", "senha", "esquecer", "R"],
            &["seguranca", "resolver", "A", "--fui-eu"],
            &["seguranca", "descongelar", "R"],
            &["seguranca", "config", "P", "--sensibilidade", "baixa"],
            &["seguranca", "config", "P", "--excluir-extensao", "hc"],
            &["seguranca", "config", "P", "--remover-subpasta", "Cache"],
            &["monitor", "remove", "X"],
            &["monitor", "pausar", "X"],
            &["monitor", "retomar", "X"],
            &["destino", "remover", "D"],
            &["destino", "senha", "D"],
            &["catalog", "sync", "R"],
            &["repo", "init", "R"],
            &["agenda", "desligar", "R", "envio"],
            &["agenda", "desligar", "R", "conferencia"],
            &["agenda", "definir", "R", "retencao", "--a-cada", "1d"],
            &["agenda", "executar-agora", "R", "retencao"],
        ] {
            assert!(pol(a).unwrap().admin, "{a:?}");
        }
    }

    #[test]
    fn everyday_commands_run_as_the_user() {
        for a in [
            &["repo", "list"][..],
            &["repo", "verify", "R"],
            &["repo", "esquecer", "R", "S", "--desfazer"],
            &["repo", "senha", "lembrar", "R"],
            &["snapshot", "create", "R", "--dir", "D"],
            &["restore", "R", "S", "--to", "D"],
            &["monitor", "add", "R", "--dir", "D"],
            &["monitor", "status"],
            &["seguranca", "status"],
            &["seguranca", "congelar", "R"],
            &["auditoria", "listar"],
            &["auditoria", "exportar", "F"],
            &["seguranca", "config", "P"],
            &["agenda", "mostrar"],
            &["agenda", "definir", "R", "envio", "--a-cada", "1h"],
            &["agenda", "executar-agora", "R", "envio"],
            &["agenda", "executar-agora", "R", "verificacao"],
            &["agente", "resumo"],
        ] {
            assert!(!pol(a).unwrap().admin, "{a:?}");
        }
        assert!(pol(&["monitor", "add", "R", "--dir", "D"]).unwrap().monitor);
    }

    #[test]
    fn some_commands_never_run_through_the_service() {
        for a in [
            &["catalog", "init"][..],
            &["agente", "tarefas"],
            &["monitor", "run"],
            &["agente", "instalar"],
            &["agente", "adotar"],
        ] {
            assert_eq!(pol(a).unwrap_err().0, "agent.not_allowed", "{a:?}");
        }
    }

    #[test]
    fn the_tasks_process_only_runs_the_tasks() {
        let mut c = ctx(false);
        c.tasks = true;
        let run = crate::Cli::try_parse_from(["x", "agente", "tarefas"]).unwrap();
        assert_eq!(policy(&c, &run.command).unwrap(), USER);
        for other in [&["x", "repo", "gc", "R"][..], &["x", "monitor", "run"]] {
            let o = crate::Cli::try_parse_from(other).unwrap();
            assert!(policy(&c, &o.command).is_err(), "{other:?}");
        }
    }

    #[test]
    fn the_monitor_process_only_runs_the_monitor() {
        let run = crate::Cli::try_parse_from(["x", "monitor", "run"]).unwrap();
        assert_eq!(policy(&ctx(true), &run.command).unwrap(), USER);
        let other = crate::Cli::try_parse_from(["x", "repo", "list"]).unwrap();
        assert!(policy(&ctx(true), &other.command).is_err());
    }
}
