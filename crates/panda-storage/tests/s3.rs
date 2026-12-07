//! Destino S3 contra servidores de verdade (Fase 9c).
//!
//! Precisa de `PANDA_S3_TEST_{ENDPOINT,REGION,BUCKET,ACCESS_KEY,
//! SECRET_FILE}` (SeaweedFS; ver `scripts/s3-teste/`). Sem elas os testes
//! avisam e passam, exceto com `PANDA_REQUIRE_S3_TESTS=1` (CI), em que
//! falham. `PANDA_S3_NOCOND_*` (Garage: servidor que ignora as condições)
//! e `PANDA_S3_TLS_ENDPOINT` (o mesmo S3 em HTTPS com certificado
//! autoassinado) ligam os testes de recusa; com
//! `PANDA_REQUIRE_S3_EXTRA_TESTS=1` eles também são obrigatórios.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use panda_storage::{
    Addressing, Key, PutFault, PutOutcome, S3Auth, S3Provider, S3Target, StorageError,
    StorageProvider, conformance,
};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const TEMP: &str = "tmp";

#[derive(Clone)]
struct Server {
    endpoint: String,
    region: String,
    bucket: String,
    access: String,
    secret: String,
}

fn load(prefix: &str, required: &str) -> Option<Server> {
    let var = |k: &str| std::env::var(format!("{prefix}_{k}")).ok();
    let (Some(endpoint), Some(region), Some(bucket), Some(access), Some(sf)) = (
        var("ENDPOINT"),
        var("REGION"),
        var("BUCKET"),
        var("ACCESS_KEY"),
        var("SECRET_FILE"),
    ) else {
        assert!(
            std::env::var(required).as_deref() != Ok("1"),
            "{required}=1 mas {prefix}_* não foi configurado"
        );
        eprintln!("AVISO: {prefix}_* não configurado; teste pulado");
        return None;
    };
    Some(Server {
        endpoint: endpoint.trim_end_matches('/').to_owned(),
        region,
        bucket,
        access,
        secret: std::fs::read_to_string(sf).unwrap().trim().to_owned(),
    })
}

fn server() -> Option<Server> {
    load("PANDA_S3_TEST", "PANDA_REQUIRE_S3_TESTS")
}

impl Server {
    fn auth(&self) -> S3Auth {
        S3Auth {
            access_key: self.access.clone(),
            secret: Zeroizing::new(self.secret.clone()),
        }
    }

    fn target_at(&self, endpoint: &str, prefix: &str) -> S3Target {
        S3Target::parse(
            &format!("{endpoint}/{}/{prefix}", self.bucket),
            &self.region,
            Some(Addressing::Path),
        )
        .unwrap()
    }

    /// Pasta nova no bucket.
    fn fresh(&self) -> S3Target {
        self.target_at(
            &self.endpoint,
            &format!("t-{}", uuid::Uuid::new_v4().simple()),
        )
    }

    fn provider(&self, t: S3Target) -> S3Provider {
        S3Provider::connect(t, self.auth(), TEMP).unwrap()
    }

    fn port(&self) -> u16 {
        self.endpoint.rsplit(':').next().unwrap().parse().unwrap()
    }
}

fn key(s: &str) -> Key {
    Key::new(s).unwrap()
}

