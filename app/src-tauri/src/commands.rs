//! Befehle, die die Oberfläche aufrufen darf. Die Logik liegt in `rms-core`, hier wird nur verbunden.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rms_core::addons::{ModEntry, compare, mod_folder_to_open, normalize_download_dir, resolve_mods_root, scan};
use rms_core::armm::{ArmmImport, ImportedGameServer, MAX_IMPORT_BYTES, parse_sync_file};
use rms_core::client::args::{combine_server_address, is_valid_server_address, steam_launch_options};
use rms_core::client::{launcher, password_file};
use rms_core::credentials::{CredentialStore, ProfilePasswords, WindowsCredentialStore};
use rms_core::logexport::{self, ExportContext, Redaction};
use rms_core::paths::AppPaths;
use rms_core::settings::{
    AppSettings, BasicSettingsInput, BasicSettingsResult, ServerProfile, SettingsStore, apply_basic_settings, validate_profile_input,
};
use rms_core::steam::{is_game_running, resolve_client_exe};
use rms_core::sync::{
    CleanupPlan, ModListCache, Progress, SyncOrchestrator, SyncOutcome, SyncResult, delete_surplus, format_size, plan_cleanup,
};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use zeroize::Zeroize;

use crate::dto::{
    AppView, BasicSettingsSaveResult, BasicSettingsView, CleanupQuestion, ImportPreview, ImportResult, Message, Overview, ProfileInput,
    ProfileView, RunResult, RunStatus, SaveProfileResult, SavedLogExport,
};

const PASSWORD_CLEANUP_DELAY: Duration = Duration::from_secs(120);
/// So lange nach „Direkt beitreten“ gilt das Spiel als startend, solange sein Prozess noch fehlt. Über den
/// BattlEye-Starter erscheint er erst nach einigen Sekunden, ein zweiter Klick startete sonst ein zweites Spiel.
const JOIN_STARTUP: Duration = Duration::from_secs(90);
const JOIN_STARTING: &str = "Arma Reforger startet gerade. Bitte warten, bis das Spielfenster erscheint.";

/// Zustand der App. Gespeicherte Einstellungen liegen nur hier, die Oberfläche hält Entwürfe.
pub struct AppState {
    store: SettingsStore,
    settings: Mutex<AppSettings>,
    credentials: Arc<WindowsCredentialStore>,
    cache: ModListCache,
    orchestrator: SyncOrchestrator,
    paths: AppPaths,
    busy: AtomicBool,
    cancel: Mutex<Option<CancellationToken>>,
    pending_cleanup: Mutex<Option<PendingCleanup>>,
    join_password: Mutex<Option<(PathBuf, Instant)>>,
    /// Zeitpunkt des letzten Beitritts, bis der Spielprozess da ist.
    join_started: Mutex<Option<Instant>>,
    load_problem: Mutex<Option<String>>,
    /// Geprüfte Importdatei bis zur Bestätigung. Der Schlüssel darin wird beim Verwerfen überschrieben.
    pending_import: Mutex<Option<ArmmImport>>,
}

struct PendingCleanup {
    profile_id: String,
    plan: CleanupPlan,
    result_message: String,
}

