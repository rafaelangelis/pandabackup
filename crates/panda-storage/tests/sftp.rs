//! Destino SFTP contra um servidor OpenSSH de verdade (Fase 9b).
//!
//! Precisa das variáveis `PANDA_SFTP_TEST_{HOST,PORT,USER,KEY,
//! PASSWORD_FILE,DIR}` (ver `scripts/sftp-teste/`). Sem elas os testes
//! avisam e passam, exceto com `PANDA_REQUIRE_SFTP_TESTS=1` (CI), em que
//! falham.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use panda_storage::sftp::probe_host_key;
use panda_storage::{
    Key, PutFault, PutOutcome, SftpAuth, SftpProvider, SftpTarget, StorageError, StorageProvider,
    Timeouts, conformance,
};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const TEMP: &str = "tmp";

struct Server {
    host: String,
    port: u16,
    user: String,
    key: std::path::PathBuf,
    password: String,
    dir: String,
}

fn server() -> Option<Server> {
    let var = |k: &str| std::env::var(format!("PANDA_SFTP_TEST_{k}")).ok();
    let all = (
        var("HOST"),
        var("PORT"),
        var("USER"),
        var("KEY"),
        var("PASSWORD_FILE"),
        var("DIR"),
    );
    let (Some(host), Some(port), Some(user), Some(key), Some(pw), Some(dir)) = all else {
        assert!(
            std::env::var("PANDA_REQUIRE_SFTP_TESTS").as_deref() != Ok("1"),
            "PANDA_REQUIRE_SFTP_TESTS=1 mas o servidor SFTP de teste não foi configurado"
        );
        eprintln!("AVISO: servidor SFTP de teste não configurado; teste pulado");
        return None;
    };
    Some(Server {
        host,
        port: port.parse().unwrap(),
        user,
        key: key.into(),
        password: std::fs::read_to_string(pw).unwrap().trim().to_owned(),
        dir,
    })
}

impl Server {
    fn target(&self, sub: &str) -> SftpTarget {
        SftpTarget::new(
            &self.user,
            &self.host,
            self.port,
            &format!("{}/{sub}", self.dir),
        )
        .unwrap()
    }

    fn fresh(&self) -> SftpTarget {
        self.target(&format!("t-{}", uuid::Uuid::new_v4().simple()))
    }

    fn key_auth(&self) -> SftpAuth {
        SftpAuth::Key {
            path: self.key.clone(),
            passphrase: None,
        }
    }

    fn fingerprint(&self) -> String {
        probe_host_key(&self.target("x")).unwrap().fingerprint
    }

    /// Conecta e cria a pasta da cópia.
    fn provider(&self, t: SftpTarget) -> SftpProvider {
        let p = SftpProvider::connect(t, &self.fingerprint(), &self.key_auth(), TEMP).unwrap();
        p.create_root().unwrap();
        p
    }
}

fn key(s: &str) -> Key {
    Key::new(s).unwrap()
}

/// Intermediário TCP entre o cliente e o servidor. Depois de `limit` bytes
/// do cliente: `cut` derruba a conexão (cabo puxado com aviso);
/// `silent` para de repassar sem fechar nada (rede que some sem avisar).
struct Proxy {
    port: u16,
    silent: Arc<AtomicBool>,
}

impl Proxy {
    fn start(target: (String, u16), limit: usize, silent_mode: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let silent = Arc::new(AtomicBool::new(false));
        let flag = silent.clone();
        std::thread::spawn(move || {
            let Ok((mut c, _)) = l.accept() else { return };
            let mut s = TcpStream::connect((target.0.as_str(), target.1)).unwrap();
            let (mut c2, mut s2) = (c.try_clone().unwrap(), s.try_clone().unwrap());
            let flag2 = flag.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                while let Ok(n) = s2.read(&mut buf) {
                    if n == 0 || flag2.load(Ordering::SeqCst) {
                        break;
                    }
                    if c2.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
            let sent = AtomicUsize::new(0);
            let mut buf = vec![0u8; 16384];
            while let Ok(n) = c.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if sent.fetch_add(n, Ordering::SeqCst) + n > limit {
                    if silent_mode {
                        flag.store(true, Ordering::SeqCst);
                        // Segura as conexões abertas, sem repassar nada.
                        std::thread::sleep(Duration::from_secs(120));
                    }
                    break;
                }
                if s.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = c.shutdown(Shutdown::Both);
            let _ = s.shutdown(Shutdown::Both);
        });
        Self { port, silent }
    }
}

#[test]
fn sftp_passes_the_conformance_suite() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    p.check_capabilities().unwrap();
    conformance::run(&p, TEMP);
}

