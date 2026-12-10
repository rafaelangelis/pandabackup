//! Fase 9c ponta a ponta: destino S3 pela CLI real, contra um servidor S3
//! de verdade (ver `scripts/s3-teste/`). Sem as variáveis
//! `PANDA_S3_TEST_*` os testes avisam e passam, exceto com
//! `PANDA_REQUIRE_S3_TESTS=1` (CI).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-do-repositorio-123";

struct Server {
    endpoint: String,
    region: String,
    bucket: String,
    access: String,
    secret: String,
}

fn server() -> Option<Server> {
    let var = |k: &str| std::env::var(format!("PANDA_S3_TEST_{k}")).ok();
    let (Some(endpoint), Some(region), Some(bucket), Some(access), Some(sf)) = (
        var("ENDPOINT"),
        var("REGION"),
        var("BUCKET"),
        var("ACCESS_KEY"),
        var("SECRET_FILE"),
    ) else {
        assert!(
            std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"),
            "PANDA_REQUIRE_S3_TESTS=1 mas o servidor S3 de teste não foi configurado"
        );
        eprintln!("AVISO: servidor S3 de teste não configurado; teste pulado");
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

impl Server {
    /// Pasta nova no bucket, como a CLI recebe.
    fn fresh(&self, tag: &str) -> String {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!(
            "{}/{}/cli-{tag}-{}-{unique}",
            self.endpoint,
            self.bucket,
            std::process::id()
        )
    }
}

fn cli(base: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        .args(["--vss", "nunca"])
        .args(args)
        .env_remove("PANDA_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn out(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", out(o)))
}

/// Código do erro em JSON (na saída de erro, depois dos prompts).
fn err_code(o: &Output) -> String {
    let e = String::from_utf8_lossy(&o.stderr);
    let at = e
        .rfind("{\"error\"")
        .unwrap_or_else(|| panic!("sem erro JSON: {}", out(o)));
    let v: serde_json::Value =
        serde_json::from_str(e[at..].trim()).unwrap_or_else(|_| panic!("{}", out(o)));
    v["error"].as_str().unwrap().to_owned()
}

/// Repositório cifrado com um snapshot; devolve (repo, id do snapshot).
fn repo_with_snapshot(b: &Path) -> (PathBuf, String) {
    let repo = b.join("repo");
    let src = b.join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("doc.txt"), b"documento importante").unwrap();
    std::fs::write(src.join("sub").join("dados.bin"), vec![9u8; 300_000]).unwrap();
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "init",
            "--kdf-minimo",
            repo.to_str().unwrap(),
        ],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "snapshot",
            "create",
            repo.to_str().unwrap(),
            "--dir",
            src.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    (repo, json(&o)["snapshotId"].as_str().unwrap().to_owned())
}

/// Algum arquivo debaixo de `dir` contém `needle`?
fn any_file_contains(dir: &Path, needle: &[u8]) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else if std::fs::read(e.path())
                .unwrap()
                .windows(needle.len())
                .any(|w| w == needle)
            {
                return Some(e.path());
            }
        }
    }
    None
}

