//! Ponte da interface com o motor (Fases 12a e 12b): roda o `pandabackup-cli` que
//! está **na mesma pasta** deste executável, com `--json`, e devolve o JSON.
//!
//! Por quê: a CLI é o único caminho que funciona igual antes e depois da
//! adoção pelo serviço (ela encaminha ao serviço pelo pipe, ADR-025), e
//! cada comando dela já é testado. Regras:
//! - lista fechada de pedidos ([`CliRequest`]); cada um vira argumentos
//!   fixos aqui, sem shell e sem texto livre vindo da tela;
//! - caminhos precisam ser absolutos; identificadores, só hexadecimal e
//!   hífen; nenhum valor pode começar com `-` (viraria opção);
//! - senhas só pela entrada padrão (`--senha-stdin`), zeradas depois de
//!   escritas; nunca em argumentos nem em logs;
//! - o executável é procurado só ao lado do app (nunca no PATH).

use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use ts_rs::TS;
use zeroize::Zeroizing;

/// Nome do executável da CLI (o mesmo que o serviço instala).
pub const CLI_EXE: &str = "pandabackup-cli.exe";

/// O que a interface pode pedir. Nada fora desta lista roda. Sem `Debug`
/// automático: vários pedidos levam senha ([`CliRequest::name`] para logs).
#[derive(Deserialize, TS)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum CliRequest {
    CatalogStatus,
    CatalogInit,
    ServiceStatus,
    Summary,
    RepoList,
    RepoInit {
        path: String,
        password: String,
        remember: bool,
    },
    RepoStats {
        repo: String,
        password: Option<String>,
    },
    SnapshotList {
        repo: String,
    },
    SnapshotCreate {
        repo: String,
        dir: String,
        password: Option<String>,
    },
    MonitorStatus,
    MonitorAdd {
        repo: String,
        dir: String,
    },
    MonitorPause {
        folder: String,
    },
    MonitorResume {
        folder: String,
        password: Option<String>,
    },
    MonitorRemove {
        folder: String,
    },
    SecurityStatus,
    DestList,
    DestAddFolder {
        repo: String,
        path: String,
    },
    DestAddSftp {
        repo: String,
        target: String,
        fingerprint: String,
        key_file: Option<String>,
        secret: Option<String>,
    },
    DestAddS3 {
        repo: String,
        url: String,
        region: String,
        access_key: String,
        addressing: Option<String>,
        immutable_days: Option<u32>,
        secret: String,
    },
    DestSend {
        id: String,
    },
    DestVerify {
        id: String,
        full: bool,
        password: Option<String>,
    },
    DestRemove {
        id: String,
    },
    // Fase 12b: linha do tempo, explorador e restauração.
    HistoryTimeline {
        repo: String,
        folder: String,
    },
    HistoryVersions {
        repo: String,
        file: String,
    },
    HistoryDeleted {
        repo: String,
    },
    SnapshotExplore {
        repo: String,
        snapshot: String,
        /// Pasta dentro do snapshot, por partes (vazio = a raiz).
        folder: Vec<String>,
        password: Option<String>,
    },
    Restore {
        repo: String,
        snapshot: String,
        /// Pasta nova (não pode existir).
        to: String,
        /// Só este arquivo ou pasta do snapshot, por partes.
        path: Option<Vec<String>>,
        /// Restaurar da cópia (destino) em vez do repositório original.
        copy: Option<String>,
        /// Cópia SFTP: pasta local onde baixar antes de restaurar.
        download_to: Option<String>,
        password: Option<String>,
    },
    RestoreVersion {
        repo: String,
        file: String,
        version: u32,
        to: String,
        password: Option<String>,
    },
}