#[test]
fn password_authentication_works_and_wrong_ones_are_refused() {
    let Some(srv) = server() else { return };
    let fp = srv.fingerprint();
    let ok = SftpAuth::Password(Zeroizing::new(srv.password.clone()));
    let p = SftpProvider::connect(srv.fresh(), &fp, &ok, TEMP).unwrap();
    p.create_root().unwrap();
    p.check().unwrap();
    let bad = SftpAuth::Password(Zeroizing::new(format!("{}x", srv.password)));
    match SftpProvider::connect(srv.fresh(), &fp, &bad, TEMP) {
        Err(StorageError::AuthFailed(m)) => assert!(!m.contains(&srv.password), "{m}"),
        r => panic!("senha errada deveria ser recusada: {r:?}"),
    }
    let other_user = SftpTarget::new("ninguem-aqui", &srv.host, srv.port, &srv.dir).unwrap();
    assert!(matches!(
        SftpProvider::connect(other_user, &fp, &srv.key_auth(), TEMP),
        Err(StorageError::AuthFailed(_))
    ));
}

#[test]
fn a_different_server_key_is_refused_before_authenticating() {
    let Some(srv) = server() else { return };
    let real = srv.fingerprint();
    let fake = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    match SftpProvider::connect(srv.fresh(), fake, &srv.key_auth(), TEMP) {
        Err(StorageError::HostKeyMismatch { expected, found }) => {
            assert_eq!(expected, fake);
            assert_eq!(found, real);
        }
        r => panic!("chave diferente deveria ser recusada: {r:?}"),
    }
}

#[test]
fn server_off_is_unavailable_quickly() {
    let Some(srv) = server() else { return };
    // Porta sem ninguém escutando.
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let t = SftpTarget::new(&srv.user, "127.0.0.1", port, "/x").unwrap();
    let start = Instant::now();
    match probe_host_key(&t) {
        Err(e @ StorageError::Unavailable(_)) => assert!(e.is_transient()),
        r => panic!("servidor fora do ar deveria ser indisponível: {r:?}"),
    }
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_cut_connection_fails_cleanly_and_the_next_send_finishes() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    srv.provider(t.clone());
    let data: Vec<u8> = (0..6_000_000u32).map(|i| (i % 253) as u8).collect();
    let proxy = Proxy::start((srv.host.clone(), srv.port), 3_000_000, false);
    let via = SftpTarget::new(&t.user, "127.0.0.1", proxy.port, &t.root).unwrap();
    let p = SftpProvider::connect(via, &srv.fingerprint(), &srv.key_auth(), TEMP).unwrap();
    let k = key("objects/ab/grande");
    match p.put_new(&k, &data) {
        Err(e @ StorageError::Unavailable(_)) => assert!(e.is_transient()),
        r => panic!("queda deveria ser indisponível: {r:?}"),
    }
    // Depois da queda, nada mais passa por esta conexão.
    assert!(matches!(p.head(&k), Err(StorageError::Unavailable(_))));
    drop(p);
    // Conexão nova: o arquivo não está lá pela metade; o envio termina.
    let p = SftpProvider::connect(t, &srv.fingerprint(), &srv.key_auth(), TEMP).unwrap();
    assert_eq!(p.head(&k).unwrap(), None);
    p.clean_temp().unwrap();
    assert!(p.list(&key(TEMP)).unwrap().is_empty());
    assert_eq!(p.put_new(&k, &data).unwrap(), PutOutcome::Created);
    assert_eq!(p.get(&k, 10_000_000).unwrap(), data);
}

#[test]
fn a_silent_network_drop_becomes_an_error_instead_of_hanging() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    srv.provider(t.clone());
    let proxy = Proxy::start((srv.host.clone(), srv.port), 1_000_000, true);
    let via = SftpTarget::new(&t.user, "127.0.0.1", proxy.port, &t.root).unwrap();
    let quick = Timeouts {
        connect: Duration::from_secs(10),
        request_secs: 4,
        keepalive: Duration::from_secs(2),
        keepalive_max: 2,
    };
    let p =
        SftpProvider::connect_with(via, &srv.fingerprint(), &srv.key_auth(), TEMP, quick).unwrap();
    let start = Instant::now();
    let r = p.put_new(&key("objects/cd/x"), &vec![5u8; 4_000_000]);
    assert!(
        proxy.silent.load(Ordering::SeqCst),
        "a rede não chegou a sumir"
    );
    assert!(matches!(r, Err(StorageError::Unavailable(_))), "{r:?}");
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "demorou {:?}",
        start.elapsed()
    );
}

