//! Cópia de sombra do volume (VSS) para ler arquivos em uso.
//!
//! Uma cópia de sombra é uma foto instantânea do volume: tudo é lido no
//! mesmo instante, e arquivos abertos para escrita por outros programas
//! (bancos de dados, PST do Outlook) podem ser lidos.
//!
//! - Exige administrador (processo elevado). Sem isso, [`ShadowCopy::create`]
//!   devolve [`VssError::NotElevated`] sem tentar nada.
//! - Tipo de backup "cópia" (`VSS_BT_COPY`): não mexe no histórico de
//!   backup de outros programas nem trunca logs de bancos de dados.
//! - Writers (SQL Server, Exchange, registro...) participam: são avisados
//!   e gravam os dados num ponto consistente. Writer com falha não impede
//!   a cópia; vira um aviso com o nome dele ([`WriterProblem`]).
//! - Contexto `VSS_CTX_BACKUP`: cópia **não persistente**. O Windows a
//!   apaga quando o objeto é liberado, inclusive se o processo morrer.
//!   [`Drop`] ainda pede a exclusão explicitamente.
//!
//! `IVssBackupComponents` não é uma interface COM descrita nos metadados
//! do Windows (é uma classe C++ abstrata em `vsbackup.h`), por isso a
//! tabela de métodos é declarada aqui, na ordem exata do cabeçalho do
//! Windows SDK 10.0.26100.0. Só os métodos usados têm tipo; os demais
//! ocupam a posição com `usize`.
#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE, SysFreeString};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, CoUninitialize,
    EOAC_DYNAMIC_CLOAKING, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IDENTIFY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::core::{BOOL, BSTR, GUID, HRESULT};

#[cfg(test)]
const E_ACCESSDENIED: HRESULT = 0x8007_0005_u32 as i32;
const VSS_S_ASYNC_PENDING: HRESULT = 0x0004_2309;
const VSS_S_ASYNC_FINISHED: HRESULT = 0x0004_230A;
const VSS_E_VOLUME_NOT_SUPPORTED: HRESULT = 0x8004_230C_u32 as i32;
const VSS_E_VOLUME_NOT_SUPPORTED_BY_PROVIDER: HRESULT = 0x8004_230E_u32 as i32;
const VSS_E_SNAPSHOT_SET_IN_PROGRESS: HRESULT = 0x8004_2316_u32 as i32;
const VSS_E_MAXIMUM_NUMBER_OF_SNAPSHOTS_REACHED: HRESULT = 0x8004_2317_u32 as i32;
const VSS_E_INSUFFICIENT_STORAGE: HRESULT = 0x8004_231F_u32 as i32;
const VSS_E_FLUSH_WRITES_TIMEOUT: HRESULT = 0x8004_2313_u32 as i32;
const VSS_E_HOLD_WRITES_TIMEOUT: HRESULT = 0x8004_2314_u32 as i32;
const VSS_CTX_BACKUP: i32 = 0;
const VSS_BT_COPY: i32 = 5;
const VSS_OBJECT_SNAPSHOT_SET: i32 = 2;
/// Estados `VSS_WS_FAILED_AT_*` começam aqui.
const VSS_WS_FAILED_AT_IDENTIFY: i32 = 6;
/// Limite para cada etapa assíncrona. O VSS tem os próprios limites
/// (congelamento de 60 s, por exemplo); este só evita esperar para sempre.
const ASYNC_TIMEOUT_MS: u32 = 10 * 60 * 1000;
const GUID_NULL: GUID = GUID::from_u128(0);

fn is_null(g: &GUID) -> bool {
    g.data1 == 0 && g.data2 == 0 && g.data3 == 0 && g.data4 == [0; 8]
}