/// Proxy TCP entre o cliente e o servidor: conta os bytes enviados, corta
/// as conexões quando `limit` é passado (até `heal`) e anota se algum
/// pedido DELETE passou.
struct Proxy {
    port: u16,
    cut: Arc<AtomicBool>,
    deletes: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl Proxy {
    fn start(server_port: u16, limit: usize) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let cut = Arc::new(AtomicBool::new(false));
        let deletes = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(AtomicUsize::new(0));
        let (cut2, del2, seen2) = (cut.clone(), deletes.clone(), seen.clone());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                if cut2.load(Ordering::SeqCst) {
                    let _ = c.shutdown(Shutdown::Both);
                    continue;
                }
                let Ok(mut s) = TcpStream::connect(("127.0.0.1", server_port)) else {
                    continue;
                };
                let (mut c2, mut s2) = (c.try_clone().unwrap(), s.try_clone().unwrap());
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 16384];
                    while let Ok(n) = s2.read(&mut buf) {
                        if n == 0 || c2.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = c2.shutdown(Shutdown::Both);
                });
                let (cut3, del3, seen3, sent3) =
                    (cut2.clone(), del2.clone(), seen2.clone(), sent.clone());
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 16384];
                    while let Ok(n) = c.read(&mut buf) {
                        if n == 0 || cut3.load(Ordering::SeqCst) {
                            break;
                        }
                        let chunk = &buf[..n];
                        if chunk.starts_with(b"DELETE ")
                            || chunk.windows(9).any(|w| w == b"\r\nDELETE ")
                        {
                            del3.fetch_add(1, Ordering::SeqCst);
                        }
                        if let Ok(mut v) = seen3.lock() {
                            v.extend_from_slice(&chunk[..n.min(64)]);
                        }
                        if sent3.fetch_add(n, Ordering::SeqCst) + n > limit {
                            cut3.store(true, Ordering::SeqCst);
                            break;
                        }
                        if s.write_all(chunk).is_err() {
                            break;
                        }
                    }
                    let _ = c.shutdown(Shutdown::Both);
                    let _ = s.shutdown(Shutdown::Both);
                });
            }
        });
        Self {
            port,
            cut,
            deletes,
            seen,
        }
    }

    fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

#[test]
fn the_conformance_suite_passes_on_a_real_s3_server() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    assert!(!p.has_directories());
    p.check_capabilities().unwrap();
    conformance::run(&p, TEMP);
}

#[test]
fn a_server_that_ignores_conditions_is_refused() {
    let Some(srv) = load("PANDA_S3_NOCOND", "PANDA_REQUIRE_S3_EXTRA_TESTS") else {
        return;
    };
    let p = srv.provider(srv.fresh());
    p.check().unwrap();
    match p.check_capabilities() {
        Err(StorageError::Unsupported(m)) => assert!(m.contains("If-None-Match"), "{m}"),
        r => panic!("servidor que ignora If-None-Match deveria ser recusado: {r:?}"),
    }
}

#[test]
fn wrong_credentials_are_refused_without_showing_the_secret() {
    let Some(srv) = server() else { return };
    let mut bad = srv.auth();
    bad.secret = Zeroizing::new("segredo-errado-que-nao-pode-aparecer".into());
    let p = S3Provider::connect(srv.fresh(), bad, TEMP).unwrap();
    match p.check() {
        Err(e @ StorageError::AuthFailed(_)) => {
            assert!(!e.to_string().contains("segredo-errado"), "{e}");
            assert!(!format!("{e:?}").contains("segredo-errado"));
        }
        r => panic!("segredo errado deveria ser recusado: {r:?}"),
    }
    let mut unknown = srv.auth();
    unknown.access_key = "chave-que-nao-existe".into();
    let p = S3Provider::connect(srv.fresh(), unknown, TEMP).unwrap();
    assert!(matches!(p.check(), Err(StorageError::AuthFailed(_))));
    // Credencial vazia nem tenta.
    let mut empty = srv.auth();
    empty.secret = Zeroizing::new(String::new());
    assert!(matches!(
        S3Provider::connect(srv.fresh(), empty, TEMP),
        Err(StorageError::AuthFailed(_))
    ));
}

#[test]
fn a_missing_bucket_and_a_server_that_is_down_are_clear_errors() {
    let Some(srv) = server() else { return };
    let t = S3Target::parse(
        &format!(
            "{}/bucket-que-nao-existe-{}",
            srv.endpoint,
            std::process::id()
        ),
        &srv.region,
        Some(Addressing::Path),
    )
    .unwrap();
    let p = srv.provider(t);
    assert!(
        matches!(p.check(), Err(StorageError::RootMissing)),
        "{:?}",
        p.check()
    );
    // Ninguém escutando.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let p = srv.provider(srv.target_at(&format!("http://127.0.0.1:{free}"), "x"));
    let t0 = Instant::now();
    assert!(matches!(p.check(), Err(StorageError::Unavailable(_))));
    assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed());
}

