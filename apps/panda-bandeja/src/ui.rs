//! Janela invisível, ícone, menu e notificações (Win32).
#![allow(unsafe_code)]

use crate::logic::{self, Level, Poll, Seen};
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON,
    IDI_APPLICATION, IDI_ERROR, IDI_WARNING, LR_DEFAULTCOLOR, LoadIconW, MB_ICONINFORMATION, MB_OK,
    MF_STRING, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

/// Cliques no ícone.
const WM_TRAY: u32 = WM_APP + 1;
/// Resultado de uma consulta (o `LPARAM` é um `Box<Poll>`).
const WM_POLLED: u32 = WM_APP + 2;
const TIMER_POLL: usize = 1;
/// Intervalo entre consultas (também mantém o token do dono recente no
/// serviço, ver `panda_agent::server::OWNER_TOKEN_TTL`).
const POLL_EVERY_MS: u32 = 60_000;
const ID_STATUS: usize = 1;
const ID_EXIT: usize = 2;

/// Ícone do app (PNG 32×32; o Windows aceita PNG como ícone).
const PANDA_PNG: &[u8] = include_bytes!("../../desktop/src-tauri/icons/32x32.png");

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copia `s` para um campo de tamanho fixo (cortando e terminando em NUL).
fn fill(dst: &mut [u16], s: &str) {
    let max = dst.len().saturating_sub(1);
    let mut n = 0;
    for (i, c) in s.encode_utf16().take(max).enumerate() {
        dst[i] = c;
        n = i + 1;
    }
    dst[n] = 0;
}

struct App {
    service: String,
    seen: Seen,
    nid: NOTIFYICONDATAW,
    ok_icon: HICON,
    warn_icon: HICON,
    err_icon: HICON,
    level: Level,
    lines: Vec<String>,
    polling: bool,
    taskbar_created: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Roda a bandeja até "Sair" (ou até não haver mais o que fazer).
pub fn run(service: &str) {
    // Uma bandeja por sessão e serviço.
    let mutex_name = wide(&format!("Local\\PandaBackupBandeja-{service}"));
    // SAFETY: nome terminado em NUL; o handle vive até o fim do processo.
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    // SAFETY: sem pré-condições.
    if mutex.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return;
    }
    // SAFETY: módulo do próprio executável.
    let hinst = unsafe { GetModuleHandleW(null()) };
    let class = wide("PandaBackupBandeja");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        lpszClassName: class.as_ptr(),
        // SAFETY: estrutura C simples; zero = campos não usados.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: estrutura válida; o nome da classe vive até o fim de `run`.
    if unsafe { RegisterClassW(&wc) } == 0 {
        return;
    }
    let title = wide("PANDA BACKUP");
    // SAFETY: classe registrada acima; janela nunca mostrada.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    // SAFETY: PNG embutido, tamanho correto; versão 3.0 dos recursos de ícone.
    let mut ok_icon = unsafe {
        CreateIconFromResourceEx(
            PANDA_PNG.as_ptr(),
            u32::try_from(PANDA_PNG.len()).unwrap_or(0),
            1,
            0x0003_0000,
            32,
            32,
            LR_DEFAULTCOLOR,
        )
    };
    if ok_icon.is_null() {
        // SAFETY: ícone padrão do sistema.
        ok_icon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    }
    // SAFETY: ícones padrão do sistema.
    let (warn_icon, err_icon) = unsafe {
        (
            LoadIconW(null_mut(), IDI_WARNING),
            LoadIconW(null_mut(), IDI_ERROR),
        )
    };
    let taskbar = wide("TaskbarCreated");
    // SAFETY: nome terminado em NUL.
    let taskbar_created = unsafe { RegisterWindowMessageW(taskbar.as_ptr()) };
    let mut nid = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: ok_icon,
        ..Default::default()
    };
    fill(&mut nid.szTip, "PANDA BACKUP: consultando o serviço…");
    let seen = Seen::load(
        panda_fs_windows::AppDirs::for_current_user()
            .ok()
            .and_then(|d| logic::seen_path(&d.root)),
    );
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            service: service.to_owned(),
            seen,
            nid,
            ok_icon,
            warn_icon,
            err_icon,
            level: Level::Ok,
            lines: Vec::new(),
            polling: false,
            taskbar_created,
        });
    });
    // SAFETY: estrutura completa, janela nossa.
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    // SAFETY: janela nossa; sem função de callback (vem WM_TIMER).
    unsafe { SetTimer(hwnd, TIMER_POLL, POLL_EVERY_MS, None) };
    start_poll(hwnd);
    // SAFETY: estrutura de mensagem zerada, preenchida pelo Windows.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: laço de mensagens padrão desta thread.
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        // SAFETY: mensagem recebida acima.
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let _ = mutex;
}

