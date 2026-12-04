//! Spike da Fase 0: valida SQLCipher (rusqlite + OpenSSL vendored) no Windows MSVC.
//! `cargo run` imprime versões; `cargo test` executa as verificações.

use rusqlite::Connection;

fn main() -> rusqlite::Result<()> {
    let c = Connection::open_in_memory()?;
    c.pragma_update(
        None,
        "key",
        "x'00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff'",
    )?;
    let q = |sql: &str| -> rusqlite::Result<String> { c.query_row(sql, [], |r| r.get(0)) };
    println!(
        "sqlite_version          = {}",
        q("select sqlite_version()")?
    );
    println!("cipher_version          = {}", q("pragma cipher_version")?);
    println!("cipher_provider         = {}", q("pragma cipher_provider")?);
    println!(
        "cipher_provider_version = {}",
        q("pragma cipher_provider_version")?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, OpenFlags};
    use std::path::Path;

    const KEY: &str = "x'2b7e151628aed2a6abf7158809cf4f3c2b7e151628aed2a6abf7158809cf4f3c'";
    const WRONG: &str = "x'0000000000000000000000000000000000000000000000000000000000000001'";
    const MARKER: &str = r"MARCADOR_SECRETO_C:\Users\fulano\Documentos";

    fn open(path: &Path, key: Option<&str>) -> rusqlite::Result<Connection> {
        let c = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        if let Some(k) = key {
            c.pragma_update(None, "key", k)?;
        }
        Ok(c)
    }

    fn create(path: &Path) {
        let c = open(path, Some(KEY)).unwrap();
        let mode: String = c
            .query_row("pragma journal_mode=WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        c.pragma_update(None, "synchronous", "FULL").unwrap();
        c.execute_batch("create table t(id integer primary key, path text not null);")
            .unwrap();
        for i in 0..500 {
            c.execute(
                "insert into t(path) values (?1)",
                [format!(r"{MARKER}\{i}")],
            )
            .unwrap();
        }
        // Fecha com checkpoint para consolidar o WAL no arquivo principal.
        c.execute_batch("pragma wal_checkpoint(TRUNCATE);").unwrap();
        drop(c);
    }

    fn count(c: &Connection) -> rusqlite::Result<i64> {
        c.query_row("select count(*) from t", [], |r| r.get(0))
    }

    #[test]
    fn provider_is_openssl() {
        let c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "key", KEY).unwrap();
        let p: String = c
            .query_row("pragma cipher_provider", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p, "openssl");
    }

    #[test]
    fn file_has_no_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.starts_with(b"SQLite format 3"), "cabeçalho em claro");
            let hay = String::from_utf8_lossy(&bytes);
            assert!(
                !hay.contains("MARCADOR_SECRETO"),
                "texto em claro no arquivo"
            );
            assert!(!hay.contains("create table"), "esquema em claro no arquivo");
        }
    }

    #[test]
    fn correct_key_reads_data() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        let c = open(&db, Some(KEY)).unwrap();
        assert_eq!(count(&c).unwrap(), 500);
        let ok: String = c
            .query_row("pragma integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok");
    }

    #[test]
    fn wrong_key_fails() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        let c = open(&db, Some(WRONG)).unwrap();
        let err = count(&c).unwrap_err().to_string();
        assert!(
            err.contains("file is not a database"),
            "erro inesperado: {err}"
        );
    }

    #[test]
    fn missing_key_fails() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        let c = open(&db, None).unwrap();
        assert!(count(&c).is_err());
    }

    #[test]
    fn rekey_rotates_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        let c = open(&db, Some(KEY)).unwrap();
        // rekey não é suportado em modo WAL: volta para DELETE, troca, retorna a WAL.
        let _: String = c
            .query_row("pragma journal_mode=DELETE", [], |r| r.get(0))
            .unwrap();
        c.pragma_update(None, "rekey", WRONG).unwrap();
        drop(c);
        assert!(count(&open(&db, Some(KEY)).unwrap()).is_err());
        assert_eq!(count(&open(&db, Some(WRONG)).unwrap()).unwrap(), 500);
    }

    #[test]
    fn tampered_page_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cat.db");
        create(&db);
        let mut bytes = std::fs::read(&db).unwrap();
        assert!(bytes.len() > 8192);
        // Altera um único bit no meio da segunda página (página de dados).
        bytes[4096 + 2000] ^= 0x01;
        std::fs::write(&db, &bytes).unwrap();
        let c = open(&db, Some(KEY)).unwrap();
        let mut stmt = c.prepare("pragma cipher_integrity_check").unwrap();
        let problems: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            !problems.is_empty(),
            "HMAC de página não detectou adulteração"
        );
        let full_scan = c.query_row("select group_concat(path) from t", [], |r| {
            r.get::<_, String>(0)
        });
        assert!(
            full_scan.is_err(),
            "leitura de página adulterada não falhou"
        );
    }
}