impl AppState {
    pub fn new(store: SettingsStore, paths: AppPaths) -> Self {
        let (settings, load_problem) = match store.load() {
            Ok(settings) => (settings, None),
            Err(error) => (AppSettings::default(), Some(format!("{error} Beim Speichern wird sie ersetzt."))),
        };
        let credentials = Arc::new(WindowsCredentialStore);
        Self {
            store,
            settings: Mutex::new(settings),
            cache: ModListCache::new(paths.mod_lists()),
            orchestrator: SyncOrchestrator::new(credentials.clone(), paths.clone()),
            credentials,
            paths,
            busy: AtomicBool::new(false),
            cancel: Mutex::new(None),
            pending_cleanup: Mutex::new(None),
            join_password: Mutex::new(None),
            join_started: Mutex::new(None),
            load_problem: Mutex::new(load_problem),
            pending_import: Mutex::new(None),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn request_cancel(&self) {
        if let Some(cancel) = self.cancel.lock().unwrap().as_ref() {
            cancel.cancel();
        }
    }

    /// Das Spiel wurde eben gestartet, sein Prozess ist aber noch nicht da.
    fn join_starting(&self) -> bool {
        let mut started = self.join_started.lock().unwrap();
        if started.is_some_and(|at| at.elapsed() < JOIN_STARTUP) && !is_game_running() {
            return true;
        }
        *started = None;
        false
    }

    /// Passwortdatei des letzten Beitritts und wie lange noch auf sie zu achten ist.
    pub fn pending_join_password(&self) -> Option<(PathBuf, Duration)> {
        let guard = self.join_password.lock().unwrap();
        let (path, due) = guard.as_ref()?;
        let left = due.saturating_duration_since(Instant::now());
        (!left.is_zero()).then(|| (path.clone(), left))
    }

    fn settings(&self) -> AppSettings {
        self.settings.lock().unwrap().clone()
    }

    fn profile(&self, id: &str) -> Option<ServerProfile> {
        self.settings.lock().unwrap().profiles.iter().find(|profile| profile.id == id).cloned()
    }

    fn passwords(&self) -> ProfilePasswords<'_> {
        ProfilePasswords::new(self.credentials.as_ref())
    }

    fn has_password(&self, profile: &ServerProfile) -> bool {
        self.passwords().has_password(profile.server_address.as_deref(), &profile.id).unwrap_or(false)
    }

    fn has_access_key(&self, profile: &ServerProfile) -> bool {
        profile.armm.is_some() && self.credentials.read_access_key(&profile.id).is_ok_and(|key| key.is_some())
    }

    fn cached_overview(&self, profile: &ServerProfile) -> Option<Overview> {
        let list = self.cache.load(&profile.id)?;
        let installed = scan(&resolve_mods_root(profile.download_dir.as_deref()));
        let stand = format!("Liste vom {}{}", list.fetched_at.strftime("%d.%m.%Y %H:%M"), source_suffix(profile));
        Some(Overview::from_comparison(&compare(&list.mods, &installed), stand))
    }

    fn view(&self, profile: &ServerProfile) -> ProfileView {
        ProfileView::new(profile, self.has_password(profile), self.has_access_key(profile), self.cached_overview(profile))
    }

    /// Speichert die Einstellungen. Liefert eine Meldung, wenn das scheitert.
    fn persist(&self, change: impl FnOnce(&mut AppSettings)) -> Result<(), String> {
        let mut settings = self.settings.lock().unwrap();
        let mut next = settings.clone();
        change(&mut next);
        self.store.save(&next).map_err(|error| {
            warn!("Einstellungen konnten nicht gespeichert werden: {error}");
            format!("Die Einstellungen konnten nicht gespeichert werden: {error}")
        })?;
        *settings = next;
        Ok(())
    }

    /// Markiert den Beginn eines Laufs. `None`, wenn schon einer läuft.
    pub(crate) fn begin_run(&self) -> Option<RunGuard<'_>> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return None;
        }
        let cancel = CancellationToken::new();
        *self.cancel.lock().unwrap() = Some(cancel.clone());
        Some(RunGuard { state: self, cancel })
    }
}

/// Gibt den Lauf beim Verlassen wieder frei.
pub(crate) struct RunGuard<'a> {
    state: &'a AppState,
    cancel: CancellationToken,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        *self.state.cancel.lock().unwrap() = None;
        self.state.busy.store(false, Ordering::SeqCst);
    }
}

type CommandResult<T> = Result<T, String>;

fn busy_error() -> String {
    "Es läuft bereits ein Vorgang.".into()
}

#[tauri::command]
pub fn load_app(state: State<'_, AppState>) -> AppView {
    let settings = state.settings();
    AppView {
        version: rms_core::VERSION.into(),
        profiles: settings.profiles.iter().map(|profile| state.view(profile)).collect(),
        selected_profile_id: settings.selected_profile_id.clone(),
        load_problem: state.load_problem.lock().unwrap().take(),
    }
}

#[tauri::command]
pub fn select_profile(state: State<'_, AppState>, id: Option<String>) -> CommandResult<()> {
    state.persist(|settings| settings.selected_profile_id = id)
}

/// Prüft die Eingaben. `None`, wenn sie gespeichert werden dürfen.
fn validate(input: &ProfileInput) -> Option<&'static str> {
    validate_profile_input(Some(&input.name), Some(&input.ip), Some(&input.port))
}

fn to_profile(input: &ProfileInput, previous: Option<&ServerProfile>) -> ServerProfile {
    ServerProfile {
        id: input.id.clone(),
        name: input.name.trim().to_string(),
        server_address: combine_server_address(Some(&input.ip), Some(&input.port)),
        download_dir: normalize_download_dir(Some(&input.download_dir)),
        // Die ARMM-Verbindung ändert sich nur über Import oder „Verbindung trennen“, nie beim Speichern.
        armm: previous.and_then(|profile| profile.armm.clone()),
        // Felder, die nur die C#-Vorgängerversion kennt, bleiben erhalten.
        extra: previous.map(|profile| profile.extra.clone()).unwrap_or_default(),
    }
}

/// Die Adresse wurde geändert, ohne ein neues Passwort einzugeben: Soll das gespeicherte mitwandern?
#[tauri::command]
pub fn password_transfer_needed(state: State<'_, AppState>, input: ProfileInput, password_entered: bool) -> bool {
    let Some(previous) = state.profile(&input.id) else {
        return false;
    };
    validate(&input).is_none()
        && ProfilePasswords::needs_transfer_decision(
            state.has_password(&previous),
            previous.server_address.as_deref(),
            to_profile(&input, Some(&previous)).server_address.as_deref(),
            if password_entered { "x" } else { "" },
        )
}

