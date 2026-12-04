//! Packt die Spiel-Logs der letzten Spielsitzungen in eine ZIP-Datei, die der Nutzer selbst weitergibt.
//!
//! Grundschutz: Es kommen nur Textdateien (`.log`, `.txt`) der gewählten Sitzungen hinein. Die Passwortdatei
//! und alles andere (Absturz-Dumps, Binärdateien) bleibt immer draußen. Auf Wunsch werden Benutzername,
//! Computername, Server-Adressen und IP-Adressen durch Platzhalter ersetzt. Nichts wird gesendet.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::client::{password_file, retention};
use crate::win::{pcwstr, wide};

/// So viele der neuesten Sitzungen stehen zur Wahl.
pub const MAX_SESSIONS: usize = 3;
/// Größer als das soll die ZIP nicht werden, damit sie sich noch verschicken lässt.
pub const MAX_ZIP_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_COMMENT_CHARS: usize = 2000;

const PLACEHOLDER_USER: &str = "<BENUTZER>";
const PLACEHOLDER_COMPUTER: &str = "<COMPUTER>";
const PLACEHOLDER_SERVER: &str = "<SERVER>";
const PLACEHOLDER_IP: &str = "<IP>";

/// Eine Spielsitzung, also ein Start des Spiels über die App (Sync oder Beitritt).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    /// z. B. „04.12.2026 15:30“.
    pub started: String,
    pub size_bytes: u64,
    pub files: usize,
}

/// Was ersetzt werden soll. Standard: alles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Redaction {
    pub user_name: bool,
    pub computer_name: bool,
    pub server_address: bool,
    pub ip_address: bool,
}

impl Default for Redaction {
    fn default() -> Self {
        Self { user_name: true, computer_name: true, server_address: true, ip_address: true }
    }
}

/// Anzahl der ersetzten Stellen, für die Vorschau.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionCounts {
    pub user_name: usize,
    pub computer_name: usize,
    pub server_address: usize,
    pub ip_address: usize,
}

/// Angaben dieses Rechners und der Einstellungen, die zum Ersetzen und für die Info-Datei gebraucht werden.
#[derive(Debug, Clone, Default)]
pub struct ExportContext {
    pub app_version: String,
    pub windows: String,
    pub user_name: Option<String>,
    pub computer_name: Option<String>,
    /// Name oder IP der eingetragenen Spielserver, ohne Port.
    pub servers: Vec<String>,
}

impl ExportContext {
    pub fn from_environment(app_version: &str, server_addresses: &[String]) -> Self {
        let servers = server_addresses.iter().filter_map(|address| host_of(address)).collect();
        Self {
            app_version: app_version.into(),
            windows: windows_version(),
            user_name: std::env::var("USERNAME").ok().filter(|name| !name.trim().is_empty()),
            computer_name: std::env::var("COMPUTERNAME").ok().filter(|name| !name.trim().is_empty()),
            servers,
        }
    }
}

/// Was die ZIP enthalten würde bzw. enthält.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub sessions: usize,
    pub files: usize,
    /// Größe aller Dateien vor dem Packen.
    pub size_bytes: u64,
    pub counts: RedactionCounts,
    /// Dateien, die bewusst nicht aufgenommen werden (Passwortdatei, Binärdateien).
    pub skipped: usize,
    pub too_large: bool,
}

/// Die neuesten Sitzungen, die neueste zuerst.
pub fn list_sessions(client_logs: &Path) -> Vec<SessionInfo> {
    let Ok(entries) = fs::read_dir(client_logs) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| retention::is_run_folder(name))
        .collect();
    ids.sort();
    ids.reverse();
    ids.truncate(MAX_SESSIONS);

    ids.into_iter()
        .map(|id| {
            let (files, _) = collect_files(&client_logs.join(&id));
            let size_bytes = files.iter().map(|file| file.size).sum();
            SessionInfo { started: started_text(&id), files: files.len(), size_bytes, id }
        })
        .collect()
}