#[test]
fn an_untrusted_certificate_is_refused() {
    let Ok(tls) = std::env::var("PANDA_S3_TLS_ENDPOINT") else {
        assert!(
            std::env::var("PANDA_REQUIRE_S3_EXTRA_TESTS").as_deref() != Ok("1"),
            "PANDA_S3_TLS_ENDPOINT não configurado"
        );
        eprintln!("AVISO: PANDA_S3_TLS_ENDPOINT não configurado; teste pulado");
        return;
    };
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.target_at(&tls, "x"));
    match p.check() {
        Err(StorageError::Io { detail, .. }) => assert!(detail.contains("certificado"), "{detail}"),
        r => panic!("certificado autoassinado deveria ser recusado: {r:?}"),
    }
    assert!(matches!(
        p.put_new(&key("a"), b"x"),
        Err(StorageError::Io { .. })
    ));
}

#[test]
fn faults_on_the_server_are_detected_and_nothing_is_overwritten() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    // Conteúdo que volta diferente na releitura.
    p.set_fault(Some(PutFault::CorruptAt(1)));
    assert!(matches!(
        p.put_new(&key("objects/ab/c1"), b"dados certos"),
        Err(StorageError::VerifyFailed(_))
    ));
    // Servidor que "encolhe" o arquivo depois de aceitar.
    p.set_fault(Some(PutFault::ShrinkAfterPublish(1)));
    assert!(matches!(
        p.put_new(&key("objects/ab/c2"), b"dados que encolhem"),
        Err(StorageError::VerifyFailed(_))
    ));
    // Outro arquivo aparece com o nome logo antes: nada é sobrescrito.
    p.set_fault(Some(PutFault::PlantBeforePublish(1)));
    assert!(matches!(
        p.put_new(&key("objects/ab/c3"), b"meu conteudo"),
        Err(StorageError::Conflict(_))
    ));
    p.set_fault(None);
    let mut planted = b"meu conteudo".to_vec();
    planted.push(0xff);
    assert_eq!(p.get(&key("objects/ab/c3"), 100).unwrap(), planted);
    // Queda simulada antes de enviar.
    p.set_fault(Some(PutFault::DisconnectAt(1)));
    assert!(matches!(
        p.put_new(&key("objects/ab/c4"), b"x"),
        Err(StorageError::Unavailable(_))
    ));
    p.set_fault(None);
    assert_eq!(p.head(&key("objects/ab/c4")).unwrap(), None);
    assert_eq!(
        p.put_new(&key("objects/ab/c4"), b"x").unwrap(),
        PutOutcome::Created
    );
}

#[test]
fn an_existing_object_of_the_same_size_but_other_content_is_a_conflict() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    let k = key("objects/ab/mesmo-tamanho");
    assert_eq!(p.put_new(&k, b"conteudo-A").unwrap(), PutOutcome::Created);
    // Mesmo tamanho, outro conteúdo: nunca "já estava lá", nada sobrescrito.
    assert!(matches!(
        p.put_new(&k, b"conteudo-B"),
        Err(StorageError::Conflict(_))
    ));
    assert_eq!(p.get(&k, 100).unwrap(), b"conteudo-A");
    assert_eq!(
        p.put_new(&k, b"conteudo-A").unwrap(),
        PutOutcome::AlreadyIdentical
    );
}

