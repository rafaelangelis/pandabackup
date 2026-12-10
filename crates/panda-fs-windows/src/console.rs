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

/// Lê uma linha digitada no console, com eco (confirmações). `Ok(None)` se
/// a entrada padrão não é um console (ex.: redirecionada): uma confirmação
/// nunca é lida de um arquivo ou de outro programa.
pub fn read_line_on_console() -> std::io::Result<Option<String>> {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    // SAFETY: consulta do modo do console no handle padrão do processo;
    // `mode` é uma variável local válida durante a chamada.
    #[allow(unsafe_code)]
    let is_console = unsafe {
        let mut mode = 0u32;
        GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mut mode) != 0
    };
    if !is_console {
        return Ok(None);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(Some(line))
}

/// Lê uma linha digitada no console **sem eco** (senhas). `Ok(None)` se a
/// entrada padrão não é um console (ex.: redirecionada). O eco volta ao
/// estado anterior mesmo se a leitura falhar.
pub fn read_line_no_echo() -> std::io::Result<Option<String>> {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };
    // SAFETY: chamadas de API do console com o handle padrão do processo;
    // `mode` é uma variável local válida durante a chamada.
    #[allow(unsafe_code)]
    let (handle, mode) = unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0u32;
        if GetConsoleMode(h, &mut mode) == 0 {
            return Ok(None);
        }
        if SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        (h, mode)
    };
    // Capacidade folgada: sem realocação, sem cópias da senha deixadas
    // no heap (quem chama guarda o resultado em `Zeroizing`).
    let mut line = String::with_capacity(1024);
    let read = std::io::stdin().read_line(&mut line);
    // SAFETY: restaura o modo lido acima no mesmo handle.
    #[allow(unsafe_code)]
    unsafe {
        SetConsoleMode(handle, mode);
    }
    read?;
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(Some(line))
}

/// Janela de aviso do Windows (para os passos que o instalador roda: a
/// saída de texto não chega ao usuário). `error` escolhe o ícone. Volta
/// quando o usuário fecha a janela.
pub fn message_box(title: &str, text: &str, error: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    };
    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let (t, m) = (wide(title), wide(text));
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    #[allow(unsafe_code)]
    // SAFETY: textos terminados em NUL, vivos durante a chamada; sem janela
    // dona.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}
