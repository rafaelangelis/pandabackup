use super::*;
use migrations::Migration;
use std::sync::{Arc, Barrier};

const APP: &str = "0.1.0-test";

/// Última versão real do esquema e a próxima (usada por migrações de teste).
const LATEST: u32 = 14;
const NEXT: u32 = LATEST + 1;

const M2_OK: Migration = Migration {
    version: NEXT,
    name: "teste_ok",
    sql: "CREATE TABLE teste_nova (id INTEGER PRIMARY KEY) STRICT;",
};
const M2_FAIL: Migration = Migration {
    version: NEXT,
    name: "teste_falha",
    // A primeira instrução funciona, a segunda falha: tudo deve ser desfeito.
    sql: "CREATE TABLE teste_nova (id INTEGER PRIMARY KEY) STRICT;
          INSERT INTO tabela_inexistente VALUES (1);",
};

fn fresh() -> (tempfile::TempDir, CatalogPaths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = CatalogPaths::in_dir(dir.path());
    (dir, paths)
}

fn list_with(extra: Migration) -> Vec<Migration> {
    let mut v = MIGRATIONS.to_vec();
    v.push(extra);
    v
}

/// Conexão crua para inspecionar o catálogo nos testes, usando o
/// `PRAGMA key` textual (valida que a chave via FFI é a mesma chave bruta).
fn raw_conn(paths: &CatalogPaths) -> Connection {
    let key = panda_keystore::load(&paths.key).unwrap();
    let raw = key.sqlcipher_raw_key();
    let conn = Connection::open(&paths.db).unwrap();
    conn.pragma_update(None, "key", std::str::from_utf8(&raw).unwrap())
        .unwrap();
    conn.pragma_update(None, "cipher_log_level", "NONE")
        .unwrap();
    conn
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

fn audit_kinds(cat: &Catalog) -> Vec<String> {
    cat.recent_audit_events(100)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

#[test]
fn embedded_migration_list_is_valid() {
    migrations::validate_list(MIGRATIONS).unwrap();
    assert_eq!(migrations::latest_version(MIGRATIONS), LATEST);
}

#[test]
fn creates_fresh_catalog() {
    let (_d, paths) = fresh();
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert!(rep.created && rep.key_created);
    assert_eq!(rep.migrations_applied, (1..=LATEST).collect::<Vec<_>>());
    assert_eq!(rep.pre_migration_backup, None);
    assert_eq!(rep.schema_version, LATEST);
    assert_eq!(cat.info().catalog_id.len(), 36);
    assert_eq!(cat.info().created_by_app_version, APP);
    assert_eq!(audit_kinds(&cat), vec!["catalog.created"]);
    assert!(cat.verify().unwrap().is_ok());
    assert!(
        !paths.backups.exists(),
        "catálogo novo não precisa de cópia"
    );
}

#[test]
fn reopen_is_noop_and_keeps_identity() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    let id = cat.info().catalog_id.clone();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, "9.9.9").unwrap();
    assert!(!rep.created && !rep.key_created);
    assert!(rep.migrations_applied.is_empty());
    assert_eq!(rep.pre_migration_backup, None);
    assert_eq!(cat.info().catalog_id, id);
    assert_eq!(cat.info().created_by_app_version, APP);
}

#[test]
fn files_on_disk_contain_no_plaintext() {
    let (d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.record_audit("teste.marcador", true, Some("MARCADOR_EM_CLARO"))
        .unwrap();
    drop(cat);
    for entry in std::fs::read_dir(d.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!bytes.starts_with(b"SQLite format 3"), "{}", path.display());
        for needle in [
            "MARCADOR_EM_CLARO",
            "catalog_info",
            "audit_events",
            "schema_migrations",
        ] {
            assert!(
                !text.contains(needle),
                "{needle} em claro em {}",
                path.display()
            );
        }
    }
}

#[test]
fn ffi_key_matches_textual_raw_key_pragma() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    let conn = raw_conn(&paths);
    let n: i64 = conn
        .query_row("SELECT count(*) FROM catalog_info", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn wrong_key_is_rejected_and_catalog_untouched() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    let before = std::fs::read(&paths.db).unwrap();
    std::fs::remove_file(&paths.key).unwrap();
    panda_keystore::create_new(&paths.key).unwrap();
    let err = Catalog::open_or_create(&paths, APP).unwrap_err();
    assert!(matches!(err, CatalogError::WrongKeyOrNotCatalog), "{err:?}");
    assert_eq!(std::fs::read(&paths.db).unwrap(), before);
}

#[test]
fn missing_key_never_generates_a_new_one() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    std::fs::remove_file(&paths.key).unwrap();
    let err = Catalog::open_or_create(&paths, APP).unwrap_err();
    assert!(matches!(err, CatalogError::KeyMissing), "{err:?}");
    assert!(!paths.key.exists());
    assert!(matches!(inspect(&paths), Err(CatalogError::KeyMissing)));
}

#[test]
fn plaintext_sqlite_file_is_not_accepted() {
    let (_d, paths) = fresh();
    {
        let c = Connection::open(&paths.db).unwrap();
        c.execute_batch("CREATE TABLE x(a); INSERT INTO x VALUES (1);")
            .unwrap();
    }
    panda_keystore::create_new(&paths.key).unwrap();
    let err = Catalog::open_or_create(&paths, APP).unwrap_err();
    assert!(matches!(err, CatalogError::WrongKeyOrNotCatalog), "{err:?}");
}

#[test]
fn newer_catalog_is_refused_without_changes() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    {
        let c = raw_conn(&paths);
        c.execute(
            "INSERT INTO schema_migrations VALUES (?2, 'futura', ?1, '2030-01-01T00:00:00.000000Z', '9.0.0')",
            rusqlite::params!["f".repeat(64), NEXT],
        )
        .unwrap();
    }
    let err = Catalog::open_or_create(&paths, APP).unwrap_err();
    assert!(
        matches!(
            err,
            CatalogError::NewerThanApp {
                catalog_version: NEXT,
                app_version: LATEST
            }
        ),
        "{err:?}"
    );
    assert!(matches!(
        inspect(&paths),
        Err(CatalogError::NewerThanApp { .. })
    ));
    let c = raw_conn(&paths);
    let n: i64 = c
        .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, i64::from(NEXT));
    assert!(!paths.backups.exists());
}

#[test]
fn tampered_migration_history_is_refused() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    raw_conn(&paths)
        .execute(
            "UPDATE schema_migrations SET checksum = ?1 WHERE version = 1",
            ["0".repeat(64)],
        )
        .unwrap();
    let err = Catalog::open_or_create(&paths, APP).unwrap_err();
    assert!(
        matches!(err, CatalogError::MigrationChecksumMismatch { version: 1 }),
        "{err:?}"
    );
}

#[test]
fn migration_with_backup_succeeds_and_backup_is_restorable() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    let id = cat.info().catalog_id.clone();
    drop(cat);

    let list = list_with(M2_OK);
    assert!(matches!(
        inspect_with(&paths, &list).unwrap(),
        CatalogStatus::NeedsMigration {
            schema_version: LATEST,
            app_version: NEXT
        }
    ));
    let (cat, rep) = open_or_create_with(&paths, APP, &list).unwrap();
    assert_eq!(rep.migrations_applied, vec![NEXT]);
    assert_eq!(rep.schema_version, NEXT);
    let name = rep.pre_migration_backup.clone().unwrap();
    assert!(
        name.starts_with(&format!("catalog-v{LATEST}-pre-v{NEXT}-")),
        "{name}"
    );
    let kinds = audit_kinds(&cat);
    assert!(kinds.contains(&"catalog.backup_created".to_owned()));
    assert!(kinds.contains(&"catalog.migrated".to_owned()));
    assert!(verify_conn(&cat.conn, &list).unwrap().is_ok());
    drop(cat);

    // A cópia abre com a mesma chave, está na versão anterior e é íntegra.
    let key = panda_keystore::load(&paths.key).unwrap();
    let backup = open_keyed(&paths.backups.join(&name), &key, false).unwrap();
    let v: u32 = backup
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, LATEST);
    assert!(!table_exists(&backup, "teste_nova"));
    let bid: String = backup
        .query_row("SELECT catalog_id FROM catalog_info", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bid, id);
    quick_check(&backup).unwrap();
    // Nenhum temporário ficou para trás.
    let partials = std::fs::read_dir(&paths.backups)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".partial")
        })
        .count();
    assert_eq!(partials, 0);
}

#[test]
fn failed_migration_rolls_back_completely() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());

    let err = open_or_create_with(&paths, APP, &list_with(M2_FAIL)).unwrap_err();
    assert!(
        matches!(err, CatalogError::MigrationFailed { version: NEXT, .. }),
        "{err:?}"
    );

    let c = raw_conn(&paths);
    assert!(
        !table_exists(&c, "teste_nova"),
        "DDL parcial não foi desfeita"
    );
    let v: u32 = c
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, LATEST);
    let n: i64 = c
        .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, i64::from(LATEST));
    let failures: i64 = c
        .query_row(
            "SELECT count(*) FROM audit_events WHERE kind='catalog.migration_failed' AND outcome='failure'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(failures, 1);
    drop(c);

    // O aplicativo atual continua abrindo o catálogo normalmente.
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert!(rep.migrations_applied.is_empty());
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn failure_in_first_migration_leaves_no_schema() {
    let (_d, paths) = fresh();
    let bad = [Migration {
        version: 1,
        name: "init_ruim",
        sql: "CREATE TABLE a (x INTEGER) STRICT; CREATE TABLE a (x INTEGER) STRICT;",
    }];
    let err = open_or_create_with(&paths, APP, &bad).unwrap_err();
    assert!(
        matches!(err, CatalogError::MigrationFailed { version: 1, .. }),
        "{err:?}"
    );
    let c = raw_conn(&paths);
    assert!(!table_exists(&c, "a"));
    assert!(!table_exists(&c, "schema_migrations"));
}

#[test]
fn invalid_migration_list_is_rejected() {
    let (_d, paths) = fresh();
    let gap = [Migration {
        version: 2,
        name: "pula_a_1",
        sql: "SELECT 1;",
    }];
    assert!(matches!(
        open_or_create_with(&paths, APP, &gap),
        Err(CatalogError::InvalidMigrationList)
    ));
    assert!(
        !paths.key.exists() && !paths.db.exists(),
        "nada deve ser criado"
    );
}

#[test]
fn corrupted_page_is_detected() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    for i in 0..300 {
        cat.record_audit(
            "teste.volume",
            true,
            Some(&format!("evento {i} {}", "x".repeat(200))),
        )
        .unwrap();
    }
    drop(cat);
    let mut bytes = std::fs::read(&paths.db).unwrap();
    assert!(bytes.len() > 4096 * 4);
    bytes[4096 * 2 + 1500] ^= 0x01;
    std::fs::write(&paths.db, &bytes).unwrap();
    // Ou a abertura falha (quick_check/HMAC), ou a verificação completa acusa.
    match Catalog::open_or_create(&paths, APP) {
        Err(e) => assert!(
            matches!(
                e,
                CatalogError::IntegrityCheckFailed(_)
                    | CatalogError::WrongKeyOrNotCatalog
                    | CatalogError::Sqlite(_)
            ),
            "{e:?}"
        ),
        Ok((cat, _)) => assert!(!cat.verify().unwrap().is_ok(), "corrupção não detectada"),
    }
}

