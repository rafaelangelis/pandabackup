//! Lado do processo filho: o que o serviço passou e como falar com ele.
//!
//! O filho conversa com o serviço por linhas especiais na saída de erro,
//! marcadas com um valor aleatório que só o serviço e o filho conhecem
//! (nomes de arquivo impressos pelo comando não conseguem imitá-las).

use crate::env;
use std::io::{BufRead, Write};
use zeroize::Zeroizing;

/// Início das linhas de controle (caractere separador de registro).
pub const CONTROL: char = '\u{1e}';

/// O que o serviço passou a este processo.
#[derive(Debug, Clone)]
pub struct ChildContext {
    pub service: String,
    /// Pasta-base dos dados do serviço.
    pub base: std::path::PathBuf,
    /// SID de quem pediu (no monitor: do dono).
    pub client_sid: String,
    pub client_admin: bool,
    /// Handle do token de quem pediu (não existe no monitor).
    pub token: Option<usize>,
    pub nonce: String,
    pub monitor: bool,
    /// Filho das tarefas automáticas (sem ninguém para responder).
    pub tasks: bool,
    /// Pasta atual de quem pediu.
    pub dir: Option<String>,
}

/// O usuário deste processo é uma conta virtual de serviço.
fn runs_as_service_account() -> bool {
    panda_fs_windows::token::process_token()
        .and_then(|t| t.user())
        .is_ok_and(|sid| sid.to_text().starts_with("S-1-5-80-"))
}

impl ChildContext {
    /// `None` se este processo não foi criado pelo serviço.
    ///
    /// As variáveis sozinhas não bastam: um processo elevado pelo UAC herda
    /// o ambiente do usuário (`HKCU\Environment`), e um programa dele
    /// poderia ligar o modo filho para atrapalhar a instalação ou fazer a
    /// CLI fechar um handle qualquer como se fosse o token do cliente. Só
    /// vale quando o processo roda numa conta de serviço (`NT SERVICE\…`,
    /// SID S-1-5-80-…); fora dela as variáveis são ignoradas (revisão de
    /// segurança 13c).
    pub fn from_env() -> Option<Result<Self, String>> {
        if std::env::var(env::CHILD).ok().as_deref() != Some("1") || !runs_as_service_account() {
            return None;
        }
        Some(Self::read())
    }

    fn read() -> Result<Self, String> {
        let get = |k: &str| std::env::var(k).map_err(|_| format!("falta {k}"));
        let token = match std::env::var(env::TOKEN) {
            Ok(t) => Some(
                t.parse::<usize>()
                    .map_err(|_| format!("{} inválido", env::TOKEN))?,
            ),
            Err(_) => None,
        };
        Ok(Self {
            service: get(env::SERVICE)?,
            base: get(env::DATA)?.into(),
            client_sid: get(env::CLIENT_SID)?,
            client_admin: std::env::var(env::CLIENT_ADMIN).ok().as_deref() == Some("1"),
            token,
            nonce: get(env::NONCE)?,
            monitor: std::env::var(env::MONITOR).ok().as_deref() == Some("1"),
            tasks: std::env::var(env::TASKS).ok().as_deref() == Some("1"),
            dir: std::env::var(env::DIR).ok(),
        })
    }

    /// Ninguém responde perguntas (monitor e tarefas automáticas).
    pub fn unattended(&self) -> bool {
        self.monitor || self.tasks
    }

    fn control(&self, body: &str) -> String {
        format!("{CONTROL}PANDA:{}:{body}", self.nonce)
    }

    /// Pergunta ao usuário (pelo serviço e pela CLI dele) e espera a
    /// resposta na entrada padrão.
    pub fn ask(&self, text: &str, secret: bool) -> std::io::Result<Zeroizing<String>> {
        let one_line = text.replace(['\r', '\n'], " ");
        let mut err = std::io::stderr().lock();
        writeln!(
            err,
            "{}",
            self.control(&format!("P{}:{one_line}", u8::from(secret)))
        )?;
        err.flush()?;
        drop(err);
        let mut line = Zeroizing::new(String::new());
        let n = std::io::stdin().lock().read_line(&mut line)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "o usuário não respondeu (conexão encerrada)",
            ));
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(line)
    }

    /// Avisa o serviço que as pastas monitoradas mudaram (ele reinicia o
    /// monitor quando o comando terminar).
    pub fn monitor_changed(&self) {
        let mut err = std::io::stderr().lock();
        let _ = writeln!(err, "{}", self.control("RM"));
        let _ = err.flush();
    }
}

/// Linha de controle reconhecida pelo serviço.
#[derive(Debug, PartialEq, Eq)]
pub enum Control {
    Ask { text: String, secret: bool },
    MonitorChanged,
}

/// Interpreta uma linha da saída de erro do filho (só com a marca certa).
pub fn parse_control(line: &str, nonce: &str) -> Option<Control> {
    let rest = line.strip_prefix(CONTROL)?;
    let rest = rest.strip_prefix("PANDA:")?;
    let rest = rest.strip_prefix(nonce)?.strip_prefix(':')?;
    if rest == "RM" {
        return Some(Control::MonitorChanged);
    }
    let (kind, text) = rest.split_once(':')?;
    let secret = match kind {
        "P1" => true,
        "P0" => false,
        _ => return None,
    };
    Some(Control::Ask {
        text: text.to_owned(),
        secret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Os testes rodam como um usuário comum (ou administrador), nunca
    /// numa conta de serviço: o modo filho nunca liga só pelas variáveis.
    #[test]
    fn a_normal_process_is_never_a_service_child() {
        assert!(!runs_as_service_account());
    }

    #[test]
    fn only_lines_with_the_right_mark_are_control() {
        assert_eq!(
            parse_control("\u{1e}PANDA:abc:P1:Senha: ", "abc"),
            Some(Control::Ask {
                text: "Senha: ".into(),
                secret: true
            })
        );
        assert_eq!(
            parse_control("\u{1e}PANDA:abc:RM", "abc"),
            Some(Control::MonitorChanged)
        );
        // Marca errada (um nome de arquivo tentando imitar): saída comum.
        assert_eq!(parse_control("\u{1e}PANDA:xyz:P1:Senha", "abc"), None);
        assert_eq!(parse_control("PANDA:abc:P1:Senha", "abc"), None);
        assert_eq!(parse_control("\u{1e}PANDA:abc:P9:x", "abc"), None);
    }
}