/// Por que a cópia de sombra não foi feita.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VssError {
    /// O processo não roda como administrador.
    NotElevated,
    /// O volume não aceita cópia de sombra (rede, FAT, removível...).
    UnsupportedVolume,
    /// Outra cópia de sombra está sendo criada agora (de qualquer programa).
    Busy,
    /// Sem espaço para a cópia de sombra, ou limite de cópias atingido.
    NoSpace,
    /// Falha em uma etapa, com o código do Windows.
    Failed { step: &'static str, code: i32 },
    /// A cópia sumiu antes do fim da leitura (o Windows apaga cópias de
    /// sombra quando falta espaço para as diferenças). A leitura não vale.
    Lost,
}

impl VssError {
    /// Código estável (logs, JSON).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotElevated => "vss.not_elevated",
            Self::UnsupportedVolume => "vss.unsupported_volume",
            Self::Busy => "vss.busy",
            Self::NoSpace => "vss.no_space",
            Self::Failed { .. } => "vss.failed",
            Self::Lost => "vss.lost",
        }
    }
}

impl std::fmt::Display for VssError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotElevated => f.write_str(
                "a cópia de sombra (VSS) exige administrador; rode o comando num terminal aberto como administrador",
            ),
            Self::UnsupportedVolume => {
                f.write_str("este disco não aceita cópia de sombra (VSS) (rede, FAT ou removível)")
            }
            Self::Busy => f.write_str(
                "outra cópia de sombra (VSS) está sendo criada agora; tente de novo em instantes",
            ),
            Self::NoSpace => f.write_str(
                "sem espaço para a cópia de sombra (VSS) ou limite de cópias do Windows atingido",
            ),
            Self::Lost => f.write_str(
                "a cópia de sombra (VSS) foi apagada pelo Windows durante a leitura (provavelmente falta de espaço para cópias de sombra)",
            ),
            Self::Failed { step, code } => write!(
                f,
                "a cópia de sombra (VSS) falhou em {step} (código 0x{:08X})",
                *code as u32
            ),
        }
    }
}

impl std::error::Error for VssError {}

/// Writer (programa que participa do VSS) que relatou falha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterProblem {
    pub writer: String,
    pub state: &'static str,
    pub code: i32,
}

impl std::fmt::Display for WriterProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} (código 0x{:08X})",
            self.writer, self.state, self.code as u32
        )
    }
}

fn state_text(state: i32) -> &'static str {
    match state {
        6 => "falhou ao se identificar",
        7 => "falhou ao preparar o backup",
        8 => "falhou ao preparar a cópia",
        9 => "falhou ao congelar",
        10 => "falhou ao descongelar",
        11 => "falhou depois da cópia",
        12 => "falhou ao concluir o backup",
        15 => "falhou ao encerrar",
        _ => "relatou erro",
    }
}

/// O processo atual roda elevado (administrador)?
pub fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: pseudo-handle do processo atual; `token` recebe um handle
    // novo, fechado abaixo.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    // SAFETY: buffer = a estrutura pedida, com o tamanho dela.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    // SAFETY: handle aberto acima, fechado uma vez.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

// ---- Declarações do VSS (vsbackup.h / vss.h) ----

#[repr(C)]
struct VssSnapshotProp {
    snapshot_id: GUID,
    snapshot_set_id: GUID,
    snapshots_count: i32,
    snapshot_device_object: *mut u16,
    original_volume_name: *mut u16,
    originating_machine: *mut u16,
    service_machine: *mut u16,
    exposed_name: *mut u16,
    exposed_path: *mut u16,
    provider_id: GUID,
    snapshot_attributes: i32,
    creation_timestamp: i64,
    status: i32,
}

type This = *mut c_void;
type AsyncOut = *mut *mut c_void;

