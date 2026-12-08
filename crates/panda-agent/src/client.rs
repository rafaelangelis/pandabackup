//! Lado da CLI do usuário: manda o comando ao serviço e repassa saídas e
//! perguntas.
//!
//! Antes de mandar qualquer coisa, confere que quem criou o pipe é o
//! processo do serviço registrado no Windows (outro programa do usuário
//! poderia criar um pipe com o mesmo nome antes do serviço subir e ler as
//! senhas digitadas).

use crate::proto::{self, ToClient, ToService};
use panda_fs_windows::pipe::PipeConn;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("o serviço {0} não está instalado")]
    NotInstalled(String),
    #[error("o serviço {0} não está rodando (inicie com `sc start {0}` ou reinicie o computador)")]
    NotRunning(String),
    #[error(
        "o pipe do serviço não foi criado pelo serviço {0} (processo {1}); recusado por segurança"
    )]
    Untrusted(String, u32),
    #[error("{0}")]
    Fs(#[from] panda_fs_windows::FsError),
    #[error("{0}")]
    Proto(#[from] proto::ProtoError),
    #[error("pedido recusado pelo serviço [{codigo}]: {mensagem}")]
    Refused { codigo: String, mensagem: String },
    #[error("resposta inesperada do serviço")]
    Unexpected,
    #[error("{0}")]
    Answer(String),
}

impl ClientError {
    pub fn code(&self) -> &str {
        match self {
            Self::NotInstalled(_) => "agent.not_installed",
            Self::NotRunning(_) => "agent.not_running",
            Self::Untrusted(..) => "agent.untrusted_server",
            Self::Fs(_) | Self::Proto(_) | Self::Unexpected => "agent.connection",
            Self::Refused { codigo, .. } => codigo,
            Self::Answer(_) => "agent.answer",
        }
    }
}

/// Quem responde às perguntas do comando (senha: `secret`).
pub type Answer<'a> = dyn FnMut(&str, bool) -> Result<Zeroizing<String>, String> + 'a;
/// Para onde vai a saída (`true` = saída de erro).
pub type Output<'a> = dyn FnMut(bool, &str) + 'a;

/// Conecta ao serviço e confere a identidade do servidor do pipe.
pub fn connect(service: &str) -> Result<PipeConn, ClientError> {
    if !panda_fs_windows::svc::service_exists(service)? {
        return Err(ClientError::NotInstalled(service.into()));
    }
    let Some(pid) = panda_fs_windows::svc::service_pid(service)? else {
        return Err(ClientError::NotRunning(service.into()));
    };
    let conn = PipeConn::connect(service, Duration::from_secs(10))?;
    let server = conn.server_pid()?;
    if server != pid {
        return Err(ClientError::Untrusted(service.into(), server));
    }
    Ok(conn)
}

/// Executa `args` no serviço. Devolve o código de saída do comando.
pub fn run(
    service: &str,
    args: Vec<String>,
    dir: Option<String>,
    answer: &mut Answer<'_>,
    output: &mut Output<'_>,
) -> Result<i32, ClientError> {
    let mut conn = connect(service)?;
    proto::write_frame(
        &mut conn,
        &ToService::Pedido {
            versao: proto::VERSION,
            args,
            pasta: dir,
        },
    )?;
    loop {
        match proto::read_frame::<ToClient>(&mut conn)? {
            ToClient::Saida { erro, texto } => output(erro, &texto),
            ToClient::Pergunta { texto, segredo } => {
                let a = answer(&texto, segredo).map_err(ClientError::Answer)?;
                let mut msg = ToService::Resposta {
                    texto: a.as_str().to_owned(),
                };
                let r = proto::write_frame(&mut conn, &msg);
                if let ToService::Resposta { texto } = &mut msg {
                    texto.zeroize();
                }
                r?;
            }
            ToClient::Fim { codigo } => return Ok(codigo),
            ToClient::Recusado { codigo, mensagem } => {
                return Err(ClientError::Refused { codigo, mensagem });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um processo qualquer cria um pipe com o nome de um serviço que está
    /// rodando: a CLI tem de recusar antes de mandar qualquer coisa.
    #[test]
    fn a_pipe_not_created_by_the_service_is_refused() {
        let me = panda_fs_windows::acl::current_user_sid().unwrap();
        let mut tried = Vec::new();
        for name in ["Winmgmt", "Dnscache", "Schedule", "Dhcp", "Themes"] {
            if !matches!(panda_fs_windows::svc::service_pid(name), Ok(Some(_))) {
                tried.push(format!("{name}: parado"));
                continue;
            }
            let Ok(mut listener) =
                panda_fs_windows::pipe::PipeListener::new(name, &crate::pipe_sddl(&me))
            else {
                tried.push(format!("{name}: pipe já existe"));
                continue;
            };
            // O impostor conta quantos bytes recebeu. Se o cliente desistir
            // antes de o impostor começar a esperar, o impostor fica
            // esperando outro cliente: por isso canal com prazo, sem join.
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let Ok(mut c) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 1];
                let n = std::io::Read::read(&mut c, &mut buf).unwrap_or(0);
                let _ = tx.send(n);
            });
            match connect(name) {
                Err(ClientError::Untrusted(s, pid)) => {
                    assert_eq!(s, name);
                    assert_eq!(pid, std::process::id());
                }
                other => panic!("esperado Untrusted, veio {other:?}"),
            }
            // Nada pode chegar: o cliente desiste antes de escrever.
            if let Ok(n) = rx.recv_timeout(std::time::Duration::from_secs(3)) {
                assert_eq!(n, 0, "o cliente mandou dados a um impostor");
            }
            return;
        }
        panic!("nenhum serviço do Windows disponível para o teste: {tried:?}");
    }
}