/// Speichert ohne Verbindung zum Server, damit sich auch ein Server einrichten lässt, der gerade offline ist.
#[tauri::command]
pub fn save_profile(state: State<'_, AppState>, input: ProfileInput, password: String, keep_password: bool) -> SaveProfileResult {
    let fail = |message: String, profile: Option<ProfileView>| SaveProfileResult { stored: false, message, is_error: true, profile };
    if state.is_busy() {
        return fail("Während eines Vorgangs lässt sich nichts speichern.".into(), None);
    }
    if let Some(problem) = validate(&input) {
        return fail(problem.into(), None);
    }

    let previous = state.profile(&input.id);
    let saved = to_profile(&input, previous.as_ref());
    if let Err(problem) = state.persist(|settings| {
        match settings.profiles.iter_mut().find(|profile| profile.id == saved.id) {
            Some(existing) => *existing = saved.clone(),
            None => settings.profiles.push(saved.clone()),
        }
        settings.selected_profile_id = Some(saved.id.clone());
    }) {
        return fail(problem, None);
    }

    let address = saved.server_address.clone().unwrap_or_default();
    if let Some(previous_address) = previous.as_ref().and_then(|profile| profile.server_address.clone())
        && previous_address != address
    {
        // Die gemerkte Liste gehört zum alten Server und würde in der Übersicht falsche Mods zeigen.
        let _ = state.cache.delete(&saved.id);
        if let Err(error) = state.passwords().move_to_new_address(&saved.id, &previous_address, &address, keep_password) {
            return fail(format!("Das Passwort konnte nicht übernommen werden: {error}"), Some(state.view(&saved)));
        }
    }

    if let Err(error) = state.passwords().store_entered(&address, &saved.id, &password) {
        return fail(format!("Das Passwort konnte nicht gespeichert werden: {error}"), Some(state.view(&saved)));
    }

    info!("Server {} gespeichert", saved.name);
    SaveProfileResult {
        stored: true,
        message: "Gespeichert. Prüfen und synchronisieren kannst du in der Übersicht.".into(),
        is_error: false,
        profile: Some(state.view(&saved)),
    }
}

/// Löscht Profil, Passwort, ARMM-Schlüssel und gemerkte Liste. Heruntergeladene Mods bleiben auf der Festplatte.
#[tauri::command]
pub fn remove_profile(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    if state.is_busy() {
        return Err(busy_error());
    }
    if let Some(profile) = state.profile(&id) {
        if let Some(address) = profile.server_address.as_deref() {
            let _ = state.credentials.delete_password(address, &id);
        }
        if profile.armm.is_some() {
            let _ = state.credentials.delete_access_key(&id);
        }
        info!("Server entfernt: {}", profile.name);
    }
    let _ = state.cache.delete(&id);
    state.persist(|settings| {
        settings.profiles.retain(|profile| profile.id != id);
        if settings.selected_profile_id.as_deref() == Some(id.as_str()) {
            settings.selected_profile_id = settings.profiles.first().map(|profile| profile.id.clone());
        }
    })
}

#[tauri::command]
pub fn delete_password(state: State<'_, AppState>, id: String) -> CommandResult<Message> {
    let profile = state.profile(&id).ok_or("Der Server ist noch nicht gespeichert.")?;
    if let Some(address) = profile.server_address.as_deref() {
        state.credentials.delete_password(address, &id).map_err(|error| error.to_string())?;
    }
    Ok(Message::info("Das gespeicherte Passwort dieses Servers wurde gelöscht."))
}

#[tauri::command]
pub fn steam_options(download_dir: String) -> String {
    steam_launch_options(Some(&download_dir))
}

fn emit_status(app: &AppHandle, profile: &ServerProfile) -> Progress {
    let app = app.clone();
    let profile_id = profile.id.clone();
    let name = profile.name.clone();
    Arc::new(move |status| {
        let is_client_line = status.message.starts_with("[client]");
        if !is_client_line && status.download.is_none() {
            info!("[{name}] {}", status.message);
        }
        let overview = status.mods.as_deref().map(|mods| Overview::from_comparison(mods, String::new()));
        let _ = app.emit(
            "run-status",
            RunStatus {
                profile_id: profile_id.clone(),
                message: status.message,
                is_client_line,
                done: status.done,
                total: status.total,
                overview,
                download: status.download,
            },
        );
    })
}

/// Herkunft der Liste in der Übersicht, nur bei ARMM-Servern.
fn source_suffix(profile: &ServerProfile) -> &'static str {
    if profile.armm.is_some() { " (ARMM)" } else { "" }
}

fn now_stand(profile: &ServerProfile) -> String {
    format!("Liste vom {}{}", jiff::ZonedDateTime::now().strftime("%d.%m.%Y %H:%M"), source_suffix(profile))
}