#[test]
fn concurrent_first_open_creates_exactly_one_catalog() {
    let (_d, paths) = fresh();
    let n = 6;
    let barrier = Arc::new(Barrier::new(n));
    let handles: Vec<_> = (0..n)
        .map(|_| {
            let paths = paths.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
                (cat.info().catalog_id.clone(), rep)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let first_id = &results[0].0;
    assert!(results.iter().all(|(id, _)| id == first_id));
    assert_eq!(results.iter().filter(|(_, r)| r.key_created).count(), 1);
    assert_eq!(results.iter().filter(|(_, r)| r.created).count(), 1);
    let migrated: Vec<u32> = results
        .iter()
        .flat_map(|(_, r)| r.migrations_applied.clone())
        .collect();
    assert_eq!(migrated, (1..=LATEST).collect::<Vec<_>>());
}

#[test]
fn inspect_reports_states_without_creating_anything() {
    let (_d, paths) = fresh();
    assert_eq!(inspect(&paths).unwrap(), CatalogStatus::NotInitialized);
    assert!(!paths.key.exists() && !paths.db.exists());
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    let id = cat.info().catalog_id.clone();
    drop(cat);
    match inspect(&paths).unwrap() {
        CatalogStatus::UpToDate {
            schema_version: LATEST,
            info: Some(info),
        } => assert_eq!(info.catalog_id, id),
        other => panic!("{other:?}"),
    }
}

#[test]
fn timestamps_are_utc_rfc3339_micros() {
    let t = now_utc();
    assert_eq!(t.len(), 27, "{t}");
    assert!(t.ends_with('Z'));
    time::OffsetDateTime::parse(&t, &time::format_description::well_known::Rfc3339).unwrap();
}

#[test]
fn close_checkpoints_wal_into_main_file() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.record_audit("teste.fechamento", true, None).unwrap();
    cat.close().unwrap();
    let wal = paths.dir.join(format!("{DB_FILE}-wal"));
    let wal_len = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
    assert_eq!(wal_len, 0, "WAL não foi consolidado no fechamento");
    let c = raw_conn(&paths);
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM audit_events WHERE kind='teste.fechamento'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// Migrações publicadas já foram aplicadas em catálogos reais: o checksum
/// delas não pode mudar nunca. Se este teste falhar, alguém editou uma delas.
#[test]
fn published_migration_checksums_are_frozen() {
    let frozen: &[(u32, &str)] = &[
        (
            1,
            "bdfadc3acdbdd7076cb2982273e1f0377454a6219f29af12c881d0bc339d092f",
        ),
        (
            2,
            "ebd93aeb41d90ddace44300909e13b3b3b67a9c8c52602755ff45184aa1f5dc6",
        ),
        (
            3,
            "529085f9aee569ff33d3c409aeede33fb768d2ed71c760fa1d832567d3fa35ef",
        ),
        (
            4,
            "be2e936b64c6177ff0fd026fa6bf5f750a4e724136612a6bc3a88dec3bc3f1f4",
        ),
        (
            5,
            "05e235ea51c8078cbc0238d4d86d078ca6641c720ae120507c04e5085831e06e",
        ),
        (
            6,
            "d183eae7442501b6a58277858d8f492ee67f70789cb1b2384a5349853923531d",
        ),
        (
            7,
            "7f8cbbf0132e2f1cc982a0d214e032d7dfda02f2be71fa0ffe05de5c4534e09d",
        ),
        (
            8,
            "ef54ca541a8795e4457138df167b3412bae6887bc07b59cd4f8db585aa4fb9a2",
        ),
        (
            9,
            "cf9d1cea8023f12d8cd7bbbeea1f8170e648ef3e97b3190ce6b403cbaa21744f",
        ),
        (
            10,
            "4ed539fa89c17bc32a6b829a2758dec32a450002db6103184a6bba3fe025e02a",
        ),
        (
            11,
            "288cd71c39890674ebcab3cbca0e44da219ad77e2ccc7fcbde07813fbe8ff979",
        ),
        (
            12,
            "2f7c1e26c5053a2495f50aadebc0951a2de08835886c689f5963581e1c247f4e",
        ),
        (
            13,
            "fdeea301521c0828c58f0c3228a3bb61ad73d1693ef6f074eb5696bf17949053",
        ),
    ];
    for (version, expected) in frozen {
        let m = MIGRATIONS.iter().find(|m| m.version == *version).unwrap();
        assert_eq!(m.checksum(), *expected, "migração {version} foi alterada");
    }
}

#[test]
fn checksum_ignores_crlf_line_endings() {
    let lf = Migration {
        version: 1,
        name: "x",
        sql: "CREATE TABLE a (x);\nCREATE TABLE b (y);\n",
    };
    let crlf = Migration {
        version: 1,
        name: "x",
        sql: "CREATE TABLE a (x);\r\nCREATE TABLE b (y);\r\n",
    };
    assert_eq!(lf.checksum(), crlf.checksum());
}

// ------------------------------------------------ repositórios e snapshots

const REPO: &str = "11111111-1111-4111-8111-111111111111";

fn snap(id: &str, status: SnapshotStatus) -> SnapshotRecord {
    let committed = matches!(status, SnapshotStatus::Committed | SnapshotStatus::Degraded);
    SnapshotRecord {
        id: id.into(),
        repository_id: REPO.into(),
        status,
        started_at: Some("2026-12-04T10:00:00.000000Z".into()),
        committed_at: committed.then(|| "2026-12-04T10:00:01.000000Z".into()),
        manifest_id: committed.then(|| "a".repeat(64)),
        entry_count: committed.then_some(3),
        logical_bytes: committed.then_some(u64::from(u32::MAX) + 10),
        status_detail: None,
        source_path: Some(r"C:\Users\Ana\Documentos".into()),
        skipped_count: committed.then_some(2),
    }
}

#[test]
fn v1_catalog_migrates_to_latest_with_backup_and_keeps_data() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..1]).unwrap();
    cat.record_audit("teste.antes", true, None).unwrap();
    let id = cat.info().catalog_id.clone();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (2..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v1-pre-v{LATEST}-"))
    );
    assert_eq!(cat.info().catalog_id, id);
    assert!(audit_kinds(&cat).contains(&"teste.antes".to_owned()));
    assert!(table_exists(&cat.conn, "repositories"));
    assert!(table_exists(&cat.conn, "snapshots"));
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn v2_catalog_migrates_to_latest_keeping_snapshots() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..2]).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    // Linha gravada pelo esquema v2 (sem as colunas novas).
    cat.conn
        .execute(
            "INSERT INTO snapshots (id, repository_id, status, started_at, committed_at,
                                    manifest_id, entry_count, logical_bytes, updated_at)
             VALUES (?1, ?2, 'committed', 's', 'c', ?3, 3, 10, 'u')",
            rusqlite::params![a, REPO, "a".repeat(64)],
        )
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (3..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v2-pre-v{LATEST}-"))
    );
    let got = cat.snapshot(a).unwrap().unwrap();
    assert_eq!(got.status, SnapshotStatus::Committed);
    assert_eq!(got.entry_count, Some(3));
    assert_eq!((got.source_path, got.skipped_count), (None, None));
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn sync_without_source_path_keeps_the_registered_one() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    cat.insert_pending_snapshot(a, REPO, "s", Some(r"D:\Fotos"))
        .unwrap();
    let mut rec = snap(a, SnapshotStatus::Committed);
    rec.source_path = None;
    cat.put_snapshots(&[rec]).unwrap();
    let got = cat.snapshot(a).unwrap().unwrap();
    assert_eq!(got.source_path.as_deref(), Some(r"D:\Fotos"));
    assert_eq!(got.skipped_count, Some(2));
}

