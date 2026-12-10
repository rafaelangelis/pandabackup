//! Leitura do USN Journal do NTFS (Fase "USN + R24", parte B, ADR-033).
//!
//! O journal é um registro, mantido pelo próprio Windows, de tudo o que
//! muda num volume. Aqui ele só é **lido**, sem administrador, por
//! `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` (Windows 10 1709+) num handle da
//! própria pasta monitorada. Nesse modo os registros vêm sem nomes: só o ID
//! do arquivo, o ID da pasta-mãe, o motivo e os atributos. Quem lê liga os
//! IDs aos caminhos pelo snapshot anterior (ver `panda-engine`).
//!
//! Este módulo **nunca** cria, altera ou apaga o journal: volume sem
//! journal ativo (FAT, pendrive, pasta de rede, journal desligado) é
//! [`Journal::Absent`] e quem chama faz a conferência completa.

use crate::FsError;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1,
};

/// Atributo "pasta" no registro.
pub const ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Tamanho do buffer de leitura (vários milhares de registros por chamada).
const READ_BUFFER: usize = 256 * 1024;

const ERROR_INVALID_FUNCTION: i32 = 1;
const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_INVALID_PARAMETER: i32 = 87;
const ERROR_JOURNAL_DELETE_IN_PROGRESS: i32 = 1178;
const ERROR_JOURNAL_NOT_ACTIVE: i32 = 1179;
const ERROR_JOURNAL_ENTRY_DELETED: i32 = 1181;

/// Estado do journal do volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalInfo {
    /// Muda quando o journal é apagado e criado de novo: posições antigas
    /// deixam de valer.
    pub journal_id: u64,
    /// Primeiro registro ainda guardado (os anteriores foram descartados
    /// pelo limite de tamanho do journal).
    pub first_usn: i64,
    /// Posição do próximo registro (o "agora").
    pub next_usn: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Journal {
    Active(JournalInfo),
    /// Sem journal utilizável; o texto é um código estável do motivo.
    Absent(&'static str),
}

/// Um registro do journal (sem nome: leitura sem administrador).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub file_id: u128,
    pub parent_id: u128,
    pub usn: i64,
    /// Máscara `USN_REASON_*`.
    pub reason: u32,
    pub attributes: u32,
}

impl Change {
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTRIBUTE_DIRECTORY != 0
    }
}

/// Como uma leitura terminou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadEnd {
    /// Tudo até `until` foi entregue.
    Done,
    /// A posição de partida já foi descartada pelo Windows: há mudanças
    /// que não podem mais ser lidas.
    RecordsLost,
    /// O journal foi apagado, desligado ou recriado.
    JournalGone(&'static str),
    /// Mais registros que o limite pedido.
    TooMany,
}

fn open_dir(dir: &Path) -> Result<std::fs::File, FsError> {
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .map_err(|e| FsError::io("abrir pasta para ler o journal", e))
}

fn absent_reason(code: i32) -> Option<&'static str> {
    match code {
        ERROR_JOURNAL_NOT_ACTIVE => Some("journal_not_active"),
        ERROR_JOURNAL_DELETE_IN_PROGRESS => Some("journal_being_deleted"),
        ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER => {
            Some("not_supported")
        }
        _ => None,
    }
}

/// Estado do journal do volume onde fica `dir`. Só lê.
pub fn query(dir: &Path) -> Result<Journal, FsError> {
    let file = open_dir(dir)?;
    let mut out = [0u8; 80];
    let mut got = 0u32;
    // SAFETY: handle válido enquanto `file` vive; sem entrada; saída é um
    // buffer local com o tamanho informado.
    #[allow(unsafe_code)]
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_QUERY_USN_JOURNAL,
            std::ptr::null(),
            0,
            out.as_mut_ptr().cast(),
            out.len() as u32,
            &raw mut got,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        return match e.raw_os_error().and_then(absent_reason) {
            Some(r) => Ok(Journal::Absent(r)),
            None => Err(FsError::io("consultar o journal", e)),
        };
    }
    // USN_JOURNAL_DATA_V0: UsnJournalID, FirstUsn, NextUsn, ...
    if got < 24 {
        return Ok(Journal::Absent("short_answer"));
    }
    Ok(Journal::Active(JournalInfo {
        journal_id: u64_at(&out, 0),
        first_usn: i64_at(&out, 8),
        next_usn: i64_at(&out, 16),
    }))
}