#[test]
fn a_key_changed_by_someone_else_just_before_replacing_is_never_overwritten() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    let _held = p.lock(&key("repo.lock")).unwrap();
    let k = key("keys/fatia");
    p.put_replace(&k, b"versao 1").unwrap();
    // Entre a leitura da versão e a gravação, outro processo troca o objeto.
    p.set_fault(Some(PutFault::PlantBeforePublish(1)));
    assert!(matches!(
        p.put_replace(&k, b"versao 2"),
        Err(StorageError::Busy)
    ));
    p.set_fault(None);
    assert_eq!(p.get(&k, 100).unwrap(), b"plantado por outro");
    // Objeto que ainda não existia e aparece no meio: idem.
    let novo = key("keys/outra");
    p.set_fault(Some(PutFault::PlantBeforePublish(1)));
    assert!(matches!(
        p.put_replace(&novo, b"minha"),
        Err(StorageError::Busy)
    ));
    p.set_fault(None);
    assert_eq!(p.get(&novo, 100).unwrap(), b"plantado por outro");
}

#[test]
fn a_connection_cut_mid_upload_leaves_nothing_and_the_next_one_works() {
    let Some(srv) = server() else { return };
    let proxy = Proxy::start(srv.port(), 300_000);
    let prefix = format!("t-{}", uuid::Uuid::new_v4().simple());
    let p = srv.provider(srv.target_at(&proxy.endpoint(), &prefix));
    let big: Vec<u8> = (0..2_000_000u32).map(|i| (i % 253) as u8).collect();
    let t0 = Instant::now();
    match p.put_new(&key("objects/ab/grande"), &big) {
        Err(StorageError::Unavailable(_)) => {}
        r => panic!("queda no meio deveria ser indisponível: {r:?}"),
    }
    assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", t0.elapsed());
    assert!(proxy.cut.load(Ordering::SeqCst));
    // Pelo servidor direto: nada pela metade com o nome final.
    let direct = srv.provider(srv.target_at(&srv.endpoint, &prefix));
    assert_eq!(direct.head(&key("objects/ab/grande")).unwrap(), None);
    assert_eq!(
        direct.put_new(&key("objects/ab/grande"), &big).unwrap(),
        PutOutcome::Created
    );
}

#[test]
fn nothing_is_ever_deleted_on_the_server() {
    let Some(srv) = server() else { return };
    let proxy = Proxy::start(srv.port(), usize::MAX);
    let prefix = format!("t-{}", uuid::Uuid::new_v4().simple());
    let p = srv.provider(srv.target_at(&proxy.endpoint(), &prefix));
    p.check_capabilities().unwrap();
    conformance::run(&p, TEMP);
    let held = p.lock(&key("repo.lock")).unwrap();
    p.put_replace(&key("keys/fatia"), b"1").unwrap();
    p.put_replace(&key("keys/fatia"), b"2").unwrap();
    drop(held);
    assert_eq!(p.clean_temp().unwrap(), 0);
    assert!(
        !proxy.seen.lock().unwrap().is_empty(),
        "o proxy não viu nada"
    );
    assert_eq!(
        proxy.deletes.load(Ordering::SeqCst),
        0,
        "algum DELETE foi enviado"
    );
    // Reserva liberada = regravada como livre, não apagada.
    assert_eq!(
        p.get(&key("repo.lock"), 1024).unwrap(),
        b"PANDA BACKUP reserva livre\n"
    );
}

#[test]
fn an_abandoned_reservation_expires_and_its_owner_notices() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let lock = key("repo.lock");
    let a = srv
        .provider(t.clone())
        .with_lease_times(Duration::from_secs(4), Duration::from_secs(600));
    let held = a.lock(&lock).unwrap();
    let b = srv.provider(t.clone());
    assert!(matches!(b.lock(&lock), Err(StorageError::Busy)));
    // B acha abandonada o que passar de 2 s sem renovação (A renova a 4 s).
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
    // Liberar a reserva perdida não mexe na de B.
    drop(held);
    let c = srv.provider(t);
    assert!(matches!(c.lock(&lock), Err(StorageError::Busy)));
    drop(b_held);
    drop(c.lock(&lock).unwrap());
}

