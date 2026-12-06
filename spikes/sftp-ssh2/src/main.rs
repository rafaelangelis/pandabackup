//! Spike da Fase 9b: ssh2 (libssh2) contra um sshd real (WSL).
//! Variáveis: PANDA_SFTP_TEST_{HOST,PORT,USER,KEY,PASSWORD_FILE,DIR}.
//! Não é produto: só confere os critérios da decisão 1.

use base64::Engine;
use sha2::{Digest, Sha256};
use ssh2::{OpenFlags, OpenType, RenameFlags, Session, Sftp};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

fn env(k: &str) -> String {
    std::env::var(format!("PANDA_SFTP_TEST_{k}")).unwrap_or_else(|_| panic!("falta PANDA_SFTP_TEST_{k}"))
}

fn connect(addr: &str, password: bool) -> (Session, Sftp, String) {
    let tcp = TcpStream::connect(addr).expect("conectar");
    let mut s = Session::new().unwrap();
    s.set_tcp_stream(tcp);
    s.set_timeout(20_000);
    s.handshake().expect("handshake");
    let (key, kind) = s.host_key().unwrap();
    let fp = format!(
        "{kind:?} SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(key))
    );
    let user = env("USER");
    if password {
        let pw = std::fs::read_to_string(env("PASSWORD_FILE")).unwrap();
        s.userauth_password(&user, pw.trim()).expect("auth senha");
    } else {
        s.userauth_pubkey_file(&user, None, Path::new(&env("KEY")), None)
            .expect("auth chave");
    }
    assert!(s.authenticated());
    let sftp = s.sftp().expect("sftp");
    (s, sftp, fp)
}

fn cutting_proxy(target: String, limit: usize) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut s = TcpStream::connect(target).unwrap();
        let mut c2 = c.try_clone().unwrap();
        let mut s2 = s.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16384];
            while let Ok(n) = s2.read(&mut buf) {
                if n == 0 || c2.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        let mut buf = vec![0u8; 16384];
        let mut sent = 0;
        while let Ok(n) = c.read(&mut buf) {
            if n == 0 || sent + n > limit {
                break;
            }
            s.write_all(&buf[..n]).unwrap();
            sent += n;
        }
        let _ = c.shutdown(std::net::Shutdown::Both);
        let _ = s.shutdown(std::net::Shutdown::Both);
    });
    port
}

fn main() {
    let addr = format!("{}:{}", env("HOST"), env("PORT"));
    let dir = env("DIR");
    let (_s, sftp, fp) = connect(&addr, false);
    println!("[ok] chave do servidor: {fp}");
    println!("[ok] autenticação por chave ed25519");

    let tmp = format!("{dir}/spike2.tmp");
    let fin = format!("{dir}/spike2.final");
    let _ = sftp.unlink(Path::new(&tmp));
    let _ = sftp.unlink(Path::new(&fin));
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut f = sftp
        .open_mode(
            Path::new(&tmp),
            OpenFlags::CREATE | OpenFlags::EXCLUSIVE | OpenFlags::WRITE,
            0o600,
            OpenType::File,
        )
        .expect("criar exclusivo");
    f.write_all(&data).unwrap();
    f.fsync().expect("fsync@openssh.com");
    drop(f);
    println!("[ok] fsync@openssh.com");
    let mut back = Vec::new();
    sftp.open(Path::new(&tmp)).unwrap().read_to_end(&mut back).unwrap();
    assert_eq!(back, data);
    println!("[ok] releitura igual ({} bytes)", back.len());
    assert!(
        sftp.open_mode(
            Path::new(&tmp),
            OpenFlags::CREATE | OpenFlags::EXCLUSIVE | OpenFlags::WRITE,
            0o600,
            OpenType::File
        )
        .is_err()
    );
    println!("[ok] criação exclusiva recusa arquivo existente");

    sftp.create(Path::new(&fin)).unwrap().write_all(b"outro conteudo").unwrap();
    // Sem flags: rename "simples" (o libssh2 manda OVERWRITE por padrão com None).
    let r = sftp.rename(Path::new(&tmp), Path::new(&fin), Some(RenameFlags::empty()));
    let mut cur = Vec::new();
    sftp.open(Path::new(&fin)).unwrap().read_to_end(&mut cur).unwrap();
    match r {
        Err(e) if cur == b"outro conteudo" => println!("[ok] rename comum recusa sobrescrever: {e}"),
        _ => println!("[FALHA] rename comum sobrescreveu ou deu errado"),
    }
    let r = sftp.rename(
        Path::new(&tmp),
        Path::new(&fin),
        Some(RenameFlags::OVERWRITE | RenameFlags::ATOMIC | RenameFlags::NATIVE),
    );
    let mut cur = Vec::new();
    sftp.open(Path::new(&fin)).unwrap().read_to_end(&mut cur).unwrap();
    match r {
        Ok(()) if cur == data => println!("[??] rename com OVERWRITE substituiu (mas não é posix-rename@openssh.com)"),
        Ok(()) => println!("[FALHA] rename OVERWRITE ok mas conteúdo errado"),
        Err(e) => println!("[FALHA] sem posix-rename na API: rename OVERWRITE falhou: {e}"),
    }
    let _ = sftp.unlink(Path::new(&fin));
    let _ = sftp.unlink(Path::new(&tmp));

    let (_s2, sftp2, _) = connect(&addr, true);
    assert!(sftp2.stat(Path::new(&dir)).is_ok());
    println!("[ok] autenticação por senha");

    let pport = cutting_proxy(addr.clone(), 2_000_000);
    let (_s3, sftp3, _) = connect(&format!("127.0.0.1:{pport}"), false);
    let t = Instant::now();
    let big = vec![9u8; 8_000_000];
    let r = (|| -> Result<(), String> {
        let mut f = sftp3
            .create(Path::new(&format!("{dir}/spike2-queda.tmp")))
            .map_err(|e| e.to_string())?;
        f.write_all(&big).map_err(|e| e.to_string())?;
        f.fsync().map_err(|e| e.to_string())
    })();
    match r {
        Ok(()) => println!("[FALHA] queda: gravação 'concluída' com a conexão cortada"),
        Err(e) if t.elapsed() > Duration::from_secs(60) => println!("[FALHA] queda demorou {:?}: {e}", t.elapsed()),
        Err(e) => println!("[ok] queda vira erro em {:.1} s: {e}", t.elapsed().as_secs_f64()),
    }
    let _ = sftp.unlink(Path::new(&format!("{dir}/spike2-queda.tmp")));
}
