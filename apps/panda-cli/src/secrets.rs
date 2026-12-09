//! Senha e chave de recuperação na linha de comando (Fase 7).
//!
//! Segredos **nunca** chegam por argumento nem por variável de ambiente
//! (ficariam na lista de processos, no histórico do terminal ou em logs):
//! são digitados no console sem eco ou, com `--senha-stdin`, lidos linha a
//! linha da entrada padrão (scripts e testes). Os prompts vão para a saída
//! de erro, para não misturar com a saída JSON.

use panda_catalog::DestinationRecord;
use panda_engine::destination::{DestAccess, is_remote};
use panda_repository::{Credentials, RecoveryKey, Repository, SecretKey};
use panda_storage::HostKey;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zeroize::Zeroizing;

type Err = (&'static str, String);

#[derive(Debug, Clone, Default)]
pub(crate) struct SecretOpts {
    /// Ler segredos da entrada padrão (uma linha cada).
    pub stdin: bool,
    /// Abrir com a chave de recuperação em vez da senha.
    pub recovery: bool,
    /// Pasta das chaves lembradas neste computador.
    pub keys_dir: PathBuf,
    /// Pelo serviço, comandos que reduzem proteção ou histórico pedem a
    /// senha mesmo com a chave lembrada (fase Agente, ADR-025).
    pub ignore_remembered: bool,
}

static OPTS: OnceLock<SecretOpts> = OnceLock::new();

pub(crate) fn configure(o: SecretOpts) {
    let _ = OPTS.set(o);
}

fn opts() -> SecretOpts {
    OPTS.get().cloned().unwrap_or_default()
}

pub(crate) fn uses_stdin() -> bool {
    opts().stdin
}

pub(crate) fn uses_recovery() -> bool {
    opts().recovery
}

/// Lê um segredo: console sem eco ou próxima linha da entrada padrão.
pub(crate) fn read_secret(prompt: &str) -> Result<Zeroizing<String>, Err> {
    // Pelo serviço: a pergunta vai para a CLI de quem pediu.
    if let Some(ctx) = crate::agent_mode::ctx() {
        if ctx.unattended() {
            return Err((
                "agent.no_remembered_key",
                "o monitor e as tarefas automáticas do serviço não têm como pedir senha: lembre a chave do repositório (`repo senha lembrar`)".into(),
            ));
        }
        return ctx
            .ask(prompt, true)
            .map_err(|e| ("agent.answer", e.to_string()));
    }
    if opts().stdin {
        let mut line = Zeroizing::new(String::with_capacity(1024));
        let n = std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| ("cli.stdin", e.to_string()))?;
        if n == 0 {
            return Err((
                "cli.secret_missing",
                "faltou uma linha na entrada padrão (--senha-stdin)".into(),
            ));
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        // O PowerShell 5.1 põe um BOM UTF-8 no começo do que manda pelo
        // pipe (`"senha" | pandabackup-cli --senha-stdin ...`): ele não faz
        // parte da senha.
        if line.starts_with('\u{feff}') {
            line.drain(..'\u{feff}'.len_utf8());
        }
        return Ok(line);
    }
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    match panda_fs_windows::console::read_line_no_echo() {
        Ok(Some(l)) => {
            eprintln!();
            Ok(Zeroizing::new(l))
        }
        Ok(None) => Err((
            "cli.no_console",
            "não há console para pedir a senha; use --senha-stdin e envie a senha pela entrada padrão"
                .into(),
        )),
        Err(e) => Err(("cli.console", e.to_string())),
    }
}

/// Pede uma senha nova duas vezes e confere a regra mínima.
pub(crate) fn new_password() -> Result<Zeroizing<String>, Err> {
    let p1 = read_secret(&format!(
        "Nova senha (mínimo {} caracteres): ",
        panda_repository::MIN_PASSWORD_CHARS
    ))?;
    panda_repository::check_password(p1.as_bytes()).map_err(|e| (e.code(), e.to_string()))?;
    let p2 = read_secret("Repita a senha: ")?;
    if p1 != p2 {
        return Err((
            "cli.password_mismatch",
            "as senhas não conferem; nada foi alterado".into(),
        ));
    }
    Ok(p1)
}

/// Arquivo da chave lembrada de um repositório.
pub(crate) fn remembered_path(repository_id: &str) -> PathBuf {
    opts().keys_dir.join(format!("{repository_id}.key"))
}

pub(crate) fn read_recovery_key() -> Result<RecoveryKey, Err> {
    let t = read_secret("Chave de recuperação: ")?;
    RecoveryKey::parse(&t).map_err(|e| ("repo.wrong_recovery_key", e.to_string()))
}

/// Credenciais para abrir `path`: nenhuma (formatos 1 e 2), a chave de
/// recuperação (`--chave-recuperacao`), a chave lembrada neste computador
/// ou a senha digitada.
pub(crate) fn credentials_for(path: &Path) -> Result<Credentials, Err> {
    let Ok(h) = Repository::probe(path) else {
        // O erro real aparece ao abrir.
        return Ok(Credentials::None);
    };
    if !h.is_encrypted() {
        return Ok(Credentials::None);
    }
    credentials_for_encrypted(&h.repository_id, &path.display().to_string())
}

/// Credenciais de um repositório cifrado conhecido só pelo identificador
/// (cópia num servidor, que ainda vai ser baixada).
pub(crate) fn credentials_for_encrypted(
    repository_id: &str,
    label: &str,
) -> Result<Credentials, Err> {
    if opts().recovery {
        return read_recovery_key().map(Credentials::Recovery);
    }
    let remembered = remembered_path(repository_id);
    if remembered.exists() && !opts().ignore_remembered {
        match panda_keystore::load_repo_key(&remembered, repository_id) {
            Ok(k) => {
                if let Some(key) = SecretKey::from_bytes(k.as_slice()) {
                    return Ok(Credentials::Master(key));
                }
            }
            Err(e) => {
                eprintln!(
                    "A chave lembrada neste computador não pôde ser lida ({e}); pedindo a senha."
                );
            }
        }
    }
    let pw = read_secret(&format!("Senha do repositório {label}: "))?;
    Ok(Credentials::Password(Zeroizing::new(
        pw.as_bytes().to_vec(),
    )))
}

/// Arquivo (DPAPI) com a senha do servidor ou a frase da chave SSH de um
/// destino.
pub(crate) fn destination_secret_path(destination_id: &str) -> PathBuf {
    opts()
        .keys_dir
        .join(format!("destino-{destination_id}.segredo"))
}

/// Credencial guardada para o destino (nenhuma para pasta, ou se nada foi
/// guardado: o motor explica o que falta).
pub(crate) fn destination_access(d: &DestinationRecord) -> Result<DestAccess, Err> {
    if !is_remote(&d.kind) {
        connect_network_folder(d)?;
        return Ok(DestAccess::default());
    }
    let path = destination_secret_path(&d.id);
    if !path.exists() {
        return Ok(DestAccess::default());
    }
    let secret = panda_keystore::load_destination_secret(&path, &d.id).map_err(|e| {
        (
            "destination.secret_unreadable",
            format!(
                "a senha guardada deste destino não pôde ser lida neste computador ({e}); guarde de novo com `destino senha`"
            ),
        )
    })?;
    Ok(DestAccess {
        secret: Some(secret),
        as_of: None,
    })
}

/// Conexões de pasta de rede abertas por este processo (serviço), desfeitas
/// em [`release_network`] no fim do comando.
static NET: std::sync::Mutex<Vec<panda_fs_windows::netuse::NetConnection>> =
    std::sync::Mutex::new(Vec::new());

/// Segredo de pasta de rede: usuário, quebra de linha, senha (usuário
/// nunca tem quebra de linha).
pub(crate) fn network_secret(user: &str, password: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("{user}\n{password}"))
}

