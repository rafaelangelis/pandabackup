//! Conexão a uma pasta de rede com usuário e senha (`WNetAddConnection2W`),
//! para o serviço (Agente B2, R98).
//!
//! A conta do serviço acessa a rede como o computador, que normalmente não
//! tem permissão na pasta compartilhada; e personificar o usuário não leva
//! a identidade dele à rede (token local). A conexão sem letra de unidade
//! vale para toda a sessão de logon do processo (medido no spike B2) e é
//! desfeita no `Drop`. A senha só passa pela chamada do Windows; não é
//! guardada aqui.
//!
//! Enquanto a conexão existe, o que fica nessa pasta compartilhada é feito
//! **como o serviço** ([`served_by_connection`]), não como o dono: a
//! identidade do dono não chega à rede, e quem autorizou o acesso foi o
//! administrador que cadastrou o usuário da pasta.
#![allow(unsafe_code)]

use crate::FsError;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;
use windows_sys::Win32::NetworkManagement::WNet::{
    NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W, WNetCancelConnection2W,
};

/// `\\servidor\pasta` de um caminho UNC (`\\servidor\pasta\x` ou
/// `\\?\UNC\servidor\pasta\x`). `None` para caminhos locais ou letras de
/// unidade (mapeamentos de rede são do usuário, não existem no serviço).
pub fn share_root(path: &Path) -> Option<String> {
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some(format!(r"\\{}\{}", server.to_str()?, share.to_str()?))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Conexão aberta; desfeita no `Drop`.
#[derive(Debug)]
pub struct NetConnection {
    remote: Vec<u16>,
    key: String,
}

/// Pastas compartilhadas conectadas por este processo (minúsculas).
static CONNECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn connected() -> std::sync::MutexGuard<'static, Vec<String>> {
    CONNECTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `path` fica numa pasta compartilhada que este processo conectou com
/// usuário e senha ([`connect`])? Então o acesso é feito como o processo.
pub fn served_by_connection(path: &Path) -> bool {
    share_root(path).is_some_and(|r| connected().contains(&r.to_lowercase()))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Conecta `share` (`\\servidor\pasta`) com `user` (`SERVIDOR\usuario` ou
/// `usuario@dominio`) e `password`. Conexão já existente com as mesmas
/// credenciais é aceita pelo Windows; com outras, falha (1219).
pub fn connect(share: &str, user: &str, password: &str) -> Result<NetConnection, FsError> {
    let mut remote = wide(share);
    let user_w = wide(user);
    let mut pw = wide(password);
    let res = NETRESOURCEW {
        dwScope: 0,
        dwType: RESOURCETYPE_DISK,
        dwDisplayType: 0,
        dwUsage: 0,
        lpLocalName: null_mut(),
        lpRemoteName: remote.as_mut_ptr(),
        lpComment: null_mut(),
        lpProvider: null_mut(),
    };
    // SAFETY: strings terminadas em NUL que vivem até o fim da chamada;
    // sem letra de unidade; flags 0 = conexão temporária (não volta no
    // próximo logon).
    let rc = unsafe { WNetAddConnection2W(&res, pw.as_ptr(), user_w.as_ptr(), 0) };
    pw.iter_mut().for_each(|c| *c = 0);
    // Evita que o compilador elimine a limpeza acima.
    std::hint::black_box(&pw);
    if rc != 0 {
        return Err(FsError::Win32 {
            op: "WNetAddConnection2W",
            code: rc,
        });
    }
    let key = share.to_lowercase();
    connected().push(key.clone());
    Ok(NetConnection { remote, key })
}

impl Drop for NetConnection {
    fn drop(&mut self) {
        // SAFETY: nome terminado em NUL; flags 0 (não mexe no perfil);
        // força = não (arquivos abertos são nossos e já foram fechados).
        unsafe { WNetCancelConnection2W(self.remote.as_ptr(), 0, 0) };
        let mut c = connected();
        if let Some(i) = c.iter().position(|k| *k == self.key) {
            c.swap_remove(i);
        }
    }
}

/// Texto para o usuário de um erro de conexão (sem a senha, que nunca
/// entra em mensagens).
pub fn explain(code: u32) -> &'static str {
    match code {
        5 => "acesso negado na pasta compartilhada",
        53 | 67 => "o servidor ou a pasta compartilhada não foi encontrado",
        86 | 1326 => "usuário ou senha da pasta de rede incorretos",
        1219 => "o serviço já tem uma conexão com este servidor usando outro usuário",
        1311 | 1312 => "não foi possível validar o usuário (domínio indisponível)",
        1907 | 1330 => "a senha da conta da pasta de rede expirou ou precisa ser trocada",
        _ => "falha ao conectar a pasta de rede",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn share_root_of_unc_paths() {
        assert_eq!(
            share_root(Path::new(r"\\srv\dados\backup\repo")).as_deref(),
            Some(r"\\srv\dados")
        );
        assert_eq!(
            share_root(Path::new(r"\\?\UNC\srv\dados\x")).as_deref(),
            Some(r"\\srv\dados")
        );
        assert_eq!(
            share_root(Path::new(r"\\srv\dados")).as_deref(),
            Some(r"\\srv\dados")
        );
        assert_eq!(share_root(Path::new(r"Z:\backup")), None);
        assert_eq!(share_root(Path::new(r"C:\backup")), None);
        assert_eq!(share_root(Path::new(r"\\?\C:\backup")), None);
    }

    #[test]
    fn nothing_is_served_by_a_connection_that_failed() {
        let _ = connect(r"\\panda-nao-existe2.invalid\x", "u", "p");
        assert!(!served_by_connection(Path::new(
            r"\\panda-nao-existe2.invalid\x\repo"
        )));
        assert!(!served_by_connection(Path::new(r"C:\x")));
    }

    #[test]
    fn wrong_server_fails_with_code_and_text() {
        let e = connect(r"\\panda-nao-existe.invalid\x", "u", "p").unwrap_err();
        let FsError::Win32 { code, .. } = e else {
            panic!("{e}")
        };
        assert_ne!(code, 0);
        assert!(!explain(code).is_empty());
    }
}
