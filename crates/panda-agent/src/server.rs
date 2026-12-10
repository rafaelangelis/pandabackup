//! Lado do serviço: atende o pipe.
//!
//! Para cada conexão: lê o pedido, identifica o cliente pelo token do
//! Windows (não pelo que ele diz), decide se ele pode usar o serviço (dono
//! ou administrador elevado) e roda o comando num processo filho da própria
//! CLI, com:
//! - a conta do serviço (acesso aos dados e repositórios adotados);
//! - os dados do serviço (`--data-dir` do cliente é recusado);
//! - o token do cliente (gravações no lado do usuário são feitas como ele);
//! - quem é o cliente e se ele é administrador, por variável de ambiente.
//!
//! O filho decide, por comando, o que exige administrador (e senha) e o que
//! não roda pelo serviço.

use crate::child::{Control, parse_control};
use crate::proto::{self, ToClient, ToService};
use crate::{State, env};
use panda_fs_windows::pipe::{PipeConn, PipeListener};
use panda_fs_windows::token::Token;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use zeroize::{Zeroize, Zeroizing};

/// Pedidos ao mesmo tempo **por sessão do Windows** (os seguintes recebem
/// "ocupado"). Por sessão: outro usuário logado na máquina não consegue
/// ocupar as vagas do dono (revisão de segurança 13c).
pub const MAX_CONCURRENT: usize = 8;
/// Conexões vivas no total (inclui as que terminam): acima disso, novas
/// conexões são desligadas sem resposta.
const MAX_ALIVE: usize = 64;
/// Prazo para o primeiro pedido chegar depois de conectar.
const FIRST_FRAME_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// Prazo para o cliente ler a última resposta antes de desconectar.
const FINISH_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Leitor com prazo: cada leitura espera dados por no máximo o que resta.
struct Deadline<'a> {
    conn: &'a mut PipeConn,
    until: std::time::Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self
            .until
            .saturating_duration_since(std::time::Instant::now());
        match self.conn.wait_readable(left) {
            Ok(true) => self.conn.read(buf),
            Ok(false) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "o pedido não chegou a tempo",
            )),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        }
    }
}
/// Maior linha repassada de uma vez (linhas maiores vão em partes).
const MAX_LINE: usize = 64 * 1024;

/// Configuração do servidor.
#[derive(Debug)]
pub struct ServerConfig {
    pub service: String,
    /// `%ProgramData%\<serviço>`.
    pub base: PathBuf,
    /// Executável da CLI (o do próprio serviço).
    pub exe: PathBuf,
    /// Avisos para o supervisor reiniciar o monitor.
    pub monitor_restart: Mutex<Sender<()>>,
    pub log: Arc<crate::service::Log>,
    /// Último token do dono (de qualquer pedido dele, como o da bandeja) e
    /// quando chegou. As tarefas automáticas gravam no lado do usuário
    /// (cópia em pasta) só com ele, e só enquanto é recente (ADR-026).
    pub owner_token: Mutex<Option<(Token, std::time::Instant)>>,
}

/// Por quanto tempo o token do dono vale para as tarefas automáticas depois
/// do último pedido dele (a bandeja pede o estado a cada minuto enquanto
/// ele está conectado).
pub const OWNER_TOKEN_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl ServerConfig {
    /// Cópia do token do dono, se recente.
    pub fn fresh_owner_token(&self) -> Option<Token> {
        let mut g = self.owner_token.lock().ok()?;
        match g.as_ref() {
            Some((t, at)) if at.elapsed() < OWNER_TOKEN_TTL => t.duplicate_kept().ok(),
            Some(_) => {
                // Venceu: o serviço não guarda mais.
                *g = None;
                None
            }
            None => None,
        }
    }
}

/// Uma criação de processo filho por vez: o token herdável de um pedido
/// não pode vazar para o filho de outro.
static SPAWN: Mutex<()> = Mutex::new(());

