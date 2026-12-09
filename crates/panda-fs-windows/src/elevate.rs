//! Rodar um executável como administrador, com o pedido do Windows (UAC):
//! para a interface pedir uma ação de administrador (Fase 12c1, ADR-030).
//!
//! `ShellExecuteExW` com o verbo `runas`: o Windows mostra a confirmação;
//! se o usuário recusar, nada roda ([`ElevateError::Cancelled`]). O
//! processo elevado não herda nada da janela (nem entrada/saída padrão):
//! quem chama combina com ele pipes nomeados para isso (ver
//! [`crate::pipe::PipeConn::install_as_std`]). Nada de segredo vai na linha
//! de comando.

#![allow(unsafe_code)]

use crate::FsError;
use crate::wide::os_to_wide;
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, INFINITE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};

/// `ERROR_CANCELLED`: o usuário recusou a confirmação do UAC.
const ERROR_CANCELLED: u32 = 1223;
/// `SW_HIDE`: sem janela de console.
const SW_HIDE: i32 = 0;

#[derive(Debug, thiserror::Error)]
pub enum ElevateError {
    #[error("o pedido de administrador foi recusado")]
    Cancelled,
    #[error("argumento inválido para a linha de comando")]
    BadArgument,
    #[error(transparent)]
    Fs(#[from] FsError),
}

/// Um argumento para a linha de comando do Windows, do jeito que
/// `CommandLineToArgvW` (e o Rust) separa de volta: aspas em volta quando
/// precisa; barras invertidas dobradas só antes de aspas.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            // Cada barra antes de aspas vira duas, e as aspas são escapadas.
            out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat_n('\\', slashes));
        }
        slashes = 0;
        out.push(c);
    }
    // Barras no fim, antes das aspas de fechamento, também dobram.
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Linha de comando (sem o executável) com os argumentos citados.
pub fn command_line(args: &[String]) -> Result<String, ElevateError> {
    if args.iter().any(|a| a.contains('\0')) {
        return Err(ElevateError::BadArgument);
    }
    Ok(args
        .iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" "))
}

/// Processo elevado em andamento.
#[derive(Debug)]
pub struct Elevated {
    process: HANDLE,
    pid: u32,
}

// SAFETY: o handle do processo pode ser usado de qualquer thread.
unsafe impl Send for Elevated {}

impl Drop for Elevated {
    fn drop(&mut self) {
        // SAFETY: handle nosso, fechado uma vez.
        unsafe { CloseHandle(self.process) };
    }
}

impl Elevated {
    /// Identificador do processo (para conferir quem conectou nos pipes).
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Espera terminar (`None` = sem limite) e devolve o código de saída.
    /// `Ok(None)` = ainda rodando no fim do prazo.
    pub fn wait(&self, limit: Option<Duration>) -> Result<Option<u32>, FsError> {
        let ms = limit.map_or(INFINITE, |d| {
            u32::try_from(d.as_millis()).unwrap_or(INFINITE - 1)
        });
        // SAFETY: handle de processo válido.
        let r = unsafe { WaitForSingleObject(self.process, ms) };
        if r == WAIT_TIMEOUT {
            return Ok(None);
        }
        if r != WAIT_OBJECT_0 {
            return Err(FsError::last_win32("WaitForSingleObject"));
        }
        let mut code = 0u32;
        // SAFETY: handle válido; `code` recebe o código.
        if unsafe { GetExitCodeProcess(self.process, &mut code) } == 0 {
            return Err(FsError::last_win32("GetExitCodeProcess"));
        }
        Ok(Some(code))
    }
}

/// Roda `exe args` como administrador (o Windows pergunta). Volta logo que
/// o processo começa; espere com [`Elevated::wait`].
pub fn run_elevated(exe: &Path, args: &[String]) -> Result<Elevated, ElevateError> {
    let file = os_to_wide(exe.as_os_str())?;
    let params = os_to_wide(OsStr::new(&command_line(args)?))?;
    let verb = os_to_wide(OsStr::new("runas"))?;
    // SAFETY: estrutura C simples, zerada é um valor válido.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = u32::try_from(size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0);
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: textos terminados em NUL vivos durante a chamada.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let e = FsError::last_win32("ShellExecuteExW");
        return Err(match e {
            FsError::Win32 {
                code: ERROR_CANCELLED,
                ..
            } => ElevateError::Cancelled,
            other => ElevateError::Fs(other),
        });
    }
    let process = info.hProcess;
    if process.is_null() {
        return Err(ElevateError::Fs(FsError::Win32 {
            op: "ShellExecuteExW (sem processo)",
            code: 0,
        }));
    }
    // SAFETY: handle de processo válido.
    let pid = unsafe { GetProcessId(process) };
    Ok(Elevated { process, pid })
}

#[cfg(test)]
mod tests;
