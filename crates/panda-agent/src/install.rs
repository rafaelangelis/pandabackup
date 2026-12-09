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
}

impl InstallError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NeedsAdmin => "agent.needs_admin",
            Self::AlreadyInstalled(_) => "agent.already_installed",
            Self::NotInstalled(_) => "agent.not_installed",
            Self::BadName => "agent.bad_name",
            Self::Failed { .. } => "agent.install_failed",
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
    // 4. Dados do serviço.
    let base = service_base(name).map_err(|e| failed("pasta de dados")(e.to_string()))?;
    std::fs::create_dir_all(&base).map_err(|e| failed("criar pasta de dados")(e.to_string()))?;
    svc::reset_tree_security(&base, &svc::service_data_sddl(&sid), None)
        .map_err(|e| failed("proteger a pasta de dados")(e.to_string()))?;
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
