//! Integração com o sistema de arquivos e a segurança do Windows.
//!
//! - [`dirs`]: pastas de dados do aplicativo e criação segura.
//! - [`atomic`]: escrita atômica e durável (temp → flush → `MoveFileExW`).
//! - [`acl`]: DACL protegida restrita ao usuário atual e SYSTEM.
//! - [`reparse`]: detecção de links simbólicos/junctions/reparse points.
//! - [`attributes`]: atributos básicos (somente leitura, oculto, sistema).
//! - [`identity`]: identidade de volume/pasta (detecta disco trocado).
//! - [`medium`]: tipo de mídia (disco fixo, removível, rede).
//! - [`ntfs`]: permissões, fluxos alternativos, hard links e data de
//!   mudança (manifest v4, R24).
//! - [`watch`]: vigia de pasta (`ReadDirectoryChangesW`).
//! - [`usn`]: leitura (só leitura, sem administrador) do USN Journal.
//! - [`console`]: Ctrl+C vira pedido de parada ordenada.
//! - [`vss`]: cópia de sombra do volume (arquivos em uso; exige administrador).
//! - [`token`], [`pipe`], [`svc`], [`authz`]: serviço do agente (tokens e
//!   personificação, pipe local, configuração do serviço, leitura permitida
//!   ao dono da pasta).
//! - [`power`]: bateria ou tomada (tarefas pesadas do serviço esperam a
//!   tomada).

#[cfg(not(windows))]
compile_error!("PANDA BACKUP suporta somente Windows (ver CLAUDE.md, seção 3).");

pub mod acl;
pub mod atomic;
pub mod attributes;
pub mod authz;
pub mod console;
pub mod dirs;
pub mod elevate;
pub mod identity;
pub mod localtime;
pub mod lock;
pub mod medium;
pub mod netuse;
pub mod ntfs;
pub mod perf;
pub mod pipe;
pub mod power;
pub mod process;
pub mod reparse;
pub mod svc;
pub mod token;
pub mod tree_acl;
pub mod usn;
pub mod vss;
pub mod watch;
mod wide;

pub use dirs::AppDirs;

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("{op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("{op} falhou com código Win32 {code}")]
    Win32 { op: &'static str, code: u32 },
    #[error("o caminho é um link simbólico, junction ou reparse point; recusado por segurança")]
    ReparsePoint,
    #[error("o arquivo de destino já existe")]
    AlreadyExists,
    #[error("o arquivo excede o limite de {limit} bytes")]
    TooLarge { limit: u64 },
    #[error("caminho inválido: {0}")]
    InvalidPath(&'static str),
}

impl FsError {
    pub(crate) fn io(op: &'static str, source: std::io::Error) -> Self {
        Self::Io { op, source }
    }

    pub(crate) fn last_win32(op: &'static str) -> Self {
        // SAFETY: GetLastError não tem pré-condições.
        #[allow(unsafe_code)]
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        Self::Win32 { op, code }
    }
}