#[test]
fn faults_on_the_server_are_detected() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    // Releitura diferente do enviado: nada publicado, temporário apagado.
    p.set_fault(Some(PutFault::CorruptAt(1)));
    assert!(matches!(
        p.put_new(&key("objects/aa/a"), b"conteudo"),
        Err(StorageError::VerifyFailed(_))
    ));
    assert_eq!(p.head(&key("objects/aa/a")).unwrap(), None);
    assert!(p.list(&key(TEMP)).unwrap().is_empty());
    // Nome final truncado depois de publicado.
    p.set_fault(Some(PutFault::ShrinkAfterPublish(1)));
    assert!(matches!(
        p.put_new(&key("objects/aa/b"), b"conteudo"),
        Err(StorageError::VerifyFailed(_))
    ));
    // Outro arquivo aparece com o nome final logo antes da publicação:
    // conflito, e o que estava lá continua intacto.
    p.set_fault(Some(PutFault::PlantBeforePublish(1)));
    assert!(matches!(
        p.put_new(&key("objects/aa/c"), b"conteudo"),
        Err(StorageError::Conflict(_))
    ));
    assert_eq!(
        p.get(&key("objects/aa/c"), 100).unwrap(),
        b"conteudo\xff".to_vec()
    );
    assert!(p.list(&key(TEMP)).unwrap().is_empty());
    p.set_fault(None);
}

/// O servidor de teste deixa este usuário criar links? Com
/// `PANDA_SFTP_TEST_SYMLINKS_OPTIONAL=1` (Windows, onde criar link exige um
/// privilégio que o usuário de teste não tem), a recusa pula o caso com
/// aviso; sem ela, é falha.
fn symlink_or_skip(r: Result<(), panda_storage::StorageError>, case: &str) -> bool {
    match r {
        Ok(()) => true,
        Err(e) if std::env::var("PANDA_SFTP_TEST_SYMLINKS_OPTIONAL").as_deref() == Ok("1") => {
            eprintln!("AVISO: o servidor não criou o link ({e}); caso \"{case}\" pulado");
            false
        }
        Err(e) => panic!("não deu para criar o link no servidor: {e}"),
    }
}

#[test]
fn symlinks_on_the_server_are_refused() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let p = srv.provider(t.clone());
    p.ensure_dir(&key("real")).unwrap();
    let outside = format!("{}/fora-{}", srv.dir, uuid::Uuid::new_v4().simple());
    srv.provider(srv.target(outside.rsplit('/').next().unwrap()));
    if !symlink_or_skip(p.plant_symlink("objects", &outside), "links recusados") {
        return;
    }
    assert!(matches!(
        p.put_new(&key("objects/ab/x"), b"x"),
        Err(StorageError::ReparsePoint(_))
    ));
    // Leitura também não atravessa o link (nem listagem).
    assert!(matches!(
        p.get(&key("objects/ab/x"), 100),
        Err(StorageError::ReparsePoint(_))
    ));
    assert!(matches!(
        p.head(&key("objects/ab/x")),
        Err(StorageError::ReparsePoint(_))
    ));
    assert!(matches!(
        p.list(&key("objects/ab")),
        Err(StorageError::ReparsePoint(_))
    ));
    assert!(matches!(
        p.list_dirs(&key("objects")),
        Err(StorageError::ReparsePoint(_))
    ));
    p.plant_symlink("tmp", &outside).unwrap();
    assert!(matches!(p.clean_temp(), Err(StorageError::ReparsePoint(_))));
    // Link aparece como pasta na raiz (não deixa a pasta parecer vazia).
    let (_, dirs) = p.list_root().unwrap();
    assert!(dirs.contains(&"objects".to_owned()), "{dirs:?}");
    // A própria raiz sendo um link.
    p.plant_symlink("raiz-link", &format!("{}/real", t.root))
        .unwrap();
    let via_link =
        SftpTarget::new(&t.user, &t.host, t.port, &format!("{}/raiz-link", t.root)).unwrap();
    let q = SftpProvider::connect(via_link, &srv.fingerprint(), &srv.key_auth(), TEMP).unwrap();
    match q.check() {
        Err(StorageError::ReparsePoint(m)) => assert!(m.contains("/real"), "{m}"),
        r => panic!("raiz que é link deveria ser recusada: {r:?}"),
    }
}

