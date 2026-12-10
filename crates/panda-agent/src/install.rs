//! Instalar e desinstalar o serviço (exige administrador elevado).
//!
//! Instalar:
//! 1. copia o executável da CLI para `%ProgramFiles%\<serviço>\` (pasta em
//!    que só administradores gravam);
//! 2. registra o serviço na conta virtual `NT SERVICE\<serviço>`, início
//!    automático, com a lista fechada de privilégios e reinício após falha;
//! 3. dá à conta o direito de backup (ler arquivos para cópia);
//! 4. cria `%ProgramData%\<serviço>\` com DACL só para SYSTEM,
//!    Administradores e a conta do serviço;
//! 5. inicia o serviço;
//! 6. copia o ícone da bandeja (se veio junto) e o registra para abrir no
//!    login de todos os usuários (Agente B).
//!
//! Cópia de sombra pelo serviço (Agente B2) é ligada à parte, pelo
//! administrador ([`set_vss`]); desinstalar a desliga.
//!
//! Desinstalar para o serviço, tira o direito, remove o registro, a bandeja
//! do login e os executáveis copiados. **Nunca** apaga dados (catálogo, chaves,
//! repositórios): diz onde eles ficaram.
//!
//! Atualizar (Fase 13b, [`update`]): para o serviço, troca a CLI e a bandeja
//! da pasta dele pelas que vieram ao lado do executável novo, reaplica a
//! configuração e inicia; se o serviço não voltar, devolve os executáveis
//! anteriores e o inicia de novo. Versão mais antiga por cima de uma mais
//! nova é recusada (o catálogo do serviço pode já ter sido migrado).

use crate::{EXE_NAME, TRAY_EXE_NAME, install_dir, service_base, tray_run_value};
use panda_fs_windows::svc;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceAccess, ServiceErrorControl, ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("instalar ou remover o serviço exige um terminal aberto como administrador (UAC)")]
    NeedsAdmin,
    #[error("o serviço {0} já está instalado")]
    AlreadyInstalled(String),
    #[error("o serviço {0} não está instalado")]
    NotInstalled(String),
    #[error("nome de serviço inválido (só letras, números e hífen, até 64)")]
    BadName,
    #[error("{op}: {detail}")]
    Failed { op: &'static str, detail: String },
    #[error(
        "o serviço já está numa versão mais nova ({installed}) que esta ({this}); instalar uma versão anterior por cima não é permitido"
    )]
    Downgrade { installed: String, this: String },
}

impl InstallError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NeedsAdmin => "agent.needs_admin",
            Self::AlreadyInstalled(_) => "agent.already_installed",
            Self::NotInstalled(_) => "agent.not_installed",
            Self::BadName => "agent.bad_name",
            Self::Failed { .. } => "agent.install_failed",
            Self::Downgrade { .. } => "agent.downgrade",
        }
    }
}

fn failed(op: &'static str) -> impl Fn(String) -> InstallError {
    move |detail| InstallError::Failed { op, detail }
}

/// Nome aceito para o serviço (vira nome de pasta, de pipe e de conta).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// O que ficou instalado.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub service: String,
    pub account: String,
    pub executable: PathBuf,
    pub data: PathBuf,
    /// Ícone da bandeja instalado (abre no login).
    pub tray: Option<PathBuf>,
    /// O que não impediu a instalação, mas o usuário precisa saber.
    pub warnings: Vec<String>,
}

/// Recusa uma pasta de dados que seja link ou que pertença a quem não é
/// administrador. Não apaga nada: quem decide é um administrador.
fn check_data_dir(base: &Path) -> Result<(), InstallError> {
    if !base.exists() && !panda_fs_windows::reparse::is_reparse_point(base).unwrap_or(true) {
        return Ok(());
    }
    if panda_fs_windows::reparse::is_reparse_point(base)
        .map_err(|e| failed("conferir a pasta de dados")(e.to_string()))?
    {
        return Err(failed("conferir a pasta de dados")(format!(
            "{} é um link (junção ou link simbólico); por segurança nada foi instalado. Um administrador deve conferir e remover o link",
            base.display()
        )));
    }
    if let Some(owner) = panda_fs_windows::tree_acl::foreign_owner(base)
        .map_err(|e| failed("conferir a pasta de dados")(e.to_string()))?
    {
        return Err(failed("conferir a pasta de dados")(format!(
            "{} já existe e pertence a {owner}, que não é administrador; por segurança nada foi instalado. Ela pode ter sido criada por outro usuário para mexer no serviço: um administrador deve conferir o conteúdo e removê-la",
            base.display()
        )));
    }
    Ok(())
}

