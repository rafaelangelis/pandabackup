//! Permissões de uma árvore inteira **sem seguir links** (revisão de
//! segurança da Fase 13c).
//!
//! Substitui `TreeSetNamedSecurityInfoW`, que trabalha por nome e segue
//! junções: um programa do usuário podia trocar a pasta de um repositório
//! por uma junção para `C:\Windows\System32` e, na adoção (feita como
//! administrador) ou na devolução (dono = usuário), as permissões iam
//! parar lá. Aqui:
//!
//! - o topo é aberto sem seguir links e recusado se for um link (junção,
//!   link simbólico, ponto de montagem) ou se o caminho final do que foi
//!   aberto não for o pedido (link num ancestral, unidade `subst`);
//! - cada pasta fica aberta **sem compartilhar exclusão** enquanto é
//!   percorrida: ninguém a renomeia nem a troca no meio, e os nomes
//!   abaixo dela sempre levam ao que foi conferido;
//! - a segurança é gravada pelo handle (`SetKernelObjectSecurity`, sem a
//!   propagação automática por nome); os filhos recebem as entradas
//!   herdadas calculadas aqui, como o Windows faria;
//! - links dentro da árvore recebem a segurança no **próprio link** e
//!   nunca são seguidos; arquivos com mais de um nome (hard link) não são
//!   tocados: mudar a segurança deles mudaria a de outro caminho.
#![allow(unsafe_code)]

use crate::FsError;
use crate::reparse::{FILE_ATTRIBUTE_REPARSE_POINT, is_name_surrogate};
use crate::token::Sid;
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, GetLastError, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SetKernelObjectSecurity,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_TAG_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FileAttributeTagInfo, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetLongPathNameW, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};

/// Compartilhamento das pastas abertas: leitura e escrita, **sem**
/// exclusão (ninguém renomeia nem apaga enquanto a árvore é percorrida).
const SHARE_NO_DELETE: u32 = 0x1 | 0x2;
/// Arquivos: tudo (não precisam ficar presos; só a pasta acima).
const SHARE_ALL: u32 = 0x7;

/// O que a operação fez e o que deixou de fora de propósito.
#[derive(Debug, Default)]
pub struct TreeReport {
    /// Objetos (pastas, arquivos e links) com a segurança nova.
    pub objects: u64,
    /// Links (junção, link simbólico, ponto de montagem) dentro da árvore:
    /// a segurança foi gravada no próprio link; o destino não foi tocado.
    pub links: Vec<PathBuf>,
    /// Arquivos com mais de um nome (hard link): **não** tocados.
    pub hard_links: Vec<PathBuf>,
}

/// Descritor de segurança alocado pelo sistema.
struct Desc(PSECURITY_DESCRIPTOR);

