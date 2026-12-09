#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Testes do VSS. Os que criam cópia de sombra de verdade exigem
//! administrador: sem ele, avisam no stderr e terminam, a menos que
//! `PANDA_REQUIRE_ADMIN_TESTS=1` (CI) — aí falham, para nunca passarem
//! sem rodar.

use super::*;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Variável que transforma um teste no processo auxiliar que segura uma
/// cópia de sombra (ver `killed_process_leaves_no_shadow_copy`).
const CHILD_ENV: &str = "PANDA_VSS_CHILD_DIR";
const CHILD_MARK: &str = "SOMBRA=";

use super::test_support::{admin_or_skip, serial};

#[test]
fn error_codes_map_to_reasons() {
    // Acesso negado depois de conferida a elevação não é "falta de
    // administrador".
    assert_eq!(
        map_hr("x", E_ACCESSDENIED),
        VssError::Failed {
            step: "x",
            code: E_ACCESSDENIED
        }
    );
    assert_eq!(map_hr("x", VSS_E_FLUSH_WRITES_TIMEOUT), VssError::Busy);
    assert_eq!(map_hr("x", VSS_E_HOLD_WRITES_TIMEOUT), VssError::Busy);
    assert_eq!(
        map_hr("x", VSS_E_VOLUME_NOT_SUPPORTED),
        VssError::UnsupportedVolume
    );
    assert_eq!(
        map_hr("x", VSS_E_VOLUME_NOT_SUPPORTED_BY_PROVIDER),
        VssError::UnsupportedVolume
    );
    assert_eq!(map_hr("x", VSS_E_SNAPSHOT_SET_IN_PROGRESS), VssError::Busy);
    assert_eq!(map_hr("x", VSS_E_INSUFFICIENT_STORAGE), VssError::NoSpace);
    assert_eq!(
        map_hr("x", VSS_E_MAXIMUM_NUMBER_OF_SNAPSHOTS_REACHED),
        VssError::NoSpace
    );
    let other = 0x8004_2302_u32 as i32;
    assert_eq!(
        map_hr("DoSnapshotSet", other),
        VssError::Failed {
            step: "DoSnapshotSet",
            code: other
        }
    );
    assert!(check("x", 0).is_ok());
    assert!(check("x", VSS_S_ASYNC_FINISHED).is_ok());
    assert!(check("x", E_ACCESSDENIED).is_err());
    let text = VssError::Failed {
        step: "DoSnapshotSet",
        code: other,
    }
    .to_string();
    assert!(text.contains("0x80042302"), "{text}");
}

#[test]
fn without_admin_nothing_is_attempted() {
    if is_elevated() {
        return; // coberto pelos testes com administrador
    }
    let dir = tempfile::tempdir().unwrap();
    let e = ShadowCopy::create(dir.path()).unwrap_err();
    assert_eq!(e, VssError::NotElevated);
    assert_eq!(e.code(), "vss.not_elevated");
    assert!(e.to_string().contains("administrador"));
}

#[test]
fn volume_of_a_local_folder_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let real = std::fs::canonicalize(dir.path()).unwrap();
    let (mount, name) = volume_of(&real).unwrap();
    assert!(real.starts_with(&mount), "{real:?} / {mount:?}");
    let name = String::from_utf16_lossy(&name[..name.len() - 1]);
    assert!(
        name.starts_with(r"\\?\Volume{") && name.ends_with('\\'),
        "{name}"
    );
}