fn finish(result: &SyncResult, ok_outcome: bool, profile: &ServerProfile) -> RunResult {
    let cancelled = result.outcome == SyncOutcome::Cancelled;
    let has_mods = !result.mods.is_empty();
    let overview = has_mods.then(|| Overview::from_comparison(&result.mods, now_stand(profile)));
    let list_status = match (&overview, result.outcome) {
        (Some(overview), _) => overview.summary.list_status.clone(),
        (None, SyncOutcome::Cancelled) => "abgebrochen".into(),
        (None, _) => "Fehler".into(),
    };
    RunResult {
        ok: ok_outcome,
        cancelled,
        message: result.message.clone(),
        is_error: matches!(result.outcome, SyncOutcome::Failed | SyncOutcome::Incomplete),
        list_status,
        overview,
        cleanup_question: None,
    }
}

/// Holt nur die Liste (vom Server oder aus ARMM) und vergleicht.
#[tauri::command]
pub async fn check_profile(app: AppHandle, state: State<'_, AppState>, id: String) -> CommandResult<RunResult> {
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    // Ein ARMM-Server prüft ohne Spiel.
    if profile.armm.is_none() && state.join_starting() {
        return Err(JOIN_STARTING.into());
    }
    let run = state.begin_run().ok_or_else(busy_error)?;
    let settings = state.settings();
    let result = state.orchestrator.check(&settings, &profile, &emit_status(&app, &profile), &run.cancel).await;
    let mut view = finish(&result, result.outcome == SyncOutcome::Checked, &profile);
    if view.ok {
        view.message = String::new();
    }
    Ok(view)
}

/// Frischer Abgleich direkt vor „Direkt beitreten“. Ein ARMM-Server holt dafür seine Liste neu, das braucht kein
/// Spiel. Bei einem manuell angelegten Server wird nur der Zielordner neu mit der gemerkten Liste verglichen, eine
/// frische Liste vom Server bräuchte einen eigenen Spielstart.
#[tauri::command]
pub async fn prepare_join(app: AppHandle, state: State<'_, AppState>, id: String) -> CommandResult<RunResult> {
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    if state.join_starting() {
        return Err(JOIN_STARTING.into());
    }
    let mut note = String::new();
    if profile.armm.is_some() {
        let run = state.begin_run().ok_or_else(busy_error)?;
        let settings = state.settings();
        let result = state.orchestrator.check(&settings, &profile, &emit_status(&app, &profile), &run.cancel).await;
        drop(run);
        if result.outcome == SyncOutcome::Checked {
            let mut view = finish(&result, true, &profile);
            view.message = String::new();
            return Ok(view);
        }
        if result.outcome == SyncOutcome::Cancelled {
            return Ok(finish(&result, false, &profile));
        }
        warn!("[{}] Liste vor dem Beitritt nicht geholt: {}", profile.name, result.message);
        note =
            format!("ARMM war nicht erreichbar ({}), verglichen wurde mit der gespeicherten Liste.", result.message.trim_end_matches('.'));
    }

    let overview = state.cached_overview(&profile);
    Ok(RunResult {
        ok: true,
        cancelled: false,
        message: note,
        is_error: false,
        list_status: overview.as_ref().map(|overview| overview.summary.list_status.clone()).unwrap_or_default(),
        overview,
        cleanup_question: None,
    })
}

#[tauri::command]
pub async fn sync_profile(app: AppHandle, state: State<'_, AppState>, id: String) -> CommandResult<RunResult> {
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    if state.join_starting() {
        return Err(JOIN_STARTING.into());
    }
    let run = state.begin_run().ok_or_else(busy_error)?;
    let settings = state.settings();
    let result = state.orchestrator.run(&settings, &profile, &emit_status(&app, &profile), &run.cancel).await;
    info!("Sync {} beendet: {:?} - {}", profile.name, result.outcome, result.message);
    let mut view = finish(&result, matches!(result.outcome, SyncOutcome::Completed | SyncOutcome::AlreadyCurrent), &profile);

    // Nur nach einem vollständigen Lauf: Sonst ist nicht sicher, dass die Liste und der Ordner stimmen.
    // Weicht die ARMM-Liste vom Server ab, bleibt alles liegen. Der Lauf bleibt belegt, bis auch das
    // Bereinigen durch ist.
    if view.ok && !result.keep_surplus {
        apply_cleanup_step(&state, &settings, &profile, &result, &mut view);
    }
    drop(run);
    Ok(view)
}

