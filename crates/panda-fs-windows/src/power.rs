//! Energia: o computador está na bateria? (Agente B: tarefas pesadas
//! esperam a tomada.)
#![allow(unsafe_code)]

use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// `Some(true)` na bateria, `Some(false)` na tomada, `None` se o Windows não
/// sabe (ex.: desktop sem bateria informa "tomada"; erro vira `None`).
pub fn on_battery() -> Option<bool> {
    // SAFETY: estrutura simples preenchida pelo Windows.
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: ponteiro válido para a estrutura acima.
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return None;
    }
    match s.ACLineStatus {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_power_source_is_read_without_error() {
        // Na CI e nesta máquina: tomada ou desconhecido; nunca pânico.
        let _ = super::on_battery();
    }
}
