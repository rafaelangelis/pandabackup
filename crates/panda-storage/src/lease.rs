//! Reserva com prazo dos destinos de rede (SFTP e S3): quem a segura, como
//! reconhecer uma deixada por um processo deste computador que já
//! terminou, prazos. Formato em REPOSITORY_FORMAT §13.6 e §13.7.

use std::sync::Mutex;
use std::time::Duration;

/// Reserva: renovada a cada 30 s; abandonada depois de 10 min sem renovar.
pub const LEASE_RENEW: Duration = Duration::from_secs(30);
pub const LEASE_STALE: Duration = Duration::from_secs(600);
pub(crate) const LEASE_MAGIC: &str = "PANDA BACKUP reserva v1";

/// Reservas ativas neste processo (identificador de cada uma).
pub(crate) static ACTIVE_LEASES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Conteúdo do arquivo de reserva: identificador único, computador (nome
/// e identificador da instalação do Windows) e processo (para reconhecer
/// uma reserva deixada por um processo deste computador que já terminou).
pub(crate) fn lease_content(id: &str) -> String {
    format!(
        "{LEASE_MAGIC}\n{id}\n{}\n{}\n{}\n",
        panda_fs_windows::process::computer_name().unwrap_or_default(),
        panda_fs_windows::process::machine_id().unwrap_or_default(),
        std::process::id()
    )
}

/// A reserva `content` é deste computador e o dono já não a segura (o
/// processo terminou, ou é este processo e ela já foi liberada, por
/// exemplo depois de uma queda de conexão)? De outro computador não dá
/// para saber: vale o prazo.
pub(crate) fn owner_gone(content: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(content) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().collect();
    let [magic, id, computer, machine, pid] = lines.as_slice() else {
        return false;
    };
    let (Some(here), Some(here_id)) = (
        panda_fs_windows::process::computer_name(),
        panda_fs_windows::process::machine_id(),
    ) else {
        return false;
    };
    if *magic != LEASE_MAGIC
        || !computer.eq_ignore_ascii_case(&here)
        || !machine.eq_ignore_ascii_case(&here_id)
    {
        return false;
    }
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    if pid == std::process::id() {
        return !ACTIVE_LEASES
            .lock()
            .is_ok_and(|a| a.iter().any(|x| x == id));
    }
    !panda_fs_windows::process::is_running(pid)
}