/// Destino em pasta de rede com usuário guardado (pelo serviço).
pub(crate) fn has_network_credential(d: &DestinationRecord) -> bool {
    !is_remote(&d.kind)
        && panda_fs_windows::netuse::share_root(Path::new(&d.location)).is_some()
        && destination_secret_path(&d.id).exists()
}

/// Pelo serviço, conecta a pasta compartilhada de um destino de pasta de
/// rede com o usuário guardado (Agente B2, R98). Fora do serviço, ou sem
/// usuário guardado, não faz nada (vale a conexão de quem roda).
pub(crate) fn connect_network_folder(d: &DestinationRecord) -> Result<(), Err> {
    if crate::agent_mode::ctx().is_none() {
        return Ok(());
    }
    let Some(share) = panda_fs_windows::netuse::share_root(Path::new(&d.location)) else {
        return Ok(());
    };
    let path = destination_secret_path(&d.id);
    // Já conectada neste processo (várias tarefas seguidas no mesmo filho).
    if !path.exists() || panda_fs_windows::netuse::served_by_connection(Path::new(&d.location)) {
        return Ok(());
    }
    let secret = panda_keystore::load_destination_secret(&path, &d.id).map_err(|e| {
        (
            "destination.secret_unreadable",
            format!(
                "o usuário guardado da pasta de rede não pôde ser lido pelo serviço ({e}); guarde de novo com `destino senha` (administrador)"
            ),
        )
    })?;
    let Some((user, password)) = secret.split_once('\n') else {
        return Err((
            "destination.secret_unreadable",
            "credencial da pasta de rede em formato inesperado; guarde de novo com `destino senha` (administrador)".into(),
        ));
    };
    let c = connect_share(&share, user, password)?;
    NET.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(c);
    Ok(())
}