#[test]
fn an_object_that_fails_the_reread_is_emptied_and_the_next_send_replaces_it() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    let k = key("objects/ab/reprovado");
    p.set_fault(Some(PutFault::CorruptAt(1)));
    assert!(matches!(
        p.put_new(&k, b"dados certos"),
        Err(StorageError::VerifyFailed(_))
    ));
    p.set_fault(None);
    // Não ficou com o conteúdo errado nem foi apagado: ficou vazio.
    assert_eq!(p.head(&k).unwrap(), Some(0));
    assert_eq!(p.put_new(&k, b"dados certos").unwrap(), PutOutcome::Created);
    assert_eq!(p.get(&k, 100).unwrap(), b"dados certos");
    assert_eq!(
        p.put_new(&k, b"dados certos").unwrap(),
        PutOutcome::AlreadyIdentical
    );
}

#[test]
fn a_short_network_outage_during_renewal_does_not_lose_the_reservation() {
    let Some(srv) = server() else { return };
    let proxy = Proxy::start(srv.port(), usize::MAX);
    let prefix = format!("t-{}", uuid::Uuid::new_v4().simple());
    let p = srv
        .provider(srv.target_at(&proxy.endpoint(), &prefix))
        .with_lease_times(Duration::from_secs(1), Duration::from_secs(600));
    let _held = p.lock(&key("repo.lock")).unwrap();
    // A rede cai por umas duas renovações e volta.
    proxy.cut.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(2500));
    proxy.cut.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(
        p.put_new(&key("objects/ab/depois"), b"x").unwrap(),
        PutOutcome::Created
    );
    // E a reserva continua deste processo.
    let other = srv.provider(srv.target_at(&srv.endpoint, &prefix));
    assert!(matches!(
        other.lock(&key("repo.lock")),
        Err(StorageError::Busy)
    ));
}

#[test]
fn a_process_without_confirming_the_reservation_for_half_the_term_stops_publishing() {
    let Some(srv) = server() else { return };
    // Sem renovação (como um computador suspenso): passada a metade do
    // prazo, outro pode assumir a qualquer momento.
    let p = srv
        .provider(srv.fresh())
        .with_lease_times(Duration::from_secs(600), Duration::from_secs(2));
    let _held = p.lock(&key("repo.lock")).unwrap();
    assert_eq!(
        p.put_new(&key("objects/ab/antes"), b"x").unwrap(),
        PutOutcome::Created
    );
    std::thread::sleep(Duration::from_millis(1300));
    assert!(matches!(
        p.put_new(&key("objects/ab/depois"), b"x"),
        Err(StorageError::Busy)
    ));
    assert_eq!(p.head(&key("objects/ab/depois")).unwrap(), None);
}

#[test]
fn renewing_keeps_the_reservation_fresh() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let lock = key("repo.lock");
    let a = srv
        .provider(t.clone())
        .with_lease_times(Duration::from_secs(1), Duration::from_secs(600));
    let held = a.lock(&lock).unwrap();
    let b = srv
        .provider(t)
        .with_lease_times(Duration::from_secs(30), Duration::from_secs(3));
    let first = b.get(&lock, 1024).unwrap();
    let owner: Vec<&[u8]> = first.split(|c| *c == b'\n').take(5).collect();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(1300));
        let now = b.get(&lock, 1024).unwrap();
        let o: Vec<&[u8]> = now.split(|c| *c == b'\n').take(5).collect();
        assert_eq!(o, owner, "o dono da reserva mudou");
        assert!(matches!(b.lock(&lock), Err(StorageError::Busy)));
    }
    // Cada renovação muda o conteúdo (contador): a versão muda.
    assert_ne!(b.get(&lock, 1024).unwrap(), first);
    drop(held);
    drop(b.lock(&lock).unwrap());
}