/// Rechnet aus, was in die ZIP käme, ohne etwas zu schreiben.
pub fn preview(client_logs: &Path, ids: &[String], redaction: Redaction, context: &ExportContext) -> Result<Preview, String> {
    let selected = select(client_logs, ids)?;
    let redactor = Redactor::new(redaction, context);
    let mut result =
        Preview { sessions: selected.len(), files: 0, size_bytes: 0, counts: RedactionCounts::default(), skipped: 0, too_large: false };
    for (_, folder) in &selected {
        let (files, skipped) = collect_files(folder);
        result.skipped += skipped;
        for file in files {
            result.files += 1;
            result.size_bytes += file.size;
            redactor.apply(&read_text(&file.path)?, &mut result.counts);
        }
    }
    // Text lässt sich gut packen, die Grenze gilt aber für die fertige Datei. Hier nur eine grobe Warnung.
    result.too_large = result.size_bytes > MAX_ZIP_BYTES * 8;
    Ok(result)
}

/// Schreibt die ZIP nach `target`. Ist sie größer als [`MAX_ZIP_BYTES`], wird sie wieder gelöscht.
pub fn write_zip(
    client_logs: &Path,
    ids: &[String],
    redaction: Redaction,
    comment: &str,
    context: &ExportContext,
    target: &Path,
) -> Result<Preview, String> {
    let comment = comment.trim();
    if comment.chars().count() > MAX_COMMENT_CHARS {
        return Err(format!("Der Kommentar ist länger als {MAX_COMMENT_CHARS} Zeichen."));
    }
    let selected = select(client_logs, ids)?;
    let redactor = Redactor::new(redaction, context);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let result = write_entries(&selected, &redactor, comment, context, redaction, target, options);
    match result {
        Ok(preview) => {
            let size = fs::metadata(target).map(|meta| meta.len()).unwrap_or(0);
            if size > MAX_ZIP_BYTES {
                let _ = fs::remove_file(target);
                return Err("Die ZIP-Datei wäre größer als 25 MB. Bitte wähle weniger Spielsitzungen.".into());
            }
            Ok(preview)
        }
        Err(error) => {
            let _ = fs::remove_file(target);
            Err(error)
        }
    }
}

fn write_entries(
    selected: &[(String, PathBuf)],
    redactor: &Redactor,
    comment: &str,
    context: &ExportContext,
    redaction: Redaction,
    target: &Path,
    options: SimpleFileOptions,
) -> Result<Preview, String> {
    let file = File::create(target).map_err(|error| format!("Die Datei konnte nicht angelegt werden: {error}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let mut result =
        Preview { sessions: selected.len(), files: 0, size_bytes: 0, counts: RedactionCounts::default(), skipped: 0, too_large: false };

    for (id, folder) in selected {
        let (files, skipped) = collect_files(folder);
        result.skipped += skipped;
        for source in files {
            let text = redactor.apply(&read_text(&source.path)?, &mut result.counts);
            result.files += 1;
            result.size_bytes += source.size;
            zip.start_file(format!("{id}/{}", source.relative), options).map_err(|error| error.to_string())?;
            zip.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
        }
    }

    let info = info_text(selected, context, redaction, &result, !comment.is_empty());
    zip.start_file("info.txt", options).map_err(|error| error.to_string())?;
    zip.write_all(info.as_bytes()).map_err(|error| error.to_string())?;
    if !comment.is_empty() {
        zip.start_file("kommentar.txt", options).map_err(|error| error.to_string())?;
        zip.write_all(comment.as_bytes()).map_err(|error| error.to_string())?;
    }
    zip.finish().map_err(|error| error.to_string())?;
    Ok(result)
}

fn info_text(selected: &[(String, PathBuf)], context: &ExportContext, redaction: Redaction, result: &Preview, has_comment: bool) -> String {
    let yes = |on: bool| if on { "ja" } else { "nein" };
    let sessions: Vec<String> = selected.iter().map(|(id, _)| format!("  {} ({id})", started_text(id))).collect();
    format!(
        "Reforger Sync & Launch {}\r\nWindows: {}\r\nErstellt: {}\r\n\r\nSpielsitzungen:\r\n{}\r\n\r\nErsetzt (Anzahl Stellen):\r\n  Benutzername: {} ({})\r\n  Computername: {} ({})\r\n  Server-Adresse: {} ({})\r\n  IP-Adressen: {} ({})\r\n\r\nKommentar: {}\r\nDie Passwortdatei und Binärdateien sind nie enthalten.\r\n",
        context.app_version,
        context.windows,
        jiff::ZonedDateTime::now().strftime("%d.%m.%Y %H:%M"),
        sessions.join("\r\n"),
        yes(redaction.user_name),
        result.counts.user_name,
        yes(redaction.computer_name),
        result.counts.computer_name,
        yes(redaction.server_address),
        result.counts.server_address,
        yes(redaction.ip_address),
        result.counts.ip_address,
        yes(has_comment),
    )
}

/// Prüft die Auswahl: nur echte Sitzungs-Ordner unter `clientlogs`, nie ein von außen übergebener Pfad.
fn select(client_logs: &Path, ids: &[String]) -> Result<Vec<(String, PathBuf)>, String> {
    if ids.is_empty() {
        return Err("Es ist keine Spielsitzung gewählt.".into());
    }
    if ids.len() > MAX_SESSIONS {
        return Err(format!("Es sind höchstens {MAX_SESSIONS} Spielsitzungen möglich."));
    }
    let mut selected = Vec::new();
    for id in ids {
        if !retention::is_run_folder(id) {
            return Err("Ungültige Spielsitzung.".into());
        }
        let folder = client_logs.join(id);
        if !folder.is_dir() {
            return Err("Eine gewählte Spielsitzung gibt es nicht mehr.".into());
        }
        if !selected.iter().any(|(known, _)| known == id) {
            selected.push((id.clone(), folder));
        }
    }
    Ok(selected)
}

#[derive(Debug)]
struct LogFile {
    path: PathBuf,
    /// Pfad innerhalb der Sitzung mit `/`.
    relative: String,
    size: u64,
}

/// Alle aufzunehmenden Textdateien einer Sitzung und die Anzahl bewusst ausgelassener Dateien.
fn collect_files(folder: &Path) -> (Vec<LogFile>, usize) {
    let mut files = Vec::new();
    let mut skipped = 0;
    walk(folder, folder, &mut files, &mut skipped);
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    (files, skipped)
}

fn walk(root: &Path, folder: &Path, files: &mut Vec<LogFile>, skipped: &mut usize) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        // Verknüpfungen werden nicht verfolgt, sonst könnten fremde Dateien in die ZIP geraten.
        if kind.is_symlink() {
            *skipped += 1;
        } else if kind.is_dir() {
            walk(root, &path, files, skipped);
        } else if kind.is_file() {
            if is_wanted(&path) {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                files.push(LogFile { path, relative, size });
            } else {
                *skipped += 1;
            }
        }
    }
}