#[test]
fn repositories_and_snapshots_roundtrip() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    assert!(
        cat.upsert_repository(REPO, r"D:\Backup\repo", 1, "2026-12-04T09:00:00.000000Z")
            .unwrap()
    );
    assert!(
        !cat.upsert_repository(REPO, r"E:\movido", 1, "2026-12-04T09:00:00.000000Z")
            .unwrap()
    );
    let repos = cat.repositories().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].location, r"E:\movido");

    let a = "22222222-2222-4222-8222-222222222222";
    let b = "33333333-3333-4333-8333-333333333333";
    cat.insert_pending_snapshot(a, REPO, "2026-12-04T10:00:00.000000Z", None)
        .unwrap();
    assert_eq!(
        cat.snapshot(a).unwrap().unwrap().status,
        SnapshotStatus::Pending
    );
    cat.put_snapshots(&[
        snap(a, SnapshotStatus::Committed),
        snap(b, SnapshotStatus::Failed),
    ])
    .unwrap();
    let got = cat.snapshot(a).unwrap().unwrap();
    assert_eq!(got, snap(a, SnapshotStatus::Committed));
    assert_eq!(cat.snapshots(REPO).unwrap().len(), 2);
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn committed_snapshot_cannot_go_back_and_needs_manifest() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    cat.put_snapshots(&[snap(a, SnapshotStatus::Committed)])
        .unwrap();
    for back in [SnapshotStatus::Pending, SnapshotStatus::Failed] {
        let mut r = snap(a, back);
        r.committed_at = None;
        r.manifest_id = None;
        assert!(cat.put_snapshots(&[r]).is_err(), "{back:?}");
    }
    // Lote é atômico: um item inválido desfaz o lote inteiro.
    let b = "33333333-3333-4333-8333-333333333333";
    let mut bad = snap(a, SnapshotStatus::Failed);
    bad.committed_at = None;
    assert!(
        cat.put_snapshots(&[snap(b, SnapshotStatus::Failed), bad])
            .is_err()
    );
    assert!(cat.snapshot(b).unwrap().is_none());
    // Concluído → degradado → concluído é permitido.
    cat.put_snapshots(&[snap(a, SnapshotStatus::Degraded)])
        .unwrap();
    cat.put_snapshots(&[snap(a, SnapshotStatus::Committed)])
        .unwrap();
    // "committed" sem manifest é recusado pelo esquema.
    let c = "44444444-4444-4444-8444-444444444444";
    let mut no_manifest = snap(c, SnapshotStatus::Committed);
    no_manifest.manifest_id = None;
    assert!(cat.put_snapshots(&[no_manifest]).is_err());
    // Snapshot de repositório desconhecido viola a chave estrangeira.
    let mut orphan = snap(c, SnapshotStatus::Failed);
    orphan.repository_id = "55555555-5555-4555-8555-555555555555".into();
    assert!(cat.put_snapshots(&[orphan]).is_err());
}

// ------------------------------------------------------------ monitoramento

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn folder_for(cat: &Catalog, path: &str) -> String {
    cat.add_monitored_folder(&NewMonitoredFolder {
        repository_id: REPO,
        source_path: path,
        root_identity: &format!("{}:{}", "0".repeat(16), "1".repeat(32)),
        stability_ms: 10_000,
        max_wait_ms: 300_000,
        reconcile_interval_s: 3600,
    })
    .unwrap()
}

#[test]
fn v3_catalog_migrates_to_latest_keeping_snapshots() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..3]).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    cat.put_snapshots(&[snap(a, SnapshotStatus::Committed)])
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (4..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v3-pre-v{LATEST}-"))
    );
    assert_eq!(
        cat.snapshot(a).unwrap().unwrap(),
        snap(a, SnapshotStatus::Committed)
    );
    assert!(cat.monitored_folders().unwrap().is_empty());
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn monitored_folders_are_unique_per_repository_ignoring_case() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let id = folder_for(&cat, r"C:\Users\Ana\Documentos");
    let err = cat
        .add_monitored_folder(&NewMonitoredFolder {
            repository_id: REPO,
            source_path: r"c:\users\ana\DOCUMENTOS",
            root_identity: &format!("{}:{}", "0".repeat(16), "1".repeat(32)),
            stability_ms: 10_000,
            max_wait_ms: 300_000,
            reconcile_interval_s: 3600,
        })
        .unwrap_err();
    assert_eq!(err.code(), "catalog.duplicate");
    let f = cat.monitored_folder(&id).unwrap().unwrap();
    assert_eq!(f.state, MonitorState::Stopped);
    assert_eq!(f.pending_events, 0);
    // Valores fora dos limites são recusados pelo esquema.
    assert!(
        cat.add_monitored_folder(&NewMonitoredFolder {
            repository_id: REPO,
            source_path: r"D:\x",
            root_identity: "curta",
            stability_ms: 10_000,
            max_wait_ms: 300_000,
            reconcile_interval_s: 3600,
        })
        .is_err()
    );
}

#[test]
fn queue_coalesces_by_path_and_cycle_only_removes_up_to_watermark() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let f = folder_for(&cat, r"D:\Fotos");
    let out = cat
        .enqueue_monitor_events(
            &f,
            &[(units("a.txt"), "added"), (units(r"sub\b.txt"), "modified")],
            100,
        )
        .unwrap();
    assert_eq!(
        out,
        EnqueueOutcome {
            stored: 2,
            rejected: 0
        }
    );
    let w = cat.monitor_event_watermark(&f).unwrap().unwrap();
    // Novo evento para "a.txt" durante o ciclo: id maior que a marca.
    cat.enqueue_monitor_events(&f, &[(units("a.txt"), "modified")], 100)
        .unwrap();
    let all = cat.monitor_events_up_to(&f, i64::MAX).unwrap();
    assert_eq!(all.len(), 2, "um item por caminho");
    let a = all.iter().find(|e| e.path == units("a.txt")).unwrap();
    assert!(a.id > w);
    assert_eq!(a.action, "modified");
    assert_eq!(
        cat.finish_monitor_cycle(&f, None, Some(w), None).unwrap(),
        1
    );
    let left = cat.monitor_events_up_to(&f, i64::MAX).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].path, units("a.txt"));
    // Nome com surrogate isolado: guardado sem perdas.
    let odd = vec![0x61, 0xD800, 0x62];
    cat.enqueue_monitor_events(&f, &[(odd.clone(), "added")], 100)
        .unwrap();
    assert!(
        cat.monitor_events_up_to(&f, i64::MAX)
            .unwrap()
            .iter()
            .any(|e| e.path == odd)
    );
}

#[test]
fn full_queue_counts_rejections_but_still_updates_known_paths() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let f = folder_for(&cat, r"D:\Fotos");
    let evs: Vec<(Vec<u16>, &str)> = (0..5).map(|i| (units(&format!("{i}")), "added")).collect();
    let out = cat.enqueue_monitor_events(&f, &evs, 3).unwrap();
    assert_eq!(
        out,
        EnqueueOutcome {
            stored: 3,
            rejected: 2
        }
    );
    let out = cat
        .enqueue_monitor_events(&f, &[(units("0"), "modified")], 3)
        .unwrap();
    assert_eq!(
        out,
        EnqueueOutcome {
            stored: 1,
            rejected: 0
        }
    );
    assert_eq!(cat.monitored_folder(&f).unwrap().unwrap().pending_events, 3);
}

#[test]
fn journal_position_is_saved_with_the_cycle_and_goes_with_the_folder() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let f = folder_for(&cat, r"D:\Fotos");
    assert_eq!(cat.monitor_journal(&f).unwrap(), None);
    let s = "33333333-3333-4333-8333-333333333333";
    cat.put_snapshots(&[snap(s, SnapshotStatus::Committed)])
        .unwrap();
    // Conferência completa que gravou um snapshot: a posição vale com ele.
    let full = JournalCycle {
        position: Some((0xABCD, 4096)),
        by_journal: false,
        reason: Some("no_cursor".into()),
        records: 0,
        listed_dirs: 12,
    };
    cat.finish_monitor_cycle(&f, Some(s), None, Some(&full))
        .unwrap();
    let j = cat.monitor_journal(&f).unwrap().unwrap();
    assert_eq!(j.position, Some((0xABCD, 4096)));
    assert_eq!(j.base_snapshot_id.as_deref(), Some(s));
    assert!(!j.last_by_journal);
    assert_eq!(j.last_reason.as_deref(), Some("no_cursor"));
    assert_eq!(j.last_listed_dirs, 12);
    // Ciclo pelo journal sem snapshot novo: a base continua a mesma.
    let by = JournalCycle {
        position: Some((0xABCD, 8192)),
        by_journal: true,
        reason: None,
        records: 40,
        listed_dirs: 1,
    };
    cat.finish_monitor_cycle(&f, None, None, Some(&by)).unwrap();
    let j = cat.monitor_journal(&f).unwrap().unwrap();
    assert_eq!(j.position, Some((0xABCD, 8192)));
    assert_eq!(j.base_snapshot_id.as_deref(), Some(s));
    assert!(j.last_by_journal && j.last_reason.is_none());
    assert_eq!(j.last_records, 40);
    // Volume sem journal: sem posição.
    let none = JournalCycle {
        position: None,
        by_journal: false,
        reason: Some("not_supported".into()),
        records: 0,
        listed_dirs: 3,
    };
    cat.finish_monitor_cycle(&f, None, None, Some(&none))
        .unwrap();
    assert_eq!(cat.monitor_journal(&f).unwrap().unwrap().position, None);
    // Sem o snapshot-base (coleta), a posição fica sem par: o monitor
    // compara e confere tudo.
    cat.remove_monitored_folder(&f).unwrap();
    assert_eq!(cat.monitor_journal(&f).unwrap(), None);
}