/// Permissões da pasta de dados (SYSTEM, Administradores e o serviço) e
/// dono = Administradores, em tudo dentro dela.
fn protect_data_dir(
    base: &Path,
    service_sid: &panda_fs_windows::token::Sid,
) -> Result<(), InstallError> {
    // Arquivos que o serviço deixou só para ele (o catálogo dele): o
    // administrador só os alcança com os direitos de backup e restauração.
    for p in [
        "SeBackupPrivilege",
        "SeRestorePrivilege",
        "SeTakeOwnershipPrivilege",
    ] {
        let _ = panda_fs_windows::token::enable_privilege(p);
    }
    let admins = panda_fs_windows::token::Sid::administrators()
        .map_err(|e| failed("proteger a pasta de dados")(e.to_string()))?;
    svc::reset_tree_security(base, &svc::service_data_sddl(service_sid), Some(&admins))
        .map_err(|e| failed("proteger a pasta de dados")(e.to_string()))?;
    Ok(())
}

/// Instala e inicia o serviço com uma cópia de `exe`.
pub fn install(name: &str, exe: &Path) -> Result<Installed, InstallError> {
    if !valid_name(name) {
        return Err(InstallError::BadName);
    }
    if !panda_fs_windows::token::current_is_admin() {
        return Err(InstallError::NeedsAdmin);
    }
    if svc::service_exists(name).map_err(|e| failed("consultar serviço")(e.to_string()))? {
        return Err(InstallError::AlreadyInstalled(name.into()));
    }
    // 0. A pasta de dados, se já existe, tem de ser de um administrador e
    // não pode ser link: em %ProgramData% um usuário comum cria pastas, e
    // quem é dono muda as permissões depois (revisão de segurança 13c).
    let base = service_base(name).map_err(|e| failed("pasta de dados")(e.to_string()))?;
    check_data_dir(&base)?;
    // 1. Executável numa pasta só de administradores.
    let dir = install_dir(name).map_err(|e| failed("pasta de programas")(e.to_string()))?;
    std::fs::create_dir_all(&dir).map_err(|e| failed("criar pasta do programa")(e.to_string()))?;
    let target = dir.join(EXE_NAME);
    if std::fs::canonicalize(exe).ok() != std::fs::canonicalize(&target).ok() {
        std::fs::copy(exe, &target).map_err(|e| failed("copiar executável")(e.to_string()))?;
    }
    // 2. Registro.
    let mgr = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| failed("abrir o Gerenciador de Serviços")(e.to_string()))?;
    let account = svc::virtual_account(name);
    let info = ServiceInfo {
        name: OsString::from(name),
        display_name: OsString::from(format!("PANDA BACKUP ({name})")),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: target.clone(),
        launch_arguments: vec![
            OsString::from("agente"),
            OsString::from("servico"),
            OsString::from("--nome"),
            OsString::from(name),
        ],
        dependencies: vec![],
        account_name: Some(OsString::from(&account)),
        account_password: None,
    };
    let service = mgr
        .create_service(
            &info,
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .map_err(|e| failed("registrar o serviço")(e.to_string()))?;
    let _ = service.set_description(
        "Backup contínuo: monitor das pastas e pedidos da linha de comando do PANDA BACKUP.",
    );
    svc::configure_service(name).map_err(|e| failed("configurar o serviço")(e.to_string()))?;
    // 3. Direito de backup.
    let sid =
        svc::lookup_account(&account).map_err(|e| failed("conta do serviço")(e.to_string()))?;
    svc::grant_right(&sid, "SeBackupPrivilege")
        .map_err(|e| failed("dar o direito de backup")(e.to_string()))?;
    // 4. Dados do serviço (dono: Administradores).
    std::fs::create_dir_all(&base).map_err(|e| failed("criar pasta de dados")(e.to_string()))?;
    check_data_dir(&base)?;
    protect_data_dir(&base, &sid)?;
    // 5. Início.
    service
        .start::<&str>(&[])
        .map_err(|e| failed("iniciar o serviço")(e.to_string()))?;
    wait_state(&service, ServiceState::Running, Duration::from_secs(30))
        .map_err(failed("iniciar o serviço"))?;
    // 6. Bandeja: o serviço funciona sem ela (falha vira aviso).
    let mut warnings = Vec::new();
    let tray = match install_tray(name, exe, &dir) {
        Ok(t) => t,
        Err(m) => {
            warnings.push(m);
            None
        }
    };
    if tray.is_none() && warnings.is_empty() {
        warnings.push(format!(
            "o ícone da bandeja ({TRAY_EXE_NAME}) não estava ao lado da CLI; o serviço funciona sem ele, mas não haverá avisos na área de notificação"
        ));
    }
    Ok(Installed {
        service: name.into(),
        account,
        executable: target,
        data: base,
        tray,
        warnings,
    })
}