/// Nur `.log` und `.txt`, nie die Passwortdatei und nichts, was nach Passwort oder Schlüssel heißt.
fn is_wanted(path: &Path) -> bool {
    let name = path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
    let secret = name == password_file::FILE_NAME.to_lowercase()
        || name.contains("password")
        || name.contains("passwort")
        || name.contains("secret");
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase()).unwrap_or_default();
    !secret && matches!(extension.as_str(), "log" | "txt")
}

fn read_text(path: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|error| format!("{} konnte nicht gelesen werden: {error}", path.file_name().unwrap_or_default().to_string_lossy()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// „20261204-153022-123“ → „04.12.2026 15:30“.
fn started_text(id: &str) -> String {
    let digits: Vec<&str> = id.split('-').collect();
    match digits.as_slice() {
        [date, time, ..] if date.len() == 8 && time.len() >= 4 => {
            format!("{}.{}.{} {}:{}", &date[6..8], &date[4..6], &date[0..4], &time[0..2], &time[2..4])
        }
        _ => id.to_string(),
    }
}

/// Host ohne Port: `arma.example.de:2001` → `arma.example.de`.
fn host_of(address: &str) -> Option<String> {
    let host = address
        .trim()
        .rsplit_once(':')
        .map_or(address.trim(), |(host, port)| if port.chars().all(|c| c.is_ascii_digit()) { host } else { address.trim() });
    (!host.is_empty()).then(|| host.to_string())
}

fn windows_version() -> String {
    let read = |name: &str| registry_text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", name);
    match (read("ProductName"), read("DisplayVersion"), read("CurrentBuild")) {
        (Some(product), display, Some(build)) => match display {
            Some(display) => format!("{product} {display} (Build {build})"),
            None => format!("{product} (Build {build})"),
        },
        _ => "unbekannt".into(),
    }
}

fn registry_text(subkey: &str, name: &str) -> Option<String> {
    let key = wide(subkey);
    let value = wide(name);
    let mut buffer = vec![0u16; 256];
    let mut size = u32::try_from(buffer.len() * 2).expect("klein");
    // SAFETY: Puffer und Größe passen zusammen, der Wert wird als nullterminierter Text gelesen.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            pcwstr(&key),
            pcwstr(&value),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..length]);
    (!text.is_empty()).then_some(text)
}

