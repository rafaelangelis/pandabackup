//! Pedidos como administrador (Fase 12c1, ADR-030).
//!
//! Algumas ações reduzem a proteção ou o histórico (retenção, coleta,
//! desligar tarefas, instalar/adotar o serviço) e exigem administrador.
//! A janela roda sem administrador; para essas, roda a **mesma** CLI com
//! o pedido do Windows (UAC) e conversa com ela por três pipes nomeados
//! criados aqui antes (`<nome>-in`, `-out`, `-err`):
//!
//! - nome aleatório; a primeira instância falha se o nome já existir
//!   (ninguém cria antes de nós);
//! - DACL só do usuário atual, só com os direitos de cliente;
//! - quem conecta precisa ser o processo que o Windows abriu (PID); senão
//!   o pedido inteiro é abandonado;
//! - a CLI elevada conecta com nível identificação (esta janela não age
//!   como ela) e confere que os pipes são desta janela (PID) e que o
//!   administrador é o mesmo usuário do Windows;
//! - nada de segredo na linha de comando: a senha, quando precisa, vai
//!   pela entrada (pipe), igual ao caminho comum.
//!
//! Só pedidos da lista [`crate::bridge::CliRequest::may_elevate`] passam
//! por aqui.

use crate::bridge::{BridgeError, CliOutput, Plan, cli_error, drive, read_stderr};
use panda_fs_windows::pipe::{CLIENT_ACCESS_SDDL, PipeConn, PipeListener};
use serde_json::Value;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Prefixo do nome dos pipes (a CLI só aceita este).
pub const NAME_PREFIX: &str = "PandaBackup-ui-";
const SUFFIXES: [&str; 3] = ["in", "out", "err"];
/// Prazo para a CLI elevada conectar depois de iniciada.
const CONNECT_LIMIT: Duration = Duration::from_secs(60);

/// Um processo iniciado (elevado de verdade, ou comum nos testes).
pub trait Launched: Send {
    fn pid(&self) -> u32;
    /// `Ok(None)`: ainda rodando no fim do prazo.
    fn wait(&self, limit: Option<Duration>) -> Result<Option<i32>, BridgeError>;
}

impl Launched for panda_fs_windows::elevate::Elevated {
    fn pid(&self) -> u32 {
        Self::pid(self)
    }

    fn wait(&self, limit: Option<Duration>) -> Result<Option<i32>, BridgeError> {
        Self::wait(self, limit)
            .map(|c| c.map(|c| c.cast_signed()))
            .map_err(|e| internal(&e.to_string()))
    }
}

fn internal(m: &str) -> BridgeError {
    BridgeError {
        code: "ui.admin_failed".into(),
        message: format!("pedido de administrador: {m}"),
    }
}

/// Roda a CLI como administrador (o Windows pergunta) e devolve como no
/// caminho comum.
pub fn run_admin(
    exe: &Path,
    prefix: &[String],
    p: Plan,
    on_progress: impl FnMut(Value),
) -> Result<CliOutput, BridgeError> {
    run_via_channel(prefix, p, on_progress, |args| {
        panda_fs_windows::elevate::run_elevated(exe, args)
            .map(|e| Box::new(e) as Box<dyn Launched>)
            .map_err(|e| match e {
                panda_fs_windows::elevate::ElevateError::Cancelled => BridgeError {
                    code: "ui.admin_cancelled".into(),
                    message: "a permissão de administrador não foi dada; nada foi feito".into(),
                },
                other => internal(&other.to_string()),
            })
    })
}