#[test]
fn cycle_records_base_snapshot_gaps_and_removal() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let f = folder_for(&cat, r"D:\Fotos");
    let s = "33333333-3333-4333-8333-333333333333";
    // A base precisa existir na tabela de snapshots.
    assert!(cat.finish_monitor_cycle(&f, Some(s), None, None).is_err());
    cat.put_snapshots(&[snap(s, SnapshotStatus::Committed)])
        .unwrap();
    cat.finish_monitor_cycle(&f, Some(s), None, None).unwrap();
    cat.finish_monitor_cycle(&f, None, None, None).unwrap();
    let got = cat.monitored_folder(&f).unwrap().unwrap();
    assert_eq!(got.last_snapshot_id.as_deref(), Some(s));
    assert!(got.last_reconciled_at.is_some());

    cat.monitor_heartbeat(&f).unwrap();
    assert!(!cat.monitored_folder(&f).unwrap().unwrap().stopped_cleanly);
    cat.mark_monitor_stopped(&f).unwrap();
    assert!(cat.monitored_folder(&f).unwrap().unwrap().stopped_cleanly);

    cat.record_monitor_gap(&f, "2026-12-04T10:00:00Z", None, GapReason::Unavailable)
        .unwrap();
    let t = "2026-12-04T10:05:00Z";
    cat.record_monitor_gap(&f, t, Some(t), GapReason::Overflow)
        .unwrap();
    assert_eq!(cat.close_monitor_gaps(&f).unwrap(), 1);
    let gaps = cat.monitor_gaps(&f, 10).unwrap();
    assert_eq!(gaps.len(), 2);
    assert_eq!(gaps[0].reason, GapReason::Overflow);
    assert!(gaps.iter().all(|g| g.ended_at.is_some()));
    assert!(audit_kinds(&cat).contains(&"monitor.gap".to_owned()));

    cat.enqueue_monitor_events(&f, &[(units("x"), "added")], 10)
        .unwrap();
    let removed = cat.remove_monitored_folder(&f).unwrap().unwrap();
    assert_eq!((removed.pending_events, removed.gaps), (1, 2));
    assert!(cat.monitored_folder(&f).unwrap().is_none());
    assert!(cat.snapshot(s).unwrap().is_some(), "snapshots ficam");
    assert!(cat.remove_monitored_folder(&f).unwrap().is_none());
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn v4_catalog_migrates_to_latest_with_an_empty_history() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..4]).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    cat.put_snapshots(&[snap(a, SnapshotStatus::Committed)])
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (5..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v4-pre-v{LATEST}-"))
    );
    assert_eq!(
        cat.snapshot(a).unwrap().unwrap(),
        snap(a, SnapshotStatus::Committed)
    );
    // Snapshot antigo: ainda não indexado (o indexador do motor o completa).
    let h = cat.history_snapshots(REPO).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].state, None);
    assert!(cat.history_lines(REPO).unwrap().is_empty());
    assert!(cat.verify().unwrap().is_ok());
}

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn change(path: &str, kind: ChangeKind) -> FileChange {
    let present = kind.is_version();
    FileChange {
        path: u16s(path),
        path_key: u16s(&path.to_lowercase()),
        change: kind,
        is_dir: false,
        size: present.then_some(3),
        content_hash: present.then(|| "a".repeat(64)),
        created: present.then_some(1),
        modified: present.then_some(2),
        attributes: present.then_some(0),
        file_id: present.then(|| "0".repeat(32)),
        other_path: matches!(kind, ChangeKind::Renamed | ChangeKind::MovedOut)
            .then(|| u16s("outro.txt")),
        reason: (kind == ChangeKind::NotCopied).then(|| "inUse".to_owned()),
        detail: None,
    }
}

fn committed_at(id: &str, at: &str) -> SnapshotRecord {
    let mut r = snap(id, SnapshotStatus::Committed);
    r.committed_at = Some(at.into());
    r
}

#[test]
fn history_is_recorded_queried_by_path_and_prefix_and_rebuilt() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let s1 = "11111111-1111-4111-8111-000000000001";
    let s2 = "11111111-1111-4111-8111-000000000002";
    cat.put_snapshots(&[
        committed_at(s2, "2026-01-02"),
        committed_at(s1, "2026-01-01"),
    ])
    .unwrap();
    // Ordem da linha do tempo = data do commit, não ordem de inserção.
    let h = cat.history_snapshots(REPO).unwrap();
    assert_eq!(
        h.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
        [s1, s2]
    );

    let line = "id:linha";
    cat.record_snapshot_history(
        &HistoryRecord {
            snapshot_id: s1,
            line,
            previous: None,
            source_identity: Some(&format!("{}:{}", "1".repeat(16), "2".repeat(32))),
            source_label: Some("Docs"),
        },
        &[
            change(r"Pasta\A.txt", ChangeKind::Added),
            change(r"Pasta\sub\b.txt", ChangeKind::Added),
            change(r"Pastas\c.txt", ChangeKind::Added),
        ],
    )
    .unwrap();
    cat.record_snapshot_history(
        &HistoryRecord {
            snapshot_id: s2,
            line,
            previous: Some(s1),
            source_identity: None,
            source_label: None,
        },
        &[
            change(r"Pasta\A.txt", ChangeKind::Modified),
            change(r"Pasta\sub\b.txt", ChangeKind::Deleted),
            change(r"Pastas\c.txt", ChangeKind::NotCopied),
        ],
    )
    .unwrap();
    // Por caminho, sem diferenciar maiúsculas na chave.
    let a = cat
        .changes_for_path(REPO, line, &u16s(r"pasta\a.txt"))
        .unwrap();
    assert_eq!(
        a.iter().map(|r| r.change.change).collect::<Vec<_>>(),
        [ChangeKind::Added, ChangeKind::Modified]
    );
    assert_eq!(a[0].change.path_text(), r"Pasta\A.txt");
    assert_eq!(a[1].snapshot_id, s2);
    // Prefixo: "pasta" não pega "pastas".
    let under = cat
        .changes_under(REPO, line, &u16s("pasta"), None, None, 100)
        .unwrap();
    assert_eq!(under.len(), 4);
    assert!(
        under
            .iter()
            .all(|r| !r.change.path_text().starts_with("Pastas"))
    );
    let all = cat.changes_under(REPO, line, &[], None, None, 100).unwrap();
    assert_eq!(all.len(), 6);
    let late = cat
        .changes_under(REPO, line, &[], Some("2026-01-02"), None, 100)
        .unwrap();
    assert_eq!(late.len(), 3);
    assert_eq!(
        cat.changes_under(REPO, line, &[], None, None, 2)
            .unwrap()
            .len(),
        2
    );
    let lines = cat.history_lines(REPO).unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].snapshots, 2);
    assert_eq!(lines[0].source_label.as_deref(), Some("Docs"));
    // Refazer substitui; apagar tudo zera.
    cat.record_snapshot_history(
        &HistoryRecord {
            snapshot_id: s2,
            line,
            previous: Some(s1),
            source_identity: None,
            source_label: None,
        },
        &[change(r"Pasta\A.txt", ChangeKind::Metadata)],
    )
    .unwrap();
    assert_eq!(
        cat.changes_under(REPO, line, &[], None, None, 100)
            .unwrap()
            .len(),
        4
    );
    cat.mark_history_unreadable(s2).unwrap();
    let h = cat.history_snapshots(REPO).unwrap();
    assert_eq!(h[1].state.as_deref(), Some("unreadable"));
    assert_eq!(
        cat.changes_under(REPO, line, &[], None, None, 100)
            .unwrap()
            .len(),
        3
    );
    cat.clear_history(REPO).unwrap();
    assert!(
        cat.history_snapshots(REPO)
            .unwrap()
            .iter()
            .all(|x| x.state.is_none())
    );
    assert!(
        cat.changes_under(REPO, line, &[], None, None, 100)
            .unwrap()
            .is_empty()
    );
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn history_rows_are_checked_by_the_schema() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let s1 = "11111111-1111-4111-8111-000000000001";
    cat.put_snapshots(&[committed_at(s1, "2026-01-01")])
        .unwrap();
    let rec = HistoryRecord {
        snapshot_id: s1,
        line: "l",
        previous: None,
        source_identity: None,
        source_label: None,
    };
    // Renomeado sem origem; não copiado sem motivo; caminho repetido.
    let mut bad = change("a", ChangeKind::Renamed);
    bad.other_path = None;
    assert!(cat.record_snapshot_history(&rec, &[bad]).is_err());
    let mut bad = change("a", ChangeKind::NotCopied);
    bad.reason = None;
    assert!(cat.record_snapshot_history(&rec, &[bad]).is_err());
    assert!(
        cat.record_snapshot_history(
            &rec,
            &[
                change("a", ChangeKind::Added),
                change("A", ChangeKind::Added)
            ]
        )
        .is_err()
    );
    // Snapshot que não existe no catálogo.
    let ghost = HistoryRecord {
        snapshot_id: "11111111-1111-4111-8111-000000000009",
        ..rec
    };
    assert!(cat.record_snapshot_history(&ghost, &[]).is_err());
    // Nada parcial ficou.
    assert!(
        cat.changes_under(REPO, "l", &[], None, None, 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(cat.history_snapshots(REPO).unwrap()[0].state, None);
}

#[test]
fn v5_catalog_migrates_to_v6_keeping_history_and_empty_chunk_index() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..5]).unwrap();
    cat.upsert_repository(REPO, "x", 1, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    cat.put_snapshots(&[snap(a, SnapshotStatus::Committed)])
        .unwrap();
    cat.record_snapshot_history(
        &HistoryRecord {
            snapshot_id: a,
            line: "linha",
            previous: None,
            source_identity: None,
            source_label: Some("pasta"),
        },
        &[change("a.txt", ChangeKind::Added)],
    )
    .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (6..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v5-pre-v{LATEST}-"))
    );
    // O índice de versões fica; o de pedaços começa vazio, por indexar.
    assert_eq!(cat.history_lines(REPO).unwrap().len(), 1);
    let s = cat.chunk_summary(REPO).unwrap();
    assert_eq!(
        (s.chunks, s.pending_snapshots, s.indexed_snapshots),
        (0, 1, 0)
    );
    assert_eq!(cat.snapshot_metrics(a).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn chunk_index_and_metrics_roundtrip() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 2, "t").unwrap();
    let a = "22222222-2222-4222-8222-222222222222";
    let b = "33333333-3333-4333-8333-333333333333";
    cat.put_snapshots(&[
        snap(a, SnapshotStatus::Committed),
        snap(b, SnapshotStatus::Degraded),
    ])
    .unwrap();
    let id = |c: char| c.to_string().repeat(64);
    cat.record_snapshot_chunks(REPO, a, &[(id('a'), 10), (id('b'), 20)])
        .unwrap();
    // Pedaço já conhecido não muda de "primeiro snapshot".
    cat.record_snapshot_chunks(REPO, b, &[(id('b'), 20), (id('c'), 5)])
        .unwrap();
    let rows = cat.chunk_rows(REPO).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].first_snapshot_id, a);
    assert_eq!(rows[2].first_snapshot_id, b);
    let s = cat.chunk_summary(REPO).unwrap();
    assert_eq!((s.chunks, s.chunk_bytes, s.indexed_snapshots), (3, 35, 2));
    // Identificador com tamanho errado e tamanho zero são recusados.
    assert!(
        cat.record_snapshot_chunks(REPO, a, &[("x".into(), 1)])
            .is_err()
    );
    assert!(
        cat.record_snapshot_chunks(REPO, a, &[(id('d'), 0)])
            .is_err()
    );
    assert_eq!(cat.chunk_rows(REPO).unwrap().len(), 3, "transação desfeita");

    cat.mark_chunks_unreadable(b).unwrap();
    assert_eq!(cat.chunk_summary(REPO).unwrap().unreadable_snapshots, 1);
    cat.clear_chunk_index(REPO).unwrap();
    let s = cat.chunk_summary(REPO).unwrap();
    assert_eq!((s.chunks, s.pending_snapshots), (0, 2));

    let m = SnapshotMetrics {
        bytes_read: 100,
        new_objects: 2,
        new_object_bytes: 60,
        reused_objects: 1,
        reused_object_bytes: 40,
        carried_entries: 3,
        duration_ms: 7,
    };
    cat.record_snapshot_metrics(a, &m).unwrap();
    assert_eq!(cat.snapshot_metrics(a).unwrap(), Some(m));
    assert!(cat.record_snapshot_metrics(a, &m).is_err(), "uma vez só");
    assert!(
        cat.record_snapshot_metrics("44444444-4444-4444-8444-444444444444", &m)
            .is_err(),
        "snapshot precisa existir"
    );
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn v6_catalog_migrates_to_v7_keeping_data_and_without_destinations() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..6]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (7..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v6-pre-v{LATEST}-"))
    );
    assert_eq!(cat.repositories().unwrap().len(), 1);
    assert!(cat.destinations(None).unwrap().is_empty());
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn destinations_roundtrip_and_one_location_serves_one_repository() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let other = "99999999-9999-4999-8999-999999999999";
    cat.upsert_repository(other, "y", 3, "t").unwrap();
    let d = cat
        .add_destination(&NewDestination {
            repository_id: REPO,
            kind: "folder",
            location: r"E:\Copia",
            medium: "removable",
        })
        .unwrap();
    assert_eq!(d.last_result, None);
    assert_eq!(d.snapshots_on_copy, None);
    // O mesmo local (maiúsculas diferentes) não pode servir outro repositório.
    let err = cat
        .add_destination(&NewDestination {
            repository_id: other,
            kind: "folder",
            location: r"e:\copia",
            medium: "removable",
        })
        .unwrap_err();
    assert_eq!(err.code(), "catalog.duplicate");
    assert_eq!(cat.destination_at(r"E:\COPIA").unwrap().unwrap().id, d.id);
    // Envio parcial não apaga o último sucesso; o completo atualiza.
    cat.record_send(&d.id, SendResult::Ok, None, None, Some(3))
        .unwrap();
    let ok = cat.destination(&d.id).unwrap().unwrap();
    assert_eq!(ok.last_result, Some(SendResult::Ok));
    assert_eq!(ok.snapshots_on_copy, Some(3));
    let success = ok.last_success_at.clone().unwrap();
    let long = "x".repeat(5000);
    cat.record_send(
        &d.id,
        SendResult::Partial,
        Some("destination.unavailable"),
        Some(&long),
        None,
    )
    .unwrap();
    let p = cat.destination(&d.id).unwrap().unwrap();
    assert_eq!(p.last_result, Some(SendResult::Partial));
    assert_eq!(p.last_code.as_deref(), Some("destination.unavailable"));
    assert_eq!(p.last_detail.unwrap().chars().count(), 1000);
    assert_eq!(p.last_success_at.unwrap(), success);
    assert_eq!(p.snapshots_on_copy, Some(3));
    assert_eq!(cat.destinations(Some(REPO)).unwrap().len(), 1);
    assert!(cat.destinations(Some(other)).unwrap().is_empty());
    assert!(cat.remove_destination(&d.id).unwrap());
    assert!(!cat.remove_destination(&d.id).unwrap());
    assert!(cat.destinations(None).unwrap().is_empty());
}