/// Abre o arquivo sem compartilhar nada, como um banco de dados aberto.
fn lock(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

#[test]
fn locked_file_is_read_from_the_shadow_copy_which_then_disappears() {
    if !admin_or_skip("locked_file_is_read_from_the_shadow_copy") {
        return;
    }
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("banco.db");
    std::fs::write(&file, b"conteudo no instante da copia").unwrap();
    let mut held = lock(&file);
    let err = std::fs::read(&file).unwrap_err();
    assert_eq!(
        err.raw_os_error(),
        Some(32),
        "o arquivo devia estar travado"
    );

    let sc = ShadowCopy::create(dir.path()).unwrap();
    // Escrito depois da cópia: não aparece nela.
    held.write_all(b"DEPOIS").unwrap();
    let inside = sc.path_for(&file).unwrap();
    assert!(
        inside
            .to_string_lossy()
            .starts_with(r"\\?\GLOBALROOT\Device\"),
        "{inside:?}"
    );
    assert_eq!(
        std::fs::read(&inside).unwrap(),
        b"conteudo no instante da copia"
    );
    // A pasta também pode ser listada pela cópia.
    let listed: Vec<_> = std::fs::read_dir(sc.path_for(dir.path()).unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(listed, vec![std::ffi::OsString::from("banco.db")]);
    for problem in sc.writer_problems() {
        eprintln!("writer com problema: {problem}");
    }
    let _problems = sc.finish();
    assert!(
        std::fs::metadata(&inside).is_err(),
        "a cópia de sombra continuou existindo depois de concluída"
    );
    drop(held);
}

#[test]
fn dropped_without_finishing_the_copy_is_removed() {
    if !admin_or_skip("dropped_without_finishing") {
        return;
    }
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
    let sc = ShadowCopy::create(dir.path()).unwrap();
    let inside = sc.path_for(&dir.path().join("a.txt")).unwrap();
    assert!(std::fs::metadata(&inside).is_ok());
    drop(sc);
    assert!(std::fs::metadata(&inside).is_err());
}

#[test]
fn a_copy_deleted_by_windows_is_noticed() {
    if !admin_or_skip("a_copy_deleted_by_windows_is_noticed") {
        return;
    }
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
    let sc = ShadowCopy::create(dir.path()).unwrap();
    assert!(sc.still_exists());
    sc.delete_now();
    assert!(!sc.still_exists());
    let inside = sc.path_for(&dir.path().join("a.txt")).unwrap();
    assert!(std::fs::metadata(&inside).is_err());
    drop(sc);
}

/// Processo auxiliar: só age quando chamado pelo teste abaixo.
#[test]
fn child_helper_holds_a_shadow_copy() {
    let Some(dir) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let sc = ShadowCopy::create(&dir).unwrap();
    let inside = sc.path_for(&dir.join("a.txt")).unwrap();
    let mut out = std::io::stdout().lock();
    writeln!(out, "{CHILD_MARK}{}", inside.display()).unwrap();
    out.flush().unwrap();
    drop(out);
    std::thread::sleep(Duration::from_secs(300));
    drop(sc);
}

/// Mata o processo auxiliar mesmo se o teste entrar em pânico antes (senão
/// ele seguraria uma cópia de sombra por 5 minutos).
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn killed_process_leaves_no_shadow_copy() {
    if !admin_or_skip("killed_process_leaves_no_shadow_copy") {
        return;
    }
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
    let mut child = KillOnDrop(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "vss::tests::child_helper_holds_a_shadow_copy",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let mut inside = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.unwrap();
        // O test runner escreve o nome do teste na mesma linha.
        if let Some(i) = line.find(CHILD_MARK) {
            inside = Some(PathBuf::from(&line[i + CHILD_MARK.len()..]));
            break;
        }
    }
    let inside = inside.expect("o processo auxiliar não criou a cópia");
    assert!(std::fs::metadata(&inside).is_ok(), "{inside:?}");
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let start = Instant::now();
    // O serviço VSS só percebe a morte do cliente pela coleta de clientes
    // mortos do COM (até ~6 min); o limite dá folga a isso.
    while std::fs::metadata(&inside).is_ok() {
        assert!(
            start.elapsed() < Duration::from_secs(10 * 60),
            "a cópia de sombra continuou existindo 10 min depois de o processo morrer"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    eprintln!(
        "cópia de sombra removida {:?} depois de o processo morrer",
        start.elapsed()
    );
}

#[test]
fn new_error_codes_and_texts() {
    assert_eq!(VssError::NotAllowed.code(), "vss.not_allowed");
    assert!(
        VssError::NotAllowed
            .to_string()
            .contains("agente vss ligar")
    );
    let low = VssError::LowSpace { free_mib: 300 };
    assert_eq!(low.code(), "vss.low_space");
    let t = low.to_string();
    assert!(t.contains("300 MiB") && t.contains("1024 MiB"), "{t}");
}

/// R53: o espaço para diferenças do disco do sistema é lido (com ou sem
/// administrador: sem permissão para consultar o VSS, vale o livre no
/// disco) e nunca passa do livre no disco.
#[test]
fn diff_room_of_system_volume_is_bounded_by_free_space() {
    let (_, volume) = volume_of(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let _com = Apartment::enter().unwrap();
    let room = diff_room(&volume);
    let free = disk_free(&volume);
    assert!(free > 0, "livre no disco não lido");
    assert!(room <= free, "sobra {room} > livre {free}");
    eprintln!(
        "sobra para diferenças: {} MiB (livre {} MiB)",
        room >> 20,
        free >> 20
    );
}

/// Serviço fora do grupo Operadores de Backup: recusa antes de chamar o
/// VSS (num runner da GitHub o VSS respondia 0x80042302, não "acesso
/// negado", e a recusa saía como `vss.failed`). Este processo de teste não
/// está no grupo (nem na CI): o caminho é exatamente o do serviço sem
/// `agente vss ligar`, e nada é criado.
#[test]
fn service_outside_backup_operators_is_refused_before_vss() {
    let everyone = crate::token::Sid::parse("S-1-1-0").unwrap();
    let t = crate::token::process_token().unwrap();
    assert!(t.is_member(&everyone).unwrap());
    let group = crate::token::Sid::parse(crate::svc::BACKUP_OPERATORS_SID).unwrap();
    if t.is_member(&group).unwrap() {
        eprintln!("este usuário está em Operadores de Backup: teste não se aplica");
        return;
    }
    assert!(process_outside_backup_operators());
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let e = ShadowCopy::create_in_service(dir.path()).unwrap_err();
    assert_eq!(e.code(), "vss.not_allowed", "{e}");
    // Recusado antes do VSS (que levaria segundos).
    assert!(started.elapsed() < Duration::from_secs(1));
}