/// Copia a bandeja (se existe ao lado de `exe`) e registra no login.
fn install_tray(name: &str, exe: &Path, dir: &Path) -> Result<Option<PathBuf>, String> {
    let Some(src) = exe.parent().map(|p| p.join(TRAY_EXE_NAME)) else {
        return Ok(None);
    };
    if !src.is_file() {
        return Ok(None);
    }
    let target = dir.join(TRAY_EXE_NAME);
    if std::fs::canonicalize(&src).ok() != std::fs::canonicalize(&target).ok() {
        std::fs::copy(&src, &target).map_err(|e| format!("copiar o ícone da bandeja: {e}"))?;
    }
    let command = format!("\"{}\" --servico {name}", target.display());
    svc::set_run_at_login(&tray_run_value(name), &command)
        .map_err(|e| format!("registrar o ícone da bandeja no login: {e}"))?;
    Ok(Some(target))
}

fn wait_state(
    service: &windows_service::service::Service,
    want: ServiceState,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let st = service.query_status().map_err(|e| e.to_string())?;
        if st.current_state == want {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "estado {:?} depois de {} s (esperado {want:?})",
                st.current_state,
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// O que a desinstalação deixou.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Uninstalled {
    /// Dados do serviço (nunca apagados).
    pub data: PathBuf,
    /// O que não saiu (ex.: executável em uso por uma bandeja aberta).
    pub warnings: Vec<String>,
}

/// Para e remove o serviço. Os dados ficam; devolve onde.
pub fn uninstall(name: &str) -> Result<Uninstalled, InstallError> {
    if !valid_name(name) {
        return Err(InstallError::BadName);
    }
    if !panda_fs_windows::token::current_is_admin() {
        return Err(InstallError::NeedsAdmin);
    }
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| failed("abrir o Gerenciador de Serviços")(e.to_string()))?;
    let service = match mgr.open_service(
        name,
        ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS,
    ) {
        Ok(s) => s,
        Err(_) => return Err(InstallError::NotInstalled(name.into())),
    };
    if service
        .query_status()
        .is_ok_and(|s| s.current_state != ServiceState::Stopped)
    {
        let _ = service.stop();
        wait_state(&service, ServiceState::Stopped, Duration::from_secs(90))
            .map_err(failed("parar o serviço"))?;
    }
    if let Ok(sid) = svc::lookup_account(&svc::virtual_account(name)) {
        svc::revoke_all_rights(&sid)
            .map_err(|e| failed("tirar o direito de backup")(e.to_string()))?;
        // Cópia de sombra (Agente B2): a conta sai do grupo antes de deixar
        // de existir (depois o nome não resolve mais).
        svc::set_backup_operator(&sid, false)
            .map_err(|e| failed("tirar do grupo Operadores de Backup")(e.to_string()))?;
    }
    service
        .delete()
        .map_err(|e| failed("remover o serviço")(e.to_string()))?;
    drop(service);
    let mut warnings = Vec::new();
    // A bandeja sai do login (as que estão abertas fecham sozinhas ao ver
    // o serviço desinstalado).
    if let Err(e) = svc::remove_run_at_login(&tray_run_value(name)) {
        warnings.push(format!("o ícone da bandeja continua no login: {e}"));
    }
    // Só os executáveis que a instalação copiou (os dados ficam).
    if let Ok(dir) = install_dir(name) {
        for f in [EXE_NAME, TRAY_EXE_NAME] {
            let p = dir.join(f);
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => warnings.push(format!(
                    "{} não foi apagado ({e}); apague depois (uma bandeja aberta o mantém em uso)",
                    p.display()
                )),
            }
        }
        // Sobras de atualizações (versões anteriores ainda em uso na hora).
        for p in leftovers(&dir) {
            if let Err(e) = std::fs::remove_file(&p) {
                warnings.push(format!(
                    "{} não foi apagado ({e}); apague depois",
                    p.display()
                ));
            }
        }
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(Uninstalled {
        data: service_base(name).map_err(|e| failed("pasta de dados")(e.to_string()))?,
        warnings,
    })
}

