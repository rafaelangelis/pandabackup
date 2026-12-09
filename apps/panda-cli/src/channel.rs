//! Canal com a janela quando ela roda a CLI como administrador (Fase 12c1,
//! ADR-030).
//!
//! Um processo aberto pelo pedido do Windows (UAC) não herda a entrada e
//! as saídas da janela. A janela cria três pipes nomeados (`<nome>-in`,
//! `-out`, `-err`), só para o próprio usuário, e passa o nome, o próprio
//! PID e o próprio usuário na linha de comando. Aqui, antes de qualquer
//! outra coisa:
//!
//! - conecta com nível **identificação** (a janela, sem administrador, não
//!   consegue agir como este processo elevado);
//! - confere que quem criou cada pipe é o PID combinado (outro programa
//!   não se passa pela janela);
//! - liga os pipes como entrada, saída e saída de erro padrão;
//! - confere que o administrador que aceitou é o mesmo usuário do Windows
//!   (com outra conta, os dados seriam os dela).
//!
//! A linha de comando nunca leva segredo: a senha, quando precisa, vem
//! pela entrada padrão (o pipe), como sem elevação.

use panda_fs_windows::pipe::{PipeConn, StdStream};
use std::time::Duration;

pub(crate) const NAME_ARG: &str = "--canal";
pub(crate) const PID_ARG: &str = "--canal-pid";
pub(crate) const USER_ARG: &str = "--canal-usuario";
/// Prefixo obrigatório do nome.
pub(crate) const NAME_PREFIX: &str = "PandaBackup-ui-";

type Err = (&'static str, String);

/// Nome aceito: o prefixo e só letras, números e hífen (vira parte do
/// caminho do pipe).
pub(crate) fn valid_name(name: &str) -> bool {
    name.len() <= 80
        && name.strip_prefix(NAME_PREFIX).is_some_and(|r| {
            !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Request {
    pub name: String,
    pub pid: u32,
    pub user: String,
}

/// Lê `--canal=...`, `--canal-pid=...` e `--canal-usuario=...` (só nesta
/// forma, como a janela monta). `Ok(None)`: sem canal.
pub(crate) fn parse(args: &[String]) -> Result<Option<Request>, Err> {
    let get = |key: &str| {
        let prefix = format!("{key}=");
        args.iter()
            .find_map(|a| a.strip_prefix(prefix.as_str()).map(str::to_owned))
    };
    let Some(name) = get(NAME_ARG) else {
        return Ok(None);
    };
    let bad = |m: &str| ("cli.channel", m.to_owned());
    if !valid_name(&name) {
        return Err(bad("nome de canal inválido"));
    }
    let pid = get(PID_ARG)
        .and_then(|p| p.parse::<u32>().ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| bad("--canal-pid ausente ou inválido"))?;
    let user = get(USER_ARG)
        .filter(|u| u.starts_with("S-1-") && u.len() < 200)
        .ok_or_else(|| bad("--canal-usuario ausente ou inválido"))?;
    Ok(Some(Request { name, pid, user }))
}

/// Liga o canal, se pedido. Erro antes de ligar a saída de erro não tem
/// onde aparecer: a janela vê o processo terminar sem conectar.
pub(crate) fn attach_if_requested() -> Result<bool, Err> {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let Some(req) = parse(&args)? else {
        return Ok(false);
    };
    let wait = Duration::from_secs(15);
    let open = |suffix: &str| -> Result<PipeConn, Err> {
        let conn = PipeConn::connect_identify(&format!("{}-{suffix}", req.name), wait)
            .map_err(|e| ("cli.channel", e.to_string()))?;
        let server = conn
            .server_pid()
            .map_err(|e| ("cli.channel", e.to_string()))?;
        if server != req.pid {
            return Err((
                "cli.channel",
                format!("o canal {suffix} não é da janela que pediu (PID {server})"),
            ));
        }
        Ok(conn)
    };
    // A saída de erro primeiro: os erros seguintes já chegam à janela.
    let err = open("err")?;
    err.install_as_std(StdStream::Error)
        .map_err(|e| ("cli.channel", e.to_string()))?;
    let out = open("out")?;
    out.install_as_std(StdStream::Output)
        .map_err(|e| ("cli.channel", e.to_string()))?;
    let input = open("in")?;
    input
        .install_as_std(StdStream::Input)
        .map_err(|e| ("cli.channel", e.to_string()))?;
    let me =
        panda_fs_windows::acl::current_user_sid().map_err(|e| ("cli.channel", e.to_string()))?;
    if !me.eq_ignore_ascii_case(&req.user) {
        return Err((
            "ui.admin_other_user",
            "o administrador que confirmou é outro usuário do Windows; as ações precisam ser feitas com o seu próprio usuário (peça a um administrador para liberar a sua conta, ou use um terminal de administrador com o seu usuário)".into(),
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn without_channel_nothing_happens() {
        assert_eq!(parse(&v(&["x.exe", "--json", "repo", "list"])), Ok(None));
    }

    #[test]
    fn a_complete_request_is_read() {
        let r = parse(&v(&[
            "x.exe",
            "--canal=PandaBackup-ui-0a1b",
            "--canal-pid=42",
            "--canal-usuario=S-1-5-21-1-2-3-1001",
            "--json",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(r.name, "PandaBackup-ui-0a1b");
        assert_eq!(r.pid, 42);
        assert_eq!(r.user, "S-1-5-21-1-2-3-1001");
    }

    #[test]
    fn bad_names_pids_and_users_are_refused() {
        for bad in [
            v(&[
                "--canal=outro-nome",
                "--canal-pid=1",
                "--canal-usuario=S-1-5",
            ]),
            v(&[
                "--canal=PandaBackup-ui-",
                "--canal-pid=1",
                "--canal-usuario=S-1-5",
            ]),
            v(&[
                "--canal=PandaBackup-ui-a\\b",
                "--canal-pid=1",
                "--canal-usuario=S-1-5",
            ]),
            v(&[
                "--canal=PandaBackup-ui-ab",
                "--canal-pid=0",
                "--canal-usuario=S-1-5",
            ]),
            v(&["--canal=PandaBackup-ui-ab", "--canal-usuario=S-1-5"]),
            v(&[
                "--canal=PandaBackup-ui-ab",
                "--canal-pid=1",
                "--canal-usuario=x",
            ]),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }
}