fn apply_cleanup_step(state: &AppState, settings: &AppSettings, profile: &ServerProfile, result: &SyncResult, view: &mut RunResult) {
    let required: Vec<ModEntry> = result.mods.iter().map(|mod_state| mod_state.required.clone()).collect();
    let plan = plan_cleanup(&state.cache, profile, &required, &settings.profiles);
    let note = |view: &mut RunResult, note: &str, is_error: bool| {
        info!("[{}] {note}", profile.name);
        view.message = format!("{} {note}", result.message);
        view.is_error = is_error;
    };

    if let Some(blocker) = &plan.blocker {
        note(view, blocker, false);
        return;
    }
    if plan.surplus.is_empty() {
        return;
    }
    if is_game_running() {
        note(view, "Überzählige Mods wurden nicht gelöscht, weil das Spiel läuft.", false);
        return;
    }

    if settings.cleanup_approved_folders.contains(&plan.folder_key) {
        let summary = run_cleanup(&plan);
        note(view, &summary.0, summary.1);
        return;
    }

    const MAX_LISTED: usize = 8;
    let count = plan.surplus.len();
    let mut names: Vec<String> = plan.surplus.iter().take(MAX_LISTED).map(|mod_entry| format!("•  {}", mod_entry.name)).collect();
    if count > MAX_LISTED {
        names.push(format!("•  und {} weitere", count - MAX_LISTED));
    }
    view.cleanup_question = Some(CleanupQuestion {
        title: if count == 1 { "1 überzählige Mod löschen?".into() } else { format!("{count} überzählige Mods löschen?") },
        text: format!(
            "Kein eingetragener Server mit diesem Zielordner braucht sie ({}):\n\n{}\n\nOrdner: {}\n\nNach deiner Zustimmung löscht der Sync überzählige Mods in diesem Ordner künftig automatisch.",
            format_size(plan.total_bytes()),
            names.join("\n"),
            plan.mods_root.display()
        ),
    });
    *state.pending_cleanup.lock().unwrap() =
        Some(PendingCleanup { profile_id: profile.id.clone(), plan, result_message: result.message.clone() });
}

/// Löscht und liefert Text und ob etwas scheiterte.
fn run_cleanup(plan: &CleanupPlan) -> (String, bool) {
    let cleaned = delete_surplus(plan);
    for mod_entry in &cleaned.deleted {
        info!("Überzählige Mod gelöscht: {} ({})", mod_entry.name, mod_entry.folder.display());
    }
    if !cleaned.failed.is_empty() {
        warn!("Nicht gelöscht: {}", cleaned.failed.iter().map(|mod_entry| mod_entry.name.as_str()).collect::<Vec<_>>().join(", "));
    }
    (cleaned.summary(), !cleaned.failed.is_empty())
}

/// Antwort auf die Rückfrage zum Bereinigen.
#[tauri::command]
pub fn answer_cleanup(state: State<'_, AppState>, id: String, approved: bool) -> CommandResult<Message> {
    let pending = state.pending_cleanup.lock().unwrap().take().filter(|pending| pending.profile_id == id);
    let Some(pending) = pending else {
        return Err("Es wartet keine Rückfrage.".into());
    };

    if !approved {
        return Ok(Message::info(format!(
            "{} Überzählige Mods bleiben erhalten, die App fragt beim nächsten Sync erneut.",
            pending.result_message
        )));
    }

    let key = pending.plan.folder_key.clone();
    state.persist(|settings| {
        if !settings.cleanup_approved_folders.contains(&key) {
            settings.cleanup_approved_folders.push(key);
        }
    })?;
    let (summary, is_error) = run_cleanup(&pending.plan);
    let text = format!("{} {summary}", pending.result_message);
    Ok(if is_error { Message::error(text) } else { Message::info(text) })
}

/// Bricht den laufenden Vorgang ab. Der Spielclient wird beendet.
#[tauri::command]
pub fn cancel_run(state: State<'_, AppState>) {
    state.request_cancel();
}

/// Startet das Spiel und tritt dem gewählten Server direkt bei.
#[tauri::command]
pub async fn join_server(state: State<'_, AppState>, id: String) -> CommandResult<Message> {
    if state.is_busy() {
        return Err(busy_error());
    }
    // Ein wiederholter Klick, während das Spiel noch hochfährt, ist kein Fehler.
    if state.join_starting() {
        return Ok(Message::info(JOIN_STARTING));
    }
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    if !is_valid_server_address(profile.server_address.as_deref()) {
        return Ok(Message::error("Es ist keine gültige Server-Adresse hinterlegt (Adresse und Port)."));
    }

    let address = profile.server_address.clone().unwrap_or_default();
    let password = state.credentials.read_password(&address, &id).map_err(|error| error.to_string())?;
    let started = launcher::start_and_join(&state.settings(), &profile, password.as_deref(), &state.paths);
    drop(password);
    let start = match started {
        Ok(start) => start,
        Err(problem) => return Ok(Message::error(problem)),
    };

    info!("Direkter Beitritt gestartet für Server {}", profile.name);
    *state.join_started.lock().unwrap() = Some(Instant::now());
    if let Some(file) = start.password_file {
        // Die Hilfs-Mod löscht die Passwortdatei beim Start. Das ist die Absicherung, falls sie nicht dazu kommt.
        // Wird die App vorher geschlossen, übernimmt das App-Ende diese Aufgabe.
        *state.join_password.lock().unwrap() = Some((file.clone(), Instant::now() + PASSWORD_CLEANUP_DELAY));
        tokio::spawn(async move {
            tokio::time::sleep(PASSWORD_CLEANUP_DELAY).await;
            password_file::try_delete(&file);
        });
    }
    Ok(Message::info(
        "Das Spiel startet und tritt dem Server bei. Klappt das nicht, bleibt es im Hauptmenü, und du kannst selbst beitreten.",
    ))
}