/// Cópia de sombra (VSS) pelo serviço: a conta virtual entra no grupo
/// Operadores de Backup (spike B2: é o que o VSS aceita para a conta do
/// serviço; com a lista fechada de privilégios, o grupo não traz o
/// direito de restaurar). Reinicia o serviço para valer (o grupo entra no
/// token só num novo logon). Devolve se mudou algo.
pub fn set_vss(name: &str, on: bool) -> Result<bool, InstallError> {
    if !valid_name(name) {
        return Err(InstallError::BadName);
    }
    if !panda_fs_windows::token::current_is_admin() {
        return Err(InstallError::NeedsAdmin);
    }
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| failed("abrir o Gerenciador de Serviços")(e.to_string()))?;
    let service = mgr
        .open_service(
            name,
            ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .map_err(|_| InstallError::NotInstalled(name.into()))?;
    let sid = svc::lookup_account(&svc::virtual_account(name))
        .map_err(|e| failed("conta do serviço")(e.to_string()))?;
    let changed = svc::set_backup_operator(&sid, on).map_err(|e| {
        failed(if on {
            "pôr no grupo Operadores de Backup"
        } else {
            "tirar do grupo Operadores de Backup"
        })(e.to_string())
    })?;
    if changed
        && service
            .query_status()
            .is_ok_and(|s| s.current_state != ServiceState::Stopped)
    {
        // Parada ordenada, como num desligamento do Windows: monitor e
        // tarefas recebem o pedido de parar (até 60 s cada); o que ficou
        // pela metade retoma na próxima rodada.
        let _ = service.stop();
        wait_state(&service, ServiceState::Stopped, Duration::from_secs(300))
            .map_err(failed("parar o serviço"))?;
        service
            .start::<OsString>(&[])
            .map_err(|e| failed("iniciar o serviço")(e.to_string()))?;
        wait_state(&service, ServiceState::Running, Duration::from_secs(60))
            .map_err(failed("iniciar o serviço"))?;
    }
    Ok(changed)
}

/// A cópia de sombra está ligada para o serviço? (Exige poder ler o grupo.)
pub fn vss_enabled(name: &str) -> Result<bool, InstallError> {
    let sid = svc::lookup_account(&svc::virtual_account(name))
        .map_err(|_| InstallError::NotInstalled(name.into()))?;
    svc::is_backup_operator(&sid).map_err(|e| failed("consultar o grupo")(e.to_string()))
}

/// Estado do serviço para `agente status`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub service: String,
    pub installed: bool,
    pub running: bool,
    pub pid: Option<u32>,
    pub owner: Option<String>,
    pub adopted_at: Option<String>,
    pub data: Option<PathBuf>,
}

/// Sem administrador: o estado de adoção pode não ser legível (a pasta de
/// dados é só do serviço e dos administradores).
pub fn status(name: &str) -> Result<Status, InstallError> {
    let installed =
        svc::service_exists(name).map_err(|e| failed("consultar serviço")(e.to_string()))?;
    let pid = if installed {
        svc::service_pid(name).map_err(|e| failed("consultar serviço")(e.to_string()))?
    } else {
        None
    };
    let base = service_base(name).ok();
    let state = base
        .as_ref()
        .and_then(|b| crate::State::load(b).ok().flatten());
    Ok(Status {
        service: name.into(),
        installed,
        running: pid.is_some(),
        pid,
        owner: state.as_ref().map(|s| s.dono.clone()),
        adopted_at: state.map(|s| s.adotado_em),
        data: base,
    })
}

// ------------------------------------------------------------ atualização

/// O que a atualização fez.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Updated {
    pub service: String,
    pub executable: PathBuf,
    /// Versão que o serviço tinha (lida do executável anterior).
    pub previous_version: Option<String>,
    pub version: String,
    /// Executáveis trocados (vazio: já era esta versão, nos mesmos bytes).
    pub replaced: Vec<PathBuf>,
    /// O que não impediu a atualização, mas o usuário precisa saber.
    pub warnings: Vec<String>,
}