impl CliRequest {
    /// Nome da operação (o mesmo `op` da interface), sem os campos.
    pub fn name(&self) -> &'static str {
        use CliRequest as R;
        match self {
            R::CatalogStatus => "catalogStatus",
            R::CatalogInit => "catalogInit",
            R::ServiceStatus => "serviceStatus",
            R::Summary => "summary",
            R::RepoList => "repoList",
            R::RepoInit { .. } => "repoInit",
            R::RepoStats { .. } => "repoStats",
            R::SnapshotList { .. } => "snapshotList",
            R::SnapshotCreate { .. } => "snapshotCreate",
            R::MonitorStatus => "monitorStatus",
            R::MonitorAdd { .. } => "monitorAdd",
            R::MonitorPause { .. } => "monitorPause",
            R::MonitorResume { .. } => "monitorResume",
            R::MonitorRemove { .. } => "monitorRemove",
            R::SecurityStatus => "securityStatus",
            R::DestList => "destList",
            R::DestAddFolder { .. } => "destAddFolder",
            R::DestAddSftp { .. } => "destAddSftp",
            R::DestAddS3 { .. } => "destAddS3",
            R::DestSend { .. } => "destSend",
            R::DestVerify { .. } => "destVerify",
            R::DestRemove { .. } => "destRemove",
            R::HistoryTimeline { .. } => "historyTimeline",
            R::HistoryVersions { .. } => "historyVersions",
            R::HistoryDeleted { .. } => "historyDeleted",
            R::SnapshotExplore { .. } => "snapshotExplore",
            R::Restore { .. } => "restore",
            R::RestoreVersion { .. } => "restoreVersion",
        }
    }
}

impl std::fmt::Debug for CliRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CliRequest({})", self.name())
    }
}

/// Erro com código estável e mensagem em português (sem segredos).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeError {
    pub code: String,
    pub message: String,
}

fn bad(message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: "ui.bad_request".into(),
        message: message.into(),
    }
}

/// Resultado de um comando: o JSON da saída e se ele terminou com
/// "problemas encontrados" (código 2: verificação, conferência).
#[derive(Debug, Clone, PartialEq)]
pub struct CliOutput {
    pub data: Value,
    pub problems: bool,
}

fn no_dash(v: &str, what: &str) -> Result<(), BridgeError> {
    if v.is_empty() || v.starts_with('-') || v.chars().any(char::is_control) {
        return Err(bad(format!("{what} inválido")));
    }
    Ok(())
}

fn abs_path(v: &str, what: &str) -> Result<String, BridgeError> {
    no_dash(v, what)?;
    if !Path::new(v).is_absolute() {
        return Err(bad(format!(
            "{what}: use o caminho completo (ex.: C:\\Pasta)"
        )));
    }
    Ok(v.to_owned())
}

fn ident(v: &str) -> Result<String, BridgeError> {
    if v.is_empty()
        || v.len() > 64
        || !v.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        || v.starts_with('-')
    {
        return Err(bad("identificador inválido"));
    }
    Ok(v.to_owned())
}

/// Caminho dentro de um snapshot, por partes: cada parte é um nome (sem
/// barras, sem `.`/`..`, sem controle); volta unido por barra invertida.
fn inner_path(parts: &[String]) -> Result<String, BridgeError> {
    for part in parts {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(['\\', '/'])
            || part.chars().any(char::is_control)
        {
            return Err(bad("caminho dentro do backup inválido"));
        }
    }
    Ok(parts.join("\\"))
}

fn secret_line(s: &str) -> Result<(), BridgeError> {
    if s.contains(['\n', '\r']) {
        return Err(bad("a senha não pode ter quebra de linha"));
    }
    Ok(())
}

/// Argumentos (sem `--json`), entrada padrão e se mostra progresso.
pub struct Plan {
    pub args: Vec<String>,
    pub stdin: Zeroizing<String>,
    pub progress: bool,
}

fn plan(args: &[&str], progress: bool) -> Plan {
    Plan {
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        stdin: Zeroizing::new(String::new()),
        progress,
    }
}

/// Senhas opcionais: sem ela, a CLI usa a chave lembrada; se precisar e não
/// tiver, responde com o erro de senha e a tela pede.
fn with_secrets(mut p: Plan, secrets: &[&str]) -> Result<Plan, BridgeError> {
    for s in secrets {
        secret_line(s)?;
        p.stdin.push_str(s);
        p.stdin.push('\n');
    }
    Ok(p)
}