/// Öffnet den Mod-Ordner dieses Servers im Explorer, den Unterordner `addons`, solange es ihn gibt.
#[tauri::command]
pub fn open_mod_folder(state: State<'_, AppState>, id: String) -> CommandResult<Message> {
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    let Some((folder, is_addons)) = mod_folder_to_open(profile.download_dir.as_deref()) else {
        return Ok(Message::error("Der Zielordner dieses Servers ist nicht eingetragen oder existiert nicht."));
    };
    launcher::open_folder(&folder).map_err(|problem| format!("Der Ordner konnte nicht geöffnet werden: {problem}"))?;
    if is_addons {
        Ok(Message::info("Der Mod-Ordner wurde geöffnet."))
    } else {
        Ok(Message::info("Der Unterordner addons gibt es noch nicht, geöffnet wurde der Zielordner. Er entsteht beim ersten Sync."))
    }
}

/// Startet das Spiel mit dem Mod-Ordner dieses Servers, ohne ihm beizutreten.
#[tauri::command]
pub async fn start_game(state: State<'_, AppState>, id: String) -> CommandResult<Message> {
    if state.is_busy() {
        return Err(busy_error());
    }
    if state.join_starting() {
        return Ok(Message::info(JOIN_STARTING));
    }
    let profile = state.profile(&id).ok_or("Bitte den Server zuerst in den Einstellungen speichern.")?;
    if let Err(problem) = launcher::start_game(&state.settings(), &profile, &state.paths) {
        return Ok(Message::error(problem));
    }

    info!("Spiel gestartet mit den Mods von Server {}", profile.name);
    *state.join_started.lock().unwrap() = Some(Instant::now());
    Ok(Message::info("Das Spiel startet mit den Mods dieses Servers. Es tritt keinem Server bei, du kannst im Spiel selbst beitreten."))
}

/// Für die Anzeige nach „Direkt beitreten“: Läuft das Spiel schon?
#[tauri::command]
pub fn game_running() -> bool {
    is_game_running()
}

#[tauri::command]
pub fn basic_settings(state: State<'_, AppState>) -> BasicSettingsView {
    let hint = match resolve_client_exe(None) {
        Some(exe) => format!("Leer lassen, um den Client über Steam zu finden. Gefunden: {}", exe.display()),
        None => {
            "Leer lassen, um den Client über Steam zu finden. Über Steam wurde gerade kein Client gefunden, dann hier eintragen.".into()
        }
    };
    BasicSettingsView {
        input: BasicSettingsInput::from_settings(&state.settings()),
        defaults: BasicSettingsInput::defaults(),
        detected_exe_hint: hint,
    }
}

#[tauri::command]
pub fn save_basic_settings(state: State<'_, AppState>, input: BasicSettingsInput) -> BasicSettingsSaveResult {
    let fail = |message: &str| BasicSettingsSaveResult { ok: false, errors: Default::default(), message: message.into() };
    if state.is_busy() {
        return fail("Während eines Vorgangs lassen sich die Grundeinstellungen nicht ändern.");
    }

    match apply_basic_settings(&state.settings(), &input) {
        BasicSettingsResult::Invalid(errors) => {
            BasicSettingsSaveResult { ok: false, errors, message: "Bitte die markierten Felder prüfen.".into() }
        }
        BasicSettingsResult::Valid(next) => match state.persist(|settings| *settings = next.clone()) {
            Err(problem) => fail(&problem),
            Ok(()) => {
                info!(
                    "Grundeinstellungen gespeichert: Client {}, höchstens {} min, Neustart nach {} min",
                    next.reforger_exe.as_deref().unwrap_or("automatisch"),
                    next.timeouts.total_minutes,
                    next.timeouts.idle_minutes
                );
                BasicSettingsSaveResult { ok: true, errors: Default::default(), message: String::new() }
            }
        },
    }
}

#[tauri::command]
pub async fn browse_folder(app: AppHandle, current: String) -> Option<String> {
    let mut dialog = app.dialog().file().set_title("Zielordner für die Mods wählen");
    let current = PathBuf::from(current.trim());
    if current.is_dir() {
        dialog = dialog.set_directory(current);
    }
    dialog.blocking_pick_folder().and_then(|path| path.into_path().ok()).map(|path| path.display().to_string())
}