/// Lê os registros de `start` até `until` (exclusive), na ordem, entregando
/// cada um a `sink`. `start` precisa ser uma posição devolvida pelo próprio
/// Windows (início de registro). Para em `max` registros.
pub fn read(
    dir: &Path,
    journal_id: u64,
    start: i64,
    until: i64,
    max: u64,
    sink: &mut dyn FnMut(Change),
) -> Result<ReadEnd, FsError> {
    let file = open_dir(dir)?;
    let mut buf = vec![0u8; READ_BUFFER];
    let mut next = start;
    let mut count = 0u64;
    while next < until {
        let input = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: next,
            ReasonMask: u32::MAX,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: journal_id,
            MinMajorVersion: 2,
            MaxMajorVersion: 3,
        };
        let mut got = 0u32;
        // SAFETY: handle válido; entrada é a estrutura documentada, com o
        // tamanho dela; saída é `buf`, com o tamanho dele.
        #[allow(unsafe_code)]
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                (&raw const input).cast(),
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &raw mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(ERROR_JOURNAL_ENTRY_DELETED) => Ok(ReadEnd::RecordsLost),
                Some(ERROR_JOURNAL_NOT_ACTIVE) => Ok(ReadEnd::JournalGone("journal_not_active")),
                Some(ERROR_JOURNAL_DELETE_IN_PROGRESS) => {
                    Ok(ReadEnd::JournalGone("journal_being_deleted"))
                }
                _ => Err(FsError::io("ler o journal", e)),
            };
        }
        let got = got as usize;
        if got < 8 {
            return Err(FsError::InvalidPath("resposta do journal curta demais"));
        }
        let after = i64_at(&buf, 0);
        let records = parse_records(&buf[8..got])?;
        if records.is_empty() {
            // Nada novo depois de `next` (o fim do journal).
            if after <= next {
                break;
            }
            next = after;
            continue;
        }
        for c in records {
            if c.usn >= until {
                return Ok(ReadEnd::Done);
            }
            count += 1;
            if count > max {
                return Ok(ReadEnd::TooMany);
            }
            sink(c);
        }
        if after <= next {
            return Err(FsError::InvalidPath("o journal não avançou"));
        }
        next = after;
    }
    Ok(ReadEnd::Done)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut x = [0u8; 4];
    x.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(x)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut x = [0u8; 8];
    x.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(x)
}

fn i64_at(b: &[u8], at: usize) -> i64 {
    u64_at(b, at).cast_signed()
}

fn u128_at(b: &[u8], at: usize) -> u128 {
    let mut x = [0u8; 16];
    x.copy_from_slice(&b[at..at + 16]);
    u128::from_le_bytes(x)
}

/// Registros V2 e V3 de um bloco devolvido pelo Windows. Registro com
/// tamanho impossível = erro (nunca uma leitura parcial em silêncio).
/// Porta para o fuzzing (crate `panda-fuzz`): lê um buffer de registros
/// como a leitura do journal faria; devolve quantos foram aceitos.
#[doc(hidden)]
pub fn fuzz_parse_records(b: &[u8]) -> usize {
    parse_records(b).map_or(0, |v| v.len())
}