#[test]
fn a_lost_reservation_stops_key_replacement_at_once() {
    let Some(srv) = server() else { return };
    let t = srv.fresh();
    let lock = key("repo.lock");
    let keys = key("keys/fatia");
    let a = srv
        .provider(t.clone())
        .with_lease_times(Duration::from_secs(600), Duration::from_secs(600));
    let _held = a.lock(&lock).unwrap();
    a.put_replace(&keys, b"nova").unwrap();
    let b = srv
        .provider(t)
        .with_lease_times(Duration::from_secs(30), Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(1600));
    let _b_held = b.lock(&lock).unwrap();
    assert!(matches!(
        a.put_replace(&keys, b"velha"),
        Err(StorageError::Busy)
    ));
    assert_eq!(b.get(&keys, 100).unwrap(), b"nova");
}

#[test]
fn long_listings_are_read_to_the_end() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh());
    // Mais que uma página (1000) de resposta.
    for i in 0..1005 {
        p.put_new(&key(&format!("objects/ab/{i:05}")), b"x")
            .unwrap();
    }
    let l = p.list(&key("objects/ab")).unwrap();
    assert_eq!(l.len(), 1005);
    assert_eq!(l[0].name, "00000");
    assert_eq!(l[1004].name, "01004");
    assert_eq!(p.list_dirs(&key("objects")).unwrap(), vec!["ab".to_owned()]);
    let (files, dirs) = p.list_root().unwrap();
    assert!(files.is_empty());
    assert_eq!(dirs, vec!["objects".to_owned()]);
}

#[test]
fn the_marker_is_found_at_the_root_and_above_it() {
    let Some(srv) = server() else { return };
    let base = format!("t-{}", uuid::Uuid::new_v4().simple());
    let parent = srv.provider(srv.target_at(&srv.endpoint, &base));
    let child = srv.provider(srv.target_at(&srv.endpoint, &format!("{base}/dentro/copia")));
    let name = format!("{}.panda-identidade", uuid::Uuid::new_v4());
    assert_eq!(child.marker_seen(&name, true).unwrap(), None);
    parent.put_new(&key(&format!("tmp/{name}")), b"").unwrap();
    assert_eq!(parent.marker_seen(&name, false).unwrap(), Some(0));
    assert_eq!(child.marker_seen(&name, false).unwrap(), None);
    assert_eq!(child.marker_seen(&name, true).unwrap(), Some(2));
}

// ---------------------------------------------------------------- Fase 11b

/// Bucket com versionamento e Object Lock (COMPLIANCE, 1 dia), criado pelo
/// script de teste como o dono do bucket faria (`PANDA_S3_LOCK_BUCKET`).
fn lock_server(var: &str) -> Option<Server> {
    let mut s = server()?;
    match std::env::var(var) {
        Ok(b) => {
            s.bucket = b;
            Some(s)
        }
        Err(_) => {
            assert!(
                std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"),
                "PANDA_REQUIRE_S3_TESTS=1 mas {var} não foi configurado"
            );
            eprintln!("AVISO: {var} não configurado; teste pulado");
            None
        }
    }
}

#[test]
fn the_conformance_suite_passes_on_a_locked_bucket() {
    let Some(srv) = lock_server("PANDA_S3_LOCK_BUCKET") else {
        return;
    };
    let p = srv.provider(srv.fresh()).require_lock(1);
    p.check_capabilities().unwrap();
    conformance::run(&p, TEMP);
}