impl Drop for Desc {
    fn drop(&mut self) {
        // SAFETY: memória do LocalAlloc do sistema, liberada uma vez.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

fn descriptor(sddl: &str) -> Result<Desc, FsError> {
    let w = crate::wide::os_to_wide(std::ffi::OsStr::new(sddl))?;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: texto terminado em NUL; `sd` recebe LocalAlloc.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w.as_ptr(),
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
    Ok(Desc(sd))
}

/// Entradas que um filho herda de uma DACL `D:P(...)`: o que o Windows
/// gravaria ao propagar. Pasta: entradas com CI (e as só com OI, como
/// "só herdar"); arquivo: entradas com OI. Recusa o que não sabe
/// calcular (IO, NP, partes além da DACL), em vez de errar em silêncio.
pub(crate) fn child_sddl(sddl: &str, dir: bool) -> Result<String, FsError> {
    let bad = || FsError::InvalidPath("SDDL fora do formato D:P(...) esperado");
    let rest = sddl.strip_prefix("D:").ok_or_else(bad)?;
    let start = rest.find('(').ok_or_else(bad)?;
    if rest[..start]
        .chars()
        .any(|c| !matches!(c, 'P' | 'A' | 'I' | 'R'))
    {
        return Err(bad());
    }
    let mut out = String::from("D:AI");
    for ace in rest[start..].split_inclusive(')') {
        let inner = ace
            .strip_prefix('(')
            .and_then(|a| a.strip_suffix(')'))
            .ok_or_else(bad)?;
        let f: Vec<&str> = inner.split(';').collect();
        let [kind, flags, rights, obj, inh, sid] = f[..] else {
            return Err(bad());
        };
        let mut rest_flags = flags.to_owned();
        let oi = rest_flags.contains("OI");
        let ci = rest_flags.contains("CI");
        rest_flags = rest_flags.replace("OI", "").replace("CI", "");
        if !rest_flags.is_empty() {
            return Err(bad());
        }
        let new = match (dir, oi, ci) {
            (true, oi, true) => format!("{}CIID", if oi { "OI" } else { "" }),
            (true, true, false) => "OIIOID".to_owned(),
            (false, true, _) => "ID".to_owned(),
            _ => continue,
        };
        out.push_str(&format!("({kind};{new};{rights};{obj};{inh};{sid})"));
    }
    Ok(out)
}

fn open(path: &Path, access: u32, share: u32) -> Result<File, FsError> {
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| FsError::io("abrir para trocar as permissões", e))
}

/// Atributos e tag de reparse do que foi aberto (não do nome).
fn attribute_tag(f: &File) -> Result<(u32, u32), FsError> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: handle válido enquanto `f` vive; buffer = a estrutura
    // pedida, com o tamanho dela.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            u32::try_from(size_of::<FILE_ATTRIBUTE_TAG_INFO>()).unwrap_or(u32::MAX),
        )
    };
    if ok == 0 {
        return Err(FsError::last_win32("GetFileInformationByHandleEx"));
    }
    Ok((info.FileAttributes, info.ReparseTag))
}

fn link_count(f: &File) -> Result<u32, FsError> {
    // SAFETY: estrutura de inteiros; zerada é válida.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: handle válido; ponteiro para a estrutura pedida.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err(FsError::last_win32("GetFileInformationByHandle"));
    }
    Ok(info.nNumberOfLinks)
}

/// Caminho final do que foi aberto (links resolvidos), na forma `\\?\`.
fn final_path(f: &File) -> Result<PathBuf, FsError> {
    let mut buf = vec![0u16; 512];
    loop {
        let cap = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: handle válido; buffer com `cap` posições.
        let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle(), buf.as_mut_ptr(), cap, 0) };
        if n == 0 {
            return Err(FsError::last_win32("GetFinalPathNameByHandleW"));
        }
        let n = n as usize;
        if n < buf.len() {
            buf.truncate(n);
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf)));
        }
        buf.resize(n + 1, 0);
    }
}

/// Caminho pedido com os nomes longos (sem resolver links), para comparar
/// com o caminho final.
fn long_path(path: &Path) -> Result<PathBuf, FsError> {
    let abs = std::path::absolute(path).map_err(|e| FsError::io("normalizar caminho", e))?;
    let w = crate::wide::path_to_wide(&abs)?;
    let mut buf = vec![0u16; 512];
    loop {
        let cap = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: entrada terminada em NUL; saída com `cap` posições.
        let n = unsafe { GetLongPathNameW(w.as_ptr(), buf.as_mut_ptr(), cap) };
        if n == 0 {
            return Err(FsError::last_win32("GetLongPathNameW"));
        }
        let n = n as usize;
        if n < buf.len() {
            buf.truncate(n);
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf)));
        }
        buf.resize(n + 1, 0);
    }
}

/// Forma comparável: sem `\\?\` (ou `\\?\UNC\` → `\\`), sem barra no fim,
/// em maiúsculas (o NTFS não diferencia).
fn comparable(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else if let Some(r) = s.strip_prefix(r"\\?\") {
        r.to_owned()
    } else {
        s.into_owned()
    };
    s.trim_end_matches('\\').to_uppercase()
}

