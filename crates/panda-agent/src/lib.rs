//! Serviço do Windows do PANDA BACKUP (fase Agente, ADR-025).
//!
//! O serviço roda numa conta virtual própria (`NT SERVICE\PandaBackup`), é o
//! dono dos repositórios adotados (o usuário comum não grava nem apaga
//! neles) e faz duas coisas:
//!
//! - mantém o **monitor** rodando ([`service`]), como processo filho, e
//!   roda as **tarefas automáticas** (envio, conferências, retenção) num
//!   filho de tempos em tempos;
//! - atende pedidos da CLI pelo **pipe** ([`server`]): cada pedido vira um
//!   processo filho da própria CLI, com a conta do serviço, os dados do
//!   serviço e o token do usuário que pediu (gravações no lado do usuário
//!   são feitas como ele). Quem pode o quê é decidido no filho, por comando.
//!
//! Do lado do usuário: [`client`] (fala com o serviço e confere que o pipe
//! é mesmo dele) e [`install`] (instalar/desinstalar, exige administrador).

pub mod child;
pub mod client;
pub mod install;
pub mod proto;
pub mod server;
pub mod service;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Nome padrão do serviço (e da conta virtual, do pipe e das pastas).
pub const DEFAULT_SERVICE: &str = "PandaBackup";
/// Executável instalado em `%ProgramFiles%\<serviço>\`.
pub const EXE_NAME: &str = "pandabackup-cli.exe";
/// Ícone da bandeja (Agente B), instalado ao lado da CLI.
pub const TRAY_EXE_NAME: &str = "pandabackup-bandeja.exe";

/// Nome do valor em `HKLM\...\Run` que abre a bandeja no login.
pub fn tray_run_value(service: &str) -> String {
    format!("PandaBackup-bandeja-{service}")
}

/// Variáveis de ambiente que o serviço passa ao processo filho. O cliente
/// do pipe não tem como defini-las: quem cria o filho é o serviço.
pub mod env {
    /// "1": este processo executa um pedido do serviço.
    pub const CHILD: &str = "PANDA_AGENTE_FILHO";
    /// Pasta-base dos dados do serviço.
    pub const DATA: &str = "PANDA_AGENTE_DADOS";
    /// Nome do serviço.
    pub const SERVICE: &str = "PANDA_AGENTE_SERVICO";
    /// SID de quem pediu (ou do dono, no monitor).
    pub const CLIENT_SID: &str = "PANDA_AGENTE_SID";
    /// "1" se quem pediu é administrador elevado.
    pub const CLIENT_ADMIN: &str = "PANDA_AGENTE_ADMIN";
    /// Handle (herdado) do token de quem pediu.
    pub const TOKEN: &str = "PANDA_AGENTE_TOKEN";
    /// Marca aleatória das mensagens do filho ao serviço.
    pub const NONCE: &str = "PANDA_AGENTE_MARCA";
    /// "1": o filho é o monitor permanente.
    pub const MONITOR: &str = "PANDA_AGENTE_MONITOR";
    /// "1": o filho roda as tarefas automáticas que venceram (Agente B).
    pub const TASKS: &str = "PANDA_AGENTE_TAREFAS";
    /// Pasta atual de quem pediu (caminhos relativos dos argumentos).
    pub const DIR: &str = "PANDA_AGENTE_PASTA";
}

/// DACL do pipe. Usuários autenticados só conectam (ler e gravar dados,
/// `panda_fs_windows::pipe::CLIENT_ACCESS_SDDL`; sem `GW`, que daria o
/// direito de criar outra instância e se passar pelo serviço). SYSTEM,
/// Administradores e **o próprio servidor** (`server_sid`, a conta do
/// serviço) têm tudo: sem isso o serviço não cria as instâncias seguintes,
/// o pipe fica sem instância enquanto ele atende um pedido e, nesse
/// intervalo, qualquer usuário pode criar um pipe novo com o mesmo nome.
/// Clientes de rede são recusados na criação do pipe.
pub fn pipe_sddl(server_sid: &str) -> String {
    format!(
        "D:P(A;;{};;;AU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{server_sid})",
        panda_fs_windows::pipe::CLIENT_ACCESS_SDDL
    )
}