#[test]
fn s3_destination_from_registration_to_restore() {
    let Some(srv) = server() else { return };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let (repo, snap) = repo_with_snapshot(b);
    let repo_s = repo.to_str().unwrap();
    let loc = srv.fresh("s3");
    let secret = format!("{}\n", srv.secret);
    let add = |extra: &[&str], input: &str| {
        let mut args = vec![
            "--senha-stdin",
            "--json",
            "destino",
            "adicionar",
            repo_s,
            "--s3",
            &loc,
            "--regiao",
            &srv.region,
            "--chave-acesso",
            &srv.access,
        ];
        args.extend_from_slice(extra);
        cli(b, &args, input)
    };

    // Sem região ou sem chave de acesso: recusado pelos argumentos.
    let o = cli(b, &["destino", "adicionar", repo_s, "--s3", &loc], &secret);
    assert!(!o.status.success(), "{}", out(&o));
    // Endereçamento desconhecido.
    let o = add(&["--enderecamento", "outro"], &secret);
    assert_eq!(err_code(&o), "cli.args", "{}", out(&o));
    // Segredo errado: nada cadastrado e o segredo não aparece.
    let o = add(&[], "segredo-errado-da-cli\n");
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    assert!(!out(&o).contains("segredo-errado-da-cli"));
    let o = cli(b, &["--json", "destino", "listar"], "");
    assert_eq!(json(&o), serde_json::json!([]));

    // Certo.
    let o = add(&["--enderecamento", "caminho"], &secret);
    assert!(o.status.success(), "{}", out(&o));
    let id = json(&o)["id"].as_str().unwrap().to_owned();
    let o = cli(b, &["--json", "destino", "listar"], "");
    let list = json(&o);
    assert_eq!(list[0]["kind"], "s3");
    assert_eq!(list[0]["location"], loc.as_str());
    assert_eq!(list[0]["s3"]["bucket"], srv.bucket.as_str());
    assert_eq!(list[0]["s3"]["addressing"], "path");
    assert_eq!(list[0]["s3"]["accessKeyId"], srv.access.as_str());
    assert_eq!(list[0]["secretSaved"], true);
    let o = cli(b, &["destino", "listar"], "");
    assert!(out(&o).contains("bucket S3"), "{}", out(&o));
    assert!(out(&o).contains("guardado neste computador"), "{}", out(&o));
    // Mesma pasta de novo: recusada.
    let o = add(&[], &secret);
    assert_eq!(
        err_code(&o),
        "destination.already_registered",
        "{}",
        out(&o)
    );

    // Envio e conferência sem digitar nada.
    let o = cli(b, &["destino", "enviar", &id[..8]], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("Cópia completa: 1 snapshot(s)"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["destino", "verificar", &loc], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("cópia íntegra"), "{}", out(&o));
    let pw = format!("{PW}\n");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "verificar",
            &id,
            "--completo",
        ],
        &pw,
    );
    assert_eq!(err_code(&o), "destination.download_required", "{}", out(&o));
    let conf = b.join("conferencia");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "destino",
            "verificar",
            &id,
            "--completo",
            "--baixar-em",
            conf.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("1 snapshot(s) relidos e decifrados, 0 com problema"),
        "{}",
        out(&o)
    );

    // O segredo não aparece em nenhum arquivo do aplicativo.
    assert_eq!(any_file_contains(b, srv.secret.as_bytes()), None);

    // Segredo novo errado: recusado e o guardado continua valendo.
    let o = cli(
        b,
        &["--senha-stdin", "--json", "destino", "senha", &id],
        "outro-segredo-errado\n",
    );
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    let o = cli(b, &["destino", "enviar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--senha-stdin", "destino", "senha", &id], &secret);
    assert!(o.status.success(), "{}", out(&o));

    // O original se perde: restauração baixando a cópia.
    std::fs::rename(&repo, b.join("repo-perdido")).unwrap();
    let to = b.join("restaurado");
    let dl = b.join("resgate");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "restore",
            repo_s,
            &snap,
            "--to",
            to.to_str().unwrap(),
            "--copia",
            &id,
            "--baixar-em",
            dl.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Cópia baixada e conferida"), "{}", out(&o));
    assert_eq!(
        std::fs::read(to.join("doc.txt")).unwrap(),
        b"documento importante"
    );
    assert_eq!(
        std::fs::read(to.join("sub").join("dados.bin")).unwrap(),
        vec![9u8; 300_000]
    );

    // Remover apaga o segredo guardado (não a cópia).
    let saved = b
        .join("PandaBackup")
        .join("keys")
        .join(format!("destino-{id}.segredo"));
    assert!(saved.is_file(), "{}", saved.display());
    let o = cli(b, &["destino", "remover", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(!saved.exists());
}

#[test]
fn an_unencrypted_repository_is_refused_for_s3() {
    let Some(srv) = server() else { return };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo-aberto");
    let o = cli(
        b,
        &["repo", "init", "--formato", "2", repo.to_str().unwrap()],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "adicionar",
            repo.to_str().unwrap(),
            "--s3",
            &srv.fresh("aberto"),
            "--regiao",
            &srv.region,
            "--chave-acesso",
            &srv.access,
        ],
        &format!("{}\n", srv.secret),
    );
    assert_eq!(
        err_code(&o),
        "destination.unencrypted_network",
        "{}",
        out(&o)
    );
}