#[test]
fn the_lock_is_proven_and_an_attack_with_the_app_credential_loses_nothing() {
    let Some(srv) = lock_server("PANDA_S3_LOCK_BUCKET") else {
        return;
    };
    let p = srv.provider(srv.fresh()).require_lock(1);
    let proof = p.prove_lock(1).unwrap();
    assert_eq!(proof.mode, "COMPLIANCE");
    assert!(proof.retain_until > time::OffsetDateTime::now_utc() + time::Duration::hours(22));
    // O SeaweedFS não separa "gravar" de "apagar" na identidade de teste.
    assert!(proof.credential_can_delete);

    let held = p.lock(&key("repo.lock")).unwrap();
    let k = key("objects/ab/abcdef");
    assert_eq!(
        p.put_new(&k, b"conteudo original").unwrap(),
        PutOutcome::Created
    );
    let c = key("commits/c1");
    assert_eq!(
        p.put_new(&c, b"commit original").unwrap(),
        PutOutcome::Created
    );
    drop(held);
    let before = time::OffsetDateTime::now_utc();
    // S3 guarda a data em segundos: o ataque vem no segundo seguinte.
    std::thread::sleep(Duration::from_millis(1100));

    // Ataque com a mesma credencial: grava por cima, apaga, tenta apagar
    // as versões.
    assert_eq!(p.raw_put(&k, b"LIXO CIFRADO PELO ATAQUE").unwrap(), 200);
    assert_eq!(p.raw_delete(&c, None).unwrap(), 204);
    let versions = p.list_versions().unwrap();
    let of = |n: &str| versions.iter().filter(|v| v.name == n).collect::<Vec<_>>();
    assert_eq!(of("objects/ab/abcdef").len(), 2, "{versions:#?}");
    assert!(of("commits/c1").iter().any(|v| v.delete_marker));
    for v in versions
        .iter()
        .filter(|v| !v.delete_marker && v.name != "repo.lock")
    {
        let st = p.raw_delete(&key(&v.name), Some(&v.version_id)).unwrap();
        assert!(!(200..300).contains(&st), "{} apagada ({st})", v.name);
    }
    assert_eq!(p.get(&k, 1024).unwrap(), b"LIXO CIFRADO PELO ATAQUE");
    assert!(matches!(p.get(&c, 1024), Err(StorageError::NotFound(_))));

    // A cópia como era antes do ataque: tudo de volta, só leitura.
    assert!(p.view_as_of(before).unwrap() >= 2);
    assert_eq!(p.get(&k, 1024).unwrap(), b"conteudo original");
    assert_eq!(p.get(&c, 1024).unwrap(), b"commit original");
    assert_eq!(p.head(&c).unwrap(), Some(15));
    assert_eq!(
        p.list(&key("commits"))
            .unwrap()
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["c1"]
    );
    assert_eq!(p.list_dirs(&key("objects")).unwrap(), ["ab"]);
    assert!(matches!(
        p.put_new(&key("objects/ab/novo"), b"x"),
        Err(StorageError::Unsupported(_))
    ));
    // Vista de agora: a marca de exclusão esconde o commit e o lixo é o
    // que está lá.
    p.view_as_of(time::OffsetDateTime::now_utc() + time::Duration::seconds(5))
        .unwrap();
    assert!(matches!(p.get(&c, 1024), Err(StorageError::NotFound(_))));
    assert_eq!(p.head(&c).unwrap(), None);
    assert_eq!(p.get(&k, 1024).unwrap(), b"LIXO CIFRADO PELO ATAQUE");
}

#[test]
fn a_bucket_without_lock_or_with_a_shorter_retention_is_refused() {
    let Some(srv) = server() else { return };
    let p = srv.provider(srv.fresh()).require_lock(1);
    assert!(matches!(p.prove_lock(1), Err(StorageError::NotLocked(_))));
    let held = p.lock(&key("repo.lock")).unwrap();
    let e = p.put_new(&key("objects/ab/x"), b"dado").unwrap_err();
    assert!(matches!(e, StorageError::NotLocked(_)), "{e:?}");
    assert_eq!(e.code(), "destination.not_immutable");
    // Já existente (enviado antes de ligar a imutabilidade): também recusado.
    let e = p.put_new(&key("objects/ab/x"), b"dado").unwrap_err();
    assert!(matches!(e, StorageError::NotLocked(_)), "{e:?}");
    drop(held);

    let Some(lock) = lock_server("PANDA_S3_LOCK_BUCKET") else {
        return;
    };
    let p = lock.provider(lock.fresh()).require_lock(2);
    let e = p.prove_lock(2).unwrap_err();
    assert!(e.to_string().contains("mínimo pedido é 2"), "{e}");
    let _held = p.lock(&key("repo.lock")).unwrap();
    assert!(matches!(
        p.put_new(&key("objects/ab/y"), b"dado"),
        Err(StorageError::NotLocked(_))
    ));
}