/// `IVssBackupComponents`: IUnknown + métodos na ordem de `vsbackup.h`.
#[repr(C)]
struct ComponentsVtbl {
    _query_interface: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(This) -> u32,
    _get_writer_components_count: usize,
    _get_writer_components: usize,
    initialize_for_backup: unsafe extern "system" fn(This, BSTR) -> HRESULT,
    set_backup_state: unsafe extern "system" fn(This, bool, bool, i32, bool) -> HRESULT,
    _initialize_for_restore: usize,
    _set_restore_state: usize,
    gather_writer_metadata: unsafe extern "system" fn(This, AsyncOut) -> HRESULT,
    _get_writer_metadata_count: usize,
    _get_writer_metadata: usize,
    free_writer_metadata: unsafe extern "system" fn(This) -> HRESULT,
    _add_component: usize,
    prepare_for_backup: unsafe extern "system" fn(This, AsyncOut) -> HRESULT,
    abort_backup: unsafe extern "system" fn(This) -> HRESULT,
    gather_writer_status: unsafe extern "system" fn(This, AsyncOut) -> HRESULT,
    get_writer_status_count: unsafe extern "system" fn(This, *mut u32) -> HRESULT,
    free_writer_status: unsafe extern "system" fn(This) -> HRESULT,
    get_writer_status: unsafe extern "system" fn(
        This,
        u32,
        *mut GUID,
        *mut GUID,
        *mut BSTR,
        *mut i32,
        *mut HRESULT,
    ) -> HRESULT,
    _set_backup_succeeded: usize,
    _set_backup_options: usize,
    _set_selected_for_restore: usize,
    _set_restore_options: usize,
    _set_additional_restores: usize,
    _set_previous_backup_stamp: usize,
    _save_as_xml: usize,
    backup_complete: unsafe extern "system" fn(This, AsyncOut) -> HRESULT,
    _add_alternative_location_mapping: usize,
    _add_restore_subcomponent: usize,
    _set_file_restore_status: usize,
    _add_new_target: usize,
    _set_ranges_file_path: usize,
    _pre_restore: usize,
    _post_restore: usize,
    set_context: unsafe extern "system" fn(This, i32) -> HRESULT,
    start_snapshot_set: unsafe extern "system" fn(This, *mut GUID) -> HRESULT,
    add_to_snapshot_set: unsafe extern "system" fn(This, *const u16, GUID, *mut GUID) -> HRESULT,
    do_snapshot_set: unsafe extern "system" fn(This, AsyncOut) -> HRESULT,
    delete_snapshots:
        unsafe extern "system" fn(This, GUID, i32, BOOL, *mut i32, *mut GUID) -> HRESULT,
    _import_snapshots: usize,
    _break_snapshot_set: usize,
    get_snapshot_properties: unsafe extern "system" fn(This, GUID, *mut VssSnapshotProp) -> HRESULT,
}

/// `IVssAsync` (vss.h).
#[repr(C)]
struct AsyncVtbl {
    _query_interface: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(This) -> u32,
    cancel: unsafe extern "system" fn(This) -> HRESULT,
    wait: unsafe extern "system" fn(This, u32) -> HRESULT,
    query_status: unsafe extern "system" fn(This, *mut HRESULT, *mut i32) -> HRESULT,
}

#[link(name = "vssapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateVssBackupComponentsInternal(pp: *mut *mut c_void) -> HRESULT;
    fn VssFreeSnapshotPropertiesInternal(prop: *mut VssSnapshotProp);
}

/// COM inicializado nesta thread (desfeito no `Drop`, se foi esta chamada
/// que inicializou).
struct Apartment {
    uninit: bool,
}

impl Apartment {
    fn enter() -> Result<Self, VssError> {
        // SAFETY: sem ponteiros; pareado com CoUninitialize no Drop.
        let hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
        if hr == RPC_E_CHANGED_MODE {
            // Thread já inicializada em outro modo (ex.: janela): usa-se
            // como está, sem desfazer.
            return Ok(Self { uninit: false });
        }
        if hr < 0 {
            return Err(VssError::Failed {
                step: "CoInitializeEx",
                code: hr,
            });
        }
        // Segurança do processo como nas ferramentas do Windows SDK
        // (vshadow): writers respondem ao requisitante com identificação.
        // Só vale na primeira chamada do processo (RPC_E_TOO_LATE depois);
        // as demais são ignoradas de propósito.
        // SAFETY: argumentos nulos/constantes, como documentado.
        unsafe {
            CoInitializeSecurity(
                null_mut(),
                -1,
                null(),
                null(),
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IDENTIFY,
                null(),
                EOAC_DYNAMIC_CLOAKING as u32,
                null(),
            )
        };
        Ok(Self { uninit: true })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: pareado com o CoInitializeEx bem-sucedido.
            unsafe { CoUninitialize() };
        }
    }
}