/// Fase 11b pela CLI: destino imutável (bucket com Object Lock do script de
/// teste), linha do tempo e leitura da cópia numa data. O ataque com a
/// credencial do app é testado no motor (`destinations_s3.rs`).
#[test]
fn an_immutable_s3_destination_through_the_cli() {
    let Some(mut srv) = server() else { return };
    let Ok(lock_bucket) = std::env::var("PANDA_S3_LOCK_BUCKET") else {
        assert!(std::env::var("PANDA_REQUIRE_S3_TESTS").as_deref() != Ok("1"));
        return;
    };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let (repo, snap) = repo_with_snapshot(b);
    let repo_s = repo.to_str().unwrap();
    let secret = format!("{}\n", srv.secret);
    let add = |loc: &str, days: &str| {
        cli(
            b,
            &[
                "--senha-stdin",
                "--json",
                "destino",
                "adicionar",
                repo_s,
                "--s3",
                loc,
                "--regiao",
                &srv.region,
                "--chave-acesso",
                &srv.access,
                "--enderecamento",
                "caminho",
                "--imutavel-dias",
                days,
            ],
            &secret,
        )
    };
    // Bucket comum: recusado, nada cadastrado.
    let o = add(&srv.fresh("comum"), "1");
    assert_eq!(err_code(&o), "destination.not_immutable", "{}", out(&o));
    let o = cli(b, &["--json", "destino", "listar"], "");
    assert_eq!(json(&o), serde_json::json!([]));
    // Prazo maior que a retenção padrão do bucket (1 dia): recusado.
    srv.bucket = lock_bucket;
    let o = add(&srv.fresh("longo"), "30");
    assert_eq!(err_code(&o), "destination.not_immutable", "{}", out(&o));
    // Certo.
    let loc = srv.fresh("trava");
    let o = add(&loc, "1");
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["lock"]["mode"], "COMPLIANCE");
    assert_eq!(v["lock"]["minDays"], 1);
    let id = v["id"].as_str().unwrap().to_owned();

    let before_send = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let o = cli(b, &["destino", "enviar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("Destino imutável: tudo na cópia travado até pelo menos"),
        "{}",
        out(&o)
    );
    assert!(out(&o).contains("estendida agora"), "{}", out(&o));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let after_send = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let o = cli(b, &["destino", "listar"], "");
    assert!(
        out(&o).contains("IMUTÁVEL: trava COMPLIANCE de pelo menos 1 dia(s)"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["--json", "destino", "listar"], "");
    assert!(
        json(&o)[0]["lock"]["renewedUntil"].is_string(),
        "{}",
        out(&o)
    );

    // Linha do tempo: só arquivos novos.
    let o = cli(b, &["destino", "historico", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("Nada gravado por cima nem apagado."),
        "{}",
        out(&o)
    );

    // Data inválida.
    let o = cli(
        b,
        &[
            "--json",
            "destino",
            "baixar",
            &id,
            b.join("x").to_str().unwrap(),
            "--em",
            "ontem",
        ],
        "",
    );
    assert_eq!(err_code(&o), "cli.args", "{}", out(&o));
    // Antes do envio a cópia não existia.
    let o = cli(
        b,
        &[
            "destino",
            "baixar",
            &id,
            b.join("vazia").to_str().unwrap(),
            "--em",
            &before_send,
        ],
        "",
    );
    assert!(!o.status.success(), "{}", out(&o));
    // Depois do envio: a cópia inteira, e a restauração dela.
    let o = cli(
        b,
        &[
            "destino",
            "baixar",
            &id,
            b.join("baixada").to_str().unwrap(),
            "--em",
            &after_send,
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Cópia como era em"), "{}", out(&o));
    std::fs::rename(&repo, b.join("repo-perdido")).unwrap();
    let to = b.join("restaurado");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "restore",
            repo_s,
            &snap,
            "--to",
            to.to_str().unwrap(),
            "--copia",
            &id,
            "--baixar-em",
            b.join("resgate").to_str().unwrap(),
            "--em",
            &after_send,
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read(to.join("doc.txt")).unwrap(),
        b"documento importante"
    );
    assert_eq!(
        std::fs::read(to.join("sub").join("dados.bin")).unwrap(),
        vec![9u8; 300_000]
    );
}

/// R135: computador novo, sem cadastro, só com a cópia no bucket S3.
#[test]
fn a_new_computer_recovers_from_the_bucket_copy_alone() {
    let Some(srv) = server() else { return };
    let old = tempfile::tempdir().unwrap();
    let b = old.path();
    let (repo, snap) = repo_with_snapshot(b);
    let loc = srv.fresh("recuperar");
    let secret = format!("{}\n", srv.secret);
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "destino",
            "adicionar",
            repo.to_str().unwrap(),
            "--s3",
            &loc,
            "--regiao",
            &srv.region,
            "--chave-acesso",
            &srv.access,
            "--enderecamento",
            "caminho",
        ],
        &secret,
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["destino", "enviar", &loc], "");
    assert!(o.status.success(), "{}", out(&o));

    let new = tempfile::tempdir().unwrap();
    let n = new.path();
    let to = n.join("baixada");
    let to_s = to.to_str().unwrap();
    let recover = |input: &str| {
        cli(
            n,
            &[
                "--senha-stdin",
                "--json",
                "destino",
                "recuperar",
                to_s,
                "--s3",
                &loc,
                "--regiao",
                &srv.region,
                "--chave-acesso",
                &srv.access,
                "--enderecamento",
                "caminho",
            ],
            input,
        )
    };
    let o = recover("segredo-errado-da-cli\n");
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    assert!(!out(&o).contains("segredo-errado-da-cli"));
    assert!(!to.join("PANDA-REPOSITORY").exists());
    let o = recover(&secret);
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["complete"], true, "{v}");
    assert_eq!(v["snapshots"], 1, "{v}");
    assert!(!out(&o).contains(&srv.secret));

    let o = cli(
        n,
        &["--senha-stdin", "repo", "abrir", to_s],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let back = n.join("restaurado");
    let o = cli(
        n,
        &[
            "--senha-stdin",
            "restore",
            to_s,
            &snap,
            "--to",
            back.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read(back.join("doc.txt")).unwrap(),
        b"documento importante"
    );
}

/// R135: sem cadastro não há repositório esperado; um servidor que sirva
/// uma cópia SEM criptografia (que abriria sem senha, com o conteúdo que
/// o servidor quisesse) é recusado antes de baixar qualquer coisa.
#[test]
fn recovering_an_unencrypted_copy_is_refused() {
    use panda_storage::StorageProvider;
    let Some(srv) = server() else { return };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let plain = b.join("sem-cripto");
    let o = cli(
        b,
        &["repo", "init", "--formato", "2", plain.to_str().unwrap()],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let loc = srv.fresh("sem-cripto");
    let target =
        panda_storage::S3Target::parse(&loc, &srv.region, Some(panda_storage::Addressing::Path))
            .unwrap();
    let auth = panda_storage::S3Auth {
        access_key: srv.access.clone(),
        secret: zeroize::Zeroizing::new(srv.secret.clone()),
    };
    let p = panda_storage::S3Provider::connect(target, auth, "tmp").unwrap();
    let header = std::fs::read(plain.join("PANDA-REPOSITORY")).unwrap();
    p.put_new(
        &panda_storage::Key::new("PANDA-REPOSITORY").unwrap(),
        &header,
    )
    .unwrap();
    let to = b.join("baixada");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "recuperar",
            to.to_str().unwrap(),
            "--s3",
            &loc,
            "--regiao",
            &srv.region,
            "--chave-acesso",
            &srv.access,
            "--enderecamento",
            "caminho",
        ],
        &format!("{}\n", srv.secret),
    );
    assert_eq!(err_code(&o), "destination.copy_unencrypted", "{}", out(&o));
    assert!(!to.join("PANDA-REPOSITORY").exists());
}