pub(crate) fn parse_records(mut b: &[u8]) -> Result<Vec<Change>, FsError> {
    let bad = || FsError::InvalidPath("registro do journal malformado");
    let mut out = Vec::new();
    while !b.is_empty() {
        if b.len() < 8 {
            return Err(bad());
        }
        let len = u32_at(b, 0) as usize;
        if len < 8 || len > b.len() {
            return Err(bad());
        }
        let rec = &b[..len];
        let change = match u16_at(rec, 4) {
            2 if len >= 60 => Change {
                file_id: u128::from(u64_at(rec, 8)),
                parent_id: u128::from(u64_at(rec, 16)),
                usn: i64_at(rec, 24),
                reason: u32_at(rec, 40),
                attributes: u32_at(rec, 52),
            },
            3 if len >= 76 => Change {
                file_id: u128_at(rec, 8),
                parent_id: u128_at(rec, 24),
                usn: i64_at(rec, 40),
                reason: u32_at(rec, 56),
                attributes: u32_at(rec, 68),
            },
            _ => return Err(bad()),
        };
        out.push(change);
        b = &b[len..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::identity::identity_of;

    fn v2(file: u64, parent: u64, usn: i64, reason: u32, attrs: u32) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0..4].copy_from_slice(&64u32.to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&file.to_le_bytes());
        r[16..24].copy_from_slice(&parent.to_le_bytes());
        r[24..32].copy_from_slice(&usn.to_le_bytes());
        r[40..44].copy_from_slice(&reason.to_le_bytes());
        r[52..56].copy_from_slice(&attrs.to_le_bytes());
        r
    }

    fn v3(file: u128, parent: u128, usn: i64, reason: u32, attrs: u32) -> Vec<u8> {
        let mut r = vec![0u8; 80];
        r[0..4].copy_from_slice(&80u32.to_le_bytes());
        r[4..6].copy_from_slice(&3u16.to_le_bytes());
        r[8..24].copy_from_slice(&file.to_le_bytes());
        r[24..40].copy_from_slice(&parent.to_le_bytes());
        r[40..48].copy_from_slice(&usn.to_le_bytes());
        r[56..60].copy_from_slice(&reason.to_le_bytes());
        r[68..72].copy_from_slice(&attrs.to_le_bytes());
        r
    }

    #[test]
    fn records_of_both_versions_are_parsed_and_garbage_is_refused() {
        let mut b = v2(7, 5, 100, 0x100, 0x20);
        b.extend(v3(9 << 70, 5, 164, 0x200, 0x10));
        let got = parse_records(&b).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            Change {
                file_id: 7,
                parent_id: 5,
                usn: 100,
                reason: 0x100,
                attributes: 0x20
            }
        );
        assert_eq!(got[1].file_id, 9 << 70);
        assert!(got[1].is_dir() && !got[0].is_dir());
        // Tamanho maior que o bloco, versão desconhecida, sobra curta.
        let mut long = v2(1, 1, 1, 0, 0);
        long[0..4].copy_from_slice(&999u32.to_le_bytes());
        assert!(parse_records(&long).is_err());
        let mut v9 = v2(1, 1, 1, 0, 0);
        v9[4] = 9;
        assert!(parse_records(&v9).is_err());
        assert!(parse_records(&[1, 2, 3]).is_err());
        assert!(parse_records(&[]).unwrap().is_empty());
    }

    /// Na máquina de testes (NTFS com journal, padrão do Windows): um
    /// arquivo criado numa pasta aparece no journal com o ID dele e o da
    /// pasta, sem administrador.
    #[test]
    fn a_new_file_shows_up_with_its_id_and_its_folders_id() {
        let dir = tempfile::tempdir().unwrap();
        let info = match query(dir.path()).unwrap() {
            Journal::Active(i) => i,
            Journal::Absent(r) => {
                eprintln!("volume sem journal ({r}); teste não se aplica");
                return;
            }
        };
        let f = dir.path().join("novo.txt");
        std::fs::write(&f, b"x").unwrap();
        let file_id = identity_of(&f).unwrap().file_id;
        let dir_id = identity_of(dir.path()).unwrap().file_id;
        let Journal::Active(now) = query(dir.path()).unwrap() else {
            panic!("journal sumiu");
        };
        assert_eq!(now.journal_id, info.journal_id);
        assert!(now.next_usn > info.next_usn);
        let mut seen = Vec::new();
        let end = read(
            dir.path(),
            info.journal_id,
            info.next_usn,
            now.next_usn,
            u64::MAX,
            &mut |c| {
                if c.file_id == file_id {
                    seen.push(c);
                }
            },
        )
        .unwrap();
        assert_eq!(end, ReadEnd::Done);
        assert!(!seen.is_empty(), "registro do arquivo novo não apareceu");
        assert!(seen.iter().all(|c| c.parent_id == dir_id && !c.is_dir()));
        assert!(seen.iter().all(|c| c.usn < now.next_usn));
        // Limite de registros.
        let end = read(
            dir.path(),
            info.journal_id,
            info.next_usn,
            now.next_usn,
            0,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(end, ReadEnd::TooMany);
        // Posição anterior ao que o journal ainda guarda (0 é "do começo"
        // para o Windows; 8 fica antes do primeiro registro guardado).
        if now.first_usn > 8 {
            let end = read(
                dir.path(),
                info.journal_id,
                8,
                now.next_usn,
                u64::MAX,
                &mut |_| {},
            );
            assert!(matches!(end, Ok(ReadEnd::RecordsLost)), "{end:?}");
        }
    }
}