#[test]
fn governance_mode_is_reported() {
    let Some(srv) = lock_server("PANDA_S3_LOCK_GOV_BUCKET") else {
        return;
    };
    let p = srv.provider(srv.fresh());
    assert_eq!(p.prove_lock(1).unwrap().mode, "GOVERNANCE");
}

/// GOVERNANCE com uma chave que consegue contornar a trava (aqui, a do
/// administrador): a prova apaga a versão de prova com o cabeçalho de
/// contorno e recusa; em COMPLIANCE nem o administrador apaga.
#[test]
fn a_key_that_can_bypass_governance_is_refused() {
    let Some(mut srv) = lock_server("PANDA_S3_LOCK_GOV_BUCKET") else {
        return;
    };
    let (Ok(k), Ok(f)) = (
        std::env::var("PANDA_S3_BYPASS_ACCESS_KEY"),
        std::env::var("PANDA_S3_BYPASS_SECRET_FILE"),
    ) else {
        assert!(std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"));
        return;
    };
    srv.access = k;
    srv.secret = std::fs::read_to_string(f).unwrap().trim().to_owned();
    let e = srv.provider(srv.fresh()).prove_lock(1).unwrap_err();
    assert!(
        matches!(&e, StorageError::NotLocked(m) if m.contains("contornar")),
        "{e}"
    );
    srv.bucket = std::env::var("PANDA_S3_LOCK_BUCKET").unwrap();
    assert_eq!(
        srv.provider(srv.fresh()).prove_lock(1).unwrap().mode,
        "COMPLIANCE"
    );
}

#[test]
fn the_lock_is_extended_and_never_shortened() {
    let Some(srv) = lock_server("PANDA_S3_LOCK_BUCKET") else {
        return;
    };
    let p = srv.provider(srv.fresh()).require_lock(1);
    let proof = p.prove_lock(1).unwrap();
    // A prova já estendeu a trava do objeto de prova em um dia.
    assert!(proof.retain_until > time::OffsetDateTime::now_utc() + time::Duration::hours(46));
    let held = p.lock(&key("repo.lock")).unwrap();
    let k = key("objects/ab/antigo");
    p.put_new(&k, b"bloco antigo").unwrap();
    let floor = p.lock_floor().unwrap();
    assert!(floor > time::OffsetDateTime::now_utc() + time::Duration::hours(22));
    let v = p
        .list_versions()
        .unwrap()
        .into_iter()
        .find(|v| v.name == "objects/ab/antigo")
        .unwrap();
    let later = time::OffsetDateTime::now_utc() + time::Duration::days(3);
    p.extend_retention(&v.name, &v.version_id, &proof.mode, later)
        .unwrap();
    // Encurtar é recusado pelo servidor.
    let e = p
        .extend_retention(
            &v.name,
            &v.version_id,
            &proof.mode,
            time::OffsetDateTime::now_utc() + time::Duration::hours(30),
        )
        .unwrap_err();
    assert!(!matches!(e, StorageError::NotLocked(_)), "{e:?}");
    drop(held);
}

#[test]
fn a_credential_that_cannot_extend_the_lock_is_refused() {
    let Some(mut srv) = lock_server("PANDA_S3_LOCK_BUCKET") else {
        return;
    };
    let (Ok(k), Ok(f)) = (
        std::env::var("PANDA_S3_NOEXTEND_ACCESS_KEY"),
        std::env::var("PANDA_S3_NOEXTEND_SECRET_FILE"),
    ) else {
        assert!(
            std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"),
            "PANDA_S3_NOEXTEND_* não configurado"
        );
        return;
    };
    srv.access = k;
    srv.secret = std::fs::read_to_string(f).unwrap().trim().to_owned();
    let p = srv.provider(srv.fresh());
    let e = p.prove_lock(1).unwrap_err();
    assert!(matches!(e, StorageError::NotLocked(_)), "{e:?}");
    assert!(e.to_string().contains("PutObjectRetention"), "{e}");
}
