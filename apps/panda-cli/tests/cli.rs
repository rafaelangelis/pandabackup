//! Testes ponta a ponta do binário `pandabackup-cli`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn cli(base: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        // Sem cópia de sombra: com administrador (CI), o modo automático
        // leria arquivos em uso e mudaria o que estes testes conferem. O
        // VSS tem testes próprios (tests/vss.rs).
        .args(["--vss", "nunca"])
        .args(args)
        .env_remove("PANDA_LOG")
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn status_on_empty_base_creates_nothing() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["catalog", "status"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("não inicializado"));
    assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 0);
}

#[test]
fn init_status_verify_roundtrip() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["--json", "catalog", "init"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["created"], true);
    assert_eq!(v["report"]["schemaVersion"], 14);
    let id = v["info"]["catalogId"].as_str().unwrap().to_owned();

    let o = cli(base.path(), &["--json", "catalog", "init"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["created"], false);
    assert_eq!(v["report"]["migrationsApplied"], serde_json::json!([]));
    assert_eq!(v["info"]["catalogId"], id.as_str());

    let o = cli(base.path(), &["--json", "catalog", "status"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["state"], "upToDate");
    assert_eq!(v["schemaVersion"], 14);

    let o = cli(base.path(), &["catalog", "verify"]);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert!(stdout(&o).contains("OK"));
}

#[test]
fn verify_without_catalog_fails_clearly() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["catalog", "verify"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("catalog.not_initialized"));
}

#[test]
fn wrong_key_fails_with_code_and_sqlcipher_logs_stay_silent() {
    let base = tempfile::tempdir().unwrap();
    assert!(cli(base.path(), &["catalog", "init"]).status.success());
    let key = base
        .path()
        .join("PandaBackup")
        .join("catalog")
        .join("catalog.key");
    std::fs::remove_file(&key).unwrap();
    panda_keystore::create_new(&key).unwrap();

    for cmd in [["catalog", "status"], ["catalog", "verify"]] {
        let o = cli(base.path(), &cmd);
        assert_eq!(o.status.code(), Some(1), "{cmd:?}");
        let err = stderr(&o);
        assert!(err.contains("catalog.wrong_key_or_not_catalog"), "{err}");
        // O log nativo do SQLCipher ("ERROR CORE ... hmac check failed")
        // não pode escapar para o stderr.
        assert!(!err.contains("CORE"), "log do SQLCipher vazou: {err}");
        assert!(
            !err.to_lowercase().contains("hmac"),
            "log do SQLCipher vazou: {err}"
        );
        assert_eq!(err.lines().count(), 1, "saída inesperada: {err}");
    }
}

#[test]
fn logs_are_written_without_secrets_or_user_name() {
    let base = tempfile::tempdir().unwrap();
    assert!(cli(base.path(), &["catalog", "init"]).status.success());
    // Segunda execução: a pasta de logs já existe, então há log.
    assert!(cli(base.path(), &["catalog", "verify"]).status.success());
    let logs = base.path().join("PandaBackup").join("logs");
    let file = std::fs::read_dir(&logs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().contains("cli"))
        .expect("arquivo de log da CLI");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("catálogo aberto"), "{text}");
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("linha JSON válida");
    }
    if let Ok(user) = std::env::var("USERNAME") {
        assert!(!text.contains(&user), "nome do usuário no log: {text}");
    }
    let key = base
        .path()
        .join("PandaBackup")
        .join("catalog")
        .join("catalog.key");
    let raw = panda_keystore::load(&key).unwrap().sqlcipher_raw_key();
    let hex = std::str::from_utf8(&raw[2..66]).unwrap().to_owned();
    assert!(!text.contains(&hex), "chave no log");
}

#[test]
fn paths_command_lists_dirs() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["paths"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("PandaBackup"));
}

// ------------------------------------------------ repositório e snapshots