/// Sufixo das cópias anteriores guardadas durante a troca.
const OLD_SUFFIX: &str = ".anterior";
/// Sufixo da cópia nova antes de entrar no lugar.
const NEW_SUFFIX: &str = ".nova";

/// Sobras de trocas anteriores na pasta do serviço.
fn leftovers(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                [EXE_NAME, TRAY_EXE_NAME].iter().any(|f| {
                    n.strip_prefix(f)
                        .is_some_and(|rest| rest.starts_with(OLD_SUFFIX) || rest == NEW_SUFFIX)
                })
            })
        })
        .collect()
}

/// Versão de um executável da CLI (`--version`: "pandabackup-cli X.Y.Z").
fn exe_version(exe: &Path) -> Option<String> {
    let out = std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .nth(1)
        .map(str::to_owned)
}

/// Compara versões no formato `X.Y.Z[-pre]` (SemVer, sem metadados de
/// build). `None` se alguma não for desse formato.
pub fn version_cmp(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parse(v: &str) -> Option<([u64; 3], Option<Vec<&str>>)> {
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').collect::<Vec<_>>())),
            None => (v, None),
        };
        let mut n = [0u64; 3];
        let mut parts = core.split('.');
        for slot in &mut n {
            *slot = parts.next()?.parse().ok()?;
        }
        if parts.next().is_some() || pre.as_ref().is_some_and(|p| p.iter().any(|s| s.is_empty())) {
            return None;
        }
        Some((n, pre))
    }
    use std::cmp::Ordering;
    let (na, pa) = parse(a)?;
    let (nb, pb) = parse(b)?;
    Some(na.cmp(&nb).then_with(|| match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (i, j) in x.iter().zip(y.iter()) {
                let o = match (i.parse::<u64>(), j.parse::<u64>()) {
                    (Ok(p), Ok(q)) => p.cmp(&q),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => i.cmp(j),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            x.len().cmp(&y.len())
        }
    }))
}

/// Um executável trocado: onde ficou a cópia anterior (para desfazer).
struct Swap {
    target: PathBuf,
    previous: Option<PathBuf>,
}

/// Põe `src` no lugar de `target` guardando o anterior ao lado
/// (`<nome>.anterior[-N]`). Renomear funciona mesmo com o anterior aberto
/// (uma bandeja rodando).
fn swap_in(src: &Path, target: &Path) -> Result<Swap, String> {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("nome de executável inválido")?
        .to_owned();
    let dir = target.parent().ok_or("pasta do serviço inválida")?;
    let new = dir.join(format!("{name}{NEW_SUFFIX}"));
    std::fs::copy(src, &new).map_err(|e| format!("copiar {}: {e}", src.display()))?;
    let previous = if target.exists() {
        let mut old = dir.join(format!("{name}{OLD_SUFFIX}"));
        // Uma sobra ainda em uso (bandeja de antes da troca anterior) não
        // sai: usa outro nome.
        let mut n = 1;
        while old.exists() && std::fs::remove_file(&old).is_err() {
            old = dir.join(format!("{name}{OLD_SUFFIX}-{n}"));
            n += 1;
        }
        if let Err(e) = std::fs::rename(target, &old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!("guardar a versão anterior de {name}: {e}"));
        }
        Some(old)
    } else {
        None
    };
    if let Err(e) = std::fs::rename(&new, target) {
        if let Some(old) = &previous {
            let _ = std::fs::rename(old, target);
        }
        let _ = std::fs::remove_file(&new);
        return Err(format!("pôr a versão nova de {name}: {e}"));
    }
    Ok(Swap {
        target: target.to_path_buf(),
        previous,
    })
}