#[tauri::command]
pub async fn browse_exe(app: AppHandle, current: String) -> Option<String> {
    let mut dialog =
        app.dialog().file().set_title("Spielclient von Arma Reforger wählen").add_filter("Arma Reforger (ArmaReforgerSteam.exe)", &["exe"]);
    if let Some(folder) = PathBuf::from(current.trim().trim_matches('"')).parent().filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(folder);
    }
    dialog.blocking_pick_file().and_then(|path| path.into_path().ok()).map(|path| path.display().to_string())
}

/// Die neuesten Spielsitzungen, aus denen ein Log-Export gewählt werden kann.
#[tauri::command]
pub async fn log_sessions(state: State<'_, AppState>) -> CommandResult<Vec<logexport::SessionInfo>> {
    Ok(logexport::list_sessions(&state.paths.client_logs()))
}

/// Angaben dieses Rechners für das Ersetzen: Benutzername, Computername und die eingetragenen Spielserver.
fn export_context(state: &AppState) -> ExportContext {
    let addresses: Vec<String> = state.settings().profiles.iter().filter_map(|profile| profile.server_address.clone()).collect();
    ExportContext::from_environment(rms_core::VERSION, &addresses)
}

/// Was die ZIP enthalten würde. Es wird nichts geschrieben.
#[tauri::command]
pub async fn log_export_preview(state: State<'_, AppState>, ids: Vec<String>, redaction: Redaction) -> CommandResult<logexport::Preview> {
    logexport::preview(&state.paths.client_logs(), &ids, redaction, &export_context(&state))
}

/// Fragt nach dem Speicherort und schreibt die ZIP. `None`, wenn der Nutzer den Dialog abbricht.
#[tauri::command]
pub async fn log_export_save(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    redaction: Redaction,
    comment: String,
) -> CommandResult<Option<SavedLogExport>> {
    let name = format!("Reforger-Logs-{}.zip", jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M"));
    let mut dialog = app.dialog().file().set_title("Logs als ZIP speichern").set_file_name(name).add_filter("ZIP-Datei (*.zip)", &["zip"]);
    if let Some(downloads) = rms_core::paths::downloads_dir().filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(downloads);
    }
    let Some(mut target) = dialog.blocking_save_file().and_then(|path| path.into_path().ok()) else {
        return Ok(None);
    };
    if target.extension().is_none() {
        target.set_extension("zip");
    }

    let preview = logexport::write_zip(&state.paths.client_logs(), &ids, redaction, &comment, &export_context(&state), &target)?;
    info!("Log-Export gespeichert: {} Sitzung(en), {} Datei(en)", preview.sessions, preview.files);
    Ok(Some(SavedLogExport { path: target.display().to_string(), preview }))
}

/// Nur die beiden festen Adressen der App, nie eine von der Oberfläche übergebene.
#[tauri::command]
pub fn open_link(target: String) -> CommandResult<()> {
    let url = match target.as_str() {
        "repository" => rms_core::REPOSITORY_URL,
        "releases" => rms_core::RELEASES_URL,
        _ => return Err("Unbekanntes Ziel.".into()),
    };
    launcher::open_url(url)
}

/// Beenden nach Rückfrage, auch während eines Laufs.
#[tauri::command]
pub fn quit_app(app: AppHandle, state: State<'_, AppState>) {
    state.request_cancel();
    app.exit(0);
}

// --- Import aus ARMM ---

/// Neue Profil-ID im selben Format wie die der Oberfläche (32 Hex-Zeichen).
fn new_profile_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_nanos()).unwrap_or_default();
    format!("{:032x}", nanos ^ (u128::from(std::process::id()) << 96))
}

fn find_same_link(settings: &AppSettings, import: &ArmmImport) -> Option<ServerProfile> {
    settings.profiles.iter().find(|profile| profile.armm.as_ref().is_some_and(|link| link.same_as(&import.link))).cloned()
}