fn random_name() -> Result<String, BridgeError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| internal(&e.to_string()))?;
    Ok(format!(
        "{NAME_PREFIX}{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    ))
}

/// O caminho inteiro, com quem inicia o processo trocável (testes).
pub(crate) fn run_via_channel(
    prefix: &[String],
    p: Plan,
    on_progress: impl FnMut(Value),
    launch: impl FnOnce(&[String]) -> Result<Box<dyn Launched>, BridgeError>,
) -> Result<CliOutput, BridgeError> {
    let name = random_name()?;
    let me = panda_fs_windows::acl::current_user_sid().map_err(|e| internal(&e.to_string()))?;
    let sddl = format!("D:P(A;;{CLIENT_ACCESS_SDDL};;;{me})");
    // As três instâncias existem antes de o processo começar.
    let mut waiting = Vec::with_capacity(3);
    for suffix in SUFFIXES {
        let conn = PipeListener::new(&format!("{name}-{suffix}"), &sddl)
            .and_then(|mut l| l.listen())
            .map_err(|e| internal(&e.to_string()))?;
        waiting.push(conn);
    }
    let (tx, rx) = mpsc::channel();
    for (i, conn) in waiting.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let r = conn.wait_for_client().map(|()| conn);
            let _ = tx.send((i, r));
        });
    }
    drop(tx);
    let mut args: Vec<String> = prefix.to_vec();
    args.push("--json".into());
    if p.progress {
        args.push("--progresso".into());
    }
    args.push(format!("--canal={name}"));
    args.push(format!("--canal-pid={}", std::process::id()));
    args.push(format!("--canal-usuario={me}"));
    args.extend(p.args.iter().cloned());
    let proc = match launch(&args) {
        Ok(p) => p,
        Err(e) => {
            release(&name, &rx, [false; 3]);
            return Err(e);
        }
    };
    let mut slots: [Option<PipeConn>; 3] = [None, None, None];
    let deadline = Instant::now() + CONNECT_LIMIT;
    let mut failure: Option<BridgeError> = None;
    while slots.iter().any(Option::is_none) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((i, Ok(conn))) => {
                // Só o processo que o Windows abriu.
                match conn.client_pid() {
                    Ok(pid) if pid == proc.pid() => slots[i] = Some(conn),
                    _ => {
                        failure = Some(BridgeError {
                            code: "ui.admin_channel".into(),
                            message: "outro programa tentou se ligar ao pedido de administrador; nada foi feito".into(),
                        });
                        slots[i] = Some(conn);
                        break;
                    }
                }
            }
            Ok((_, Err(e))) => {
                failure = Some(internal(&e.to_string()));
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                failure = Some(internal("canal interrompido"));
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(code) = proc.wait(Some(Duration::ZERO))? {
                    failure = Some(ended_early(&mut slots, code));
                    break;
                }
                if Instant::now() >= deadline {
                    failure = Some(internal("o processo de administrador não respondeu"));
                    break;
                }
            }
        }
    }
    if let Some(e) = failure {
        let connected = [slots[0].is_some(), slots[1].is_some(), slots[2].is_some()];
        drop(slots);
        release(&name, &rx, connected);
        return Err(e);
    }
    let [Some(input), Some(output), Some(error)] = slots else {
        return Err(internal("canal incompleto"));
    };
    drive(input, output, error, p, on_progress, move || {
        proc.wait(None)?
            .ok_or_else(|| internal("o processo de administrador não terminou"))
    })
}

/// O processo terminou antes de ligar os três pipes: o erro que ele
/// conseguiu mandar (pela saída de erro, ligada primeiro), ou o código.
fn ended_early(slots: &mut [Option<PipeConn>; 3], code: i32) -> BridgeError {
    if let Some(err) = slots[2].take() {
        let (last, other) = read_stderr(err, &mut |_| {});
        if let Some(v) = last {
            return cli_error(&v);
        }
        if !other.trim().is_empty() {
            return internal(other.trim());
        }
    }
    internal(&format!(
        "o processo de administrador terminou com o código {code} sem responder"
    ))
}

/// Destrava as threads ainda esperando cliente (conecta e segura até elas
/// voltarem) e espera todas.
fn release(
    name: &str,
    rx: &mpsc::Receiver<(usize, Result<PipeConn, panda_fs_windows::FsError>)>,
    connected: [bool; 3],
) {
    let mut held = Vec::new();
    for (i, suffix) in SUFFIXES.iter().enumerate() {
        if !connected[i]
            && let Ok(c) =
                PipeConn::connect_identify(&format!("{name}-{suffix}"), Duration::from_secs(1))
        {
            held.push(c);
        }
    }
    // As threads mandam o resultado e terminam (canal fecha).
    while rx.recv_timeout(Duration::from_secs(2)).is_ok() {}
    drop(held);
}

#[cfg(test)]
mod tests;
