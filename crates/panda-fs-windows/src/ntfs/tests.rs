use super::*;
use std::io::Write;
use std::os::windows::fs::MetadataExt;

fn write(path: &Path, data: &[u8]) {
    std::fs::File::create(path)
        .unwrap()
        .write_all(data)
        .unwrap();
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn streams_are_listed_with_size_and_main_content_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("relatório.txt");
    write(&f, b"conteudo");
    let (none, other) = streams(&open_for_metadata(&f).unwrap()).unwrap();
    assert!(none.is_empty() && other.is_empty());
    write(
        &stream_path(&f, &units("Zone.Identifier")),
        b"[ZoneTransfer]\r\nZoneId=3\r\n",
    );
    write(&stream_path(&f, &units("vazio")), b"");
    let (mut s, other) = streams(&open_for_metadata(&f).unwrap()).unwrap();
    s.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(other.is_empty());
    assert_eq!(
        s,
        vec![
            StreamInfo {
                name: units("Zone.Identifier"),
                size: 26
            },
            StreamInfo {
                name: units("vazio"),
                size: 0
            },
        ]
    );
    // Pasta: sem fluxos, depois com um.
    let sub = dir.path().join("pasta");
    std::fs::create_dir(&sub).unwrap();
    assert!(
        streams(&open_for_metadata(&sub).unwrap())
            .unwrap()
            .0
            .is_empty()
    );
    write(&stream_path(&sub, &units("nota")), b"na pasta");
    let (s, _) = streams(&open_for_metadata(&sub).unwrap()).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].size, 8);
}

#[test]
fn hard_links_are_counted_and_created() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("original.txt");
    let b = dir.path().join("outro nome.txt");
    write(&a, b"mesmo arquivo");
    assert_eq!(info(&open_for_metadata(&a).unwrap()).unwrap().links, 1);
    create_hard_link(&b, &a).unwrap();
    assert_eq!(info(&open_for_metadata(&a).unwrap()).unwrap().links, 2);
    assert_eq!(info(&open_for_metadata(&b).unwrap()).unwrap().links, 2);
    assert_eq!(std::fs::read(&b).unwrap(), b"mesmo arquivo");
    // Nome já existente: erro, nada sobrescrito.
    assert!(create_hard_link(&b, &a).is_err());
}

/// O que o NTFS muda em cada operação: a regra do incremental (R24) depende
/// disto. Trocar uma permissão muda só a data de mudança; gravar um fluxo
/// muda a de mudança e a de modificação.
#[test]
fn change_time_moves_when_permissions_or_streams_change() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.txt");
    write(&f, b"x");
    let snap = |f: &Path| {
        let m = std::fs::metadata(f).unwrap();
        (
            m.last_write_time(),
            info(&open_for_metadata(f).unwrap()).unwrap().change_time,
        )
    };
    let (m0, c0) = snap(&f);
    std::thread::sleep(std::time::Duration::from_millis(30));
    apply_security(&f, "D:(A;;FR;;;BU)").unwrap();
    let (m1, c1) = snap(&f);
    assert_eq!(m1, m0, "permissão não muda a data de modificação");
    assert!(c1 > c0, "permissão muda a data de mudança");
    std::thread::sleep(std::time::Duration::from_millis(30));
    write(&stream_path(&f, &units("s")), b"fluxo");
    let (m2, c2) = snap(&f);
    assert!(c2 > c1, "fluxo muda a data de mudança");
    // Medido no Windows 10 22H2 e no CI: gravar um fluxo também muda a data
    // de modificação do arquivo.
    assert!(m2 > m1, "fluxo muda a data de modificação");
}

#[test]
fn permissions_round_trip_explicit_only_and_protection() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("privado.txt");
    write(&f, b"x");
    let before = security_sddl(&open_for_metadata(&f).unwrap()).unwrap();
    assert!(
        before.starts_with("O:") && before.contains("G:") && before.contains("D:"),
        "{before}"
    );
    // Explícita + herdadas: a herdada gravada não vira explícita no destino.
    let src = format!(
        "O:{}D:AI(A;;FR;;;BU)(A;ID;FA;;;SY)",
        crate::acl::current_user_sid().unwrap()
    );
    let g = dir.path().join("restaurado.txt");
    write(&g, b"x");
    assert_eq!(apply_security(&g, &src).unwrap(), SecurityApplied::Full);
    let after = security_sddl(&open_for_metadata(&g).unwrap()).unwrap();
    assert!(after.contains("(A;;FR;;;BU)"), "{after}");
    assert!(!after.contains("D:P"), "não protegida: {after}");
    // Protegida: nada herdado da pasta.
    let p = dir.path().join("protegido.txt");
    write(&p, b"x");
    let me = crate::acl::current_user_sid().unwrap();
    apply_security(&p, &format!("D:P(A;;FA;;;{me})(A;;FR;;;BU)")).unwrap();
    let prot = security_sddl(&open_for_metadata(&p).unwrap()).unwrap();
    assert!(prot.contains("D:P"), "{prot}");
    assert!(!prot.contains(";ID;"), "{prot}");
    // DACL nula nunca é aplicada.
    assert_eq!(
        apply_security(&p, "D:NO_ACCESS_CONTROL").unwrap(),
        SecurityApplied::NullDaclSkipped
    );
    assert!(
        security_sddl(&open_for_metadata(&p).unwrap())
            .unwrap()
            .contains("D:P")
    );
    // Dono que não pode ser aplicado (Administradores, sem o privilégio):
    // fica o atual, a DACL vale.
    let o = dir.path().join("dono.txt");
    write(&o, b"x");
    let r = apply_security(&o, &format!("O:BAD:(A;;FA;;;{me})(A;;FR;;;BU)")).unwrap();
    let elevated = std::env::var("PANDA_REQUIRE_ADMIN_TESTS").as_deref() == Ok("1");
    if !elevated {
        assert_eq!(r, SecurityApplied::OwnerKept);
    }
    assert!(
        security_sddl(&open_for_metadata(&o).unwrap())
            .unwrap()
            .contains("(A;;FR;;;BU)")
    );
    // SDDL inválido: erro, nada aplicado.
    assert!(apply_security(&o, "isto não é SDDL").is_err());
}

/// Ler o conteúdo, os fluxos, as permissões ou listar a pasta não pode
/// mudar a data de mudança: senão cada conferência do monitor acharia tudo
/// mudado (o último acesso, quando o Windows o atualiza, não conta).
#[test]
fn reading_does_not_move_change_time() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("lido.txt");
    write(&f, &vec![7u8; 100_000]);
    write(&stream_path(&f, &units("s")), b"fluxo");
    let change = |p: &Path| info(&open_for_metadata(p).unwrap()).unwrap().change_time;
    let (cf, cd) = (change(&f), change(dir.path()));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let mut buf = Vec::new();
    std::fs::File::open(&f)
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    std::fs::File::open(stream_path(&f, &units("s")))
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    let h = open_for_metadata(&f).unwrap();
    security_sddl(&h).unwrap();
    streams(&h).unwrap();
    drop(h);
    let _ = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(change(&f), cf);
    assert_eq!(change(dir.path()), cd);
}