#[test]
fn v7_catalog_migrates_to_the_latest_keeping_destinations() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..7]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let d = cat
        .add_destination(&NewDestination {
            repository_id: REPO,
            kind: "folder",
            location: r"E:\Copia",
            medium: "removable",
        })
        .unwrap();
    drop(cat);
    // Um catálogo v7 vai direto para a versão atual (0008 em diante).
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (8..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v7-pre-v{LATEST}-"))
    );
    assert_eq!(
        cat.destination(&d.id).unwrap().unwrap().location,
        r"E:\Copia"
    );
    assert_eq!(cat.sftp_details(&d.id).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

fn sftp(auth: &str, key_path: Option<&str>) -> SftpDetails {
    SftpDetails {
        host: "nas.local".into(),
        port: 2222,
        username: "ana".into(),
        remote_path: "/srv/copia".into(),
        host_key_algorithm: "ssh-ed25519".into(),
        host_key_fingerprint: "SHA256:abc".into(),
        host_key_confirmed_at: String::new(),
        auth: auth.into(),
        key_path: key_path.map(str::to_owned),
    }
}

#[test]
fn sftp_destinations_keep_connection_data_without_secrets() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let new = |loc: &'static str| NewDestination {
        repository_id: REPO,
        kind: "sftp",
        location: loc,
        medium: "network",
    };
    let d = cat
        .add_sftp_destination(
            &new("sftp://ana@nas.local:2222/srv/copia"),
            &sftp("key", Some(r"C:\Users\ana\.ssh\id_ed25519")),
        )
        .unwrap();
    let got = cat.sftp_details(&d.id).unwrap().unwrap();
    assert_eq!(got.port, 2222);
    assert_eq!(got.auth, "key");
    assert!(!got.host_key_confirmed_at.is_empty());
    // Troca de chave confirmada.
    assert!(cat.trust_host_key(&d.id, "ssh-rsa", "SHA256:novo").unwrap());
    let got = cat.sftp_details(&d.id).unwrap().unwrap();
    assert_eq!(
        (
            got.host_key_algorithm.as_str(),
            got.host_key_fingerprint.as_str()
        ),
        ("ssh-rsa", "SHA256:novo")
    );
    // Dados inválidos: nada fica pela metade (nem o destino).
    for bad in [
        sftp("key", None),
        sftp("password", Some("x")),
        sftp("certificado", None),
        SftpDetails {
            host_key_fingerprint: "MD5:aa".into(),
            ..sftp("password", None)
        },
        SftpDetails {
            remote_path: "relativo".into(),
            ..sftp("password", None)
        },
    ] {
        assert!(
            cat.add_sftp_destination(&new("sftp://ana@nas.local:2222/outra"), &bad)
                .is_err(),
            "{bad:?}"
        );
        assert!(
            cat.destination_at("sftp://ana@nas.local:2222/outra")
                .unwrap()
                .is_none()
        );
    }
    // Remover o destino remove os dados de conexão.
    assert!(cat.remove_destination(&d.id).unwrap());
    assert_eq!(cat.sftp_details(&d.id).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

fn s3(endpoint: &str, prefix: &str) -> S3Details {
    S3Details {
        endpoint: endpoint.into(),
        bucket: "meu-bucket".into(),
        prefix: prefix.into(),
        region: "us-east-1".into(),
        addressing: "path".into(),
        access_key_id: "AKIAEXEMPLO".into(),
    }
}

#[test]
fn s3_destinations_keep_connection_data_without_secrets() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let new = |loc: &'static str| NewDestination {
        repository_id: REPO,
        kind: "s3",
        location: loc,
        medium: "network",
    };
    let d = cat
        .add_s3_destination(
            &new("https://s3.exemplo.com/meu-bucket/pc"),
            &s3("https://s3.exemplo.com", "pc"),
        )
        .unwrap();
    assert_eq!(
        cat.s3_details(&d.id).unwrap().unwrap(),
        s3("https://s3.exemplo.com", "pc")
    );
    // Dados inválidos: nada fica pela metade (nem o destino).
    for bad in [
        s3("ftp://x", "pc"),
        s3("https://x", "/pc"),
        s3("https://x", "pc/"),
        S3Details {
            bucket: "ab".into(),
            ..s3("https://x", "")
        },
        S3Details {
            addressing: "outro".into(),
            ..s3("https://x", "")
        },
        S3Details {
            access_key_id: String::new(),
            ..s3("https://x", "")
        },
    ] {
        assert!(
            cat.add_s3_destination(&new("https://x/meu-bucket/outra"), &bad)
                .is_err(),
            "{bad:?}"
        );
        assert!(
            cat.destination_at("https://x/meu-bucket/outra")
                .unwrap()
                .is_none()
        );
    }
    assert!(cat.remove_destination(&d.id).unwrap());
    assert_eq!(cat.s3_details(&d.id).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn v8_catalog_migrates_to_the_latest_keeping_sftp_destinations() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..8]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let d = cat
        .add_sftp_destination(
            &NewDestination {
                repository_id: REPO,
                kind: "sftp",
                location: "sftp://ana@nas.local:22/srv/copia",
                medium: "network",
            },
            &sftp("password", None),
        )
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (9..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v8-pre-v{LATEST}-"))
    );
    assert_eq!(cat.sftp_details(&d.id).unwrap().unwrap().auth, "password");
    assert_eq!(cat.s3_details(&d.id).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

// ------------------------------------------------------------ retenção (0010)

fn retention_scene() -> (tempfile::TempDir, Catalog) {
    let (d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    (d, cat)
}

const S1: &str = "11111111-1111-4111-8111-000000000101";
const S2: &str = "11111111-1111-4111-8111-000000000102";
const S3: &str = "11111111-1111-4111-8111-000000000103";
const T0: &str = "2026-12-01T00:00:00.000000Z";
const T7: &str = "2026-12-08T00:00:00.000000Z";

fn mark<'a>(id: &'a str, reason: RemovalReason) -> NewRemoval<'a> {
    NewRemoval {
        snapshot_id: id,
        reason,
        marked_at: T0,
        eligible_at: T7,
    }
}