/// Desfaz as trocas (na ordem inversa). Devolve o que não deu para desfazer.
fn swap_back(swaps: &[Swap]) -> Vec<String> {
    let mut problems = Vec::new();
    for s in swaps.iter().rev() {
        let r = match &s.previous {
            Some(old) => {
                std::fs::remove_file(&s.target).and_then(|()| std::fs::rename(old, &s.target))
            }
            None => std::fs::remove_file(&s.target),
        };
        if let Err(e) = r {
            problems.push(format!("{}: {e}", s.target.display()));
        }
    }
    problems
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Atualiza o serviço `name` com `exe` (a CLI nova) e a bandeja ao lado
/// dela; `version` é a versão de `exe`.
pub fn update(name: &str, exe: &Path, version: &str) -> Result<Updated, InstallError> {
    if !valid_name(name) {
        return Err(InstallError::BadName);
    }
    if !panda_fs_windows::token::current_is_admin() {
        return Err(InstallError::NeedsAdmin);
    }
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| failed("abrir o Gerenciador de Serviços")(e.to_string()))?;
    let service = mgr
        .open_service(
            name,
            ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .map_err(|_| InstallError::NotInstalled(name.into()))?;
    let dir = install_dir(name).map_err(|e| failed("pasta de programas")(e.to_string()))?;
    let target = dir.join(EXE_NAME);
    let previous_version = exe_version(&target);
    if let Some(installed) = &previous_version
        && version_cmp(installed, version) == Some(std::cmp::Ordering::Greater)
    {
        return Err(InstallError::Downgrade {
            installed: installed.clone(),
            this: version.into(),
        });
    }
    // O que trocar: a CLI e a bandeja (se veio junto), menos o que já é
    // o mesmo arquivo ou tem os mesmos bytes.
    let mut pairs = vec![(exe.to_path_buf(), target.clone())];
    if let Some(tray) = exe.parent().map(|p| p.join(TRAY_EXE_NAME))
        && tray.is_file()
    {
        pairs.push((tray, dir.join(TRAY_EXE_NAME)));
    }
    pairs.retain(|(src, dst)| {
        std::fs::canonicalize(src).ok() != std::fs::canonicalize(dst).ok() && !same_file(src, dst)
    });
    let mut warnings = Vec::new();
    if pairs.is_empty() {
        return Ok(Updated {
            service: name.into(),
            executable: target,
            previous_version,
            version: version.into(),
            replaced: Vec::new(),
            warnings,
        });
    }
    let was_running = service
        .query_status()
        .is_ok_and(|s| s.current_state != ServiceState::Stopped);
    if was_running {
        // Parada ordenada: o que ficou pela metade retoma depois.
        let _ = service.stop();
        wait_state(&service, ServiceState::Stopped, Duration::from_secs(300))
            .map_err(failed("parar o serviço"))?;
    }
    let mut swaps = Vec::new();
    let mut outcome: Result<(), InstallError> = Ok(());
    for (src, dst) in &pairs {
        match swap_in(src, dst) {
            Ok(s) => swaps.push(s),
            Err(m) => {
                outcome = Err(failed("trocar os executáveis")(m));
                break;
            }
        }
    }
    if outcome.is_ok() {
        outcome = svc::configure_service(name)
            .map_err(|e| failed("configurar o serviço")(e.to_string()));
    }
    if outcome.is_ok() && was_running {
        outcome = service
            .start::<OsString>(&[])
            .map_err(|e| e.to_string())
            .and_then(|()| wait_state(&service, ServiceState::Running, Duration::from_secs(60)))
            .map_err(failed("iniciar o serviço com a versão nova"));
    }
    if let Err(e) = outcome {
        // Volta ao que era: executáveis anteriores e o serviço como estava.
        let _ = service.stop();
        let _ = wait_state(&service, ServiceState::Stopped, Duration::from_secs(60));
        let problems = swap_back(&swaps);
        let restarted = !was_running
            || (service.start::<OsString>(&[]).is_ok()
                && wait_state(&service, ServiceState::Running, Duration::from_secs(60)).is_ok());
        let mut detail = format!("{e}; a versão anterior foi devolvida");
        if !problems.is_empty() {
            detail = format!(
                "{e}; NÃO foi possível devolver tudo da versão anterior: {}",
                problems.join("; ")
            );
        } else if !restarted {
            detail.push_str(", mas o serviço não voltou a rodar");
        }
        return Err(InstallError::Failed {
            op: "atualizar o serviço",
            detail,
        });
    }
    for s in &swaps {
        if let Some(old) = &s.previous
            && std::fs::remove_file(old).is_err()
        {
            warnings.push(format!(
                "a versão anterior de {} ainda está em uso (ícone da bandeja aberto); ele passa para a versão nova no próximo login e a cópia antiga sai na próxima atualização ou desinstalação",
                s.target.file_name().and_then(|n| n.to_str()).unwrap_or("?")
            ));
        }
    }
    if !was_running {
        warnings.push("o serviço estava parado e continua parado".into());
    }
    Ok(Updated {
        service: name.into(),
        executable: target,
        previous_version,
        version: version.into(),
        replaced: swaps.into_iter().map(|s| s.target).collect(),
        warnings,
    })
}

#[cfg(test)]
mod update_tests {
    use super::*;
    use std::cmp::Ordering::{Equal, Greater, Less};

    #[test]
    fn versions_compare_like_semver() {
        assert_eq!(version_cmp("0.13.0", "0.13.0"), Some(Equal));
        assert_eq!(version_cmp("0.13.1", "0.13.0"), Some(Greater));
        assert_eq!(version_cmp("0.9.0", "0.13.0"), Some(Less));
        assert_eq!(version_cmp("1.0.0", "1.0.0-rc.1"), Some(Greater));
        assert_eq!(version_cmp("1.0.0-rc.2", "1.0.0-rc.10"), Some(Less));
        assert_eq!(version_cmp("1.0.0-rc.1", "1.0.0-rc.1.1"), Some(Less));
        assert_eq!(version_cmp("1.0.0-alpha", "1.0.0-1"), Some(Greater));
        assert_eq!(version_cmp("1.0.0+abc", "1.0.0"), Some(Equal));
        assert_eq!(version_cmp("1.0", "1.0.0"), None);
        assert_eq!(version_cmp("1.0.0.0", "1.0.0"), None);
        assert_eq!(version_cmp("1.0.0-", "1.0.0"), None);
        assert_eq!(version_cmp("x.0.0", "1.0.0"), None);
    }

    #[test]
    fn swap_keeps_the_previous_and_undoes() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join(EXE_NAME);
        let src = d.path().join("novo.exe");
        std::fs::write(&target, b"antigo").unwrap();
        std::fs::write(&src, b"novo").unwrap();
        let s = swap_in(&src, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"novo");
        let old = s.previous.clone().unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"antigo");
        assert_eq!(leftovers(d.path()), vec![old.clone()]);
        assert!(swap_back(&[s]).is_empty());
        assert_eq!(std::fs::read(&target).unwrap(), b"antigo");
        assert!(!old.exists());
        assert!(leftovers(d.path()).is_empty());
    }

    #[test]
    fn swap_with_an_old_copy_still_open_uses_another_name() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join(TRAY_EXE_NAME);
        std::fs::write(&target, b"v2").unwrap();
        let stuck = d.path().join(format!("{TRAY_EXE_NAME}{OLD_SUFFIX}"));
        std::fs::write(&stuck, b"v1").unwrap();
        // Aberto sem compartilhar exclusão: não pode ser apagado.
        let _open = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ
                .open(&stuck)
                .unwrap()
        };
        let src = d.path().join("v3.exe");
        std::fs::write(&src, b"v3").unwrap();
        let s = swap_in(&src, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"v3");
        assert_eq!(
            s.previous.as_deref(),
            Some(
                d.path()
                    .join(format!("{TRAY_EXE_NAME}{OLD_SUFFIX}-1"))
                    .as_path()
            )
        );
        assert_eq!(std::fs::read(&stuck).unwrap(), b"v1");
        let mut left = leftovers(d.path());
        left.sort();
        assert_eq!(left.len(), 2);
    }

    #[test]
    fn swap_into_an_empty_place_and_undo_removes_it() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join(TRAY_EXE_NAME);
        let src = d.path().join("b.exe");
        std::fs::write(&src, b"b").unwrap();
        let s = swap_in(&src, &target).unwrap();
        assert!(s.previous.is_none());
        assert!(swap_back(&[s]).is_empty());
        assert!(!target.exists());
    }

    #[test]
    fn leftovers_only_match_our_copies() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            format!("{EXE_NAME}{OLD_SUFFIX}"),
            format!("{EXE_NAME}{OLD_SUFFIX}-3"),
            format!("{TRAY_EXE_NAME}{NEW_SUFFIX}"),
            format!("{EXE_NAME}.txt"),
            "outro.exe.anterior".into(),
            EXE_NAME.into(),
        ] {
            std::fs::write(d.path().join(n), b"x").unwrap();
        }
        assert_eq!(leftovers(d.path()).len(), 3);
    }
}