/// Ersetzt die gewählten Angaben in einem Text.
struct Redactor {
    /// Reihenfolge: erst Server (damit die Zählung stimmt), dann IP, Benutzer, Computer.
    servers: Option<Regex>,
    ip: Option<Regex>,
    user_path: Option<Regex>,
    user_word: Option<Regex>,
    computer: Option<Regex>,
}

impl Redactor {
    fn new(redaction: Redaction, context: &ExportContext) -> Self {
        let word = |text: &str| Regex::new(&format!(r"(?i)\b{}\b", regex::escape(text))).ok();
        let user = context.user_name.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let computer = context.computer_name.as_deref().map(str::trim).filter(|name| name.chars().count() >= 3);
        let servers: Vec<String> = context.servers.iter().map(|server| regex::escape(server)).collect();
        Self {
            servers: (redaction.server_address && !servers.is_empty())
                .then(|| Regex::new(&format!(r"(?i)\b(?:{})\b", servers.join("|"))).ok())
                .flatten(),
            ip: redaction.ip_address.then(|| Regex::new(r"\b(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})\b").ok()).flatten(),
            user_path: user
                .filter(|_| redaction.user_name)
                .and_then(|name| Regex::new(&format!(r"(?i)(users[\\/])({})\b", regex::escape(name))).ok()),
            // Kurze Namen nur im Pfad, sonst würden zu viele Wörter getroffen.
            user_word: user.filter(|name| redaction.user_name && name.chars().count() >= 4).and_then(word),
            computer: computer.filter(|_| redaction.computer_name).and_then(word),
        }
    }

    fn apply(&self, text: &str, counts: &mut RedactionCounts) -> String {
        let mut text = text.to_string();
        if let Some(servers) = &self.servers {
            text = replace_counted(servers, &text, &mut counts.server_address, |_, _| Some(PLACEHOLDER_SERVER.to_string()));
        }
        if let Some(ip) = &self.ip {
            text = replace_counted(ip, &text, &mut counts.ip_address, |captures, before| {
                (!keeps_ip(captures, before)).then(|| PLACEHOLDER_IP.to_string())
            });
        }
        if let Some(path) = &self.user_path {
            text = replace_counted(path, &text, &mut counts.user_name, |captures, _| Some(format!("{}{PLACEHOLDER_USER}", &captures[1])));
        }
        if let Some(word) = &self.user_word {
            text = replace_counted(word, &text, &mut counts.user_name, |_, _| Some(PLACEHOLDER_USER.to_string()));
        }
        if let Some(computer) = &self.computer {
            text = replace_counted(computer, &text, &mut counts.computer_name, |_, _| Some(PLACEHOLDER_COMPUTER.to_string()));
        }
        text
    }
}

/// Ersetzt die Treffer, für die `replace` einen Text liefert, und zählt nur diese. `None` lässt den Treffer stehen.
/// Die Funktion bekommt zusätzlich den Text vor dem Treffer.
fn replace_counted(regex: &Regex, text: &str, counter: &mut usize, replace: impl Fn(&Captures<'_>, &str) -> Option<String>) -> String {
    let mut count = 0;
    let result = regex.replace_all(text, |captures: &Captures<'_>| {
        let start = captures.get(0).map_or(0, |found| found.start());
        match replace(captures, &text[..start]) {
            Some(replacement) => {
                count += 1;
                replacement
            }
            None => captures[0].to_string(),
        }
    });
    *counter += count;
    result.into_owned()
}