#[test]
fn retention_policies_roundtrip_and_respect_the_limits() {
    let (_d, cat) = retention_scene();
    assert_eq!(cat.retention_policy(REPO).unwrap(), None);
    let p = RetentionPolicy {
        keep_last: Some(3),
        keep_daily: Some(7),
        keep_monthly: Some(12),
        ..RetentionPolicy::default()
    };
    assert!(p.has_rules() && !RetentionPolicy::default().has_rules());
    cat.set_retention_policy(REPO, &p).unwrap();
    assert_eq!(cat.retention_policy(REPO).unwrap(), Some(p));
    let q = RetentionPolicy {
        keep_within_days: Some(30),
        safety_days: 14,
        ..RetentionPolicy::default()
    };
    cat.set_retention_policy(REPO, &q).unwrap();
    assert_eq!(cat.retention_policy(REPO).unwrap(), Some(q));
    // Fora dos limites do esquema: erro e nada muda.
    for bad in [
        RetentionPolicy {
            safety_days: 0,
            ..q
        },
        RetentionPolicy {
            keep_last: Some(0),
            ..q
        },
        RetentionPolicy {
            safety_days: 3651,
            ..q
        },
    ] {
        assert!(cat.set_retention_policy(REPO, &bad).is_err());
    }
    assert_eq!(cat.retention_policy(REPO).unwrap(), Some(q));
}

#[test]
fn marks_keep_the_first_deadline_and_can_be_undone_until_removal() {
    let (_d, cat) = retention_scene();
    cat.put_snapshots(&[
        committed_at(S1, "2026-11-01T10:00:00.000000Z"),
        committed_at(S2, "2026-11-02T10:00:00.000000Z"),
    ])
    .unwrap();
    // Desconhecido: erro e nada marcado (nem os outros do lote).
    let ghost = "11111111-1111-4111-8111-000000000999";
    assert!(
        cat.mark_for_removal(
            REPO,
            &[
                mark(S1, RemovalReason::Manual),
                mark(ghost, RemovalReason::Manual)
            ]
        )
        .is_err()
    );
    assert!(cat.pending_removals(REPO).unwrap().is_empty());
    // De outro repositório: também recusado.
    assert!(
        cat.mark_for_removal(
            "22222222-2222-4222-8222-222222222222",
            &[mark(S1, RemovalReason::Manual)]
        )
        .is_err()
    );

    assert_eq!(
        cat.mark_for_removal(REPO, &[mark(S1, RemovalReason::Policy)])
            .unwrap(),
        1
    );
    // Marcar de novo não reinicia nem encurta o prazo.
    let later = NewRemoval {
        snapshot_id: S1,
        reason: RemovalReason::Manual,
        marked_at: "2026-12-05T00:00:00.000000Z",
        eligible_at: "2026-12-06T00:00:00.000000Z",
    };
    assert_eq!(cat.mark_for_removal(REPO, &[later]).unwrap(), 0);
    let pending = cat.pending_removals(REPO).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].eligible_at, T7);
    assert_eq!(pending[0].reason, RemovalReason::Policy);
    assert_eq!(
        pending[0].committed_at.as_deref(),
        Some("2026-11-01T10:00:00.000000Z")
    );
    // Desfazer.
    // De outro repositório: não desfaz.
    assert!(!cat.unmark_removal("outro-repositorio", S1).unwrap());
    assert!(cat.unmark_removal(REPO, S1).unwrap());
    assert!(!cat.unmark_removal(REPO, S1).unwrap());
    assert!(cat.pending_removals(REPO).unwrap().is_empty());
    // Depois de removido, não há o que desfazer.
    cat.mark_for_removal(REPO, &[mark(S2, RemovalReason::Manual)])
        .unwrap();
    cat.finish_removals(REPO, &[S2.to_owned()], T7).unwrap();
    assert!(!cat.unmark_removal(REPO, S2).unwrap());
    let all = cat.removals(REPO).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].removed_at.as_deref(), Some(T7));
}

#[test]
fn finishing_a_removal_takes_the_snapshot_and_its_indexes_out_of_the_catalog() {
    let (_d, cat) = retention_scene();
    cat.put_snapshots(&[
        committed_at(S1, "2026-11-01T10:00:00.000000Z"),
        committed_at(S2, "2026-11-02T10:00:00.000000Z"),
        committed_at(S3, "2026-11-03T10:00:00.000000Z"),
    ])
    .unwrap();
    let line = "id:linha";
    for (id, prev) in [(S1, None), (S2, Some(S1)), (S3, Some(S2))] {
        cat.record_snapshot_history(
            &HistoryRecord {
                snapshot_id: id,
                line,
                previous: prev,
                source_identity: None,
                source_label: Some("Documentos"),
            },
            &[change("a.txt", ChangeKind::Modified)],
        )
        .unwrap();
        cat.record_snapshot_chunks(REPO, id, &[("c".repeat(64), 10)])
            .unwrap();
        cat.record_snapshot_metrics(
            id,
            &SnapshotMetrics {
                bytes_read: 1,
                new_objects: 1,
                new_object_bytes: 1,
                reused_objects: 0,
                reused_object_bytes: 0,
                carried_entries: 0,
                duration_ms: 1,
            },
        )
        .unwrap();
    }
    let folder = folder_for(&cat, r"C:\Users\Ana\Documentos");
    cat.finish_monitor_cycle(&folder, Some(S2), None, None)
        .unwrap();

    // Sem marca: recusado e nada muda.
    assert!(cat.finish_removals(REPO, &[S2.to_owned()], T7).is_err());
    assert!(cat.snapshot(S2).unwrap().is_some());

    cat.mark_for_removal(REPO, &[mark(S2, RemovalReason::Policy)])
        .unwrap();
    cat.finish_removals(REPO, &[S2.to_owned()], T7).unwrap();
    assert!(cat.snapshot(S2).unwrap().is_none());
    assert!(cat.snapshot(S1).unwrap().is_some() && cat.snapshot(S3).unwrap().is_some());
    // Índices derivados apagados para serem refeitos; nada aponta para S2.
    assert!(
        cat.history_snapshots(REPO)
            .unwrap()
            .iter()
            .all(|h| h.state.is_none() && h.previous.is_none())
    );
    assert!(
        cat.chunk_index_snapshots(REPO)
            .unwrap()
            .iter()
            .all(|(_, st)| st.is_none())
    );
    assert!(cat.chunk_rows(REPO).unwrap().is_empty());
    let f = cat
        .monitored_folders()
        .unwrap()
        .into_iter()
        .find(|f| f.id == folder)
        .unwrap();
    assert_eq!(f.last_snapshot_id, None);
    // O registro do que saiu fica, com o rótulo de quando foi marcado.
    let r = &cat.removals(REPO).unwrap()[0];
    assert_eq!(r.snapshot_id, S2);
    assert_eq!(r.source_label.as_deref(), Some("Documentos"));
    assert_eq!(r.removed_at.as_deref(), Some(T7));
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn v9_catalog_migrates_to_the_latest_keeping_s3_destinations_and_snapshots() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..9]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    cat.put_snapshots(&[committed_at(S1, "2026-11-01T10:00:00.000000Z")])
        .unwrap();
    let d = cat
        .add_s3_destination(
            &NewDestination {
                repository_id: REPO,
                kind: "s3",
                location: "https://s3.exemplo/balde/copia",
                medium: "network",
            },
            &S3Details {
                endpoint: "https://s3.exemplo".into(),
                bucket: "balde".into(),
                prefix: "copia".into(),
                region: "us-east-1".into(),
                addressing: "path".into(),
                access_key_id: "AKIAEXEMPLO".into(),
            },
        )
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (10..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v9-pre-v{LATEST}-"))
    );
    assert_eq!(cat.s3_details(&d.id).unwrap().unwrap().bucket, "balde");
    assert!(cat.snapshot(S1).unwrap().is_some());
    assert_eq!(cat.retention_policy(REPO).unwrap(), None);
    assert!(cat.removals(REPO).unwrap().is_empty());
    assert!(cat.verify().unwrap().is_ok());
}

// ----------------------------------------------------------- segurança (0011)

fn ev(signal: Signal, item: &str) -> Evidence {
    Evidence {
        signal,
        item: item.into(),
        detail: None,
    }
}

fn activity<'a>(folder: &'a str, snapshot: &'a str, evidence: &'a [Evidence]) -> NewAlert<'a> {
    NewAlert {
        repository_id: REPO,
        kind: AlertKind::Activity,
        folder_id: Some(folder),
        folder_path: Some(r"C:\Users\Ana\Documentos"),
        snapshot_id: Some(snapshot),
        summary: "{}",
        evidence,
        pause_folder: true,
        close_cycle: false,
        watermark: None,
    }
}