/// `%ProgramData%\<serviço>`: dados do serviço (DACL: SYSTEM,
/// Administradores e a conta do serviço).
pub fn service_base(service: &str) -> Result<PathBuf, panda_fs_windows::FsError> {
    Ok(panda_fs_windows::dirs::program_data()?.join(service))
}

/// `%ProgramFiles%\<serviço>`: onde fica o executável do serviço (só
/// administradores gravam; um executável numa pasta do usuário deixaria
/// qualquer programa dele trocar o código que roda como serviço).
pub fn install_dir(service: &str) -> Result<PathBuf, panda_fs_windows::FsError> {
    Ok(panda_fs_windows::dirs::program_files()?.join(service))
}

/// Estado do serviço (`<base>\estado.json`): quem adotou.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// SID do usuário dono (o único, além de administradores, que usa o
    /// serviço).
    pub dono: String,
    pub adotado_em: String,
    /// Repositórios entregues ao serviço (a devolução volta a DACL deles
    /// para o dono).
    pub repositorios: Vec<PathBuf>,
}

impl State {
    pub fn path(base: &Path) -> PathBuf {
        base.join("estado.json")
    }

    /// `None` se ainda não houve adoção.
    pub fn load(base: &Path) -> Result<Option<Self>, String> {
        let p = Self::path(base);
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| format!("estado do serviço ilegível ({e})")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("estado do serviço: {e}")),
        }
    }

    pub fn save(&self, base: &Path) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        panda_fs_windows::atomic::write_replace(&Self::path(base), &body)
            .map_err(|e| format!("gravar estado do serviço: {e}"))
    }
}

/// Marca na pasta de dados do **usuário** (`<raiz>\agente.json`): a CLI
/// passa a mandar os comandos para o serviço. Apagá-la não dá acesso a
/// nada: o repositório adotado só aceita o serviço.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserMarker {
    pub servico: String,
    pub adotado_em: String,
}

impl UserMarker {
    pub fn path(user_root: &Path) -> PathBuf {
        user_root.join("agente.json")
    }

    pub fn load(user_root: &Path) -> Option<Self> {
        let b = std::fs::read(Self::path(user_root)).ok()?;
        serde_json::from_slice(&b).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use panda_fs_windows::pipe::{PipeConn, PipeListener};
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn users_get_only_client_rights_on_the_pipe() {
        let sddl = pipe_sddl("S-1-5-80-1");
        let ace = format!("(A;;{};;;AU)", panda_fs_windows::pipe::CLIENT_ACCESS_SDDL);
        assert!(sddl.contains(&ace), "{sddl}");
        assert_eq!(sddl.matches(";;;AU)").count(), 1);
        assert!(sddl.contains("(A;;GA;;;S-1-5-80-1)"), "{sddl}");
        assert!(sddl.starts_with("D:P"));
    }

    /// O servidor, só com a ACE dele (sem ser administrador), cria uma
    /// segunda instância enquanto a primeira está ocupada: o pipe nunca
    /// fica sem instância. Sem a ACE do servidor, `accept` falhava com
    /// acesso negado (erro 5) na segunda vez.
    #[test]
    fn the_server_opens_a_second_instance_while_the_first_is_busy() {
        let me = panda_fs_windows::acl::current_user_sid().unwrap();
        let name = format!("panda-agente-teste-{}", uuid::Uuid::new_v4());
        let mut l = PipeListener::new(&name, &pipe_sddl(&me)).unwrap();
        let client = |n: String| {
            std::thread::spawn(move || -> Option<u8> {
                let mut c = PipeConn::connect(&n, Duration::from_secs(10)).ok()?;
                c.write_all(b"x").ok()?;
                let mut b = [0u8; 1];
                c.read_exact(&mut b).ok()?;
                Some(b[0])
            })
        };
        let c1 = client(name.clone());
        let mut a = l.accept().unwrap();
        let c2 = client(name.clone());
        let mut b = l
            .accept()
            .expect("o servidor não abriu a segunda instância");
        for (s, reply) in [(&mut a, b'1'), (&mut b, b'2')] {
            let mut x = [0u8; 1];
            s.read_exact(&mut x).unwrap();
            s.write_all(&[reply]).unwrap();
        }
        a.finish();
        b.finish();
        let mut got = [c1.join().unwrap(), c2.join().unwrap()];
        got.sort();
        assert_eq!(got, [Some(b'1'), Some(b'2')]);
    }
}