/// Ponteiro para `IVssBackupComponents`, liberado no `Drop`.
struct Components(*mut c_void);

impl Components {
    fn vtbl(&self) -> &ComponentsVtbl {
        // SAFETY: ponteiro válido e não nulo enquanto `self` vive; o
        // primeiro campo de um objeto COM é a tabela de métodos.
        unsafe { &**self.0.cast::<*const ComponentsVtbl>() }
    }
}

impl Drop for Components {
    fn drop(&mut self) {
        // SAFETY: referência própria, liberada uma vez.
        unsafe { (self.vtbl().release)(self.0) };
    }
}

/// Código do Windows → motivo. Acesso negado **não** vira `NotElevated`:
/// a elevação é conferida antes de qualquer chamada, então acesso negado
/// depois disso tem outra causa (ex.: segurança COM do processo) e
/// "rode como administrador" orientaria errado.
fn map_hr(step: &'static str, hr: HRESULT) -> VssError {
    match hr {
        VSS_E_SNAPSHOT_SET_IN_PROGRESS | VSS_E_FLUSH_WRITES_TIMEOUT | VSS_E_HOLD_WRITES_TIMEOUT => {
            VssError::Busy
        }
        VSS_E_VOLUME_NOT_SUPPORTED | VSS_E_VOLUME_NOT_SUPPORTED_BY_PROVIDER => {
            VssError::UnsupportedVolume
        }
        VSS_E_INSUFFICIENT_STORAGE | VSS_E_MAXIMUM_NUMBER_OF_SNAPSHOTS_REACHED => VssError::NoSpace,
        code => VssError::Failed { step, code },
    }
}

fn check(step: &'static str, hr: HRESULT) -> Result<(), VssError> {
    if hr < 0 {
        Err(map_hr(step, hr))
    } else {
        Ok(())
    }
}

/// Espera uma operação assíncrona e devolve o resultado final dela.
fn wait_async(step: &'static str, hr: HRESULT, ptr: *mut c_void) -> Result<(), VssError> {
    check(step, hr)?;
    if ptr.is_null() {
        return Err(VssError::Failed { step, code: 0 });
    }
    // SAFETY: `ptr` é um IVssAsync recém-devolvido pelo VSS (não nulo);
    // liberado uma vez no fim.
    unsafe {
        let vtbl = &**ptr.cast::<*const AsyncVtbl>();
        let mut result = (vtbl.wait)(ptr, ASYNC_TIMEOUT_MS);
        let mut status: HRESULT = VSS_S_ASYNC_PENDING;
        if result >= 0 {
            result = (vtbl.query_status)(ptr, &mut status, null_mut());
        }
        let done = result >= 0 && (status == VSS_S_ASYNC_FINISHED || status == 0);
        if !done {
            // Qualquer final que não seja "concluída": cancela (sem efeito
            // se a operação já terminou).
            (vtbl.cancel)(ptr);
        }
        (vtbl.release)(ptr);
        check(step, result)?;
        match status {
            _ if done => Ok(()),
            s if s < 0 => Err(map_hr(step, s)),
            // Pendente (tempo esgotado) ou cancelada.
            s => Err(VssError::Failed { step, code: s }),
        }
    }
}

fn wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Lê uma string UTF-16 terminada em NUL sem perder nada.
///
/// # Safety
/// `ptr` deve apontar para uma string UTF-16 terminada em NUL.
unsafe fn os_from_ptr(ptr: *const u16) -> OsString {
    let mut len = 0usize;
    // SAFETY: o chamador garante terminação em NUL.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        OsString::from_wide(std::slice::from_raw_parts(ptr, len))
    }
}

fn from_buf(buf: &[u16]) -> OsString {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end])
}