#[test]
fn an_activity_alert_pauses_the_folder_freezes_and_marks_the_snapshot() {
    let (_d, cat) = retention_scene();
    let folder = folder_for(&cat, r"C:\Users\Ana\Documentos");
    cat.put_snapshots(&[committed_at(S1, T0)]).unwrap();
    // 25 exemplos do mesmo sinal: só 20 ficam.
    let many: Vec<Evidence> = (0..25)
        .map(|i| ev(Signal::TypeMismatch, &format!("a{i}.pdf")))
        .chain([ev(Signal::TextRandom, "notas.txt")])
        .collect();
    let a = cat.open_alert(&activity(&folder, S1, &many)).unwrap();
    assert!(a.new);
    assert_eq!(cat.alert_evidence(&a.id).unwrap().len(), 21);
    let p = cat.folder_pause(&folder).unwrap().unwrap();
    assert_eq!(p.reason, PauseReason::Alert);
    assert_eq!(p.alert_id.as_deref(), Some(a.id.as_str()));
    let f = cat.freeze_state(REPO).unwrap();
    assert!(f.is_frozen() && f.manual_since.is_none());
    assert_eq!(f.open_alerts, vec![a.id.clone()]);
    assert!(cat.suspect_snapshots(REPO).unwrap().contains(S1));
    // Pausa manual por cima de uma pausa por alerta não troca o motivo.
    assert!(!cat.pause_folder(&folder).unwrap());
    // Falso positivo: retoma a pasta, descongela e o snapshot volta ao normal.
    let resumed = cat
        .resolve_alert(&a.id, AlertStatus::FalsePositive)
        .unwrap()
        .unwrap();
    assert_eq!(resumed, vec![folder.clone()]);
    assert!(cat.folder_pause(&folder).unwrap().is_none());
    assert!(!cat.freeze_state(REPO).unwrap().is_frozen());
    assert!(cat.suspect_snapshots(REPO).unwrap().is_empty());
    // Já resolvido: nada muda.
    assert!(
        cat.resolve_alert(&a.id, AlertStatus::Confirmed)
            .unwrap()
            .is_none()
    );
    let got = cat.security_alert(&a.id).unwrap().unwrap();
    assert_eq!(got.status, AlertStatus::FalsePositive);
    assert!(got.resolved_at.is_some());
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn a_confirmed_attack_keeps_the_folder_paused_and_the_snapshot_suspect() {
    let (_d, cat) = retention_scene();
    let folder = folder_for(&cat, r"C:\Users\Ana\Documentos");
    cat.put_snapshots(&[committed_at(S1, T0)]).unwrap();
    let a = cat
        .open_alert(&activity(
            &folder,
            S1,
            &[ev(Signal::RansomNote, "LEIA.txt")],
        ))
        .unwrap();
    let resumed = cat.resolve_alert(&a.id, AlertStatus::Confirmed).unwrap();
    assert_eq!(resumed, Some(Vec::new()));
    assert!(cat.folder_pause(&folder).unwrap().is_some());
    assert!(!cat.freeze_state(REPO).unwrap().is_frozen());
    assert!(cat.suspect_snapshots(REPO).unwrap().contains(S1));
    let old = cat.folder_pause(&folder).unwrap().unwrap();
    assert_eq!(old.reason, PauseReason::Alert);
    // Quem leu uma pausa manual não desfaz a pausa por alerta.
    let manual = MonitorPause {
        reason: PauseReason::Manual,
        alert_id: None,
        ..old.clone()
    };
    assert!(!cat.resume_folder(&manual).unwrap());
    assert!(cat.folder_pause(&folder).unwrap().is_some());
    assert!(cat.resume_folder(&old).unwrap());
    assert!(!cat.resume_folder(&old).unwrap());
    // Falso positivo/ataque são as únicas resoluções.
    assert!(cat.resolve_alert(&a.id, AlertStatus::Open).is_err());
}

#[test]
fn repository_alerts_add_new_evidence_to_the_open_one() {
    let (_d, cat) = retention_scene();
    let repo_alert = |items: &[Evidence]| {
        cat.open_alert(&NewAlert {
            repository_id: REPO,
            kind: AlertKind::Repository,
            folder_id: None,
            folder_path: None,
            snapshot_id: None,
            summary: "{}",
            evidence: items,
            pause_folder: false,
            close_cycle: false,
            watermark: None,
        })
        .unwrap()
    };
    let a = repo_alert(&[ev(Signal::RepositoryDamage, S1)]);
    let b = repo_alert(&[
        ev(Signal::RepositoryDamage, S1),
        ev(Signal::RepositoryFile, r"objects\ab\abcd"),
    ]);
    assert!(a.new && !b.new);
    assert_eq!(a.id, b.id);
    assert_eq!(cat.alert_evidence(&a.id).unwrap().len(), 2);
    assert_eq!(cat.security_alerts(Some(REPO), true).unwrap().len(), 1);
    // Um alerta de atividade sem pasta ou snapshot é recusado pelo esquema.
    assert!(
        cat.open_alert(&NewAlert {
            repository_id: REPO,
            kind: AlertKind::Activity,
            folder_id: None,
            folder_path: None,
            snapshot_id: None,
            summary: "{}",
            evidence: &[],
            pause_folder: false,
            close_cycle: false,
            watermark: None,
        })
        .is_err()
    );
}

#[test]
fn manual_freeze_pause_and_detection_settings() {
    let (_d, cat) = retention_scene();
    let folder = folder_for(&cat, r"C:\Users\Ana\Documentos");
    assert!(cat.set_manual_freeze(REPO, true).unwrap());
    assert!(!cat.set_manual_freeze(REPO, true).unwrap());
    assert!(cat.freeze_state(REPO).unwrap().manual_since.is_some());
    assert!(cat.set_manual_freeze(REPO, false).unwrap());
    assert!(!cat.freeze_state(REPO).unwrap().is_frozen());

    assert!(cat.pause_folder(&folder).unwrap());
    assert_eq!(
        cat.folder_pause(&folder).unwrap().unwrap().reason,
        PauseReason::Manual
    );
    assert_eq!(cat.monitor_pauses().unwrap().len(), 1);

    let s = cat.folder_security(&folder).unwrap();
    assert_eq!(s.sensitivity, Sensitivity::Medium);
    cat.set_sensitivity(&folder, Sensitivity::High).unwrap();
    assert!(
        cat.set_exclusion(&folder, ExclusionKind::Extension, "hc", true)
            .unwrap()
    );
    // Sem maiúsculas: a mesma exceção.
    assert!(
        !cat.set_exclusion(&folder, ExclusionKind::Extension, "HC", true)
            .unwrap()
    );
    assert!(
        cat.set_exclusion(&folder, ExclusionKind::Subfolder, r"build\saida", true)
            .unwrap()
    );
    let s = cat.folder_security(&folder).unwrap();
    assert_eq!(s.sensitivity, Sensitivity::High);
    assert_eq!(s.excluded_extensions, vec!["hc".to_owned()]);
    assert_eq!(s.excluded_subfolders, vec![r"build\saida".to_owned()]);
    assert!(
        cat.set_exclusion(&folder, ExclusionKind::Extension, "hc", false)
            .unwrap()
    );
    // A pasta sai do monitor com a pausa e a configuração.
    cat.remove_monitored_folder(&folder).unwrap().unwrap();
    assert!(cat.monitor_pauses().unwrap().is_empty());
    assert!(cat.verify().unwrap().is_ok());
    let kinds: Vec<String> = cat
        .recent_audit_events(50)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    for k in [
        "security.frozen",
        "security.unfrozen",
        "monitor.paused",
        "security.settings_changed",
    ] {
        assert!(kinds.iter().any(|x| x == k), "{k} ausente: {kinds:?}");
    }
}

#[test]
fn v10_catalog_migrates_to_v11_without_alerts() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..10]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    cat.put_snapshots(&[committed_at(S1, T0)]).unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (11..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v10-pre-v{LATEST}-"))
    );
    assert!(cat.snapshot(S1).unwrap().is_some());
    assert!(cat.security_alerts(None, false).unwrap().is_empty());
    assert!(!cat.freeze_state(REPO).unwrap().is_frozen());
    assert!(cat.verify().unwrap().is_ok());
}

// ------------------------------------------------- destino imutável (0012)

#[test]
fn v11_catalog_migrates_to_v12_and_s3_destinations_become_lockable() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..11]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let d = cat
        .add_s3_destination(
            &NewDestination {
                repository_id: REPO,
                kind: "s3",
                location: "https://s3.exemplo/balde/copia",
                medium: "network",
            },
            &S3Details {
                endpoint: "https://s3.exemplo".into(),
                bucket: "balde".into(),
                prefix: "copia".into(),
                region: "us-east-1".into(),
                addressing: "path".into(),
                access_key_id: "AKIAEXEMPLO".into(),
            },
        )
        .unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, (12..=LATEST).collect::<Vec<_>>());
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with(&format!("catalog-v11-pre-v{LATEST}-"))
    );
    // Destino comum continua comum.
    assert_eq!(cat.destination_lock(&d.id).unwrap(), None);
    let mut lock = panda_catalog_lock("COMPLIANCE", 30, true);
    cat.set_destination_lock(&d.id, &lock).unwrap();
    assert_eq!(cat.destination_lock(&d.id).unwrap().as_ref(), Some(&lock));
    lock.min_days = 90;
    lock.credential_can_delete = false;
    cat.set_destination_lock(&d.id, &lock).unwrap();
    assert_eq!(cat.destination_lock(&d.id).unwrap().as_ref(), Some(&lock));
    cat.set_lock_renewed_until(&d.id, "2027-01-07T13:00:00Z")
        .unwrap();
    lock.renewed_until = Some("2027-01-07T13:00:00Z".into());
    assert_eq!(cat.destination_lock(&d.id).unwrap(), Some(lock));
    // O esquema recusa valores fora do lugar.
    for bad in [
        panda_catalog_lock("OUTRO", 30, true),
        panda_catalog_lock("COMPLIANCE", 0, true),
    ] {
        assert!(cat.set_destination_lock(&d.id, &bad).is_err());
    }
    // Sem destino, sem trava (cascata).
    assert!(cat.remove_destination(&d.id).unwrap());
    assert_eq!(cat.destination_lock(&d.id).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}

fn panda_catalog_lock(mode: &str, days: u32, can_delete: bool) -> DestinationLock {
    DestinationLock {
        min_days: days,
        mode: mode.into(),
        credential_can_delete: can_delete,
        proven_at: "2026-12-07T13:00:00Z".into(),
        renewed_until: None,
    }
}

#[test]
fn audit_events_of_one_kind_come_oldest_first() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.record_audit("destination.keys_sent", true, Some("a: 1"))
        .unwrap();
    cat.record_audit("destination.verified", true, Some("b"))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    cat.record_audit("destination.keys_sent", true, Some("c: 2"))
        .unwrap();
    let got: Vec<Option<String>> = cat
        .audit_events_of_kind("destination.keys_sent")
        .unwrap()
        .into_iter()
        .map(|e| e.detail)
        .collect();
    assert_eq!(got, [Some("a: 1".into()), Some("c: 2".into())]);
    assert!(cat.audit_events_of_kind("nada").unwrap().is_empty());
}