impl CliRequest {
    /// Converte o pedido em argumentos fixos (e confere cada valor).
    pub fn plan(self) -> Result<Plan, BridgeError> {
        use CliRequest as R;
        // Sempre `--senha-stdin`: sem senha fornecida, a CLI não fica
        // esperando um console que não existe; falha com o código de senha.
        Ok(match self {
            R::CatalogStatus => plan(&["catalog", "status"], false),
            R::CatalogInit => plan(&["catalog", "init"], false),
            R::ServiceStatus => plan(&["agente", "status"], false),
            R::Summary => plan(&["agente", "resumo"], false),
            R::RepoList => plan(&["repo", "list"], false),
            R::RepoInit {
                path,
                password,
                remember,
            } => {
                let password = Zeroizing::new(password);
                let path = abs_path(&path, "pasta do repositório")?;
                let mut a = vec!["--senha-stdin", "repo", "init"];
                if remember {
                    a.push("--lembrar");
                }
                a.push(&path);
                with_secrets(plan(&a, false), &[&password, &password])?
            }
            R::RepoStats { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "estatisticas", &repo], false);
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::SnapshotList { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                // Só o catálogo: listar não pede senha.
                plan(&["snapshot", "list", "--catalogo", &repo], false)
            }
            R::SnapshotCreate {
                repo,
                dir,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let dir = abs_path(&dir, "pasta")?;
                let p = plan(
                    &["--senha-stdin", "snapshot", "create", &repo, "--dir", &dir],
                    true,
                );
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::MonitorStatus => plan(&["monitor", "status"], false),
            R::MonitorAdd { repo, dir } => {
                let repo = abs_path(&repo, "repositório")?;
                let dir = abs_path(&dir, "pasta")?;
                plan(&["monitor", "add", &repo, "--dir", &dir], false)
            }
            R::MonitorPause { folder } => {
                let f = ident(&folder)?;
                plan(&["monitor", "pausar", &f], false)
            }
            R::MonitorResume { folder, password } => {
                let password = password.map(Zeroizing::new);
                let f = ident(&folder)?;
                let p = plan(&["--senha-stdin", "monitor", "retomar", &f], false);
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::MonitorRemove { folder } => {
                let f = ident(&folder)?;
                plan(&["monitor", "remove", &f], false)
            }
            R::SecurityStatus => plan(&["seguranca", "status"], false),
            R::DestList => plan(&["destino", "listar"], false),
            R::DestAddFolder { repo, path } => {
                let repo = abs_path(&repo, "repositório")?;
                let path = abs_path(&path, "pasta da cópia")?;
                plan(&["destino", "adicionar", &repo, "--pasta", &path], false)
            }
            R::DestAddSftp {
                repo,
                target,
                fingerprint,
                key_file,
                secret,
            } => {
                let secret = secret.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                no_dash(&target, "endereço SFTP")?;
                if !fingerprint.starts_with("SHA256:") {
                    return Err(bad("impressão digital: use o formato SHA256:..."));
                }
                no_dash(&fingerprint, "impressão digital")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "adicionar".into(),
                    repo,
                    "--sftp".into(),
                    target,
                    "--impressao".into(),
                    fingerprint,
                ];
                if let Some(k) = key_file {
                    a.push("--chave".into());
                    a.push(abs_path(&k, "arquivo da chave SSH")?);
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, false),
                    &secret.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::DestAddS3 {
                repo,
                url,
                region,
                access_key,
                addressing,
                immutable_days,
                secret,
            } => {
                let secret = Zeroizing::new(secret);
                let repo = abs_path(&repo, "repositório")?;
                if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
                    return Err(bad("endereço do bucket: use https://"));
                }
                no_dash(&region, "região")?;
                no_dash(&access_key, "chave de acesso")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "adicionar".into(),
                    repo,
                    "--s3".into(),
                    url,
                    "--regiao".into(),
                    region,
                    "--chave-acesso".into(),
                    access_key,
                ];
                if let Some(e) = addressing {
                    if e != "caminho" && e != "subdominio" {
                        return Err(bad("endereçamento: caminho ou subdominio"));
                    }
                    a.push("--enderecamento".into());
                    a.push(e);
                }
                if let Some(d) = immutable_days {
                    a.push("--imutavel-dias".into());
                    a.push(d.to_string());
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(plan(&refs, false), &[&secret])?
            }
            R::DestSend { id } => {
                let id = ident(&id)?;
                plan(&["destino", "enviar", &id], true)
            }
            R::DestVerify { id, full, password } => {
                let password = password.map(Zeroizing::new);
                let id = ident(&id)?;
                let mut a = vec!["--senha-stdin", "destino", "verificar", &id];
                if full {
                    a.push("--completo");
                }
                with_secrets(
                    plan(&a, true),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::DestRemove { id } => {
                let id = ident(&id)?;
                plan(&["destino", "remover", &id], false)
            }
            // Histórico: só o índice do catálogo, sem senha.
            R::HistoryTimeline { repo, folder } => {
                let repo = abs_path(&repo, "repositório")?;
                let folder = abs_path(&folder, "pasta")?;
                plan(
                    &["history", "timeline", "--catalogo", &repo, &folder],
                    false,
                )
            }
            R::HistoryVersions { repo, file } => {
                let repo = abs_path(&repo, "repositório")?;
                let file = abs_path(&file, "arquivo")?;
                plan(&["history", "versions", "--catalogo", &repo, &file], false)
            }
            R::HistoryDeleted { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["history", "deleted", "--catalogo", &repo], false)
            }
            R::SnapshotExplore {
                repo,
                snapshot,
                folder,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let snapshot = ident(&snapshot)?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "snapshot".into(),
                    "explorar".into(),
                    repo,
                    snapshot,
                ];
                if !folder.is_empty() {
                    // `--pasta=` junto: o valor nunca vira opção.
                    a.push(format!("--pasta={}", inner_path(&folder)?));
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, false),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::Restore {
                repo,
                snapshot,
                to,
                path,
                copy,
                download_to,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let snapshot = ident(&snapshot)?;
                let to = abs_path(&to, "pasta de destino")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "restore".into(),
                    repo,
                    snapshot,
                    "--to".into(),
                    to,
                ];
                if let Some(parts) = path {
                    if parts.is_empty() {
                        return Err(bad("caminho dentro do backup vazio"));
                    }
                    a.push(format!("--path={}", inner_path(&parts)?));
                }
                if let Some(c) = copy {
                    a.push("--copia".into());
                    a.push(ident(&c)?);
                }
                if let Some(d) = download_to {
                    a.push("--baixar-em".into());
                    a.push(abs_path(&d, "pasta para baixar a cópia")?);
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, true),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::RestoreVersion {
                repo,
                file,
                version,
                to,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let file = abs_path(&file, "arquivo")?;
                let to = abs_path(&to, "pasta de destino")?;
                if version == 0 {
                    return Err(bad("número da versão inválido"));
                }
                let v = version.to_string();
                let p = plan(
                    &[
                        "--senha-stdin",
                        "restore",
                        &repo,
                        "--file",
                        &file,
                        "--versao",
                        &v,
                        "--to",
                        &to,
                    ],
                    true,
                );
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
        })
    }
}

/// A CLI ao lado deste executável.
pub fn cli_path() -> Result<PathBuf, BridgeError> {
    let exe = std::env::current_exe().map_err(|e| BridgeError {
        code: "ui.cli_missing".into(),
        message: format!("não foi possível localizar o aplicativo: {e}"),
    })?;
    let p = exe
        .parent()
        .map(|d| d.join(CLI_EXE))
        .filter(|p| p.is_file())
        .ok_or_else(|| BridgeError {
            code: "ui.cli_missing".into(),
            message: format!("{CLI_EXE} não está na pasta do aplicativo; reinstale o PANDA BACKUP"),
        })?;
    Ok(p)
}

/// Roda `exe --json <args>`; linhas de progresso da saída de erro vão para
/// `on_progress` assim que chegam.
pub fn run(exe: &Path, p: Plan, on_progress: impl FnMut(Value)) -> Result<CliOutput, BridgeError> {
    match dev_data_dir() {
        Some(base) => run_with(
            exe,
            &[std::ffi::OsStr::new("--data-dir"), base.as_os_str()],
            p,
            on_progress,
        ),
        None => run_with(exe, &[], p, on_progress),
    }
}

/// Variável que, **só em compilação de desenvolvimento**, troca a pasta de
/// dados (app e CLI) por outra: demonstrações e testes manuais sem tocar
/// no catálogo real do usuário. A compilação final ignora.
pub const DEV_DATA_DIR_VAR: &str = "PANDA_DEV_DATA_DIR";

pub fn dev_data_dir() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os(DEV_DATA_DIR_VAR)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    })
    .clone()
}

