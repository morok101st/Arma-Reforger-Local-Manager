//! Export der Spiel-Logs: Auswahl der Sitzungen, Ausschlüsse, Ersetzen und der Inhalt der ZIP.

mod common;

use std::fs;
use std::io::Read;
use std::path::Path;

use rms_core::logexport::{ExportContext, MAX_SESSIONS, Redaction, list_sessions, preview, write_zip};

fn session(root: &Path, id: &str, files: &[(&str, &[u8])]) {
    let folder = root.join(id);
    for (name, content) in files {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn context() -> ExportContext {
    ExportContext {
        app_version: "0.6.2-test".into(),
        windows: "Windows 11 (Build 26100)".into(),
        user_name: Some("MaxMustermann".into()),
        computer_name: Some("GAMING-PC".into()),
        servers: vec!["arma.example.de".into()],
    }
}

fn read_entry(zip_path: &Path, name: &str) -> Option<String> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip_path).unwrap()).unwrap();
    let mut file = archive.by_name(name).ok()?;
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    Some(text)
}

fn entry_names(zip_path: &Path) -> Vec<String> {
    let archive = zip::ZipArchive::new(fs::File::open(zip_path).unwrap()).unwrap();
    archive.file_names().filter_map(Result::ok).map(|name| name.into_owned()).collect()
}

const LOG: &[u8] = b"C:\\Users\\MaxMustermann\\x host=arma.example.de:2001 peer 198.51.100.7:2003 GAMING-PC";

#[test]
fn lists_only_the_newest_sessions_and_ignores_other_folders() {
    let temp = common::temp_dir();
    for id in ["20261201-100000-000", "20261202-100000-000", "20261203-100000-000", "20261204-100000-000"] {
        session(temp.path(), id, &[("console.log", b"abc"), ("error.log", b"de")]);
    }
    session(temp.path(), "irgendwas", &[("console.log", b"x")]);

    let sessions = list_sessions(temp.path());

    assert_eq!(sessions.len(), MAX_SESSIONS);
    assert_eq!(sessions[0].id, "20261204-100000-000");
    assert_eq!(sessions[2].id, "20261202-100000-000");
    assert_eq!(sessions[0].started, "04.12.2026 10:00");
    assert_eq!((sessions[0].files, sessions[0].size_bytes), (2, 5));
}

#[test]
fn no_sessions_without_a_folder() {
    let temp = common::temp_dir();
    assert!(list_sessions(&temp.path().join("gibt-es-nicht")).is_empty());
}

#[test]
fn zip_never_contains_the_password_file_or_binary_files() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(
        &logs,
        "20261204-100000-000",
        &[
            ("console.log", LOG),
            ("rms_server_password.txt", b"GEHEIM"),
            ("crash.dmp", b"\x00\x01"),
            (".backend/logs/backend.log", b"backend"),
            (".backend/logs/Server_Password.log", b"GEHEIM"),
        ],
    );
    let target = temp.path().join("out.zip");

    let result = write_zip(&logs, &["20261204-100000-000".into()], Redaction::default(), "", &context(), &target).unwrap();

    let mut names = entry_names(&target);
    names.sort();
    assert_eq!(names, ["20261204-100000-000/.backend/logs/backend.log", "20261204-100000-000/console.log", "info.txt"]);
    assert_eq!(result.files, 2);
    assert_eq!(result.skipped, 3);
    for name in &names {
        assert!(!read_entry(&target, name).unwrap().contains("GEHEIM"));
    }
}

#[test]
fn zip_replaces_personal_data_and_reports_the_counts() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", LOG)]);
    let target = temp.path().join("out.zip");

    let result = write_zip(&logs, &["20261204-100000-000".into()], Redaction::default(), "", &context(), &target).unwrap();

    let log = read_entry(&target, "20261204-100000-000/console.log").unwrap();
    assert_eq!(log, r"C:\Users\<BENUTZER>\x host=<SERVER>:2001 peer <IP>:2003 <COMPUTER>");
    assert_eq!(
        (result.counts.user_name, result.counts.server_address, result.counts.ip_address, result.counts.computer_name),
        (1, 1, 1, 1)
    );
    let info = read_entry(&target, "info.txt").unwrap();
    assert!(info.contains("0.6.2-test") && info.contains("Windows 11 (Build 26100)") && info.contains("04.12.2026 10:00"));
    assert!(!info.contains("MaxMustermann"));
}