/// Ponto de montagem do volume de um caminho real (`\\?\D:\`) e o nome
/// do volume (`\\?\Volume{...}\`). Caminho de rede: volume não suportado.
fn volume_of(real: &Path) -> Result<(PathBuf, Vec<u16>), VssError> {
    let path = wide_nul(real.as_os_str());
    let mut mount = vec![0u16; 32 * 1024];
    // SAFETY: entrada terminada em NUL; saída com o tamanho informado.
    let ok = unsafe { GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) };
    if ok == 0 {
        return Err(VssError::UnsupportedVolume);
    }
    let mount = from_buf(&mount);
    let mut name = vec![0u16; 64];
    let mount_w = wide_nul(&mount);
    // SAFETY: entrada terminada em NUL (com barra final); saída com o
    // tamanho informado (nome de volume tem 49 caracteres).
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(mount_w.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    if ok == 0 {
        return Err(VssError::UnsupportedVolume);
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    name.truncate(end + 1);
    Ok((PathBuf::from(mount), name))
}

/// Cópia de sombra de um volume, viva enquanto este valor existir.
pub struct ShadowCopy {
    // Ordem dos campos = ordem de liberação: o objeto VSS antes do COM.
    comp: Components,
    set_id: GUID,
    device: OsString,
    mount: PathBuf,
    problems: Vec<WriterProblem>,
    finished: bool,
    _apartment: Apartment,
}

impl std::fmt::Debug for ShadowCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShadowCopy")
            .field("device", &self.device)
            .field("mount", &self.mount)
            .field("problems", &self.problems)
            .finish_non_exhaustive()
    }
}

impl ShadowCopy {
    /// Cria a cópia de sombra do volume onde fica `folder`.
    pub fn create(folder: &Path) -> Result<Self, VssError> {
        if !is_elevated() {
            return Err(VssError::NotElevated);
        }
        let real = std::fs::canonicalize(folder).map_err(|e| VssError::Failed {
            step: "localizar a pasta",
            code: e.raw_os_error().unwrap_or(0),
        })?;
        let (mount, volume) = volume_of(&real)?;
        let apartment = Apartment::enter()?;
        let mut raw: *mut c_void = null_mut();
        // SAFETY: `raw` recebe uma referência nova (ou fica nulo).
        check("CreateVssBackupComponents", unsafe {
            CreateVssBackupComponentsInternal(&mut raw)
        })?;
        if raw.is_null() {
            return Err(VssError::Failed {
                step: "CreateVssBackupComponents",
                code: 0,
            });
        }
        let mut sc = Self {
            comp: Components(raw),
            set_id: GUID_NULL,
            device: OsString::new(),
            mount,
            problems: Vec::new(),
            finished: false,
            _apartment: apartment,
        };
        sc.run(&volume)?;
        Ok(sc)
    }

    fn run(&mut self, volume: &[u16]) -> Result<(), VssError> {
        let p = self.comp.0;
        let v = self.comp.vtbl();
        let mut a: *mut c_void = null_mut();
        // SAFETY: (todas as chamadas abaixo) `p` é o objeto VSS válido;
        // ponteiros de saída apontam para variáveis locais; `volume` é
        // terminado em NUL.
        unsafe {
            check("InitializeForBackup", (v.initialize_for_backup)(p, null()))?;
            check("SetContext", (v.set_context)(p, VSS_CTX_BACKUP))?;
            check(
                "SetBackupState",
                (v.set_backup_state)(p, false, false, VSS_BT_COPY, false),
            )?;
            wait_async(
                "GatherWriterMetadata",
                (v.gather_writer_metadata)(p, &mut a),
                a,
            )?;
            (v.free_writer_metadata)(p);
            check(
                "StartSnapshotSet",
                (v.start_snapshot_set)(p, &mut self.set_id),
            )?;
            let mut snap = GUID_NULL;
            check(
                "AddToSnapshotSet",
                (v.add_to_snapshot_set)(p, volume.as_ptr(), GUID_NULL, &mut snap),
            )?;
            let mut a: *mut c_void = null_mut();
            wait_async("PrepareForBackup", (v.prepare_for_backup)(p, &mut a), a)?;
            let mut a: *mut c_void = null_mut();
            wait_async("DoSnapshotSet", (v.do_snapshot_set)(p, &mut a), a)?;
            let mut prop: VssSnapshotProp = std::mem::zeroed();
            check(
                "GetSnapshotProperties",
                (v.get_snapshot_properties)(p, snap, &mut prop),
            )?;
            if !prop.snapshot_device_object.is_null() {
                self.device = os_from_ptr(prop.snapshot_device_object);
            }
            VssFreeSnapshotPropertiesInternal(&mut prop);
        }
        if self.device.is_empty() {
            return Err(VssError::Failed {
                step: "GetSnapshotProperties",
                code: 0,
            });
        }
        self.problems = self.writer_status()?;
        Ok(())
    }

