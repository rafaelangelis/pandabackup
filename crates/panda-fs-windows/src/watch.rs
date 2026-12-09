//! Vigia de pasta com `ReadDirectoryChangesW` (recursivo).
//!
//! Uma thread por pasta. As alterações chegam como caminhos relativos à
//! raiz (UTF-16 sem perdas, separados por `\`). O Windows avisa quando o
//! buffer encheu e eventos foram perdidos: isso vira
//! [`WatchMessage::Overflow`] e quem usa o vigia tem de conferir a pasta
//! inteira. Os eventos não dizem o conteúdo, só que "algo mudou aqui".
//!
//! O handle da pasta é aberto com compartilhamento total: o vigia não
//! impede renomear, mover ou apagar a pasta.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_OPERATION_ABORTED, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY,
    FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};

/// Buffer padrão (64 KiB: o máximo aceito em pastas de rede).
pub const DEFAULT_BUFFER_BYTES: usize = 64 * 1024;
const ERROR_NOTIFY_ENUM_DIR: u32 = 1022;
const FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_ATTRIBUTES
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE
    | FILE_NOTIFY_CHANGE_CREATION
    // Manifest v4 (R24): permissões mudadas também marcam o item.
    | FILE_NOTIFY_CHANGE_SECURITY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    Added,
    Removed,
    Modified,
    /// Nome antigo de um rename (o novo vem logo depois).
    RenamedOld,
    RenamedNew,
}