/// Atende o pipe para sempre (o processo acaba com o serviço).
pub fn serve(cfg: Arc<ServerConfig>) -> Result<(), String> {
    let me =
        panda_fs_windows::acl::current_user_sid().map_err(|e| format!("conta do serviço: {e}"))?;
    let mut listener = PipeListener::new(&cfg.service, &crate::pipe_sddl(&me))
        .map_err(|e| format!("criar o pipe: {e}"))?;
    let alive = Arc::new(AtomicUsize::new(0));
    let per_session: Arc<Mutex<std::collections::HashMap<u32, usize>>> = Arc::default();
    let mut first_error_logged = false;
    loop {
        let conn = match listener.accept() {
            Ok(c) => c,
            Err(e) => {
                // A primeira instância falha se outro processo tomou o nome:
                // sem pipe não há como atender (e um impostor não recebe
                // nada, porque a CLI confere o processo do serviço).
                if !first_error_logged {
                    cfg.log.line(&format!("pipe: {e}"));
                    first_error_logged = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
        };
        let cfg = Arc::clone(&cfg);
        let alive = Arc::clone(&alive);
        let per_session = Arc::clone(&per_session);
        std::thread::spawn(move || {
            let mut conn = conn;
            if alive.fetch_add(1, Ordering::SeqCst) >= MAX_ALIVE {
                conn.abandon();
                alive.fetch_sub(1, Ordering::SeqCst);
                return;
            }
            // Sessão desconhecida: uma vaga à parte (nunca a do dono).
            let session = conn.client_session().unwrap_or(u32::MAX);
            let n = per_session.lock().map_or(MAX_CONCURRENT + 1, |mut m| {
                let c = m.entry(session).or_insert(0);
                *c += 1;
                *c
            });
            if n > MAX_CONCURRENT {
                let _ = proto::write_frame(
                    &mut conn,
                    &ToClient::Recusado {
                        codigo: "agent.busy".into(),
                        mensagem: "o serviço está atendendo pedidos demais; tente de novo".into(),
                    },
                );
            } else {
                handle(&cfg, &mut conn);
            }
            // A vaga é liberada antes de esperar o cliente ler: quem não lê
            // não segura a vaga de ninguém.
            if let Ok(mut m) = per_session.lock()
                && let Some(c) = m.get_mut(&session)
            {
                *c -= 1;
                if *c == 0 {
                    m.remove(&session);
                }
            }
            conn.finish_within(FINISH_WAIT);
            alive.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

fn refuse(conn: &mut PipeConn, codigo: &str, mensagem: impl Into<String>) {
    let _ = proto::write_frame(
        conn,
        &ToClient::Recusado {
            codigo: codigo.into(),
            mensagem: mensagem.into(),
        },
    );
}

fn handle(cfg: &ServerConfig, conn: &mut PipeConn) {
    let first = proto::read_frame::<ToService>(&mut Deadline {
        conn,
        until: std::time::Instant::now() + FIRST_FRAME_WAIT,
    });
    let (args, dir) = match first {
        Ok(ToService::Pedido {
            versao,
            args,
            pasta,
        }) if versao == proto::VERSION => (args, pasta),
        Ok(ToService::Pedido { versao, .. }) => {
            return refuse(
                conn,
                "agent.version",
                format!(
                    "versão do protocolo {versao}; o serviço usa {}: atualize a CLI ou o serviço",
                    proto::VERSION
                ),
            );
        }
        Ok(_) => return refuse(conn, "agent.protocol", "pedido esperado"),
        Err(e) => {
            cfg.log.line(&format!("pedido ilegível: {e}"));
            return refuse(conn, "agent.protocol", e.to_string());
        }
    };
    if let Err(m) = proto::check_args(&args) {
        return refuse(conn, "agent.bad_request", m);
    }
    if let Some(Err(m)) = dir.as_deref().map(proto::check_dir) {
        return refuse(conn, "agent.bad_request", m);
    }
    let token = match conn.client_token() {
        Ok(t) => t,
        Err(e) => {
            return refuse(
                conn,
                "agent.identity",
                format!("cliente sem identidade: {e}"),
            );
        }
    };
    let (sid, admin) = match (token.user(), token.is_admin()) {
        (Ok(s), Ok(a)) => (s.to_text(), a),
        _ => {
            return refuse(
                conn,
                "agent.identity",
                "não foi possível identificar o cliente",
            );
        }
    };
    let state = match State::load(&cfg.base) {
        Ok(s) => s,
        Err(e) => return refuse(conn, "agent.state", e),
    };
    let owner = state.as_ref().is_some_and(|s| s.dono == sid);
    if !owner && !admin {
        cfg.log
            .line(&format!("recusado: {sid} não é o dono nem administrador"));
        return refuse(
            conn,
            "agent.not_owner",
            match state {
                Some(_) => {
                    "este serviço pertence a outro usuário deste computador; só ele (ou um administrador) pode usá-lo"
                }
                None => {
                    "nenhum repositório foi entregue ao serviço ainda; um administrador precisa rodar `agente adotar`"
                }
            },
        );
    }
    if owner
        && let Ok(kept) = token.duplicate_kept()
        && let Ok(mut g) = cfg.owner_token.lock()
    {
        *g = Some((kept, std::time::Instant::now()));
    }
    let pid = conn.client_pid().unwrap_or(0);
    // Só o comando (primeiro argumento que não é opção) vai para o log:
    // caminhos podem ser pessoais.
    let verb: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .take(2)
        .map(String::as_str)
        .collect();
    cfg.log.line(&format!(
        "pedido de {sid} (pid {pid}, administrador: {admin}): {}",
        verb.join(" ")
    ));
    match run_child(cfg, conn, &args, dir, &token, &sid, admin) {
        Ok(code) => cfg.log.line(&format!("pedido terminou com {code}")),
        Err(e) => {
            cfg.log.line(&format!("pedido falhou: {e}"));
            refuse(conn, "agent.child", e);
        }
    }
}

/// Eventos das threads que leem o filho.
enum Event {
    Out(bool, String),
    Ask(String, bool),
    MonitorChanged,
    Eof,
}

fn spawn_reader(
    stream: impl Read + Send + 'static,
    is_err: bool,
    nonce: String,
    tx: Sender<Event>,
) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = match r.by_ref().take(MAX_LINE as u64).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            if is_err {
                let line = text.trim_end_matches(['\r', '\n']);
                match parse_control(line, &nonce) {
                    Some(Control::Ask { text, secret }) => {
                        let _ = tx.send(Event::Ask(text, secret));
                        continue;
                    }
                    Some(Control::MonitorChanged) => {
                        let _ = tx.send(Event::MonitorChanged);
                        continue;
                    }
                    None => {}
                }
            }
            if tx.send(Event::Out(is_err, text)).is_err() {
                break;
            }
        }
        let _ = tx.send(Event::Eof);
    });
}

/// Cria o filho com o token herdável do cliente.
pub(crate) fn spawn(
    exe: &std::path::Path,
    args: &[String],
    envs: &[(&str, String)],
    token: Option<&Token>,
) -> Result<Child, String> {
    let _one = SPAWN.lock().map_err(|_| "trava de criação envenenada")?;
    let inheritable = match token {
        Some(t) => Some(
            t.duplicate_inheritable()
                .map_err(|e| format!("token do cliente: {e}"))?,
        ),
        None => None,
    };
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(exe.parent().unwrap_or(std::path::Path::new("\\")))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Só o que este pedido define: nada herdado do ambiente do serviço.
    for k in [
        env::CHILD,
        env::DATA,
        env::SERVICE,
        env::CLIENT_SID,
        env::CLIENT_ADMIN,
        env::TOKEN,
        env::NONCE,
        env::MONITOR,
        env::TASKS,
        env::DIR,
        "PANDA_RESTRINGIR_TOKEN",
    ] {
        cmd.env_remove(k);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if let Some(t) = &inheritable {
        cmd.env(env::TOKEN, t.raw().to_string());
    }
    let child = cmd.spawn().map_err(|e| format!("iniciar o comando: {e}"))?;
    // A cópia do serviço fecha aqui; o filho tem a dele.
    drop(inheritable);
    Ok(child)
}

fn run_child(
    cfg: &ServerConfig,
    conn: &mut PipeConn,
    args: &[String],
    dir: Option<String>,
    token: &Token,
    sid: &str,
    admin: bool,
) -> Result<i32, String> {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mut envs = vec![
        (env::CHILD, "1".to_string()),
        (env::SERVICE, cfg.service.clone()),
        (env::DATA, cfg.base.display().to_string()),
        (env::CLIENT_SID, sid.to_string()),
        (env::CLIENT_ADMIN, if admin { "1" } else { "0" }.to_string()),
        (env::NONCE, nonce.clone()),
    ];
    if let Some(d) = dir {
        envs.push((env::DIR, d));
    }
    let mut child = spawn(&cfg.exe, args, &envs, Some(token))?;
    let stdin = child.stdin.take();
    let (tx, rx) = mpsc::channel();
    if let Some(o) = child.stdout.take() {
        spawn_reader(o, false, nonce.clone(), tx.clone());
    } else {
        let _ = tx.send(Event::Eof);
    }
    if let Some(e) = child.stderr.take() {
        spawn_reader(e, true, nonce, tx.clone());
    } else {
        let _ = tx.send(Event::Eof);
    }
    drop(tx);
    let restart = relay(conn, &rx, stdin);
    let status = child
        .wait()
        .map_err(|e| format!("esperar o comando: {e}"))?;
    let code = status.code().unwrap_or(1);
    if restart
        && code == 0
        && let Ok(s) = cfg.monitor_restart.lock()
    {
        let _ = s.send(());
    }
    let _ = proto::write_frame(conn, &ToClient::Fim { codigo: code });
    Ok(code)
}

/// Repassa saídas e perguntas até o filho fechar as duas saídas. Devolve
/// se o filho pediu para reiniciar o monitor.
fn relay(conn: &mut PipeConn, rx: &mpsc::Receiver<Event>, stdin: Option<ChildStdin>) -> bool {
    let mut stdin = stdin;
    let mut open = 2;
    let mut client_gone = false;
    let mut restart = false;
    while open > 0 {
        let Ok(ev) = rx.recv() else { break };
        match ev {
            Event::Eof => open -= 1,
            Event::MonitorChanged => restart = true,
            Event::Out(erro, texto) => {
                if !client_gone
                    && proto::write_frame(conn, &ToClient::Saida { erro, texto }).is_err()
                {
                    // O cliente foi embora: o comando continua até o fim
                    // (nunca é interrompido no meio), mas sem perguntas.
                    client_gone = true;
                    stdin = None;
                }
            }
            Event::Ask(texto, segredo) => {
                let answer = if client_gone {
                    None
                } else {
                    ask_client(conn, texto, segredo)
                };
                match (answer, stdin.as_mut()) {
                    (Some(mut a), Some(w)) => {
                        a.push('\n');
                        if w.write_all(a.as_bytes()).and_then(|()| w.flush()).is_err() {
                            stdin = None;
                        }
                    }
                    _ => {
                        // Sem resposta: fecha a entrada e o comando recebe
                        // fim de arquivo (erro claro, nada pela metade).
                        client_gone = true;
                        stdin = None;
                    }
                }
            }
        }
    }
    restart
}

fn ask_client(conn: &mut PipeConn, texto: String, segredo: bool) -> Option<Zeroizing<String>> {
    proto::write_frame(conn, &ToClient::Pergunta { texto, segredo }).ok()?;
    match proto::read_frame::<ToService>(conn).ok()? {
        ToService::Resposta { mut texto } => {
            // Espaço já para a quebra de linha que vai ao filho: sem
            // realocar (a cópia antiga ficaria no heap sem zerar).
            let mut out = Zeroizing::new(String::with_capacity(texto.len() + 1));
            out.push_str(&texto);
            texto.zeroize();
            // Uma resposta é uma linha.
            if out.contains(['\n', '\r']) {
                return None;
            }
            Some(out)
        }
        ToService::Pedido { .. } => None,
    }
}
