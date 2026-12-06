//! Spike da Fase 9b: russh + russh-sftp contra um sshd real (WSL).
//! Variáveis: PANDA_SFTP_TEST_{HOST,PORT,USER,KEY,PASSWORD_FILE,DIR}.
//! Não é produto: só confere os critérios da decisão 1.

use russh::client;
use russh::keys::PublicKeyOrCertificate;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, load_secret_key};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct H {
    fp: Arc<Mutex<Option<String>>>,
}

impl client::Handler for H {
    type Error = russh::Error;
    async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = k else {
            return Ok(false);
        };
        let key: &PublicKey = key;
        let fp = key.fingerprint(HashAlg::Sha256).to_string();
        *self.fp.lock().unwrap() = Some(format!("{} {fp}", key.algorithm()));
        Ok(true)
    }
}

fn env(k: &str) -> String {
    std::env::var(format!("PANDA_SFTP_TEST_{k}")).unwrap_or_else(|_| panic!("falta PANDA_SFTP_TEST_{k}"))
}

async fn connect(addr: (String, u16), password: bool) -> (SftpSession, String) {
    let fp = Arc::new(Mutex::new(None));
    let cfg = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(20)),
        ..Default::default()
    });
    let mut s = client::connect(cfg, addr, H { fp: fp.clone() }).await.expect("conectar");
    let user = env("USER");
    let ok = if password {
        let pw = std::fs::read_to_string(env("PASSWORD_FILE")).unwrap();
        s.authenticate_password(user, pw.trim()).await.expect("auth senha").success()
    } else {
        let key = load_secret_key(env("KEY"), None).expect("chave");
        let hash = s.best_supported_rsa_hash().await.expect("hash").flatten();
        s.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await
            .expect("auth chave")
            .success()
    };
    assert!(ok, "autenticação recusada");
    let ch = s.channel_open_session().await.expect("canal");
    ch.request_subsystem(true, "sftp").await.expect("subsistema");
    let sftp = SftpSession::new(ch.into_stream()).await.expect("sftp");
    let fp = fp.lock().unwrap().clone().unwrap();
    std::mem::forget(s); // mantém a conexão viva no spike
    (sftp, fp)
}

/// Intermediário TCP que corta a conexão depois de `limit` bytes do
/// cliente para o servidor.
async fn cutting_proxy(target: (String, u16), limit: usize) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut c, _) = l.accept().await.unwrap();
        let mut s = TcpStream::connect(target).await.unwrap();
        let (mut cr, mut cw) = c.split();
        let (mut sr, mut sw) = s.split();
        let up = async {
            let mut buf = vec![0u8; 16384];
            let mut sent = 0;
            loop {
                let n = cr.read(&mut buf).await.unwrap_or(0);
                if n == 0 || sent + n > limit {
                    break;
                }
                sw.write_all(&buf[..n]).await.unwrap();
                sent += n;
            }
        };
        let down = async {
            let mut buf = vec![0u8; 16384];
            loop {
                let n = sr.read(&mut buf).await.unwrap_or(0);
                if n == 0 || cw.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! { _ = up => {}, _ = down => {} }
        // Derruba as duas pontas (como um cabo puxado).
    });
    port
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let host = env("HOST");
    let port: u16 = env("PORT").parse().unwrap();
    let dir = env("DIR");

    // 1/2. Conexão, impressão digital, autenticação por chave ed25519.
    let (sftp, fp) = connect((host.clone(), port), false).await;
    println!("[ok] chave do servidor: {fp}");
    println!("[ok] autenticação por chave ed25519");

    // 3/4. Gravar, fsync, reler.
    let tmp = format!("{dir}/spike.tmp");
    let fin = format!("{dir}/spike.final");
    let _ = sftp.remove_file(&tmp).await;
    let _ = sftp.remove_file(&fin).await;
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut f = sftp
        .open_with_flags(&tmp, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE)
        .await
        .expect("criar exclusivo");
    f.write_all(&data).await.unwrap();
    f.sync_all().await.expect("fsync@openssh.com");
    f.shutdown().await.unwrap();
    println!("[ok] fsync@openssh.com");
    let back = sftp.read(&tmp).await.unwrap();
    assert_eq!(back, data);
    println!("[ok] releitura igual ({} bytes)", back.len());
    // criar exclusivo de novo falha
    assert!(
        sftp.open_with_flags(&tmp, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE)
            .await
            .is_err()
    );
    println!("[ok] criação exclusiva recusa arquivo existente");

    // 5. rename comum não sobrescreve.
    sftp.write(&fin, b"outro conteudo").await.unwrap();
    let r = sftp.rename(&tmp, &fin).await;
    assert!(r.is_err(), "rename sobrescreveu!");
    assert_eq!(sftp.read(&fin).await.unwrap(), b"outro conteudo");
    println!("[ok] rename comum recusa sobrescrever: {}", r.unwrap_err());

    // 6. posix-rename substitui.
    assert!(sftp.posix_rename(&tmp, &fin).await.expect("posix-rename"), "servidor sem posix-rename");
    assert_eq!(sftp.read(&fin).await.unwrap(), data);
    println!("[ok] posix-rename@openssh.com substitui");
    sftp.remove_file(&fin).await.unwrap();

    // Autenticação por senha.
    let (sftp2, _) = connect((host.clone(), port), true).await;
    assert!(sftp2.try_exists(&dir).await.unwrap());
    println!("[ok] autenticação por senha");

    // 7. Queda da conexão no meio de uma gravação grande: erro, sem travar.
    let pport = cutting_proxy((host.clone(), port), 2_000_000).await;
    let (sftp3, _) = connect(("127.0.0.1".into(), pport), false).await;
    let t = Instant::now();
    let big = vec![9u8; 8_000_000];
    let r = tokio::time::timeout(Duration::from_secs(90), async {
        let mut f = sftp3.create(format!("{dir}/spike-queda.tmp")).await?;
        f.write_all(&big).await.map_err(|e| russh_sftp::client::error::Error::UnexpectedBehavior(e.to_string()))?;
        f.sync_all().await
    })
    .await;
    match r {
        Err(_) => println!("[FALHA] queda: travou por 90 s"),
        Ok(Ok(())) => println!("[FALHA] queda: gravação 'concluída' com a conexão cortada"),
        Ok(Err(e)) => println!("[ok] queda vira erro em {:.1} s: {e}", t.elapsed().as_secs_f64()),
    }
    let _ = sftp.remove_file(format!("{dir}/spike-queda.tmp")).await;
}