#[test]
fn copy_with_another_key_keeps_everything_and_old_key_no_longer_opens() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    let original = cat.info().catalog_id.clone();
    cat.record_audit("teste.marca", true, Some("x")).unwrap();
    drop(cat);
    let transfer = panda_keystore::CatalogKey::generate().unwrap();
    let out = tempfile::tempdir().unwrap();
    let staged = out.path().join("staged.db");
    export_rekeyed(&paths, &staged, &transfer).unwrap();
    // Não sobrescreve.
    assert!(export_rekeyed(&paths, &staged, &transfer).is_err());
    // A chave original não abre a cópia.
    let old = panda_keystore::load(&paths.key).unwrap();
    assert!(open_keyed(&staged, &old, false).is_err());
    // Importa noutra pasta, com chave nova.
    let svc = tempfile::tempdir().unwrap();
    let svc_paths = CatalogPaths::in_dir(svc.path());
    import_rekeyed(&staged, &transfer, &svc_paths).unwrap();
    assert!(import_rekeyed(&staged, &transfer, &svc_paths).is_err());
    let (copy, rep) = Catalog::open_or_create(&svc_paths, APP).unwrap();
    assert!(!rep.created && !rep.key_created && rep.migrations_applied.is_empty());
    assert_eq!(copy.info().catalog_id, original);
    assert_eq!(copy.audit_events_of_kind("teste.marca").unwrap().len(), 1);
    assert!(copy.verify().unwrap().is_ok());
    // Sem temporários.
    assert_eq!(
        std::fs::read_dir(out.path()).unwrap().count(),
        1,
        "só a cópia"
    );
}

#[test]
fn copy_with_wrong_source_key_creates_nothing() {
    let (_d, paths) = fresh();
    drop(Catalog::open_or_create(&paths, APP).unwrap());
    let out = tempfile::tempdir().unwrap();
    let staged = out.path().join("staged.db");
    let wrong = panda_keystore::CatalogKey::generate().unwrap();
    let k2 = panda_keystore::CatalogKey::generate().unwrap();
    assert!(copy_rekeyed(&paths.db, &wrong, &staged, &k2).is_err());
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}

// ------------------------------------------------------------ agendas (0013)

#[test]
fn v12_catalog_migrates_to_v13_with_default_schedules() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..12]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let d = cat
        .add_destination(&NewDestination {
            repository_id: REPO,
            kind: "folder",
            location: r"E:\Copia",
            medium: "removable",
        })
        .unwrap();
    drop(cat);
    let (cat, rep) = open_or_create_with(&paths, APP, &MIGRATIONS[..13]).unwrap();
    assert_eq!(rep.migrations_applied, vec![13]);
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with("catalog-v12-pre-v13-")
    );
    assert_eq!(cat.destination(&d.id).unwrap().unwrap().id, d.id);
    // Sem configuração: padrões, e retenção automática desligada.
    let all = cat.schedules(None).unwrap();
    assert_eq!(all.len(), TaskKind::ALL.len());
    for s in &all {
        assert_eq!(s.updated_at, None);
        assert_eq!(s.enabled, s.task != TaskKind::Retention, "{:?}", s.task);
        assert_eq!(s.every_minutes, s.task.default_every_minutes());
    }
    assert!(cat.task_states(None).unwrap().is_empty());
    // (A verificação completa, na versão atual, fica no teste da 0014.)
}

#[test]
fn schedules_are_saved_and_the_schema_refuses_bad_values() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    cat.set_schedule(REPO, TaskKind::Send, true, 60).unwrap();
    let s = cat.schedule(REPO, TaskKind::Send).unwrap();
    assert!(s.enabled && s.every_minutes == 60 && s.updated_at.is_some());
    cat.set_schedule(REPO, TaskKind::Send, false, 60).unwrap();
    assert!(!cat.schedule(REPO, TaskKind::Send).unwrap().enabled);
    // Fora dos limites: erro e nada muda.
    assert!(cat.set_schedule(REPO, TaskKind::Send, true, 0).is_err());
    assert!(
        cat.set_schedule(REPO, TaskKind::Send, true, 527_041)
            .is_err()
    );
    assert!(!cat.schedule(REPO, TaskKind::Send).unwrap().enabled);
    // Repositório desconhecido: chave estrangeira.
    assert!(
        cat.set_schedule(
            "00000000-0000-0000-0000-000000000000",
            TaskKind::Send,
            true,
            60
        )
        .is_err()
    );
    assert_eq!(
        cat.schedules(Some(REPO)).unwrap().len(),
        TaskKind::ALL.len()
    );
    assert!(cat.schedules(Some("outro")).unwrap().is_empty());
}

#[test]
fn task_runs_count_failures_and_remember_the_last_done() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let t = TaskKind::RepoCheck;
    // Registrar sem estado criado é erro (nunca some em silêncio).
    assert!(
        cat.record_task_run(REPO, t, "", TaskOutcome::Ok, None, T0)
            .is_err()
    );
    let s = cat.task_state(REPO, t, "", T0).unwrap();
    assert_eq!(
        (s.since.as_str(), s.failures, s.last_outcome),
        (T0, 0, None)
    );
    // Criar de novo não muda o "desde quando".
    assert_eq!(cat.task_state(REPO, t, "", T7).unwrap().since, T0);
    cat.record_task_run(REPO, t, "", TaskOutcome::Failed, Some("repo.not_found"), T0)
        .unwrap();
    cat.record_task_run(REPO, t, "", TaskOutcome::Failed, Some("repo.not_found"), T0)
        .unwrap();
    cat.record_task_run(REPO, t, "", TaskOutcome::Skipped, Some("on_battery"), T0)
        .unwrap();
    let s = cat.task_state(REPO, t, "", T7).unwrap();
    assert_eq!(s.failures, 2);
    assert_eq!(s.last_outcome, Some(TaskOutcome::Skipped));
    assert_eq!(s.last_done_at, None);
    cat.record_task_run(REPO, t, "", TaskOutcome::Problems, Some("repo.check"), T7)
        .unwrap();
    let s = cat.task_state(REPO, t, "", T7).unwrap();
    assert_eq!(s.failures, 0);
    assert_eq!(s.last_done_at.as_deref(), Some(T7));
    assert_eq!(s.last_code.as_deref(), Some("repo.check"));
    // Código grande demais: o esquema recusa.
    assert!(
        cat.record_task_run(REPO, t, "", TaskOutcome::Failed, Some(&"x".repeat(101)), T7)
            .is_err()
    );
}

#[test]
fn enabling_retention_resets_its_state_and_removing_a_destination_drops_its_tasks() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    cat.task_state(REPO, TaskKind::Retention, "", T0).unwrap();
    cat.record_task_run(
        REPO,
        TaskKind::Retention,
        "",
        TaskOutcome::Preview,
        None,
        T0,
    )
    .unwrap();
    cat.task_state(REPO, TaskKind::RepoCheck, "", T0).unwrap();
    // Mudar outra tarefa não mexe na retenção; desligar também não.
    cat.set_schedule(REPO, TaskKind::Send, true, 30).unwrap();
    cat.set_schedule(REPO, TaskKind::Retention, false, DAY_MINUTES)
        .unwrap();
    assert_eq!(cat.task_states(Some(REPO)).unwrap().len(), 2);
    // Ligar apaga o estado: a próxima automática é só prévia.
    cat.set_schedule(REPO, TaskKind::Retention, true, DAY_MINUTES)
        .unwrap();
    let left = cat.task_states(Some(REPO)).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].task, TaskKind::RepoCheck);
    let d = cat
        .add_destination(&NewDestination {
            repository_id: REPO,
            kind: "folder",
            location: r"E:\Copia",
            medium: "removable",
        })
        .unwrap();
    cat.task_state(REPO, TaskKind::Send, &d.id, T0).unwrap();
    cat.task_state(REPO, TaskKind::CopyCheck, &d.id, T0)
        .unwrap();
    assert_eq!(cat.task_states(Some(REPO)).unwrap().len(), 3);
    assert!(cat.remove_destination(&d.id).unwrap());
    assert_eq!(cat.task_states(Some(REPO)).unwrap().len(), 1);
    assert!(cat.verify().unwrap().is_ok());
}

#[test]
fn the_latest_commit_ignores_pending_and_failed_snapshots() {
    let (_d, paths) = fresh();
    let (cat, _) = Catalog::open_or_create(&paths, APP).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    assert_eq!(cat.latest_commit_at(REPO).unwrap(), None);
    let mut a = snap(
        "00000000-0000-0000-0000-00000000000a",
        SnapshotStatus::Committed,
    );
    a.committed_at = Some("2026-12-04T10:00:01.000000Z".into());
    let mut b = snap(
        "00000000-0000-0000-0000-00000000000b",
        SnapshotStatus::Degraded,
    );
    b.committed_at = Some("2026-12-05T10:00:01.000000Z".into());
    let c = snap(
        "00000000-0000-0000-0000-00000000000c",
        SnapshotStatus::Failed,
    );
    cat.put_snapshots(&[a, b, c]).unwrap();
    cat.insert_pending_snapshot(
        "00000000-0000-0000-0000-00000000000d",
        REPO,
        "2026-12-09T00:00:00.000000Z",
        None,
    )
    .unwrap();
    assert_eq!(
        cat.latest_commit_at(REPO).unwrap().as_deref(),
        Some("2026-12-05T10:00:01.000000Z")
    );
}

// ------------------------------------------------- posição do journal (0014)

#[test]
fn v13_catalog_migrates_to_v14_and_the_first_cycle_checks_everything() {
    let (_d, paths) = fresh();
    let (cat, _) = open_or_create_with(&paths, APP, &MIGRATIONS[..13]).unwrap();
    cat.upsert_repository(REPO, "x", 3, "t").unwrap();
    let f = folder_for(&cat, r"D:\Fotos");
    let s = "33333333-3333-4333-8333-333333333333";
    cat.put_snapshots(&[snap(s, SnapshotStatus::Committed)])
        .unwrap();
    cat.finish_monitor_cycle(&f, Some(s), None, None).unwrap();
    drop(cat);
    let (cat, rep) = Catalog::open_or_create(&paths, APP).unwrap();
    assert_eq!(rep.migrations_applied, vec![14]);
    assert!(
        rep.pre_migration_backup
            .unwrap()
            .starts_with("catalog-v13-pre-v14-")
    );
    // Cadastro e base intactos; sem posição: o próximo ciclo confere tudo.
    let got = cat.monitored_folder(&f).unwrap().unwrap();
    assert_eq!(got.last_snapshot_id.as_deref(), Some(s));
    assert_eq!(cat.monitor_journal(&f).unwrap(), None);
    assert!(cat.verify().unwrap().is_ok());
}