/// Lässt eine `armm-sync.json` wählen und prüft sie. `None`: Auswahl abgebrochen. Der Schlüssel bleibt im
/// Backend, die Oberfläche bekommt nur die Vorschau.
#[tauri::command]
pub async fn pick_armm_import(app: AppHandle, state: State<'_, AppState>) -> CommandResult<Option<ImportPreview>> {
    if state.is_busy() {
        return Err(busy_error());
    }
    let mut dialog = app.dialog().file().set_title("ARMM-Importdatei wählen").add_filter("ARMM-Importdatei (*.json)", &["json"]);
    // Dateien aus ARMM kommen meist aus dem Browser, der Dialog startet deshalb immer in „Downloads“.
    if let Some(downloads) = rms_core::paths::downloads_dir().filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(downloads);
    }
    let chosen = dialog.blocking_pick_file().and_then(|path| path.into_path().ok());
    let Some(path) = chosen else {
        return Ok(None);
    };

    let too_large = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_IMPORT_BYTES as u64);
    if too_large {
        return Err("Die Datei ist zu groß für eine ARMM-Importdatei.".into());
    }
    let mut bytes = std::fs::read(&path).map_err(|error| format!("Die Datei konnte nicht gelesen werden: {error}"))?;
    let parsed = parse_sync_file(&bytes);
    bytes.zeroize();
    let import = parsed.map_err(|error| error.to_string())?;

    let preview = ImportPreview {
        name: import.name.clone(),
        armm_host: import.link.host().into(),
        modset_id: import.link.modset_id,
        game_server: import.game_server.as_ref().map(ImportedGameServer::address),
        password_required: import.game_server.as_ref().is_some_and(|server| server.password_required),
        existing: find_same_link(&state.settings(), &import).map(|profile| profile.name),
    };
    info!("ARMM-Importdatei gelesen: Modset {} auf {}", import.link.modset_id, import.link.host());
    *state.pending_import.lock().unwrap() = Some(import);
    Ok(Some(preview))
}

#[tauri::command]
pub fn cancel_armm_import(state: State<'_, AppState>) {
    state.pending_import.lock().unwrap().take();
}

/// Legt den Server aus der geprüften Datei an. Gibt es die Verbindung schon, bekommt dieser Server nur den
/// neuen Schlüssel; Name, Adresse, Passwort und Zielordner bleiben, wie der Nutzer sie eingestellt hat.
#[tauri::command]
pub fn apply_armm_import(state: State<'_, AppState>) -> CommandResult<ImportResult> {
    if state.is_busy() {
        return Err(busy_error());
    }
    let import = state.pending_import.lock().unwrap().take().ok_or("Es wartet keine Importdatei.")?;

    let (profile, created) = match find_same_link(&state.settings(), &import) {
        Some(mut profile) => {
            // ARMM kann den Pfad ändern. Er wandert mit, alles andere bleibt, wie der Nutzer es eingestellt hat.
            if profile.armm.as_ref() != Some(&import.link) {
                let link = import.link.clone();
                let id = profile.id.clone();
                state.persist(|settings| {
                    if let Some(stored) = settings.profiles.iter_mut().find(|candidate| candidate.id == id) {
                        stored.armm = Some(link);
                    }
                })?;
                profile.armm = Some(import.link.clone());
            }
            (profile, false)
        }
        None => {
            let profile = ServerProfile {
                id: new_profile_id(),
                name: import.name.clone(),
                server_address: import.game_server.as_ref().map(ImportedGameServer::address),
                download_dir: None,
                armm: Some(import.link.clone()),
                ..ServerProfile::default()
            };
            (profile, true)
        }
    };

    state
        .credentials
        .save_access_key(&profile.id, &import.access_key)
        .map_err(|error| format!("Der Zugangsschlüssel konnte nicht gespeichert werden: {error}"))?;
    if created {
        let new = profile.clone();
        if let Err(problem) = state.persist(|settings| {
            settings.selected_profile_id = Some(new.id.clone());
            settings.profiles.push(new);
        }) {
            let _ = state.credentials.delete_access_key(&profile.id);
            return Err(problem);
        }
    }
    let action = if created { "importiert" } else { "aktualisiert" };
    info!("ARMM-Server {action}: {} (Modset {} auf {})", profile.name, import.link.modset_id, import.link.host());

    let needs_password = import.game_server.as_ref().is_some_and(|server| server.password_required) && !state.has_password(&profile);
    let needs_address = profile.server_address.is_none();
    let message = if created {
        "Server importiert. Bitte noch den Zielordner prüfen und, falls nötig, das Server-Passwort eingeben. Die Importdatei kannst du jetzt löschen, sie enthält den Zugangsschlüssel."
    } else {
        "Neuer Zugangsschlüssel übernommen. Die Importdatei kannst du jetzt löschen."
    };
    Ok(ImportResult { profile: state.view(&profile), created, needs_password, needs_address, message: message.into() })
}

/// Löst die Verbindung zu ARMM. Der Server bleibt als manuell angelegter Server erhalten.
#[tauri::command]
pub fn disconnect_armm(state: State<'_, AppState>, id: String) -> CommandResult<ProfileView> {
    if state.is_busy() {
        return Err(busy_error());
    }
    let _ = state.credentials.delete_access_key(&id);
    state.persist(|settings| {
        if let Some(profile) = settings.profiles.iter_mut().find(|profile| profile.id == id) {
            profile.armm = None;
        }
    })?;
    // Die gemerkte Liste stammte aus ARMM. Ab jetzt gilt die des Servers.
    let _ = state.cache.delete(&id);
    let profile = state.profile(&id).ok_or("Der Server ist nicht gespeichert.")?;
    info!("ARMM-Verbindung getrennt: {}", profile.name);
    Ok(state.view(&profile))
}