fn set(f: &File, sd: &Desc, info: u32) -> Result<(), FsError> {
    // SAFETY: handle aberto com WRITE_DAC (e WRITE_OWNER se o dono vai);
    // descritor válido enquanto `sd` vive.
    if unsafe { SetKernelObjectSecurity(f.as_raw_handle(), info, sd.0) } == 0 {
        return Err(FsError::last_win32("SetKernelObjectSecurity"));
    }
    Ok(())
}

/// Aplica `sddl` (DACL protegida, `D:P(...)`) a `path` e as entradas
/// herdadas a tudo abaixo dele, e o dono, se dado, a tudo. Nunca segue
/// links (ver o topo do módulo). Recusa (`FsError::ReparsePoint`) um topo
/// que seja link ou cujo caminho passe por um link.
pub fn apply_tree(path: &Path, sddl: &str, owner: Option<&Sid>) -> Result<TreeReport, FsError> {
    let owner_part = owner
        .map(|o| format!("O:{}", o.to_text()))
        .unwrap_or_default();
    let top_sd = descriptor(&format!("{owner_part}{sddl}"))?;
    let dir_sd = descriptor(&format!("{owner_part}{}", child_sddl(sddl, true)?))?;
    let file_sd = descriptor(&format!("{owner_part}{}", child_sddl(sddl, false)?))?;
    let info = DACL_SECURITY_INFORMATION
        | if owner.is_some() {
            OWNER_SECURITY_INFORMATION
        } else {
            0
        };
    let access = READ_CONTROL
        | WRITE_DAC
        | FILE_READ_ATTRIBUTES
        | if owner.is_some() { WRITE_OWNER } else { 0 };

    // Listar exige o direito na pasta; se o topo for arquivo, o pedido de
    // listagem falharia: abre sem ele primeiro para saber o tipo.
    let top = open(path, access, SHARE_NO_DELETE)?;
    let (attrs, tag) = attribute_tag(&top)?;
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && is_name_surrogate(tag) {
        return Err(FsError::ReparsePoint);
    }
    let real = final_path(&top)?;
    if comparable(&real) != comparable(&long_path(path)?) {
        // Um ancestral é link (ou unidade `subst`): o que foi aberto não
        // está onde o caminho diz.
        return Err(FsError::ReparsePoint);
    }
    let mut report = TreeReport::default();
    set(&top, &top_sd, info)?;
    report.objects += 1;
    if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Ok(report);
    }
    // Mesmo objeto (o topo está aberto sem compartilhar exclusão), agora
    // com o direito de listar.
    let top = {
        let again = open(&real, access | FILE_LIST_DIRECTORY, SHARE_NO_DELETE)?;
        if crate::identity::identity_of_file(&again).map_err(|e| FsError::io("identidade", e))?
            != crate::identity::identity_of_file(&top).map_err(|e| FsError::io("identidade", e))?
        {
            return Err(FsError::ReparsePoint);
        }
        again
    };

    // Busca em profundidade com as pastas de cima abertas (sem
    // compartilhar exclusão) até terminar a de baixo. A listagem é feita
    // pelo próprio handle (nada de reabrir pelo nome) e, com o direito de
    // backup ligado, vale também para pastas que só o serviço lê.
    let first = list(&top)?;
    let mut stack: Vec<Open> = vec![(real, top, first.into_iter())];
    while let Some((dir, _, entries)) = stack.last_mut() {
        let Some((name, listed_attrs)) = entries.next() else {
            stack.pop();
            continue;
        };
        let child = dir.join(&name);
        let listed_dir = listed_attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        let h = open(
            &child,
            access | if listed_dir { FILE_LIST_DIRECTORY } else { 0 },
            if listed_dir {
                SHARE_NO_DELETE
            } else {
                SHARE_ALL
            },
        )?;
        let (attrs, tag) = attribute_tag(&h)?;
        let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        let sd = if is_dir { &dir_sd } else { &file_sd };
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && is_name_surrogate(tag) {
            // O próprio link (aberto sem seguir): nunca o destino.
            set(&h, sd, info)?;
            report.objects += 1;
            report.links.push(child);
            continue;
        }
        if !is_dir {
            if link_count(&h)? > 1 {
                report.hard_links.push(child);
                continue;
            }
            set(&h, sd, info)?;
            report.objects += 1;
            continue;
        }
        if !listed_dir {
            // Virou pasta entre a listagem e a abertura: aberta
            // compartilhando exclusão, não dá para garantir o nome.
            return Err(FsError::InvalidPath(
                "a árvore mudou durante a troca de permissões; nada abaixo deste ponto foi tocado",
            ));
        }
        set(&h, sd, info)?;
        report.objects += 1;
        let entries = list(&h)?;
        stack.push((child, h, entries.into_iter()));
    }
    Ok(report)
}

