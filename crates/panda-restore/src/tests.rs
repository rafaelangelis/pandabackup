#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use panda_repository::EntryKind;

#[test]
fn filetime_conversion_is_exact_and_handles_edges() {
    use std::time::{Duration, UNIX_EPOCH};
    assert_eq!(filetime_to_system(0), None);
    assert_eq!(filetime_to_system(FILETIME_UNIX_EPOCH), Some(UNIX_EPOCH));
    // 100 ns de precisão preservados.
    assert_eq!(
        filetime_to_system(FILETIME_UNIX_EPOCH + 12_345_678_901),
        Some(UNIX_EPOCH + Duration::new(1234, 567_890_100))
    );
    // Antes de 1970 (ex.: 1980, datas de arquivos antigos).
    assert_eq!(
        filetime_to_system(FILETIME_UNIX_EPOCH - 10_000_000),
        Some(UNIX_EPOCH - Duration::from_secs(1))
    );
}

fn entry(path: &[&str], dir: bool) -> Entry {
    Entry {
        path: path.iter().map(|p| Name::Text((*p).into())).collect(),
        kind: if dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        size: 0,
        content_hash: (!dir).then(|| "0".repeat(64)),
        segments: Vec::new(),
        times: None,
        attributes: None,
        file_id: None,
        security: None,
        streams: Vec::new(),
        hard_link: None,
    }
}

fn names(parts: &[&str]) -> Vec<Name> {
    parts.iter().map(|p| Name::Text((*p).into())).collect()
}

#[test]
fn selection_takes_the_item_and_everything_inside_case_insensitively() {
    let entries = vec![
        entry(&["docs"], true),
        entry(&["docs", "a.txt"], false),
        entry(&["docs", "sub"], true),
        entry(&["docs", "sub", "b.txt"], false),
        entry(&["docsx"], false),
        entry(&["c.txt"], false),
    ];
    let (all, strip, prefix) = select(&entries, None).unwrap();
    assert_eq!((all.len(), strip, prefix.len()), (6, 0, 0));

    let (sel, strip, _) = select(&entries, Some(&names(&["DOCS"]))).unwrap();
    assert_eq!(sel.len(), 4, "docsx não entra");
    assert_eq!(strip, 0);

    let (sel, strip, _) = select(&entries, Some(&names(&["docs", "sub", "b.txt"]))).unwrap();
    assert_eq!(sel.len(), 1);
    assert_eq!(strip, 2);

    assert_eq!(
        select(&entries, Some(&names(&["nada"])))
            .unwrap_err()
            .code(),
        "restore.not_in_snapshot"
    );
    for bad in [names(&[]), names(&[".."]), names(&["a/b"])] {
        assert_eq!(
            select(&entries, Some(&bad)).unwrap_err().code(),
            "restore.invalid_selection"
        );
    }
}