/// [`run`] com argumentos antes de tudo (testes: `--data-dir`).
pub fn run_with(
    exe: &Path,
    prefix: &[&std::ffi::OsStr],
    p: Plan,
    mut on_progress: impl FnMut(Value),
) -> Result<CliOutput, BridgeError> {
    let mut cmd = Command::new(exe);
    cmd.args(prefix).arg("--json");
    if p.progress {
        cmd.arg("--progresso");
    }
    cmd.args(&p.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Sem janela de console piscando.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| BridgeError {
        code: "ui.cli_failed".into(),
        message: format!("não foi possível executar a CLI: {e}"),
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        // Erro de escrita (a CLI já terminou) aparece no código de saída.
        let _ = stdin.write_all(p.stdin.as_bytes());
    }
    drop(p.stdin);
    let mut stdout = child.stdout.take().ok_or_else(|| bad("sem saída"))?;
    let out_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.read_to_end(&mut b);
        b
    });
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| bad("sem saída de erro"))?;
    let mut last_error: Option<Value> = None;
    let mut other = String::new();
    for line in BufReader::new(stderr).lines() {
        let Ok(line) = line else { break };
        // Um texto sem quebra de linha (ex.: um pedido de senha que não
        // devia aparecer) pode vir antes do JSON na mesma linha.
        let json_part = line.find('{').map_or(line.as_str(), |i| &line[i..]);
        match serde_json::from_str::<Value>(json_part) {
            Ok(v) if v.get("progress").is_some() => on_progress(v["progress"].clone()),
            Ok(v) if v.get("error").is_some() => last_error = Some(v),
            _ => {
                // Avisos em texto (ex.: prompts): guardados só para a
                // mensagem de erro, com limite.
                if other.len() < 4000 {
                    other.push_str(&line);
                    other.push('\n');
                }
            }
        }
    }
    let status = child.wait().map_err(|e| BridgeError {
        code: "ui.cli_failed".into(),
        message: e.to_string(),
    })?;
    let out = out_thread.join().unwrap_or_default();
    let code = status.code().unwrap_or(-1);
    if code == 0 || code == 2 {
        let data = if out.iter().all(u8::is_ascii_whitespace) {
            Value::Null
        } else {
            serde_json::from_slice(&out).map_err(|e| BridgeError {
                code: "ui.bad_output".into(),
                message: format!("resposta inesperada da CLI: {e}"),
            })?
        };
        return Ok(CliOutput {
            data,
            problems: code == 2,
        });
    }
    Err(match last_error {
        Some(v) => BridgeError {
            code: v["error"].as_str().unwrap_or("cli.failed").to_owned(),
            message: v["message"].as_str().unwrap_or("falhou").to_owned(),
        },
        None => BridgeError {
            code: "cli.failed".into(),
            message: if other.trim().is_empty() {
                format!("a CLI terminou com o código {code}")
            } else {
                other.trim().to_owned()
            },
        },
    })
}

#[cfg(test)]
mod tests;
