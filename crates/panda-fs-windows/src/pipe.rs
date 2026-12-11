//! Pipe nomeado local (fase Agente): canal entre a CLI do usuário e o
//! serviço.
//!
//! - O servidor cria as instâncias com uma DACL explícita, recusa clientes
//!   de rede (`PIPE_REJECT_REMOTE_CLIENTS`) e a primeira instância com
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE` (falha se outro processo já criou o
//!   nome).
//! - O cliente abre com nível de personificação (o serviço precisa agir
//!   como ele) e deve conferir quem é o servidor ([`PipeConn::server_pid`])
//!   antes de mandar qualquer segredo.
//! - E/S síncrona e meio-duplex: o protocolo nunca lê e grava ao mesmo
//!   tempo no mesmo handle.
#![allow(unsafe_code)]

use crate::FsError;
use crate::token::Token;
use std::io::{Read, Write};
use std::ptr;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, RevertToSelf, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_WRITE_DATA, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_IMPERSONATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::Console::{
    STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeClientSessionId, GetNamedPipeServerProcessId, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT, PeekNamedPipe, WaitNamedPipeW,
};

fn last() -> u32 {
    // SAFETY: sem pré-condições.
    unsafe { GetLastError() }
}

/// O que o cliente pede ao abrir o pipe: ler e gravar dados, nada mais.
/// `GENERIC_WRITE` não serve: inclui `FILE_APPEND_DATA`, que num pipe é
/// `FILE_CREATE_PIPE_INSTANCE` (criar outra instância com o mesmo nome e
/// atender clientes no lugar do servidor). A DACL do servidor concede aos
/// clientes só isto, em hexadecimal: [`CLIENT_ACCESS_SDDL`].
pub const CLIENT_ACCESS: u32 = GENERIC_READ | FILE_WRITE_DATA;

/// [`CLIENT_ACCESS`] já mapeado para direitos de arquivo
/// (`FILE_GENERIC_READ | FILE_WRITE_DATA`), no formato de uma ACE SDDL.
pub const CLIENT_ACCESS_SDDL: &str = "0x12008b";

/// `\\.\pipe\<nome>`.
pub fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// Fábrica de instâncias do lado do servidor.
#[derive(Debug)]
pub struct PipeListener {
    path: Vec<u16>,
    sd: SecurityDescriptor,
    first: bool,
}

#[derive(Debug)]
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

// SAFETY: memória LocalAlloc só lida pelo sistema nas chamadas de criação.
unsafe impl Send for SecurityDescriptor {}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: memória do sistema, liberada uma vez.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

impl PipeListener {
    /// `sddl`: quem pode conectar (ex.: `D:P(A;;GRGW;;;AU)(A;;GA;;;SY)`).
    pub fn new(name: &str, sddl: &str) -> Result<Self, FsError> {
        let path = crate::wide::os_to_wide(std::ffi::OsStr::new(&pipe_path(name)))?;
        let wsddl = crate::wide::os_to_wide(std::ffi::OsStr::new(sddl))?;
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: texto terminado em NUL; `sd` recebe LocalAlloc.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wsddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(FsError::last_win32(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
            ));
        }
        Ok(Self {
            path,
            sd: SecurityDescriptor(sd),
            first: true,
        })
    }

    /// Cria uma instância e espera um cliente. A primeira instância falha
    /// se o nome já existir (outro processo chegou antes).
    pub fn accept(&mut self) -> Result<PipeConn, FsError> {
        let conn = self.create_instance()?;
        conn.wait_for_client()?;
        Ok(conn)
    }

    /// Cria a instância sem esperar: quem chama espera depois, com
    /// [`PipeConn::wait_for_client`] (ex.: noutra thread). Assim o nome já
    /// é nosso antes de o outro processo começar.
    pub fn listen(&mut self) -> Result<PipeConn, FsError> {
        self.create_instance()
    }

    fn create_instance(&mut self) -> Result<PipeConn, FsError> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: 0,
        };
        let mut mode = PIPE_ACCESS_DUPLEX;
        if self.first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: nome terminado em NUL; atributos válidos durante a chamada.
        let h = unsafe {
            CreateNamedPipeW(
                self.path.as_ptr(),
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(FsError::last_win32("CreateNamedPipeW"));
        }
        self.first = false;
        Ok(PipeConn(h))
    }
}

impl PipeConn {
    /// Lado do servidor: espera um cliente nesta instância. Um cliente que
    /// conectou e já fechou antes desta chamada (`ERROR_NO_DATA`) não é
    /// erro: a instância é desconectada e volta a esperar, sem ser fechada
    /// (fechar deixaria o nome do pipe livre por um instante).
    pub fn wait_for_client(&self) -> Result<(), FsError> {
        loop {
            // SAFETY: instância nossa, em modo bloqueante.
            if unsafe { ConnectNamedPipe(self.0, ptr::null_mut()) } != 0 {
                return Ok(());
            }
            match last() {
                ERROR_PIPE_CONNECTED => return Ok(()),
                ERROR_NO_DATA => {
                    // SAFETY: instância nossa.
                    unsafe { DisconnectNamedPipe(self.0) };
                }
                e => {
                    return Err(FsError::Win32 {
                        op: "ConnectNamedPipe",
                        code: e,
                    });
                }
            }
        }
    }
}

/// Uma conexão (lado do servidor ou do cliente).
#[derive(Debug)]
pub struct PipeConn(HANDLE);

/// Qual saída/entrada padrão ([`PipeConn::install_as_std`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdStream {
    Input,
    Output,
    Error,
}

// SAFETY: o handle é usado por uma thread de cada vez (protocolo meio-duplex).
unsafe impl Send for PipeConn {}

impl Drop for PipeConn {
    fn drop(&mut self) {
        // SAFETY: handle nosso, fechado uma vez.
        unsafe { CloseHandle(self.0) };
    }
}

impl PipeConn {
    /// Conecta como cliente, esperando instância livre até `wait`.
    pub fn connect(name: &str, wait: Duration) -> Result<Self, FsError> {
        Self::open(name, wait, SECURITY_IMPERSONATION)
    }

    /// Como [`connect`](Self::connect), mas só com nível identificação: o
    /// servidor sabe quem conectou e não consegue agir como ele. Para um
    /// processo elevado falando com a janela que o pediu (Fase 12c1).
    pub fn connect_identify(name: &str, wait: Duration) -> Result<Self, FsError> {
        Self::open(name, wait, SECURITY_IDENTIFICATION)
    }

    fn open(name: &str, wait: Duration, level: u32) -> Result<Self, FsError> {
        let path = crate::wide::os_to_wide(std::ffi::OsStr::new(&pipe_path(name)))?;
        let deadline = Instant::now() + wait;
        loop {
            // SAFETY: nome terminado em NUL. Nível de personificação: o
            // servidor age como este usuário nas gravações.
            let h = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    CLIENT_ACCESS,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | level,
                    ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                return Ok(Self(h));
            }
            let e = last();
            if Instant::now() >= deadline || (e != ERROR_PIPE_BUSY && e != ERROR_FILE_NOT_FOUND) {
                return Err(FsError::Win32 {
                    op: "conectar ao serviço",
                    code: e,
                });
            }
            if e == ERROR_PIPE_BUSY {
                // SAFETY: nome terminado em NUL.
                unsafe { WaitNamedPipeW(path.as_ptr(), 500) };
            } else {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// PID do processo que criou a instância (conferir antes de confiar).
    pub fn server_pid(&self) -> Result<u32, FsError> {
        let mut pid = 0;
        // SAFETY: handle de pipe válido.
        if unsafe { GetNamedPipeServerProcessId(self.0, &mut pid) } == 0 {
            return Err(FsError::last_win32("GetNamedPipeServerProcessId"));
        }
        Ok(pid)
    }

    /// PID do cliente (só para registro; a identidade vem do token).
    pub fn client_pid(&self) -> Result<u32, FsError> {
        let mut pid = 0;
        // SAFETY: handle de pipe válido.
        if unsafe { GetNamedPipeClientProcessId(self.0, &mut pid) } == 0 {
            return Err(FsError::last_win32("GetNamedPipeClientProcessId"));
        }
        Ok(pid)
    }

    /// Token do cliente (nível personificação). Só depois de ler algo do
    /// cliente, como a documentação exige.
    pub fn client_token(&self) -> Result<Token, FsError> {
        // SAFETY: handle de pipe válido, com dados já lidos.
        if unsafe { ImpersonateNamedPipeClient(self.0) } == 0 {
            return Err(FsError::last_win32("ImpersonateNamedPipeClient"));
        }
        let t = crate::token::thread_token();
        // SAFETY: volta ao token do processo.
        unsafe { RevertToSelf() };
        t.ok_or(FsError::Win32 {
            op: "OpenThreadToken",
            code: 0,
        })
    }

    /// Passa a ser a entrada, a saída ou a saída de erro padrão deste
    /// processo até o fim (o handle não é mais fechado).
    pub fn install_as_std(self, which: StdStream) -> Result<(), FsError> {
        let id: STD_HANDLE = match which {
            StdStream::Input => STD_INPUT_HANDLE,
            StdStream::Output => STD_OUTPUT_HANDLE,
            StdStream::Error => STD_ERROR_HANDLE,
        };
        // SAFETY: handle de pipe válido; o processo fica com ele.
        if unsafe { SetStdHandle(id, self.0) } == 0 {
            return Err(FsError::last_win32("SetStdHandle"));
        }
        std::mem::forget(self);
        Ok(())
    }

    /// Sessão do Windows do cliente (cada usuário logado tem a sua): para
    /// limitar pedidos por sessão sem precisar ler nada antes.
    pub fn client_session(&self) -> Result<u32, FsError> {
        let mut id = 0;
        // SAFETY: handle de pipe válido.
        if unsafe { GetNamedPipeClientSessionId(self.0, &mut id) } == 0 {
            return Err(FsError::last_win32("GetNamedPipeClientSessionId"));
        }
        Ok(id)
    }

    /// Espera até haver algo para ler (ou o cliente desconectar), por no
    /// máximo `timeout`. `Ok(false)`: o prazo acabou sem nada. Serve para o
    /// servidor não ficar preso num cliente que conecta e não manda nada.
    pub fn wait_readable(&self, timeout: Duration) -> Result<bool, FsError> {
        let start = Instant::now();
        loop {
            let mut avail = 0u32;
            // SAFETY: handle de pipe válido; sem buffer (só a contagem).
            let ok = unsafe {
                PeekNamedPipe(
                    self.0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut avail,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                let e = last();
                // Desconectado: a leitura devolve fim (0) na hora.
                if e == ERROR_BROKEN_PIPE || e == ERROR_NO_DATA {
                    return Ok(true);
                }
                return Err(FsError::Win32 {
                    op: "PeekNamedPipe",
                    code: e,
                });
            }
            if avail > 0 {
                return Ok(true);
            }
            if start.elapsed() >= timeout {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Desconecta sem esperar o cliente ler (cliente que não respondeu a
    /// tempo: esperar por ele prenderia esta thread para sempre).
    pub fn abandon(&mut self) {
        // SAFETY: handle de pipe válido.
        unsafe { DisconnectNamedPipe(self.0) };
    }

    /// Como [`Self::finish`], mas espera o cliente ler por no máximo
    /// `timeout`: um cliente que nunca lê não prende a thread do servidor
    /// (a espera é cancelada com `CancelSynchronousIo`).
    pub fn finish_within(&mut self, timeout: Duration) {
        use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
        use windows_sys::Win32::System::IO::CancelSynchronousIo;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
        let mut thread: HANDLE = ptr::null_mut();
        // SAFETY: pseudo-handles do processo e da thread atuais; a cópia
        // real vai para `thread` e é fechada pelo vigia.
        let dup = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut thread,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if dup == 0 {
            // Sem como vigiar: não espera o cliente (melhor perder a
            // resposta do que prender a thread).
            self.abandon();
            return;
        }
        let raw = thread as usize;
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let watchdog = std::thread::spawn(move || {
            if matches!(
                wait.recv_timeout(timeout),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                // SAFETY: handle real da thread, vivo até o CloseHandle
                // abaixo; cancela só E/S síncrona pendente dela.
                unsafe { CancelSynchronousIo(raw as HANDLE) };
            }
            // SAFETY: cópia nossa, fechada uma vez.
            unsafe { CloseHandle(raw as HANDLE) };
        });
        // SAFETY: handle de pipe válido.
        unsafe { FlushFileBuffers(self.0) };
        let _ = done.send(());
        let _ = watchdog.join();
        // SAFETY: handle de pipe válido.
        unsafe { DisconnectNamedPipe(self.0) };
    }

    /// Espera o outro lado ler tudo e desconecta (servidor).
    pub fn finish(&mut self) {
        // SAFETY: handle de pipe válido.
        unsafe {
            FlushFileBuffers(self.0);
            DisconnectNamedPipe(self.0);
        }
    }
}

impl Read for PipeConn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut got = 0u32;
        // SAFETY: buffer válido de `len` bytes.
        if unsafe { ReadFile(self.0, buf.as_mut_ptr(), len, &mut got, ptr::null_mut()) } == 0 {
            let e = last();
            if e == ERROR_BROKEN_PIPE {
                return Ok(0);
            }
            return Err(std::io::Error::from_raw_os_error(e as i32));
        }
        Ok(got as usize)
    }
}

impl Write for PipeConn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut put = 0u32;
        // SAFETY: buffer válido de `len` bytes.
        if unsafe { WriteFile(self.0, buf.as_ptr(), len, &mut put, ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(put as usize)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique() -> String {
        format!("panda-teste-{}", uuid_like())
    }

    fn uuid_like() -> String {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}-{t}", std::process::id())
    }

    /// Só o usuário do processo e o sistema. O SID do usuário vai explícito:
    /// `OW` (direitos do dono) não serve, porque num processo de admin
    /// elevado (como na CI) o dono do objeto é o grupo Administradores, e
    /// um cliente com esse grupo só para negar seria barrado.
    fn only_me_and_system() -> String {
        format!(
            "D:P(A;;GA;;;{})(A;;GA;;;SY)",
            crate::acl::current_user_sid().unwrap()
        )
    }

    /// Prazo do cliente nos testes: generoso, porque o runner da CI roda
    /// muitos testes ao mesmo tempo. Os testes nunca esperam o servidor
    /// sem antes saber que o cliente conectou: um cliente que falha faz o
    /// teste falhar, em vez de deixá-lo preso em `accept` (o `main` da CI
    /// estourou 90 minutos assim em 2026-12-11).
    const CLIENT_WAIT: Duration = Duration::from_secs(30);

    /// Cria a primeira instância (o nome já é nosso) e espera o cliente numa
    /// thread à parte; devolve a instância conectada quando ele chegar.
    fn serve_in_background(
        l: &mut PipeListener,
    ) -> std::thread::JoinHandle<Result<PipeConn, FsError>> {
        let inst = l.listen().unwrap();
        std::thread::spawn(move || inst.wait_for_client().map(|()| inst))
    }

    #[test]
    fn a_client_talks_to_the_server_and_sees_its_pid() {
        let name = unique();
        let mut l = PipeListener::new(&name, &only_me_and_system()).unwrap();
        let waiting = serve_in_background(&mut l);
        let mut c = PipeConn::connect(&name, CLIENT_WAIT).expect("o cliente não conectou");
        let server = std::thread::spawn(move || {
            let mut s = waiting.join().unwrap().unwrap();
            let mut got = [0u8; 2];
            s.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"oi");
            let tok = s.client_token().unwrap();
            assert_eq!(
                tok.user().unwrap(),
                crate::token::process_token().unwrap().user().unwrap()
            );
            assert_eq!(s.client_pid().unwrap(), std::process::id());
            s.write_all(b"tchau").unwrap();
            s.finish();
        });
        assert_eq!(c.server_pid().unwrap(), std::process::id());
        c.write_all(b"oi").unwrap();
        let mut back = [0u8; 5];
        // Se o servidor falhar, a instância fecha e a leitura dá erro.
        let read = c.read_exact(&mut back);
        server.join().unwrap();
        read.unwrap();
        assert_eq!(&back, b"tchau");
    }

    /// Cliente que conecta e não manda nada, ou que não lê a resposta: o
    /// servidor desiste no prazo em vez de ficar preso (revisão 13c).
    #[test]
    fn a_silent_or_deaf_client_does_not_hold_the_server() {
        let name = unique();
        let mut l = PipeListener::new(&name, &only_me_and_system()).unwrap();
        let n2 = name.clone();
        let waiting = serve_in_background(&mut l);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (connected, ready) = std::sync::mpsc::channel::<Result<(), FsError>>();
        let client = std::thread::spawn(move || {
            let mut c = match PipeConn::connect(&n2, CLIENT_WAIT) {
                Ok(c) => c,
                Err(e) => {
                    let _ = connected.send(Err(e));
                    return;
                }
            };
            let _ = connected.send(Ok(()));
            // Fica calado até o servidor desistir de esperar.
            wait.recv().unwrap();
            c.write_all(b"oi").unwrap();
            // E nunca lê a resposta; só desconecta no fim do teste.
            wait.recv().ok();
        });
        ready
            .recv()
            .expect("a thread do cliente morreu")
            .expect("o cliente não conectou");
        let mut s = waiting.join().unwrap().unwrap();
        // Mesma sessão do Windows que este processo (o cliente é ele).
        assert!(s.client_session().is_ok());
        let t = Instant::now();
        assert!(!s.wait_readable(Duration::from_millis(300)).unwrap());
        assert!(t.elapsed() >= Duration::from_millis(300));
        go.send(()).unwrap();
        assert!(s.wait_readable(Duration::from_secs(5)).unwrap());
        let mut got = [0u8; 2];
        s.read_exact(&mut got).unwrap();
        s.write_all(b"resposta que ninguem le").unwrap();
        let t = Instant::now();
        s.finish_within(Duration::from_millis(500));
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
        drop(go);
        client.join().unwrap();
    }

    #[test]
    fn a_second_server_cannot_take_a_name_already_in_use() {
        let name = unique();
        let mut a = PipeListener::new(&name, &only_me_and_system()).unwrap();
        let waiting = serve_in_background(&mut a);
        let _c = PipeConn::connect(&name, CLIENT_WAIT).expect("o cliente não conectou");
        let _conn = waiting.join().unwrap().unwrap();
        // A outra "primeira instância" com o mesmo nome é recusada.
        let mut b = PipeListener::new(&name, &only_me_and_system()).unwrap();
        assert!(b.accept().is_err());
    }

    /// Tenta criar mais uma instância (não a primeira) de um pipe que já
    /// existe, como faria um impostor. `true` = conseguiu.
    fn another_instance_can_be_created(name: &str) -> bool {
        let path = crate::wide::os_to_wide(std::ffi::OsStr::new(&pipe_path(name))).unwrap();
        // SAFETY: nome terminado em NUL; sem atributos (as instâncias
        // seguintes usam a DACL da primeira).
        let h = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                1024,
                1024,
                0,
                ptr::null(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return false;
        }
        // SAFETY: handle recém-criado, fechado uma vez.
        unsafe { CloseHandle(h) };
        true
    }

    /// Serve uma conexão no pipe `name` e, com ela aberta, diz se mais
    /// uma instância pode ser criada. O cliente usa [`CLIENT_ACCESS`].
    ///
    /// O servidor roda numa thread à parte e o cliente é conferido
    /// primeiro: se ele falhar, o teste falha em vez de ficar preso em
    /// `accept` (a thread do servidor fica esperando até o fim do processo).
    fn serve_once_and_try_another_instance(sddl: &str) -> bool {
        let name = unique();
        let mut l = PipeListener::new(&name, sddl).unwrap();
        let n2 = name.clone();
        let server = std::thread::spawn(move || {
            let mut s = l.accept().unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).unwrap();
            assert_eq!(&b, b"ping");
            let created = another_instance_can_be_created(&n2);
            s.write_all(b"pong").unwrap();
            s.finish();
            created
        });
        let client = std::thread::spawn(move || -> Result<[u8; 4], FsError> {
            let mut c = PipeConn::connect(&name, Duration::from_secs(5))?;
            c.write_all(b"ping").map_err(|e| FsError::io("gravar", e))?;
            let mut b = [0u8; 4];
            c.read_exact(&mut b).map_err(|e| FsError::io("ler", e))?;
            Ok(b)
        });
        let answer = client.join().unwrap();
        assert_eq!(&answer.expect("o cliente não conseguiu conversar"), b"pong");
        server.join().unwrap()
    }

    #[test]
    fn clients_with_only_read_and_write_data_talk_but_cannot_add_instances() {
        let me = crate::acl::current_user_sid().unwrap();
        let only_client = format!("D:P(A;;{CLIENT_ACCESS_SDDL};;;{me})(A;;GA;;;SY)");
        assert!(
            !serve_once_and_try_another_instance(&only_client),
            "quem só pode ser cliente criou outra instância do pipe"
        );
        // Controle: com acesso total a criação funciona, então a recusa
        // acima vem mesmo da DACL.
        assert!(serve_once_and_try_another_instance(&only_me_and_system()));
    }

    /// Como no serviço: usuários autenticados só como clientes, SYSTEM e
    /// Administradores com tudo; quem tenta é o usuário com o token
    /// restrito (Administradores só para negar), personificado na thread.
    #[test]
    fn a_restricted_user_cannot_add_instances_to_a_pipe_like_the_service() {
        let sddl = format!("D:P(A;;{CLIENT_ACCESS_SDDL};;;AU)(A;;GA;;;SY)(A;;GA;;;BA)");
        let name = unique();
        let mut l = PipeListener::new(&name, &sddl).unwrap();
        let n2 = name.clone();
        let server = std::thread::spawn(move || {
            let mut s = l.accept().unwrap();
            let mut b = [0u8; 1];
            let _ = s.read(&mut b);
        });
        let mut c = PipeConn::connect(&name, Duration::from_secs(5)).unwrap();
        let attempt = std::thread::spawn(move || {
            let r = crate::token::restricted_process_token().unwrap();
            let _g = r.impersonate().unwrap();
            another_instance_can_be_created(&n2)
        })
        .join()
        .unwrap();
        c.write_all(b"x").unwrap();
        server.join().unwrap();
        assert!(!attempt, "usuário restrito criou outra instância do pipe");
    }

    /// Um cliente conecta e fecha antes de o servidor começar a esperar
    /// (a corrida que a CI pegou com o teste do impostor): o servidor não
    /// falha nem fecha a instância; atende o cliente seguinte nela.
    #[test]
    fn a_client_that_left_before_the_wait_does_not_break_the_instance() {
        let name = unique();
        let mut l = PipeListener::new(&name, &only_me_and_system()).unwrap();
        let s = l.create_instance().unwrap();
        drop(PipeConn::connect(&name, Duration::from_secs(5)).unwrap());
        let n2 = name.clone();
        let next = std::thread::spawn(move || -> Result<(), FsError> {
            // Espera o servidor desconectar o cliente que já foi.
            let mut c = PipeConn::connect(&n2, Duration::from_secs(10))?;
            c.write_all(b"ok").map_err(|e| FsError::io("gravar", e))
        });
        s.wait_for_client()
            .expect("cliente que já foi virou erro do servidor");
        let mut s = s;
        let mut b = [0u8; 2];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ok");
        next.join().unwrap().unwrap();
    }

    #[test]
    fn connecting_to_a_missing_pipe_fails_after_the_wait() {
        let start = Instant::now();
        let r = PipeConn::connect(&unique(), Duration::from_millis(300));
        assert!(r.is_err());
        assert!(start.elapsed() >= Duration::from_millis(250));
    }

    #[test]
    fn the_server_sees_a_restricted_client_as_not_admin() {
        let name = unique();
        let mut l = PipeListener::new(&name, &only_me_and_system()).unwrap();
        let n2 = name.clone();
        let client = std::thread::spawn(move || -> Result<(), String> {
            let attempt = || -> Result<(), String> {
                let r = crate::token::restricted_process_token().map_err(|e| e.to_string())?;
                let _g = r.impersonate().map_err(|e| e.to_string())?;
                let mut c =
                    PipeConn::connect(&n2, Duration::from_secs(5)).map_err(|e| e.to_string())?;
                c.write_all(b"x").map_err(|e| e.to_string())?;
                let mut b = [0u8; 1];
                let _ = c.read(&mut b);
                Ok(())
            };
            let r = attempt();
            if r.is_err() {
                // Sem isto o servidor ficaria preso em `accept` para sempre.
                if let Ok(mut c) = PipeConn::connect(&n2, Duration::from_secs(5)) {
                    let _ = c.write_all(b"!");
                }
            }
            r
        });
        let mut s = l.accept().unwrap();
        let mut b = [0u8; 1];
        s.read_exact(&mut b).unwrap();
        if &b == b"!" {
            panic!("o cliente restrito falhou: {:?}", client.join().unwrap());
        }
        let tok = s.client_token().unwrap();
        assert!(!tok.is_admin().unwrap());
        s.write_all(b"y").unwrap();
        s.finish();
        client.join().unwrap().unwrap();
    }
}