/// Consulta o serviço numa thread (o pipe pode demorar até 10 s).
fn start_poll(hwnd: HWND) {
    let service = APP.with(|a| {
        let mut g = a.try_borrow_mut().ok()?;
        let app = g.as_mut()?;
        if app.polling {
            return None;
        }
        app.polling = true;
        Some(app.service.clone())
    });
    let Some(service) = service else { return };
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let p = poll(&service);
        if let Ok(mut slot) = POLLED.lock() {
            *slot = Some(p);
        }
        // A mensagem só avisa; o resultado fica em `POLLED`. Nunca um
        // ponteiro na mensagem: outro programa da sessão consegue postar
        // mensagens para esta janela (revisão de segurança 13c).
        // SAFETY: a janela é desta bandeja.
        unsafe { PostMessageW(target as HWND, WM_POLLED, 0, 0) };
    });
}

/// Resultado da última consulta, entregue à janela por `WM_POLLED`.
static POLLED: std::sync::Mutex<Option<Poll>> = std::sync::Mutex::new(None);

fn poll(service: &str) -> Poll {
    let mut out = String::new();
    let mut answer = |_: &str, _: bool| -> Result<zeroize::Zeroizing<String>, String> {
        Err("a bandeja não responde perguntas".into())
    };
    let mut output = |erro: bool, t: &str| {
        if !erro {
            out.push_str(t);
        }
    };
    let r = panda_agent::client::run(
        service,
        vec!["--json".into(), "agente".into(), "resumo".into()],
        None,
        &mut answer,
        &mut output,
    );
    match r {
        Ok(0) => match logic::parse_summary(&out) {
            Ok(s) => Poll::Summary(s),
            Err(e) => Poll::Problem {
                id: "servico:erro",
                text: e,
            },
        },
        Ok(code) => Poll::Problem {
            id: "servico:erro",
            text: format!("o resumo do serviço terminou com o código {code}"),
        },
        Err(e) => logic::poll_from_error(e.code(), e.to_string()),
    }
}

fn notify(app: &mut App, title: &str, text: &str, level: Level) {
    let mut nid = app.nid;
    nid.uFlags = NIF_INFO;
    fill(&mut nid.szInfoTitle, title);
    fill(&mut nid.szInfo, text);
    nid.dwInfoFlags = match level {
        Level::Ok | Level::Info => NIIF_INFO,
        Level::Atencao => NIIF_WARNING,
        Level::Alerta => NIIF_ERROR,
    };
    // SAFETY: estrutura completa do ícone já adicionado.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

fn set_level(app: &mut App, level: Level) {
    app.level = level;
    app.nid.hIcon = match level {
        Level::Ok | Level::Info => app.ok_icon,
        Level::Atencao => app.warn_icon,
        Level::Alerta => app.err_icon,
    };
    app.nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    fill(&mut app.nid.szTip, logic::tooltip(level));
    // SAFETY: estrutura completa do ícone já adicionado.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &app.nid) };
}

/// Trata o resultado de uma consulta. `false` = fechar a bandeja.
fn on_polled(p: Poll) -> bool {
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else {
            return true;
        };
        let Some(app) = g.as_mut() else { return true };
        app.polling = false;
        match p {
            Poll::NotInstalled | Poll::NotOwner => return false,
            Poll::Summary(s) => {
                // O serviço respondeu: se ele parar de novo, avisa de novo.
                for id in ["servico:parado", "servico:impostor", "servico:erro"] {
                    app.seen.remove(id);
                }
                set_level(app, s.nivel);
                app.lines = s.linhas.clone();
                let new = logic::take_new(&s, &mut app.seen);
                if let Some(first) = new.first() {
                    let text = if new.len() > 1 {
                        format!(
                            "{} (e mais {} aviso(s): veja Status no menu do ícone)",
                            first.texto,
                            new.len() - 1
                        )
                    } else {
                        first.texto.clone()
                    };
                    let (title, level) = (first.titulo.clone(), first.nivel);
                    notify(app, &title, &text, level);
                }
            }
            Poll::Problem { id, text } => {
                let level = if id == "servico:impostor" {
                    Level::Alerta
                } else {
                    Level::Atencao
                };
                set_level(app, level);
                app.lines = vec![text.clone()];
                // Erro passageiro (ex.: serviço ocupado) não vira
                // notificação; parado e impostor, sim (uma vez).
                if id != "servico:erro" && !app.seen.contains(id) {
                    app.seen.insert(id);
                    notify(app, "PANDA BACKUP", &text, level);
                }
            }
        }
        let _ = app.seen.save();
        true
    })
}