/// Lokale und reservierte Adressen verraten nichts. Eine Zahl nach „version“ ist die Spielversion.
fn keeps_ip(captures: &Captures<'_>, before: &str) -> bool {
    let octets: Vec<u32> = (1..=4).filter_map(|index| captures[index].parse().ok()).collect();
    if octets.len() != 4 || octets.iter().any(|&octet| octet > 255) {
        return true;
    }
    let [a, b, ..] = octets[..] else {
        return true;
    };
    let local = a == 0
        || a == 127
        || a == 10
        || a == 255
        || (a == 192 && b == 168)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 169 && b == 254);
    local || before.trim_end().to_lowercase().ends_with("version")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> ExportContext {
        ExportContext {
            app_version: "0.6.2".into(),
            windows: "Windows 11".into(),
            user_name: Some("MaxMustermann".into()),
            computer_name: Some("GAMING-PC".into()),
            servers: vec!["arma.example.de".into(), "203.0.113.10".into()],
        }
    }

    fn redact(text: &str, redaction: Redaction) -> (String, RedactionCounts) {
        let mut counts = RedactionCounts::default();
        let result = Redactor::new(redaction, &context()).apply(text, &mut counts);
        (result, counts)
    }

    #[test]
    fn replaces_user_computer_server_and_ip() {
        let text = r"C:\Users\MaxMustermann\Documents host=arma.example.de:2001 peer 198.51.100.7:2003 on GAMING-PC";
        let (result, counts) = redact(text, Redaction::default());

        assert_eq!(result, r"C:\Users\<BENUTZER>\Documents host=<SERVER>:2001 peer <IP>:2003 on <COMPUTER>");
        assert_eq!(counts, RedactionCounts { user_name: 1, computer_name: 1, server_address: 1, ip_address: 1 });
    }

    #[test]
    fn replaces_user_in_slash_paths_regardless_of_case() {
        let (result, _) = redact("C:/users/maxmustermann/x", Redaction::default());
        assert_eq!(result, "C:/users/<BENUTZER>/x");
    }

    #[test]
    fn keeps_game_versions_and_local_addresses() {
        let text = "instance(ArmaReforgerScripted), version 1.6.0.78 built; lokal 192.168.0.5 und 127.0.0.1, 10.0.0.2";
        let (result, counts) = redact(text, Redaction::default());

        assert_eq!(result, text);
        assert_eq!(counts.ip_address, 0);
    }

    #[test]
    fn known_server_ip_counts_as_server_not_as_ip() {
        let (result, counts) = redact("connect 203.0.113.10:2003", Redaction::default());
        assert_eq!(result, "connect <SERVER>:2003");
        assert_eq!((counts.server_address, counts.ip_address), (1, 0));
    }

    #[test]
    fn leaves_everything_when_nothing_is_selected() {
        let none = Redaction { user_name: false, computer_name: false, server_address: false, ip_address: false };
        let text = r"C:\Users\MaxMustermann host=arma.example.de 198.51.100.7 GAMING-PC";
        let (result, counts) = redact(text, none);

        assert_eq!(result, text);
        assert_eq!(counts, RedactionCounts::default());
    }

    #[test]
    fn short_user_names_are_only_replaced_inside_paths() {
        let mut short = context();
        short.user_name = Some("ab".into());
        let mut counts = RedactionCounts::default();
        let result = Redactor::new(Redaction::default(), &short).apply(r"C:\Users\ab\x about ab", &mut counts);

        assert_eq!(result, r"C:\Users\<BENUTZER>\x about ab");
    }

    #[test]
    fn host_of_strips_the_port_only() {
        assert_eq!(host_of("arma.example.de:2001").as_deref(), Some("arma.example.de"));
        assert_eq!(host_of("203.0.113.10:2001").as_deref(), Some("203.0.113.10"));
        assert_eq!(host_of("arma.example.de").as_deref(), Some("arma.example.de"));
        assert_eq!(host_of("  "), None);
    }

    #[test]
    fn started_text_is_readable() {
        assert_eq!(started_text("20261204-153022-123"), "04.12.2026 15:30");
        assert_eq!(started_text("20261204-153022"), "04.12.2026 15:30");
    }

    #[test]
    fn only_text_files_without_secrets_are_wanted() {
        assert!(is_wanted(Path::new("console.log")));
        assert!(is_wanted(Path::new("a/script.LOG")));
        assert!(!is_wanted(Path::new("rms_server_password.txt")));
        assert!(!is_wanted(Path::new("my_password_backup.log")));
        assert!(!is_wanted(Path::new("crash.dmp")));
        assert!(!is_wanted(Path::new("data.bin")));
        assert!(!is_wanted(Path::new("noext")));
    }
}
