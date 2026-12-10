//! Protocolo do pipe entre a CLI e o serviço.
//!
//! Quadros: 4 bytes (tamanho, little-endian) + JSON. Meio-duplex: o cliente
//! manda o pedido; o serviço manda saídas até o fim; só depois de uma
//! **pergunta** o serviço lê uma **resposta**. Tamanho máximo por quadro
//! para que um cliente não faça o serviço alocar memória à vontade.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use zeroize::Zeroize;

/// Versão do protocolo; cliente e serviço têm de concordar.
pub const VERSION: u32 = 1;
/// Maior quadro aceito (1 MiB).
pub const MAX_FRAME: usize = 1 << 20;
/// Maior número de argumentos num pedido.
pub const MAX_ARGS: usize = 64;
/// Maior argumento (caminhos longos cabem com folga).
pub const MAX_ARG_LEN: usize = 32 * 1024;

/// Do cliente para o serviço.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "camelCase")]
pub enum ToService {
    /// Executa o comando da CLI com estes argumentos (sem o nome do
    /// programa).
    Pedido {
        versao: u32,
        args: Vec<String>,
        /// Pasta atual do cliente (caminho absoluto), para os caminhos
        /// relativos dos argumentos.
        pasta: Option<String>,
    },
    /// Resposta a uma pergunta (senha, confirmação).
    Resposta { texto: String },
}

/// Do serviço para o cliente.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "camelCase")]
pub enum ToClient {
    /// Saída do comando (`erro` = saída de erro).
    Saida { erro: bool, texto: String },
    /// O comando quer uma resposta (`segredo`: sem eco).
    Pergunta { texto: String, segredo: bool },
    /// Terminou com este código de saída.
    Fim { codigo: i32 },
    /// Pedido recusado antes de rodar.
    Recusado { codigo: String, mensagem: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("conexão com o serviço: {0}")]
    Io(#[from] std::io::Error),
    #[error("quadro grande demais ({0} bytes)")]
    TooLarge(usize),
    #[error("mensagem inválida do outro lado: {0}")]
    Invalid(String),
    #[error("o outro lado fechou a conexão")]
    Closed,
}

pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<(), ProtoError> {
    let mut body = serde_json::to_vec(msg).map_err(|e| ProtoError::Invalid(e.to_string()))?;
    let r = (|| {
        if body.len() > MAX_FRAME {
            return Err(ProtoError::TooLarge(body.len()));
        }
        let len = u32::try_from(body.len()).map_err(|_| ProtoError::TooLarge(body.len()))?;
        // Um só write: o cabeçalho e o corpo chegam juntos.
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&body);
        let r = w.write_all(&frame).and_then(|()| w.flush());
        frame.zeroize();
        r.map_err(ProtoError::from)
    })();
    // Respostas podem levar senhas.
    body.zeroize();
    r
}

pub fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> Result<T, ProtoError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Err(ProtoError::Closed),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(ProtoError::TooLarge(len));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ProtoError::Closed
        } else {
            e.into()
        }
    })?;
    let msg = serde_json::from_slice(&body).map_err(|e| ProtoError::Invalid(e.to_string()));
    body.zeroize();
    msg
}

/// Pasta atual informada pelo cliente: absoluta, sem NUL, tamanho limitado.
/// (O filho entra nela **como o cliente**: só vale se ele tem acesso.)
pub fn check_dir(dir: &str) -> Result<(), String> {
    if dir.len() > MAX_ARG_LEN || dir.contains('\0') {
        return Err("pasta atual inválida".into());
    }
    if !std::path::Path::new(dir).is_absolute() {
        return Err("a pasta atual tem de ser um caminho absoluto".into());
    }
    Ok(())
}

/// Confere um pedido antes de rodar qualquer coisa.
pub fn check_args(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("pedido sem comando".into());
    }
    if args.len() > MAX_ARGS {
        return Err(format!("argumentos demais (máximo {MAX_ARGS})"));
    }
    for a in args {
        if a.len() > MAX_ARG_LEN {
            return Err("argumento grande demais".into());
        }
        if a.contains('\0') {
            return Err("argumento com caractere NUL".into());
        }
        // Opções que mudariam onde ficam os dados ou o modo do processo:
        // quem decide isso é o serviço. `--canal*` ligaria a entrada e a
        // saída do processo do serviço a um pipe do cliente (uso interno
        // da janela; revisão de segurança 13c).
        let lower = a.to_ascii_lowercase();
        if [
            "--data-dir",
            "--local",
            "--canal",
            "--canal-pid",
            "--canal-usuario",
        ]
        .iter()
        .any(|f| lower == *f || lower.starts_with(&format!("{f}=")))
        {
            return Err(format!("a opção {a} não vale para pedidos ao serviço"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_frame(
            &mut buf,
            &ToService::Pedido {
                versao: VERSION,
                args: vec!["repo".into(), "list".into()],
                pasta: Some(r"C:\x".into()),
            },
        )
        .unwrap();
        write_frame(&mut buf, &ToClient::Fim { codigo: 2 }).unwrap();
        let mut r = buf.as_slice();
        match read_frame::<ToService>(&mut r).unwrap() {
            ToService::Pedido {
                versao,
                args,
                pasta,
            } => {
                assert_eq!(versao, VERSION);
                assert_eq!(pasta.as_deref(), Some(r"C:\x"));
                assert_eq!(args, ["repo", "list"]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            read_frame::<ToClient>(&mut r).unwrap(),
            ToClient::Fim { codigo: 2 }
        );
        assert!(matches!(
            read_frame::<ToClient>(&mut r),
            Err(ProtoError::Closed)
        ));
    }

    #[test]
    fn a_huge_length_is_refused_without_allocating() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut r = buf.as_slice();
        assert!(matches!(
            read_frame::<ToService>(&mut r),
            Err(ProtoError::TooLarge(_))
        ));
    }

    #[test]
    fn garbage_and_truncation_are_errors() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&5u32.to_le_bytes());
        buf.extend_from_slice(b"{lixo");
        assert!(matches!(
            read_frame::<ToService>(&mut buf.as_slice()),
            Err(ProtoError::Invalid(_))
        ));
        let mut short = Vec::new();
        short.extend_from_slice(&10u32.to_le_bytes());
        short.extend_from_slice(b"{}");
        assert!(matches!(
            read_frame::<ToService>(&mut short.as_slice()),
            Err(ProtoError::Closed)
        ));
    }

    #[test]
    fn data_dir_and_local_mode_cannot_come_from_the_client() {
        assert!(check_args(&["repo".into(), "list".into()]).is_ok());
        for bad in [
            "--data-dir",
            "--DATA-DIR=C:\\x",
            "--local",
            "--canal=x",
            "--canal-pid",
            "--CANAL-USUARIO=S-1-5-18",
        ] {
            assert!(check_args(&["repo".into(), bad.into()]).is_err(), "{bad}");
        }
        assert!(check_args(&[]).is_err());
        assert!(check_args(&vec!["x".to_string(); MAX_ARGS + 1]).is_err());
        assert!(check_args(&["a\0b".into()]).is_err());
        assert!(check_dir(r"C:\Users\x").is_ok());
        assert!(check_dir("relativa").is_err());
        assert!(check_dir("C:/a\0b").is_err());
    }
}