/// Pasta sendo percorrida: caminho, handle (preso) e o que falta dela.
type Open = (PathBuf, File, std::vec::IntoIter<(std::ffi::OsString, u32)>);

/// Nomes e atributos dentro de uma pasta aberta, lidos pelo handle
/// (`FileFullDirectoryInfo`), sem `.` e `..`.
fn list(dir: &File) -> Result<Vec<(std::ffi::OsString, u32)>, FsError> {
    // u64: alinhamento de 8 bytes que a API exige.
    let mut buf = vec![0u64; 8 * 1024];
    let bytes = u32::try_from(buf.len() * 8).unwrap_or(u32::MAX);
    let name_at = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);
    let mut out = Vec::new();
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: handle de pasta válido; buffer com `bytes` bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(dir.as_raw_handle(), class, buf.as_mut_ptr().cast(), bytes)
        };
        if ok == 0 {
            // SAFETY: sem pré-condições.
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_FILES {
                return Ok(out);
            }
            return Err(FsError::Win32 {
                op: "GetFileInformationByHandleEx(FileFullDirectoryInfo)",
                code,
            });
        }
        class = FileFullDirectoryInfo;
        let base: *const u8 = buf.as_ptr().cast();
        let total = buf.len() * 8;
        let mut off = 0usize;
        loop {
            if off + name_at > total {
                return Err(FsError::InvalidPath("listagem da pasta inconsistente"));
            }
            // SAFETY: `off + name_at` está dentro do buffer (conferido);
            // leitura sem exigir alinhamento.
            let e: FILE_FULL_DIR_INFO =
                unsafe { std::ptr::read_unaligned(base.add(off).cast::<FILE_FULL_DIR_INFO>()) };
            let len = e.FileNameLength as usize;
            if off + name_at + len > total || !len.is_multiple_of(2) {
                return Err(FsError::InvalidPath("listagem da pasta inconsistente"));
            }
            let mut units = vec![0u16; len / 2];
            // SAFETY: `len` bytes dentro do buffer (conferido); destino com
            // o mesmo tamanho; regiões distintas.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    base.add(off + name_at),
                    units.as_mut_ptr().cast::<u8>(),
                    len,
                );
            }
            if units != [0x2E] && units != [0x2E, 0x2E] {
                out.push((std::ffi::OsString::from_wide(&units), e.FileAttributes));
            }
            if e.NextEntryOffset == 0 {
                break;
            }
            off += e.NextEntryOffset as usize;
        }
    }
}

/// SID (ou apelido SDDL) do dono num texto `O:...G:...D:...`.
fn owner_in_sddl(sddl: &str) -> Option<&str> {
    let rest = sddl.strip_prefix("O:")?;
    let end = rest.find(':').map_or(rest.len(), |i| i.saturating_sub(1));
    Some(&rest[..end])
}