    /// Writers com falha neste momento.
    fn writer_status(&self) -> Result<Vec<WriterProblem>, VssError> {
        let p = self.comp.0;
        let v = self.comp.vtbl();
        let mut out = Vec::new();
        let mut a: *mut c_void = null_mut();
        // SAFETY: como em `run`; cada nome (BSTR) é liberado uma vez.
        unsafe {
            wait_async("GatherWriterStatus", (v.gather_writer_status)(p, &mut a), a)?;
            let mut n = 0u32;
            let counted = check(
                "GetWriterStatusCount",
                (v.get_writer_status_count)(p, &mut n),
            );
            if let Err(e) = counted {
                (v.free_writer_status)(p);
                return Err(e);
            }
            for i in 0..n {
                let (mut inst, mut id) = (GUID_NULL, GUID_NULL);
                let mut name: BSTR = null();
                let (mut state, mut hr) = (0i32, 0 as HRESULT);
                let got =
                    (v.get_writer_status)(p, i, &mut inst, &mut id, &mut name, &mut state, &mut hr);
                if got < 0 {
                    // Nunca descartado em silêncio: vira aviso.
                    out.push(WriterProblem {
                        writer: format!("(writer {i}: estado ilegível)"),
                        state: "estado ilegível",
                        code: got,
                    });
                    continue;
                }
                let writer = if name.is_null() {
                    "(sem nome)".to_owned()
                } else {
                    let s = crate::wide::from_wide_ptr(name);
                    SysFreeString(name);
                    s
                };
                if state >= VSS_WS_FAILED_AT_IDENTIFY || hr < 0 {
                    out.push(WriterProblem {
                        writer,
                        state: state_text(state),
                        code: hr,
                    });
                }
            }
            (v.free_writer_status)(p);
        }
        Ok(out)
    }

    /// Caminho, dentro da cópia, de um caminho do volume original.
    /// `None` se o caminho é de outro volume (inclusive um volume montado
    /// numa pasta deste) ou não pode ser resolvido.
    pub fn path_for(&self, path: &Path) -> Option<PathBuf> {
        let real = std::fs::canonicalize(path).ok()?;
        if volume_of(&real).ok()?.0 != self.mount {
            return None;
        }
        let rel = real.strip_prefix(&self.mount).ok()?;
        let mut s = self.device.clone();
        s.push("\\");
        s.push(rel.as_os_str());
        Some(PathBuf::from(s))
    }

    /// A cópia ainda existe? O Windows apaga cópias de sombra quando falta
    /// espaço para as diferenças; a leitura feita depois disso não vale.
    pub fn still_exists(&self) -> bool {
        let mut root = self.device.clone();
        root.push("\\");
        std::fs::metadata(PathBuf::from(root)).is_ok_and(|m| m.is_dir())
    }

    /// Teste: apaga a cópia agora, como o Windows faz quando falta espaço.
    /// Só a própria cópia deste objeto (o conjunto criado por ele).
    fn delete_now(&self) {
        let p = self.comp.0;
        let v = self.comp.vtbl();
        let (mut deleted, mut failed) = (0i32, GUID_NULL);
        // SAFETY: como em `run`.
        let hr = unsafe {
            (v.delete_snapshots)(
                p,
                self.set_id,
                VSS_OBJECT_SNAPSHOT_SET,
                1,
                &mut deleted,
                &mut failed,
            )
        };
        assert!(
            hr >= 0 && deleted == 1,
            "DeleteSnapshots: 0x{:08X}, {deleted}",
            hr as u32
        );
    }

