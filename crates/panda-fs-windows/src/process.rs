//! Processos: este computador e se um processo ainda está rodando (Fase
//! 9b: uma reserva de destino deixada por um processo que já terminou
//! neste mesmo computador pode ser assumida sem esperar o prazo).

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Nome deste computador (como o Windows informa ao processo).
pub fn computer_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|n| !n.trim().is_empty())
}

/// Identificador desta instalação do Windows (`MachineGuid`, gerado na
/// instalação e trocado pelo sysprep). Junto com o nome, distingue dois
/// computadores com o mesmo nome; máquinas clonadas sem sysprep ainda o
/// compartilham.
#[allow(unsafe_code)]
pub fn machine_id() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Cryptography\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = "MachineGuid\0".encode_utf16().collect();
    let mut buf = [0u16; 128];
    let mut len = u32::try_from(std::mem::size_of_val(&buf)).ok()?;
    // SAFETY: cadeias terminadas em NUL; `buf` tem `len` bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return None;
    }
    let units = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..units]);
    let s = s.trim_end_matches('\0').trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// O processo `pid` existe e não terminou? Na dúvida (sem permissão para
/// consultar), responde que sim: quem pergunta espera em vez de assumir.
#[allow(unsafe_code)]
pub fn is_running(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: OpenProcess só lê os argumentos; o handle devolvido é
    // fechado abaixo.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        // SAFETY: lê o último erro da thread atual.
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let mut code = 0u32;
    // SAFETY: `h` é um handle válido aberto acima; `code` é ponteiro válido.
    let ok = unsafe { GetExitCodeProcess(h, &mut code) } != 0;
    // SAFETY: `h` foi aberto por OpenProcess e é fechado uma vez só.
    unsafe { CloseHandle(h) };
    !ok || code == STILL_ACTIVE as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_runs_and_a_finished_one_does_not() {
        assert!(is_running(std::process::id()));
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "exit 0"])
            .spawn()
            .expect("cmd");
        let pid = child.id();
        child.wait().expect("esperar");
        drop(child);
        assert!(!is_running(pid));
        assert!(computer_name().is_some());
        let id = machine_id().expect("MachineGuid");
        assert_eq!(id.len(), 36, "{id}");
        assert_eq!(machine_id().as_deref(), Some(id.as_str()));
    }
}

/// Pico de memória (working set) de um processo filho, em bytes; vale
/// também depois que ele terminou (o `Child` mantém o handle aberto). Para
/// as medições de estresse (Fase 13a).
pub fn peak_working_set(child: &std::process::Child) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    peak_of(child.as_raw_handle())
}

/// Pico de memória deste processo, em bytes.
#[allow(unsafe_code)]
pub fn own_peak_working_set() -> Option<u64> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: pseudo-handle do próprio processo; não precisa fechar.
    peak_of(unsafe { GetCurrentProcess() })
}

/// Só com handles de processo válidos (dos dois chamadores acima).
#[allow(unsafe_code)]
fn peak_of(handle: std::os::windows::io::RawHandle) -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    // SAFETY: estrutura só de inteiros; zero é um valor válido.
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `handle` é de um processo vivo ou com handle ainda aberto, e
    // `c` tem o tamanho informado em `cb`.
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut c, c.cb) } != 0;
    ok.then_some(c.PeakWorkingSetSize as u64)
}

#[cfg(test)]
mod memory_tests {
    #[test]
    fn the_peak_of_this_process_is_known_and_grows() {
        let before = super::own_peak_working_set().unwrap();
        let v = vec![1u8; 64 << 20];
        std::hint::black_box(&v);
        let after = super::own_peak_working_set().unwrap();
        assert!(
            before > 0 && after >= before + (32 << 20),
            "{before} {after}"
        );
    }
}