/// Donos aceitos para uma pasta do sistema: Administradores, SYSTEM,
/// TrustedInstaller e o próprio usuário deste processo (o administrador
/// que instala, quando a política dá a ele a posse do que cria).
fn trusted_owner(owner: &str, me: &str) -> bool {
    matches!(owner, "BA" | "SY" | "S-1-5-32-544" | "S-1-5-18")
        || owner == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
        || owner == me
}

/// `Some(dono)` se `path` (sem seguir links) pertence a alguém que não é
/// administrador: uma pasta em `%ProgramData%` criada antes por um
/// usuário comum continua dele (e com ela o direito de mudar as
/// permissões), mesmo depois de o instalador aplicar as próprias.
pub fn foreign_owner(path: &Path) -> Result<Option<String>, FsError> {
    let f = crate::ntfs::open_for_metadata(path).map_err(|e| FsError::io("abrir pasta", e))?;
    let sddl = crate::ntfs::security_sddl(&f).map_err(|e| FsError::io("ler o dono", e))?;
    let owner = owner_in_sddl(&sddl)
        .ok_or(FsError::InvalidPath("pasta sem dono legível"))?
        .to_owned();
    let me = crate::token::process_token()?.user()?.to_text();
    Ok((!trusted_owner(&owner, &me)).then_some(owner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn me() -> String {
        crate::token::process_token()
            .unwrap()
            .user()
            .unwrap()
            .to_text()
    }

    fn sddl() -> String {
        format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{})", me())
    }

    fn junction(link: &Path, target: &Path) {
        let out = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J falhou");
    }

    fn dacl(p: &Path) -> String {
        crate::acl::dacl_sddl(p).unwrap()
    }

    #[test]
    fn inherited_entries_like_windows_computes_them() {
        let s = "D:P(A;OICI;FA;;;SY)(A;CI;0x1200a9;;;BU)(A;OI;FR;;;WD)";
        assert_eq!(
            child_sddl(s, true).unwrap(),
            "D:AI(A;OICIID;FA;;;SY)(A;CIID;0x1200a9;;;BU)(A;OIIOID;FR;;;WD)"
        );
        assert_eq!(
            child_sddl(s, false).unwrap(),
            "D:AI(A;ID;FA;;;SY)(A;ID;FR;;;WD)"
        );
        // Sem herança: nada passa para baixo.
        assert_eq!(child_sddl("D:P(A;;FA;;;SY)", true).unwrap(), "D:AI");
        for bad in [
            "O:SYD:P(A;OICI;FA;;;SY)",
            "D:P(A;OICINP;FA;;;SY)",
            "D:P(A;OICI;FA;;SY)",
            "S:P",
        ] {
            assert!(child_sddl(bad, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_tree_gets_the_protected_top_and_inherited_children() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path().join("repo");
        std::fs::create_dir_all(top.join("objetos").join("ab")).unwrap();
        std::fs::write(top.join("objetos").join("ab").join("x"), b"x").unwrap();
        let r = apply_tree(&top, &sddl(), None).unwrap();
        assert!(r.links.is_empty() && r.hard_links.is_empty());
        assert_eq!(r.objects, 4, "topo, objetos, ab, x");
        let t = dacl(&top);
        assert!(t.starts_with("D:P"), "{t}");
        let sub = dacl(&top.join("objetos").join("ab"));
        assert!(
            sub.contains("(A;OICIID;FA;;;SY)") && !sub.starts_with("D:P"),
            "{sub}"
        );
        let f = dacl(&top.join("objetos").join("ab").join("x"));
        assert!(f.contains("(A;ID;FA;;;SY)"), "{f}");
    }

    #[test]
    fn a_junction_at_the_top_is_refused_and_its_target_is_not_touched() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("sistema");
        std::fs::create_dir(&target).unwrap();
        let before = dacl(&target);
        let link = d.path().join("repo");
        junction(&link, &target);
        assert!(matches!(
            apply_tree(&link, &sddl(), None),
            Err(FsError::ReparsePoint)
        ));
        assert_eq!(dacl(&target), before);
    }

    #[test]
    fn a_junction_in_a_parent_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir_all(real.join("repo")).unwrap();
        let before = dacl(&real.join("repo"));
        let link = d.path().join("atalho");
        junction(&link, &real);
        assert!(matches!(
            apply_tree(&link.join("repo"), &sddl(), None),
            Err(FsError::ReparsePoint)
        ));
        assert_eq!(dacl(&real.join("repo")), before);
    }

    #[test]
    fn links_inside_are_never_followed() {
        let d = tempfile::tempdir().unwrap();
        let outside = d.path().join("fora");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("arquivo"), b"x").unwrap();
        let outside_file = d.path().join("fora.txt");
        std::fs::write(&outside_file, b"x").unwrap();
        let (dir_before, inner_before, file_before) = (
            dacl(&outside),
            dacl(&outside.join("arquivo")),
            dacl(&outside_file),
        );
        let top = d.path().join("repo");
        std::fs::create_dir(&top).unwrap();
        junction(&top.join("atalho"), &outside);
        crate::ntfs::create_hard_link(&top.join("ligado"), &outside_file).unwrap();
        let r = apply_tree(&top, &sddl(), None).unwrap();
        // Caminhos na forma final (`\\?\`, nomes longos; o TEMP do
        // runner tem nome curto): comparados pelo último nome.
        let names = |v: &[PathBuf]| {
            v.iter()
                .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&r.links), [Some("atalho".to_owned())]);
        assert_eq!(names(&r.hard_links), [Some("ligado".to_owned())]);
        assert_eq!(dacl(&outside), dir_before);
        assert_eq!(dacl(&outside.join("arquivo")), inner_before);
        assert_eq!(dacl(&outside_file), file_before);
        // O próprio link recebeu a segurança.
        assert!(dacl(&top.join("atalho")).contains("(A;OICIID;FA;;;SY)"));
    }

    #[test]
    fn owners_of_system_folders() {
        assert_eq!(owner_in_sddl("O:BAG:SYD:P(A;;FA;;;SY)"), Some("BA"));
        assert_eq!(
            owner_in_sddl("O:S-1-5-21-1-2-3-1001G:S-1-5-21-1-2-3-513D:(A;;FA;;;SY)"),
            Some("S-1-5-21-1-2-3-1001")
        );
        assert_eq!(owner_in_sddl("O:SY"), Some("SY"));
        assert_eq!(owner_in_sddl("G:SYD:"), None);
        assert!(trusted_owner("BA", "S-1-5-21-9"));
        assert!(trusted_owner("SY", "S-1-5-21-9"));
        assert!(trusted_owner("S-1-5-21-9", "S-1-5-21-9"));
        assert!(!trusted_owner("S-1-5-21-1-2-3-1001", "S-1-5-21-9"));
        assert!(!trusted_owner("BU", "S-1-5-21-9"));
        // Pasta criada por este processo: dono = este usuário (aceito).
        let d = tempfile::tempdir().unwrap();
        assert_eq!(foreign_owner(d.path()).unwrap(), None);
    }

    #[test]
    fn a_single_file_works_too() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let s = format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", me());
        let r = apply_tree(&f, &s, None).unwrap();
        assert_eq!(r.objects, 1);
        assert!(dacl(&f).starts_with("D:P"));
    }

    #[test]
    fn paths_compare_without_prefix_case_or_trailing_slash() {
        assert_eq!(
            comparable(Path::new(r"\\?\C:\Dados\Repo")),
            comparable(Path::new(r"c:\dados\repo\"))
        );
        assert_eq!(
            comparable(Path::new(r"\\?\UNC\srv\x\r")),
            comparable(Path::new(r"\\SRV\X\R"))
        );
    }
}