fn status_text() -> String {
    APP.with(|a| {
        let Ok(g) = a.try_borrow() else {
            return String::new();
        };
        let Some(app) = g.as_ref() else {
            return String::new();
        };
        let mut t = logic::tooltip(app.level).to_owned();
        t.push_str("\n\n");
        if app.lines.is_empty() {
            t.push_str("Consultando o serviço…");
        } else {
            t.push_str(&app.lines.join("\n"));
        }
        t.push_str(
            "\n\nDetalhes: pandabackup-cli agenda mostrar · pandabackup-cli seguranca status",
        );
        t
    })
}

fn show_status(hwnd: HWND) {
    // O texto sai antes: a caixa de mensagem roda o próprio laço e chama
    // esta janela de novo.
    let text = wide(&status_text());
    let caption = wide("PANDA BACKUP");
    // SAFETY: textos terminados em NUL; janela nossa.
    unsafe {
        MessageBoxW(
            hwnd,
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        )
    };
}

fn show_menu(hwnd: HWND) {
    // SAFETY: menu criado e destruído aqui; janela nossa.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let status = wide("Status");
        let exit = wide("Sair");
        AppendMenuW(menu, MF_STRING, ID_STATUS, status.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_EXIT, exit.as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Sem isto o menu não fecha ao clicar fora.
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match usize::try_from(cmd).unwrap_or(0) {
            ID_STATUS => show_status(hwnd),
            ID_EXIT => {
                DestroyWindow(hwnd);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wparam == TIMER_POLL => {
            start_poll(hwnd);
            0
        }
        WM_TRAY => {
            match u32::try_from(lparam).unwrap_or(0) {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONDBLCLK => show_status(hwnd),
                _ => {}
            }
            0
        }
        WM_POLLED => {
            // Mensagem sem resultado guardado (postada por outro
            // programa, ou repetida): ignorada.
            let Some(p) = POLLED.lock().ok().and_then(|mut g| g.take()) else {
                return 0;
            };
            if !on_polled(p) {
                // SAFETY: janela nossa.
                unsafe { DestroyWindow(hwnd) };
            }
            0
        }
        WM_DESTROY => {
            APP.with(|a| {
                if let Ok(g) = a.try_borrow()
                    && let Some(app) = g.as_ref()
                {
                    // SAFETY: estrutura do ícone adicionado.
                    unsafe { Shell_NotifyIconW(NIM_DELETE, &app.nid) };
                }
            });
            // SAFETY: sem pré-condições.
            unsafe { PostQuitMessage(0) };
            0
        }
        m if m != 0
            && APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|x| x.taskbar_created))
                    == Some(m)
            }) =>
        {
            // O Explorer reiniciou: o ícone precisa voltar.
            APP.with(|a| {
                if let Ok(g) = a.try_borrow()
                    && let Some(app) = g.as_ref()
                {
                    // SAFETY: estrutura completa, janela nossa.
                    unsafe { Shell_NotifyIconW(NIM_ADD, &app.nid) };
                }
            });
            0
        }
        // SAFETY: tratamento padrão do Windows.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_fields_are_cut_and_terminated() {
        let mut f = [1u16; 5];
        fill(&mut f, "abcdefgh");
        assert_eq!(&f, &[97, 98, 99, 100, 0]);
        let mut g = [1u16; 5];
        fill(&mut g, "");
        assert_eq!(g[0], 0);
        assert_eq!(wide("a"), vec![97, 0]);
    }

    #[test]
    fn the_embedded_icon_is_a_png() {
        assert_eq!(&PANDA_PNG[1..4], b"PNG");
    }
}