impl WatchAction {
    fn from_raw(a: u32) -> Option<Self> {
        Some(match a {
            1 => Self::Added,
            2 => Self::Removed,
            3 => Self::Modified,
            4 => Self::RenamedOld,
            5 => Self::RenamedNew,
            _ => return None,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Modified => "modified",
            Self::RenamedOld => "renamed_old",
            Self::RenamedNew => "renamed_new",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub action: WatchAction,
    /// Caminho relativo à raiz, em UTF-16 (componentes separados por `\`).
    pub path: Vec<u16>,
}

#[derive(Debug)]
pub enum WatchMessage {
    Changes(Vec<Change>),
    /// O Windows descartou eventos (buffer cheio): conferir a pasta toda.
    Overflow,
    /// O vigia parou sozinho (pasta apagada, volume removido...). Código
    /// Win32 do erro.
    Failed(u32),
}

/// Handle Win32 que pode mudar de thread.
struct SendHandle(HANDLE);
// SAFETY: handles de evento do Win32 podem ser usados de qualquer thread.
#[allow(unsafe_code)]
unsafe impl Send for SendHandle {}
// SAFETY: SetEvent/WaitForMultipleObjects são seguros entre threads.
#[allow(unsafe_code)]
unsafe impl Sync for SendHandle {}

impl Drop for SendHandle {
    fn drop(&mut self) {
        // SAFETY: handle criado por CreateEventW e fechado uma única vez.
        #[allow(unsafe_code)]
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn new_event() -> std::io::Result<SendHandle> {
    // SAFETY: sem atributos de segurança nem nome; evento manual.
    #[allow(unsafe_code)]
    let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if h.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(SendHandle(h))
}

/// Vigia ativo. Para (e espera a thread) em [`DirWatcher::stop`] ou ao ser
/// descartado.
#[derive(Debug)]
pub struct DirWatcher {
    stop_event: std::sync::Arc<SendHandleDbg>,
    thread: Option<JoinHandle<()>>,
}

/// `SendHandle` com `Debug`, para o vigia poder ser exibido.
struct SendHandleDbg(SendHandle);
impl std::fmt::Debug for SendHandleDbg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Event")
    }
}

impl DirWatcher {
    /// Começa a vigiar `root` (com subpastas). Só retorna depois que o
    /// Windows já está registrando alterações: o que mudar a partir daqui é
    /// entregue a `sink`.
    pub fn start(
        root: &Path,
        buffer_bytes: usize,
        mut sink: impl FnMut(WatchMessage) + Send + 'static,
    ) -> std::io::Result<Self> {
        let dir = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(0x7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(root)?;
        let stop_event = std::sync::Arc::new(SendHandleDbg(new_event()?));
        let io_event = new_event()?;
        let words = buffer_bytes.max(64).div_ceil(4);
        let (ready_tx, ready_rx) = mpsc::channel::<std::io::Result<()>>();
        let stop = std::sync::Arc::clone(&stop_event);
        let thread = std::thread::Builder::new()
            .name("panda-watcher".into())
            .spawn(move || {
                // Move o invólucro inteiro (não só o ponteiro de dentro).
                let io_event = io_event;
                let mut buf = vec![0u32; words];
                let mut ready = Some(ready_tx);
                let h = dir.as_raw_handle();
                loop {
                    // SAFETY: estrutura zerada é válida para OVERLAPPED.
                    #[allow(unsafe_code)]
                    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                    ov.hEvent = io_event.0;
                    // SAFETY: evento válido.
                    #[allow(unsafe_code)]
                    unsafe {
                        ResetEvent(io_event.0);
                    }
                    let len = u32::try_from(buf.len() * 4).unwrap_or(u32::MAX);
                    // SAFETY: handle da pasta aberto com FILE_FLAG_OVERLAPPED;
                    // `buf` e `ov` vivem até a operação terminar (esperamos
                    // o resultado, inclusive no cancelamento, antes de sair
                    // do laço).
                    #[allow(unsafe_code)]
                    let ok = unsafe {
                        ReadDirectoryChangesW(
                            h,
                            buf.as_mut_ptr().cast(),
                            len,
                            1,
                            FILTER,
                            std::ptr::null_mut(),
                            &raw mut ov,
                            None,
                        )
                    };
                    if ok == 0 {
                        let err = std::io::Error::last_os_error();
                        match ready.take() {
                            Some(r) => {
                                let _ = r.send(Err(err));
                            }
                            None => sink(WatchMessage::Failed(
                                err.raw_os_error().map_or(0, |c| c as u32),
                            )),
                        }
                        return;
                    }
                    if let Some(r) = ready.take() {
                        let _ = r.send(Ok(()));
                    }
                    let handles = [io_event.0, stop.0.0];
                    // SAFETY: dois handles de evento válidos.
                    #[allow(unsafe_code)]
                    let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    let mut n: u32 = 0;
                    if w != WAIT_OBJECT_0 {
                        // Parar (ou falha da espera): cancela e espera o
                        // cancelamento terminar antes de liberar o buffer.
                        // SAFETY: mesma operação/handle; espera bloqueante.
                        #[allow(unsafe_code)]
                        unsafe {
                            CancelIoEx(h, &raw const ov);
                            GetOverlappedResult(h, &raw const ov, &raw mut n, 1);
                        }
                        return;
                    }
                    // SAFETY: a operação terminou (evento sinalizado).
                    #[allow(unsafe_code)]
                    let ok = unsafe { GetOverlappedResult(h, &raw const ov, &raw mut n, 0) };
                    if ok == 0 {
                        // SAFETY: sem pré-condições.
                        #[allow(unsafe_code)]
                        let code = unsafe { GetLastError() };
                        match code {
                            ERROR_NOTIFY_ENUM_DIR => {
                                sink(WatchMessage::Overflow);
                                continue;
                            }
                            ERROR_OPERATION_ABORTED => return,
                            other => {
                                sink(WatchMessage::Failed(other));
                                return;
                            }
                        }
                    }
                    if n == 0 {
                        sink(WatchMessage::Overflow);
                        continue;
                    }
                    let bytes: Vec<u8> = buf[..(n as usize).div_ceil(4)]
                        .iter()
                        .flat_map(|w| w.to_le_bytes())
                        .collect();
                    match parse_notifications(&bytes[..n as usize]) {
                        Some(changes) => sink(WatchMessage::Changes(changes)),
                        // Resposta malformada: tratada como perda.
                        None => sink(WatchMessage::Overflow),
                    }
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_event,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(std::io::Error::other("o vigia terminou antes de começar"))
            }
        }
    }

    /// Para o vigia e espera a thread terminar.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        // SAFETY: evento válido enquanto o Arc vive.
        #[allow(unsafe_code)]
        unsafe {
            SetEvent(self.stop_event.0.0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Lê a sequência de `FILE_NOTIFY_INFORMATION`. `None` se malformada.
fn parse_notifications(bytes: &[u8]) -> Option<Vec<Change>> {
    let u32_at = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut out = Vec::new();
    let mut at = 0usize;
    loop {
        let next = u32_at(at)? as usize;
        let action = u32_at(at + 4)?;
        let name_len = u32_at(at + 8)? as usize;
        let name = bytes.get(at + 12..at + 12 + name_len)?;
        if !name_len.is_multiple_of(2) || name_len == 0 {
            return None;
        }
        let path: Vec<u16> = name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        if let Some(action) = WatchAction::from_raw(action) {
            out.push(Change { action, path });
        }
        if next == 0 {
            return Some(out);
        }
        at = at.checked_add(next)?;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    type Log = Arc<Mutex<Vec<WatchMessage>>>;

    fn start(root: &Path, buffer: usize) -> (DirWatcher, Log) {
        let log: Log = Arc::default();
        let l = Arc::clone(&log);
        let w = DirWatcher::start(root, buffer, move |m| l.lock().unwrap().push(m)).unwrap();
        (w, log)
    }

    fn wait_for(log: &Log, cond: impl Fn(&[WatchMessage]) -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if cond(&log.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn has(msgs: &[WatchMessage], action: WatchAction, path: &str) -> bool {
        let p: Vec<u16> = path.encode_utf16().collect();
        msgs.iter().any(|m| match m {
            WatchMessage::Changes(c) => c.iter().any(|c| c.action == action && c.path == p),
            _ => false,
        })
    }

    #[test]
    fn reports_create_modify_rename_delete_in_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        let (w, log) = start(root, DEFAULT_BUFFER_BYTES);
        std::fs::write(root.join("sub").join("ação 🌊.txt"), b"1").unwrap();
        std::fs::write(root.join("sub").join("ação 🌊.txt"), b"22").unwrap();
        std::fs::rename(
            root.join("sub").join("ação 🌊.txt"),
            root.join("sub").join("b.txt"),
        )
        .unwrap();
        // Mover para outra pasta chega como "saiu daqui, entrou ali".
        std::fs::rename(root.join("sub").join("b.txt"), root.join("novo.txt")).unwrap();
        std::fs::remove_file(root.join("novo.txt")).unwrap();
        assert!(wait_for(&log, |m| has(m, WatchAction::Removed, "novo.txt")));
        let m = log.lock().unwrap();
        assert!(has(&m, WatchAction::Added, r"sub\ação 🌊.txt"));
        assert!(has(&m, WatchAction::Modified, r"sub\ação 🌊.txt"));
        assert!(has(&m, WatchAction::RenamedOld, r"sub\ação 🌊.txt"));
        assert!(has(&m, WatchAction::RenamedNew, r"sub\b.txt"));
        assert!(has(&m, WatchAction::Removed, r"sub\b.txt"));
        assert!(has(&m, WatchAction::Added, "novo.txt"));
        drop(m);
        w.stop();
    }

    #[test]
    fn permission_and_stream_changes_mark_the_item() {
        // R24: só a permissão mudou (nem tamanho nem data) e um fluxo
        // alternativo gravado: os dois marcam o arquivo.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("acl.txt"), b"1").unwrap();
        std::fs::write(root.join("ads.txt"), b"1").unwrap();
        let (w, log) = start(root, DEFAULT_BUFFER_BYTES);
        crate::ntfs::apply_security(&root.join("acl.txt"), "D:(A;;FR;;;BU)").unwrap();
        assert!(wait_for(&log, |m| has(m, WatchAction::Modified, "acl.txt")));
        let name: Vec<u16> = "Zone.Identifier".encode_utf16().collect();
        std::fs::write(crate::ntfs::stream_path(&root.join("ads.txt"), &name), b"z").unwrap();
        // O Windows informa o próprio arquivo (não "ads.txt:Zone.Identifier").
        assert!(wait_for(&log, |m| has(m, WatchAction::Modified, "ads.txt")));
        w.stop();
    }

    #[test]
    fn tiny_buffer_reports_overflow_instead_of_dropping_silently() {
        let dir = tempfile::tempdir().unwrap();
        // Consumidor lento + buffer mínimo: o Windows acumula mais eventos
        // do que cabem enquanto a thread está ocupada.
        let log: Log = Arc::default();
        let l = Arc::clone(&log);
        let w = DirWatcher::start(dir.path(), 64, move |m| {
            l.lock().unwrap().push(m);
            std::thread::sleep(Duration::from_millis(50));
        })
        .unwrap();
        for i in 0..500 {
            std::fs::write(dir.path().join(format!("arquivo-{i:05}.txt")), b"x").unwrap();
        }
        assert!(wait_for(&log, |m| m
            .iter()
            .any(|x| matches!(x, WatchMessage::Overflow))));
        w.stop();
    }

    #[test]
    fn stopping_is_prompt_and_missing_folder_fails_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let (w, _log) = start(dir.path(), DEFAULT_BUFFER_BYTES);
        let t = Instant::now();
        w.stop();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(DirWatcher::start(&dir.path().join("nao-existe"), 1024, |_| {}).is_err());
    }

    #[test]
    fn deleting_the_watched_folder_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vigiada");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        let (w, log) = start(&root, DEFAULT_BUFFER_BYTES);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(wait_for(&log, |m| m
            .iter()
            .any(|x| matches!(x, WatchMessage::Failed(_)))));
        w.stop();
    }

    #[test]
    fn malformed_buffers_are_rejected() {
        assert_eq!(parse_notifications(&[0u8; 5]), None);
        let mut b = vec![0u8; 12];
        b[8] = 3; // nome de tamanho ímpar
        b.extend_from_slice(&[0, 0, 0]);
        assert_eq!(parse_notifications(&b), None);
        let mut ok = Vec::new();
        ok.extend_from_slice(&0u32.to_le_bytes());
        ok.extend_from_slice(&3u32.to_le_bytes());
        ok.extend_from_slice(&2u32.to_le_bytes());
        ok.extend_from_slice(&u16::to_le_bytes(u16::from(b'a')));
        assert_eq!(
            parse_notifications(&ok),
            Some(vec![Change {
                action: WatchAction::Modified,
                path: vec![u16::from(b'a')]
            }])
        );
    }
}