fn json(o: &Output) -> serde_json::Value {
    assert!(o.status.success(), "{}{}", stdout(o), stderr(o));
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn repository_and_snapshot_end_to_end() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("origem");
    std::fs::create_dir(&src).unwrap();
    let a = src.join("relatório.txt");
    std::fs::write(&a, b"conteudo").unwrap();
    let big = src.join("grande.bin");
    std::fs::write(&big, vec![7u8; 9 * 1024 * 1024]).unwrap();

    let o = cli(base.path(), &["repo", "init", "--formato", "2", repo_s]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("SEM criptografia"), "{}", stdout(&o));
    assert!(stdout(&o).contains("somente este usuário"));

    let o = cli(
        base.path(),
        &[
            "snapshot",
            "create",
            repo_s,
            "--file",
            a.to_str().unwrap(),
            "--file",
            big.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("SEM criptografia"));
    assert!(stdout(&o).contains("Snapshot concluído"));

    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["status"], "committed");
    assert_eq!(arr[0]["entryCount"], 2);
    let id = arr[0]["id"].as_str().unwrap().to_owned();

    let show = json(&cli(
        base.path(),
        &["--json", "snapshot", "show", repo_s, &id],
    ));
    let entries = show["manifest"]["entries"].as_array().unwrap();
    let grande = entries
        .iter()
        .find(|e| e["path"][0] == "grande.bin")
        .unwrap();
    // Formato 2: bytes iguais não têm fronteira natural → pedaços do
    // tamanho máximo (4 MiB): 4 + 4 + 1 MiB; os dois primeiros são o mesmo
    // objeto.
    let segs = grande["segments"].as_array().unwrap();
    assert_eq!(segs.len(), 3);
    assert_eq!(segs[0]["objectId"], segs[1]["objectId"]);
    assert_ne!(segs[1]["objectId"], segs[2]["objectId"]);

    let o = cli(base.path(), &["repo", "verify", repo_s, "--full"]);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert!(stdout(&o).contains("Resultado: OK"));
    assert!(stdout(&o).contains(&format!("{} bytes", 8 + 9 * 1024 * 1024)));

    let repos = json(&cli(base.path(), &["--json", "repo", "list"]));
    assert_eq!(repos.as_array().unwrap().len(), 1);
}

#[test]
fn corruption_gives_exit_code_2_and_marks_snapshot_degraded() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let f = base.path().join("a.txt");
    std::fs::write(&f, b"dados").unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );
    assert!(
        cli(
            base.path(),
            &["snapshot", "create", repo_s, "--file", f.to_str().unwrap()]
        )
        .status
        .success()
    );
    // Altera um byte do conteúdo do único objeto.
    let objects = repo.join("objects");
    let sub = std::fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let obj = std::fs::read_dir(sub.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let mut b = std::fs::read(obj.path()).unwrap();
    b[16] ^= 1;
    std::fs::write(obj.path(), b).unwrap();

    let o = cli(base.path(), &["repo", "verify", repo_s]);
    assert_eq!(o.status.code(), Some(0), "rápida não relê conteúdo");
    let o = cli(base.path(), &["repo", "verify", repo_s, "--full"]);
    assert_eq!(o.status.code(), Some(2), "{}", stdout(&o));
    assert!(stdout(&o).contains("object.corrupt"), "{}", stdout(&o));
    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    assert_eq!(list[0]["status"], "degraded");
}

#[test]
fn init_refuses_non_empty_folder_and_create_refuses_folders() {
    let base = tempfile::tempdir().unwrap();
    let busy = base.path().join("ocupada");
    std::fs::create_dir(&busy).unwrap();
    std::fs::write(busy.join("meu.txt"), b"x").unwrap();
    let o = cli(
        base.path(),
        &["repo", "init", "--formato", "2", busy.to_str().unwrap()],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("repo.not_empty"));
    assert_eq!(std::fs::read(busy.join("meu.txt")).unwrap(), b"x");

    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );
    let o = cli(
        base.path(),
        &[
            "snapshot",
            "create",
            repo_s,
            "--file",
            busy.to_str().unwrap(),
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("engine.source_file"), "{}", stderr(&o));
    let o = cli(base.path(), &["snapshot", "list", repo_s]);
    assert!(stdout(&o).contains("Nenhum snapshot"));
    let o = cli(base.path(), &["snapshot", "list", busy.to_str().unwrap()]);
    assert!(stderr(&o).contains("repo.not_a_repository"));
}

