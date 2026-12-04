//! Ctrl+C / Ctrl+Break no console: em vez de matar o processo, marca um
//! sinal de parada para o encerramento ordenado.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{FALSE, TRUE};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::core::BOOL;

static FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();

extern "system" fn handler(ctrl: u32) -> BOOL {
    if (ctrl == CTRL_C_EVENT || ctrl == CTRL_BREAK_EVENT)
        && let Some(f) = FLAG.get()
    {
        f.store(true, Ordering::SeqCst);
        return TRUE;
    }
    FALSE
}

/// Instala o tratamento (uma vez por processo): Ctrl+C liga `flag`.
pub fn stop_on_ctrl_c(flag: &'static AtomicBool) -> std::io::Result<()> {
    if FLAG.set(flag).is_err() {
        return Err(std::io::Error::other("tratamento de Ctrl+C já instalado"));
    }
    // SAFETY: `handler` é uma função estática com a assinatura exigida.
    #[allow(unsafe_code)]
    let ok = unsafe { SetConsoleCtrlHandler(Some(handler), TRUE) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
