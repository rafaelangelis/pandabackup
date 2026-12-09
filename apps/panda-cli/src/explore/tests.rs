#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use serde_json::json;

fn commit() -> CommitRecord {
    serde_json::from_value(json!({
        "formatVersion": 1,
        "repositoryId": "r",
        "snapshotId": "s1",
        "manifestId": "m",
        "startedAt": "2026-12-09T03:00:00Z",
        "committedAt": "2026-12-09T03:00:05Z",
        "entryCount": 6,
        "logicalBytes": 0,
        "objectCount": 0
    }))
    .unwrap()
}

fn file(path: &[&str], size: u64) -> serde_json::Value {
    json!({"path": path, "kind": "file", "size": size,
           "times": {"created": 0, "modified": 134_412_590_737_132_717u64}})
}

fn dir(path: &[&str]) -> serde_json::Value {
    json!({"path": path, "kind": "directory", "size": 0})
}

fn manifest() -> Manifest {
    serde_json::from_value(json!({
        "formatVersion": 3,
        "repositoryId": "r",
        "snapshotId": "s1",
        "createdAt": "2026-12-09T03:00:00Z",
        "preservation": "content-times-basic-attributes",
        "sourceLabel": "Documentos",
        "entries": [
            file(&["zeta.txt"], 5),
            dir(&["Fotos"]),
            file(&["Fotos", "a.jpg"], 100),
            dir(&["Fotos", "2024"]),
            file(&["Fotos", "2024", "b.jpg"], 200),
            file(&["Alfa.txt"], 1),
            dir(&["vazia"]),
        ],
        "skipped": [
            {"path": ["Fotos", "travado.pst"], "reason": "inUse"},
            {"path": ["link"], "reason": "link", "detail": "junction"},
        ]
    }))
    .unwrap()
}

#[test]
fn root_lists_folders_first_with_totals_inside() {
    let l = list(&commit(), &manifest(), &[]).unwrap();
    let names: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Fotos", "vazia", "Alfa.txt", "zeta.txt"]);
    let fotos = &l.entries[0];
    assert_eq!(
        (fotos.kind, fotos.files, fotos.bytes),
        ("directory", 2, 300)
    );
    assert_eq!((l.entries[1].files, l.entries[1].bytes), (0, 0));
    assert_eq!(l.entries[3].size, 5);
    assert_eq!(
        l.entries[3].modified.as_deref(),
        Some("2026-12-09T03:04:33.7132717Z")
    );
    assert_eq!(l.skipped.len(), 1);
    assert_eq!(l.skipped[0].name, "link");
    assert_eq!(l.skipped[0].reason, "link");
    assert_eq!(l.source_label.as_deref(), Some("Documentos"));
    assert!(l.path.is_empty());
}

#[test]
fn subfolder_ignores_case_and_shows_its_skipped_items() {
    let l = list(&commit(), &manifest(), &split_path("fotos")).unwrap();
    // O nome como está no snapshot.
    assert_eq!(l.path, ["Fotos"]);
    let names: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["2024", "a.jpg"]);
    assert_eq!((l.entries[0].files, l.entries[0].bytes), (1, 200));
    assert_eq!(l.skipped[0].name, "travado.pst");
    assert_eq!(l.skipped[0].reason_text, SkipReasonText::IN_USE);
    let l = list(&commit(), &manifest(), &split_path("Fotos/2024")).unwrap();
    assert_eq!(l.entries.len(), 1);
}

#[test]
fn missing_folder_or_file_is_an_error_with_code() {
    let e = list(&commit(), &manifest(), &split_path("Nada")).unwrap_err();
    assert_eq!(e.0, "cli.path_not_in_snapshot");
    let e = list(&commit(), &manifest(), &split_path("zeta.txt")).unwrap_err();
    assert_eq!(e.0, "cli.not_a_folder");
}

#[test]
fn path_split_and_filetime() {
    assert_eq!(split_path("\\Fotos\\\\2024/x/"), ["Fotos", "2024", "x"]);
    assert!(split_path("").is_empty());
    assert_eq!(
        filetime_rfc3339(116_444_736_000_000_000).as_deref(),
        Some("1970-01-01T00:00:00Z")
    );
}

/// Texto de [`panda_repository::SkipReason::InUse`], conferido aqui para
/// o teste não depender de copiar a frase.
struct SkipReasonText;
impl SkipReasonText {
    const IN_USE: &'static str = panda_repository::SkipReason::InUse.describe();
}