#[test]
fn catalog_sync_rebuilds_lost_catalog() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let f = base.path().join("a.txt");
    std::fs::write(&f, b"dados").unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );
    assert!(
        cli(
            base.path(),
            &["snapshot", "create", repo_s, "--file", f.to_str().unwrap()]
        )
        .status
        .success()
    );
    // Outro "computador": pasta de dados nova, mesmo repositório.
    let other = tempfile::tempdir().unwrap();
    let v = json(&cli(other.path(), &["--json", "catalog", "sync", repo_s]));
    assert_eq!(v["sync"]["discovered"], 1);
    let list = json(&cli(other.path(), &["--json", "snapshot", "list", repo_s]));
    assert_eq!(list[0]["status"], "committed");
}

fn tree_bytes(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                stack.push(p);
                out.push((rel, None));
            } else {
                out.push((rel, Some(std::fs::read(&p).unwrap())));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn folder_backup_and_verified_restore_end_to_end() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("Meus Documentos");
    std::fs::create_dir_all(src.join("Fotos").join("2024")).unwrap();
    std::fs::create_dir(src.join("vazia")).unwrap();
    std::fs::write(src.join("relatório.txt"), "ação".as_bytes()).unwrap();
    std::fs::write(
        src.join("Fotos").join("2024").join("praia 🌊.jpg"),
        vec![9u8; 9_000_000],
    )
    .unwrap();
    std::fs::write(src.join("vazio.bin"), b"").unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );

    let o = cli(
        base.path(),
        &["snapshot", "create", repo_s, "--dir", src.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("SEM criptografia"), "{out}");
    assert!(out.contains("3 arquivo(s), 3 pasta(s)"), "{out}");
    assert!(
        out.contains("Todos os itens da pasta foram copiados"),
        "{out}"
    );

    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    assert_eq!(list[0]["status"], "committed");
    assert_eq!(list[0]["sourcePath"], src.to_str().unwrap());
    assert_eq!(list[0]["skippedCount"], 0);
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let o = cli(base.path(), &["snapshot", "show", repo_s, &id]);
    assert!(stdout(&o).contains(r"[pasta] Fotos\2024"), "{}", stdout(&o));
    assert!(stdout(&o).contains("(versão 4)"), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("Preserva:   conteúdo, datas, atributos, permissões"),
        "{}",
        stdout(&o)
    );

    let dest = base.path().join("restaurado");
    let dest_s = dest.to_str().unwrap();
    let o = cli(base.path(), &["restore", repo_s, &id, "--to", dest_s]);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert!(stdout(&o).contains("Restauração concluída e conferida"));
    assert_eq!(tree_bytes(&dest), tree_bytes(&src));
    assert!(
        stdout(&o).contains("elas NÃO foram aplicadas (use --permissoes"),
        "{}",
        stdout(&o)
    );
    // Com --permissoes: aplicadas e contadas (manifest v4, ADR-032).
    let dest2 = base.path().join("com permissoes");
    let o = cli(
        base.path(),
        &[
            "restore",
            repo_s,
            &id,
            "--to",
            dest2.to_str().unwrap(),
            "--permissoes",
        ],
    );
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert!(
        stdout(&o).contains("Permissões aplicadas em 6 item(ns)"),
        "{}",
        stdout(&o)
    );
    assert_eq!(tree_bytes(&dest2), tree_bytes(&src));

    // Nunca sobrescreve: o destino já existe.
    std::fs::write(dest.join("relatório.txt"), b"editado pelo usuario").unwrap();
    let o = cli(base.path(), &["restore", repo_s, &id, "--to", dest_s]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stderr(&o).contains("restore.destination_exists"),
        "{}",
        stderr(&o)
    );
    assert_eq!(
        std::fs::read(dest.join("relatório.txt")).unwrap(),
        b"editado pelo usuario"
    );

    // Só uma subpasta.
    let part = base.path().join("so-fotos");
    let o = cli(
        base.path(),
        &[
            "restore",
            repo_s,
            &id,
            "--to",
            part.to_str().unwrap(),
            "--path",
            "fotos/2024",
        ],
    );
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert_eq!(
        std::fs::read(part.join("2024").join("praia 🌊.jpg"))
            .unwrap()
            .len(),
        9_000_000
    );
    let o = cli(
        base.path(),
        &[
            "restore",
            repo_s,
            &id,
            "--to",
            part.to_str().unwrap(),
            "--path",
            r"..\x",
        ],
    );
    assert!(
        stderr(&o).contains("restore.invalid_selection"),
        "{}",
        stderr(&o)
    );

    // Escolher --dir e --file juntos, ou nenhum, é erro de uso.
    let o = cli(base.path(), &["snapshot", "create", repo_s]);
    assert_eq!(o.status.code(), Some(2));
    let o = cli(
        base.path(),
        &[
            "snapshot",
            "create",
            repo_s,
            "--dir",
            src.to_str().unwrap(),
            "--file",
            "x",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn restore_with_corrupt_object_never_creates_the_destination() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("origem");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"dados importantes").unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );
    assert!(
        cli(
            base.path(),
            &["snapshot", "create", repo_s, "--dir", src.to_str().unwrap()]
        )
        .status
        .success()
    );
    let id = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sub = std::fs::read_dir(repo.join("objects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let obj = std::fs::read_dir(sub.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let mut b = std::fs::read(obj.path()).unwrap();
    b[20] ^= 1;
    std::fs::write(obj.path(), b).unwrap();

    let dest = base.path().join("restaurado");
    let o = cli(
        base.path(),
        &["restore", repo_s, &id, "--to", dest.to_str().unwrap()],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("repo.object_corrupt"), "{}", stderr(&o));
    assert!(stderr(&o).contains("NÃO foi criado"), "{}", stderr(&o));
    assert!(!dest.exists());
    // Na próxima tentativa, o usuário é avisado da pasta parcial anterior.
    let o = cli(
        base.path(),
        &["restore", repo_s, &id, "--to", dest.to_str().unwrap()],
    );
    assert!(
        stdout(&o).contains("restauração interrompida anterior"),
        "{}",
        stdout(&o)
    );
}

/// `monitor run` num processo real: lê a saída até `want` aparecer.
fn spawn_monitor(base: &Path) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        // Sem cópia de sombra: com administrador (CI), o modo automático
        // leria arquivos em uso e mudaria o que estes testes conferem. O
        // VSS tem testes próprios (tests/vss.rs).
        .args(["--vss", "nunca"])
        .args(["monitor", "run"])
        .env_remove("PANDA_LOG")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

fn read_until(child: &mut std::process::Child, want: &str) -> String {
    use std::io::BufRead;
    let out = child.stdout.as_mut().unwrap();
    let mut seen = String::new();
    for line in std::io::BufReader::new(out).lines() {
        let line = line.unwrap();
        seen.push_str(&line);
        seen.push('\n');
        if line.contains(want) {
            return seen;
        }
    }
    panic!("saída terminou sem \"{want}\":\n{seen}");
}

#[test]
fn monitor_add_run_status_and_remove() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("Documentos");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    let src_s = src.to_str().unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );

    let o = cli(
        base.path(),
        &[
            "monitor",
            "add",
            repo_s,
            "--dir",
            src_s,
            "--estabilidade",
            "10x",
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("monitor.settings"), "{}", stderr(&o));
    // A pasta de dados do próprio aplicativo não pode ser monitorada.
    let o = cli(
        base.path(),
        &[
            "monitor",
            "add",
            repo_s,
            "--dir",
            base.path().to_str().unwrap(),
        ],
    );
    assert!(stderr(&o).contains("monitor.folder"), "{}", stderr(&o));

    let o = cli(
        base.path(),
        &[
            "monitor",
            "add",
            repo_s,
            "--dir",
            src_s,
            "--estabilidade",
            "300ms",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let o = cli(base.path(), &["monitor", "add", repo_s, "--dir", src_s]);
    assert!(stderr(&o).contains("catalog.duplicate"), "{}", stderr(&o));
    let st = json(&cli(base.path(), &["--json", "monitor", "status"]));
    let id = st[0]["folder"]["id"].as_str().unwrap().to_owned();
    assert_eq!(st[0]["folder"]["state"], "stopped");

    let mut child = spawn_monitor(base.path());
    let out = read_until(&mut child, "Backup gravado");
    assert!(out.contains("SEM criptografia"), "{out}");
    // Um segundo monitor ao mesmo tempo é recusado.
    let o = cli(base.path(), &["monitor", "run"]);
    assert!(
        stderr(&o).contains("monitor.already_running"),
        "{}",
        stderr(&o)
    );
    std::fs::write(src.join("b.txt"), b"b").unwrap();
    read_until(&mut child, "Backup gravado");
    // Encerrado sem aviso (como numa queda).
    child.kill().unwrap();
    child.wait().unwrap();

    let st = json(&cli(base.path(), &["--json", "monitor", "status"]));
    assert_eq!(
        st[0]["folder"]["state"], "active",
        "parada não foi ordenada"
    );
    assert_eq!(st[0]["folder"]["pendingEvents"], 0);
    let mut child = spawn_monitor(base.path());
    let out = read_until(&mut child, "Conferido");
    assert!(out.contains("interrompido sem aviso"), "{out}");
    child.kill().unwrap();
    child.wait().unwrap();
    let o = cli(base.path(), &["monitor", "status"]);
    assert!(stdout(&o).contains("Lacunas recentes"), "{}", stdout(&o));

    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    assert_eq!(list.as_array().unwrap().len(), 2);
    // Linha do tempo da pasta monitorada (Fase 5): versões do monitor e a
    // lacuna da parada sem aviso.
    let o = cli(base.path(), &["history", "timeline", repo_s, src_s]);
    let out = stdout(&o);
    assert!(o.status.success(), "{out}{}", stderr(&o));
    assert!(out.contains("b.txt"), "{out}");
    assert!(out.contains("Lacunas do monitor"), "{out}");
    let b = src.join("b.txt");
    let v = json(&cli(
        base.path(),
        &["--json", "history", "versions", repo_s, b.to_str().unwrap()],
    ));
    assert_eq!(v["entries"][0]["change"], "added");
    let o = cli(base.path(), &["monitor", "remove", &id]);
    assert!(
        stdout(&o).contains("Nenhum backup foi apagado"),
        "{}",
        stdout(&o)
    );
    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    assert_eq!(list.as_array().unwrap().len(), 2);
    let o = cli(base.path(), &["monitor", "run"]);
    assert!(
        stderr(&o).contains("nenhuma pasta monitorada"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn history_versions_timeline_deleted_compare_and_restore_of_a_version() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("Docs");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    let rel = src.join("relatório.txt");
    let rel_s = rel.to_str().unwrap();
    let x = src.join("sub").join("x.txt");
    let src_s = src.to_str().unwrap();
    std::fs::write(&rel, b"versao 1").unwrap();
    std::fs::write(&x, b"x").unwrap();
    assert!(
        cli(base.path(), &["repo", "init", "--formato", "2", repo_s])
            .status
            .success()
    );
    let backup = || {
        let o = cli(base.path(), &["snapshot", "create", repo_s, "--dir", src_s]);
        assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    };
    backup();
    std::fs::write(&rel, b"versao 2, maior").unwrap();
    std::fs::remove_file(&x).unwrap();
    backup();
    let original = std::fs::read(&rel).unwrap();
    let modified = std::fs::metadata(&rel).unwrap().modified().unwrap();

    let v = json(&cli(
        base.path(),
        &["--json", "history", "versions", repo_s, rel_s],
    ));
    let entries = v["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1]["number"], 2);
    assert_eq!(entries[1]["change"], "modified");
    assert_eq!(v["existsNow"], true);
    let o = cli(base.path(), &["history", "versions", repo_s, rel_s]);
    assert!(stdout(&o).contains("conteúdo alterado"), "{}", stdout(&o));

    let o = cli(base.path(), &["history", "timeline", repo_s, src_s]);
    let out = stdout(&o);
    assert!(
        out.contains("excluído") && out.contains(r"sub\x.txt"),
        "{out}"
    );
    let o = cli(
        base.path(),
        &[
            "history",
            "timeline",
            repo_s,
            src_s,
            "--desde",
            "31/12/2026",
        ],
    );
    assert!(stderr(&o).contains("history.date"), "{}", stderr(&o));
    let o = cli(
        base.path(),
        &["history", "timeline", repo_s, src_s, "--ate", "2000-01-01"],
    );
    assert!(stdout(&o).contains("Nenhuma mudança"), "{}", stdout(&o));

    let d = json(&cli(base.path(), &["--json", "history", "deleted", repo_s]));
    assert_eq!(d[0]["deleted"][0]["path"], r"sub\x.txt");
    let c = json(&cli(
        base.path(),
        &["--json", "history", "compare", repo_s, rel_s, "1", "2"],
    ));
    assert_eq!(c["sameContent"], false);
    assert_eq!(c["samePath"], true);

    // Restaurar a versão 1 (e a de um arquivo excluído) em pastas novas.
    let to = base.path().join("volta");
    let o = cli(
        base.path(),
        &[
            "restore",
            repo_s,
            "--file",
            rel_s,
            "--versao",
            "1",
            "--to",
            to.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert_eq!(
        std::fs::read(to.join("relatório.txt")).unwrap(),
        b"versao 1"
    );
    let to = base.path().join("volta-x");
    let o = cli(
        base.path(),
        &[
            "restore",
            repo_s,
            "--file",
            x.to_str().unwrap(),
            "--versao",
            "1",
            "--to",
            to.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert_eq!(std::fs::read(to.join("x.txt")).unwrap(), b"x");
    // O original não foi tocado.
    assert_eq!(std::fs::read(&rel).unwrap(), original);
    assert_eq!(
        std::fs::metadata(&rel).unwrap().modified().unwrap(),
        modified
    );

    // Erros claros.
    let to = base.path().join("nunca");
    let to_s = to.to_str().unwrap();
    let o = cli(
        base.path(),
        &[
            "restore", repo_s, "--file", rel_s, "--versao", "9", "--to", to_s,
        ],
    );
    assert!(stderr(&o).contains("history.no_version"), "{}", stderr(&o));
    let o = cli(
        base.path(),
        &["restore", repo_s, "--file", rel_s, "--to", to_s],
    );
    assert_eq!(o.status.code(), Some(2), "falta --versao");
    let fora = base.path().join("fora.txt");
    let o = cli(
        base.path(),
        &["history", "versions", repo_s, fora.to_str().unwrap()],
    );
    assert!(stderr(&o).contains("history.not_found"), "{}", stderr(&o));
    let o = cli(base.path(), &["history", "versions", repo_s, src_s]);
    assert!(stderr(&o).contains("history.is_source"), "{}", stderr(&o));
    assert!(!to.exists());
}

/// Bytes pseudoaleatórios determinísticos (xorshift), sem dependências.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn format_2_measures_reuse_simulated_gc_and_missing_key() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = base.path().join("origem");
    std::fs::create_dir(&src).unwrap();
    let big = noise(42, 12 * 1024 * 1024);
    std::fs::write(src.join("grande.bin"), &big).unwrap();
    let src_s = src.to_str().unwrap();

    let o = cli(base.path(), &["repo", "init", "--formato", "2", repo_s]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("Formato 2"), "{out}");
    assert!(
        out.contains("index.key") && out.contains("SEM proteção"),
        "{out}"
    );
    let repos = json(&cli(base.path(), &["--json", "repo", "list"]));
    assert_eq!(repos[0]["formatVersion"], 2);

    let first = json(&cli(
        base.path(),
        &["--json", "snapshot", "create", repo_s, "--dir", src_s],
    ));
    let c1 = &first["commit"];
    assert_eq!(c1["bytesRead"], big.len());
    assert_eq!(c1["newObjectBytes"], big.len());
    assert_eq!(c1["reusedObjects"], 0);

    // Inserção de 1000 bytes no meio: só os pedaços vizinhos são novos.
    let mut edited = big.clone();
    edited.splice(6 * 1024 * 1024..6 * 1024 * 1024, noise(7, 1000));
    std::fs::write(src.join("grande.bin"), &edited).unwrap();
    let o = cli(base.path(), &["snapshot", "create", repo_s, "--dir", src_s]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("Lido da origem: 12583912 bytes"), "{out}");
    assert!(out.contains("Já existentes, reaproveitados"), "{out}");
    let list = json(&cli(base.path(), &["--json", "snapshot", "list", repo_s]));
    let second = list[0]["id"].as_str().unwrap().to_owned();
    let show = json(&cli(
        base.path(),
        &["--json", "snapshot", "show", repo_s, &second],
    ));
    let m = &show["metrics"];
    let new_bytes = m["newObjectBytes"].as_u64().unwrap();
    let reused = m["reusedObjectBytes"].as_u64().unwrap();
    assert_eq!(new_bytes + reused, edited.len() as u64, "{m}");
    assert!(new_bytes <= 8 * 1024 * 1024, "no máximo 2 pedaços: {m}");
    assert!(reused >= 4 * 1024 * 1024, "{m}");

    let o = cli(base.path(), &["repo", "verify", repo_s, "--full"]);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("(formato 2)") && out.contains("Resultado: OK"),
        "{out}"
    );

    // Coleta simulada: nada sem uso, nada apagado. A coleta real (Fase 10),
    // sem marcas nem sobras, também não apaga nada.
    let before = tree_bytes(&repo);
    let o = cli(base.path(), &["repo", "gc", repo_s, "--simular"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("nada foi apagado"));
    let plan = json(&cli(
        base.path(),
        &["--json", "repo", "gc", repo_s, "--simular"],
    ));
    assert_eq!(plan["orphanObjects"].as_array().unwrap().len(), 0);
    assert!(plan["blocked"].as_array().unwrap().is_empty());
    assert!(plan["due"].as_array().unwrap().is_empty());
    let o = cli(base.path(), &["repo", "gc", repo_s]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("0 snapshot(s) removido(s)"),
        "{}",
        stdout(&o)
    );
    assert_eq!(
        tree_bytes(&repo)
            .into_iter()
            .filter(|(p, _)| p != "repo.lock")
            .collect::<Vec<_>>(),
        before
            .into_iter()
            .filter(|(p, _)| p != "repo.lock")
            .collect::<Vec<_>>()
    );

    // Restauração do segundo snapshot, byte a byte.
    let dest = base.path().join("restaurado");
    let o = cli(
        base.path(),
        &["restore", repo_s, &second, "--to", dest.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert_eq!(std::fs::read(dest.join("grande.bin")).unwrap(), edited);

    // Sem a chave: recusa clara, nada recriado.
    std::fs::rename(repo.join("index.key"), base.path().join("chave")).unwrap();
    let o = cli(base.path(), &["snapshot", "list", repo_s]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("repo.key_missing"), "{}", stderr(&o));
    assert!(!repo.join("index.key").exists());
    std::fs::rename(base.path().join("chave"), repo.join("index.key")).unwrap();
    let o = cli(base.path(), &["repo", "verify", repo_s]);
    assert!(o.status.success(), "{}", stdout(&o));
}

/// Agente B2: `agente vss` num serviço que não existe diz isso (estado) e
/// ligar/desligar exige administrador ou serviço instalado.
#[test]
fn agente_vss_on_a_missing_service() {
    let base = tempfile::tempdir().unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base.path())
        .args([
            "--json",
            "agente",
            "vss",
            "estado",
            "--nome",
            "PandaNaoExisteB2",
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["error"], "agent.not_installed");
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base.path())
        .args([
            "--json",
            "agente",
            "vss",
            "ligar",
            "--nome",
            "PandaNaoExisteB2",
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    let code = e["error"].as_str().unwrap();
    assert!(
        code == "agent.needs_admin" || code == "agent.not_installed",
        "{code}"
    );
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .args(["agente", "vss", "outra-coisa"])
        .output()
        .unwrap();
    assert!(!o.status.success());
}