#[test]
fn zip_keeps_everything_when_nothing_is_replaced() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", LOG)]);
    let target = temp.path().join("out.zip");
    let none = Redaction { user_name: false, computer_name: false, server_address: false, ip_address: false };

    write_zip(&logs, &["20261204-100000-000".into()], none, "", &context(), &target).unwrap();

    assert_eq!(read_entry(&target, "20261204-100000-000/console.log").unwrap().as_bytes(), LOG);
}

#[test]
fn zip_has_a_comment_file_only_when_a_comment_is_given() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", b"x")]);
    let ids = ["20261204-100000-000".to_string()];

    let without = temp.path().join("a.zip");
    write_zip(&logs, &ids, Redaction::default(), "   ", &context(), &without).unwrap();
    assert!(read_entry(&without, "kommentar.txt").is_none());

    let with = temp.path().join("b.zip");
    write_zip(&logs, &ids, Redaction::default(), "  Spiel stürzt beim Beitritt ab  ", &context(), &with).unwrap();
    assert_eq!(read_entry(&with, "kommentar.txt").unwrap(), "Spiel stürzt beim Beitritt ab");
}

#[test]
fn rejects_too_long_comments_without_writing_a_file() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", b"x")]);
    let target = temp.path().join("out.zip");

    let error =
        write_zip(&logs, &["20261204-100000-000".into()], Redaction::default(), &"a".repeat(2001), &context(), &target).unwrap_err();

    assert!(error.contains("2000"), "{error}");
    assert!(!target.exists());
}

#[test]
fn rejects_unknown_or_manipulated_sessions() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", b"x")]);
    fs::write(temp.path().join("geheim.log"), "x").unwrap();
    let target = temp.path().join("out.zip");

    for ids in [
        vec![],
        vec!["..".to_string()],
        vec!["..\\..\\geheim".to_string()],
        vec!["C:\\Windows".to_string()],
        vec!["20250101-000000-000".to_string()],
        vec!["20261204-100000-000".to_string(); 1].into_iter().cycle().take(4).collect(),
    ] {
        assert!(write_zip(&logs, &ids, Redaction::default(), "", &context(), &target).is_err(), "{ids:?}");
        assert!(!target.exists());
    }
}

#[test]
fn preview_matches_the_zip_and_writes_nothing() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    session(&logs, "20261204-100000-000", &[("console.log", LOG), ("rms_server_password.txt", b"GEHEIM")]);
    let ids = ["20261204-100000-000".to_string()];

    let shown = preview(&logs, &ids, Redaction::default(), &context()).unwrap();
    let target = temp.path().join("out.zip");
    let written = write_zip(&logs, &ids, Redaction::default(), "", &context(), &target).unwrap();

    assert_eq!(shown, written);
    assert_eq!((shown.sessions, shown.files, shown.skipped), (1, 1, 1));
}

#[test]
fn a_zip_over_the_limit_is_removed_again() {
    let temp = common::temp_dir();
    let logs = temp.path().join("clientlogs");
    // Zufallsähnlicher Text lässt sich kaum packen.
    let mut state = 0x1234_5678_u32;
    let noise: Vec<u8> = (0..40 * 1024 * 1024)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            b' ' + u8::try_from((state >> 24) % 95).unwrap()
        })
        .collect();
    session(&logs, "20261204-100000-000", &[("console.log", &noise)]);
    let target = temp.path().join("out.zip");

    let error = write_zip(&logs, &["20261204-100000-000".into()], Redaction::default(), "", &context(), &target).unwrap_err();

    assert!(error.contains("25 MB"), "{error}");
    assert!(!target.exists());
}