    /// Writers que relataram falha ao criar a cópia.
    pub fn writer_problems(&self) -> &[WriterProblem] {
        &self.problems
    }

    /// Avisa os writers que o backup terminou e apaga a cópia. Devolve
    /// todos os writers com falha (na criação e na conclusão).
    pub fn finish(mut self) -> Vec<WriterProblem> {
        let p = self.comp.0;
        let v = self.comp.vtbl();
        let mut a: *mut c_void = null_mut();
        // SAFETY: como em `run`.
        let done = unsafe { wait_async("BackupComplete", (v.backup_complete)(p, &mut a), a) };
        self.finished = true;
        let mut problems = std::mem::take(&mut self.problems);
        match done.and_then(|()| self.writer_status()) {
            Ok(now) => {
                for w in now {
                    if !problems.contains(&w) {
                        problems.push(w);
                    }
                }
            }
            Err(e) => problems.push(WriterProblem {
                writer: "VSS".to_owned(),
                state: match e {
                    VssError::Failed { .. } => "falhou ao concluir o backup",
                    ref other => other.code(),
                },
                code: match e {
                    VssError::Failed { code, .. } => code,
                    _ => 0,
                },
            }),
        }
        problems
    }
}

impl Drop for ShadowCopy {
    fn drop(&mut self) {
        let p = self.comp.0;
        let v = self.comp.vtbl();
        // SAFETY: como em `run`; resultados ignorados de propósito (a cópia
        // é não persistente: o Windows a apaga ao liberar o objeto de
        // qualquer jeito).
        unsafe {
            if !self.finished {
                (v.abort_backup)(p);
            }
            if !is_null(&self.set_id) {
                let mut deleted = 0i32;
                let mut failed = GUID_NULL;
                (v.delete_snapshots)(
                    p,
                    self.set_id,
                    VSS_OBJECT_SNAPSHOT_SET,
                    1,
                    &mut deleted,
                    &mut failed,
                );
            }
        }
    }
}

/// Apoio aos testes (deste e de outros crates). Não é API do aplicativo.
#[doc(hidden)]
pub mod test_support {
    use std::time::Duration;

    /// `true` se o teste pode criar cópia de sombra (processo elevado).
    /// Sem administrador: avisa no stderr e devolve `false`, a menos que
    /// `PANDA_REQUIRE_ADMIN_TESTS` esteja definida (CI) — aí falha, para
    /// um teste de VSS nunca passar sem rodar.
    pub fn admin_or_skip(test: &str) -> bool {
        if super::is_elevated() {
            return true;
        }
        assert!(
            std::env::var_os("PANDA_REQUIRE_ADMIN_TESTS").is_none(),
            "{test}: exige administrador e PANDA_REQUIRE_ADMIN_TESTS está definida"
        );
        eprintln!("{test}: sem administrador; cópia de sombra não testada aqui (roda no CI)");
        false
    }

    /// Uma cópia de sombra por vez entre testes e processos (o Windows
    /// recusa duas criações simultâneas com `VSS_E_SNAPSHOT_SET_IN_PROGRESS`).
    /// Apaga a cópia agora, como o Windows faz quando falta espaço para as
    /// diferenças. Só a cópia criada por `sc`.
    pub fn delete_now(sc: &super::ShadowCopy) {
        sc.delete_now();
    }

    pub fn serial() -> crate::lock::FileLock {
        let path = std::env::temp_dir().join("panda-backup-testes-vss.lock");
        match crate::lock::acquire(&path, Duration::from_secs(15 * 60)) {
            Ok(l) => l,
            Err(e) => panic!("trava dos testes de VSS: {e}"),
        }
    }
}

#[cfg(test)]
mod tests;