/// Conecta `share` com usuário e senha (mensagem sem a senha).
pub(crate) fn connect_share(
    share: &str,
    user: &str,
    password: &str,
) -> Result<panda_fs_windows::netuse::NetConnection, Err> {
    panda_fs_windows::netuse::connect(share, user, password).map_err(|e| {
        let code = match e {
            panda_fs_windows::FsError::Win32 { code, .. } => code,
            _ => 0,
        };
        (
            "destination.network_login",
            format!(
                "{share}: {} (usuário {user}, código {code})",
                panda_fs_windows::netuse::explain(code)
            ),
        )
    })
}

/// Desfaz as conexões de pasta de rede deste processo.
pub(crate) fn release_network() {
    NET.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// Guarda (DPAPI, só este usuário neste computador) a credencial do destino.
pub(crate) fn remember_destination_secret(destination_id: &str, secret: &str) -> Result<(), Err> {
    panda_keystore::remember_destination_secret(
        &destination_secret_path(destination_id),
        destination_id,
        secret,
    )
    .map_err(|e| {
        (
            "destination.secret_not_saved",
            format!("a senha do destino não pôde ser guardada neste computador ({e})"),
        )
    })
}

/// Com `--senha-stdin` não há como perguntar "sim": a impressão digital
/// tem de vir em `--impressao`.
pub(crate) fn require_fingerprint_with_stdin(given: Option<&str>) -> Result<(), Err> {
    if uses_stdin() && given.is_none() {
        return Err((
            "cli.fingerprint_required",
            "com --senha-stdin, informe a impressão digital da chave do servidor em --impressao SHA256:... (confira com o administrador do servidor)"
                .into(),
        ));
    }
    Ok(())
}

/// O usuário confirma a chave do servidor? Com `--impressao`, ela tem de
/// ser igual; sem, a impressão é mostrada e só "sim" confirma.
pub(crate) fn confirm_host_key(hk: &HostKey, given: Option<&str>, intro: &str) -> bool {
    if let Some(g) = given {
        if hk.matches(g) {
            return true;
        }
        eprintln!(
            "A impressão digital informada NÃO confere. O servidor apresentou: {} {}",
            hk.algorithm, hk.fingerprint
        );
        return false;
    }
    if uses_stdin() {
        return false;
    }
    eprintln!("{intro}");
    eprintln!("  {} {}", hk.algorithm, hk.fingerprint);
    eprintln!(
        "Confira com o administrador do servidor (no servidor: ssh-keygen -lf <arquivo da chave do servidor>)."
    );
    if let Some(ctx) = crate::agent_mode::ctx() {
        return ctx
            .ask("Digite sim para confiar nesta chave: ", false)
            .is_ok_and(|a| a.trim().eq_ignore_ascii_case("sim"));
    }
    eprint!("Digite sim para confiar nesta chave: ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(n) if n > 0 => line.trim().eq_ignore_ascii_case("sim"),
        _ => false,
    }
}