#[test]
fn an_abandoned_reservation_expires_and_its_owner_notices() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let fp = srv.fingerprint();
    srv.provider(t.clone());
    let lock = key("panda.lock");
    // A: renovação a cada 4 s.
    let a = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP)
        .unwrap()
        .with_lease_times(Duration::from_secs(4), Duration::from_secs(600));
    let held = a.lock(&lock).unwrap();
    // B com o prazo padrão: ocupado.
    let b = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP).unwrap();
    assert!(matches!(b.lock(&lock), Err(StorageError::Busy)));
    // B considera abandonada depois de 2 s (A ainda não renovou).
    let b = b.with_lease_times(Duration::from_secs(30), Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(2600));
    let b_held = b.lock(&lock).unwrap();
    // A percebe na renovação e não publica mais nada.
    std::thread::sleep(Duration::from_secs(3));
    assert!(matches!(
        a.put_new(&key("objects/ab/depois"), b"x"),
        Err(StorageError::Busy)
    ));
    assert_eq!(b.head(&key("objects/ab/depois")).unwrap(), None);
    // Liberar a reserva perdida não apaga a de B.
    drop(held);
    let c = SftpProvider::connect(t, &fp, &srv.key_auth(), TEMP).unwrap();
    assert!(matches!(c.lock(&lock), Err(StorageError::Busy)));
    drop(b_held);
    drop(c.lock(&lock).unwrap());
}

#[test]
fn renewing_keeps_the_reservation_whole_and_fresh() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let fp = srv.fingerprint();
    srv.provider(t.clone());
    let lock = key("panda.lock");
    // A renova a cada 1 s; B acha abandonada o que passar de 3 s.
    let a = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP)
        .unwrap()
        .with_lease_times(Duration::from_secs(1), Duration::from_secs(600));
    let held = a.lock(&lock).unwrap();
    let b = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP)
        .unwrap()
        .with_lease_times(Duration::from_secs(30), Duration::from_secs(3));
    let first = b.get(&lock, 1024).unwrap();
    assert!(!first.is_empty());
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(1300));
        // Conteúdo nunca vazio nem trocado; data renovada (B não assume).
        assert_eq!(b.get(&lock, 1024).unwrap(), first);
        assert!(matches!(b.lock(&lock), Err(StorageError::Busy)));
    }
    // Liberada: o arquivo é apagado e B reserva.
    drop(held);
    assert_eq!(b.head(&lock).unwrap(), None);
    drop(b.lock(&lock).unwrap());
}

#[test]
fn a_lost_reservation_stops_key_replacement_at_once() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let fp = srv.fingerprint();
    srv.provider(t.clone());
    let lock = key("panda.lock");
    let keys = key("keys/fatia");
    // A não renova durante o teste; B assume depois de 1 s.
    let a = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP)
        .unwrap()
        .with_lease_times(Duration::from_secs(600), Duration::from_secs(600));
    let _held = a.lock(&lock).unwrap();
    a.put_replace(&keys, b"nova").unwrap();
    let b = SftpProvider::connect(t.clone(), &fp, &srv.key_auth(), TEMP)
        .unwrap()
        .with_lease_times(Duration::from_secs(30), Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(1600));
    let _b_held = b.lock(&lock).unwrap();
    // A ainda não renovou, mas confere a reserva antes de substituir.
    assert!(matches!(
        a.put_replace(&keys, b"velha"),
        Err(StorageError::Busy)
    ));
    assert_eq!(b.get(&keys, 100).unwrap(), b"nova");
}

#[test]
fn the_marker_is_found_at_the_root_and_above_it() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let parent = srv.provider(t.clone());
    let child_target = SftpTarget::new(
        &t.user,
        &t.host,
        t.port,
        &format!("{}/dentro/copia", t.root),
    )
    .unwrap();
    let child =
        SftpProvider::connect(child_target, &srv.fingerprint(), &srv.key_auth(), TEMP).unwrap();
    let name = format!("{}.panda-identidade", uuid::Uuid::new_v4());
    assert_eq!(child.marker_seen(&name, true).unwrap(), None);
    parent.put_new(&key(&format!("tmp/{name}")), b"").unwrap();
    assert_eq!(parent.marker_seen(&name, false).unwrap(), Some(0));
    assert_eq!(child.marker_seen(&name, false).unwrap(), None);
    assert_eq!(child.marker_seen(&name, true).unwrap(), Some(2));
}
