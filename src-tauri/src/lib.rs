//! Tauri commands: a thin layer between the interface and `baguette-core`.
//! Errors cross the boundary as `{ code, message }` (message redacted, code translated by the UI).

use baguette_core::budget::Spent;
use baguette_core::claude::{auth, conversations, history, locate, AuthEnv, ConnectionMode, Event, RateLimitHook, Runner};
mod awake;

use baguette_core::engine::grill::Answer;
use baguette_core::engine::{freelance, night};
use baguette_core::licence;
use baguette_core::engine::project::{self, ProjectStats};
use baguette_core::engine::routing::RouteOverrides;
use baguette_core::engine::task::{LiveEvent, Pipeline, TaskKind, TaskRecord, TaskStatus};
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::error::ErrorPayload;
use baguette_core::secrets::{self, KeyringStore, Secret, SecretStore};
use baguette_core::settings::{Settings, SubscriptionPlan};
use baguette_core::store::{MemoryItem, Project, Store};
use baguette_core::{product, usage, Error};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

pub struct AppState {
    store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
    running: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Recomputed when a licence is installed or removed.
    entitlements: Mutex<Entitlements>,
    /// Claude Code's conversations, indexed (loaded from the store on first use).
    conv_index: Mutex<Option<Arc<conversations::Index>>>,
}

impl AppState {
    fn ent(&self) -> Entitlements {
        *self.entitlements.lock().expect("lock")
    }
}

type CmdResult<T> = Result<T, ErrorPayload>;

fn fail(e: Error) -> ErrorPayload {
    ErrorPayload::from(&e)
}

#[derive(Serialize)]
struct ClaudeStatus {
    found: bool,
    version: Option<String>,
    version_ok: bool,
    subscription_signed_in: bool,
    auth_method: String,
    plan: Option<SubscriptionPlan>,
}

#[derive(Serialize)]
struct AppStatus {
    product: &'static str,
    version: &'static str,
    settings: Settings,
    claude: ClaudeStatus,
    api_key_set: bool,
    plan: Plan,
    /// Trial days left, Pro until… (None if it cannot be read).
    licence: Option<licence::Status>,
    spent: Spent,
    subscription_mode_enabled: bool,
    /// Before paid plans: every feature free (product::EARLY_ACCESS).
    early_access: bool,
    /// For the feedback form: operating system and processor, nothing personal.
    os: String,
    repo_url: &'static str,
}

#[derive(Serialize)]
struct ProjectView {
    project: Project,
    stats: ProjectStats,
    memory: Vec<MemoryItem>,
}

/// Remote kill switch for the subscription mode (a signed flags file is fetched in Phase 5;
/// until then the stored value, default "on", decides).
fn subscription_mode_enabled(store: &Store) -> bool {
    store.get_value("flag.subscription_mode").ok().flatten().map_or(true, |v| v != "off")
}

async fn claude_status() -> ClaudeStatus {
    let Some(bin) = locate::find_claude() else {
        return ClaudeStatus { found: false, version: None, version_ok: false, subscription_signed_in: false, auth_method: "none".into(), plan: None };
    };
    let version = auth::version(&bin).await.ok().filter(|v| !v.is_empty());
    let version_ok = version.as_deref().and_then(auth::parse_semver).map_or(false, |v| v >= product::MIN_CLAUDE_VERSION);
    let st = auth::status(&bin, &AuthEnv::Subscription).await.unwrap_or_default();
    ClaudeStatus {
        found: true,
        version,
        version_ok,
        subscription_signed_in: st.has_subscription_login(),
        auth_method: st.auth_method.clone(),
        plan: st.plan(),
    }
}

#[tauri::command]
async fn app_status(state: State<'_, AppState>) -> CmdResult<AppStatus> {
    let mut settings = state.store.load_settings().map_err(fail)?;
    let claude = claude_status().await;
    // Remembered for quotes: what Claude Code runs by default depends on its version.
    if let Some(v) = &claude.version {
        let _ = state.store.set_value("claude.version", v);
    }
    if let Some(p) = claude.plan {
        if settings.plan != p {
            settings.plan = p;
            state.store.save_settings(&settings).map_err(fail)?;
        }
    }
    let api_key_set = state.secrets.get(secrets::ANTHROPIC_API_KEY).map(|k| k.is_some()).unwrap_or(false);
    Ok(AppStatus {
        product: product::PRODUCT_NAME,
        version: env!("CARGO_PKG_VERSION"),
        settings,
        claude,
        api_key_set,
        licence: licence_view(&state).ok().map(|v| v.status),
        plan: state.ent().plan,
        spent: state.store.spent().map_err(fail)?,
        subscription_mode_enabled: subscription_mode_enabled(&state.store),
        early_access: product::EARLY_ACCESS,
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        repo_url: product::REPO_URL,
    })
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<Settings> {
    state.store.save_settings(&settings).map_err(fail)?;
    state.store.load_settings().map_err(fail)
}

#[tauri::command]
fn set_api_key(state: State<'_, AppState>, key: String) -> CmdResult<()> {
    let key = key.trim().to_string();
    if !secrets::looks_like_anthropic_key(&key) {
        return Err(fail(Error::Invalid("api_key_format".into())));
    }
    state.secrets.set(secrets::ANTHROPIC_API_KEY, &Secret::new(key)).map_err(fail)
}

#[tauri::command]
fn clear_api_key(state: State<'_, AppState>) -> CmdResult<()> {
    state.secrets.delete(secrets::ANTHROPIC_API_KEY).map_err(fail)
}

/// Starts Anthropic's own sign-in flow (browser). The app never sees the credentials; it only
/// relays the public sign-in page address in case the browser did not open by itself.
#[tauri::command]
async fn start_login(app: AppHandle) -> CmdResult<()> {
    let bin = locate::find_claude().ok_or_else(|| fail(Error::ClaudeNotFound))?;
    let mut child = auth::login_command(&bin).spawn().map_err(|e| fail(e.into()))?;
    let stdout = child.stdout.take();
    tauri::async_runtime::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(i) = line.find("https://") {
                    let url: String = line[i..].split_whitespace().next().unwrap_or_default().to_string();
                    if url.starts_with("https://claude.com/") || url.starts_with("https://claude.ai/") {
                        let _ = app.emit("login-url", url);
                    }
                }
            }
        }
        let ok = matches!(child.wait().await, Ok(s) if s.success());
        let _ = app.emit("login-finished", ok);
    });
    Ok(())
}

#[tauri::command]
fn open_project(state: State<'_, AppState>, path: String) -> CmdResult<ProjectView> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(fail(Error::NotFound(format!("folder {path}"))));
    }
    let project = state.store.upsert_project(&dir).map_err(fail)?;
    let memory = state.store.memory(&project.id).map_err(fail)?;
    Ok(ProjectView { stats: project::scan(&dir), project, memory })
}

#[tauri::command]
fn list_projects(state: State<'_, AppState>) -> CmdResult<Vec<Project>> {
    state.store.list_projects().map_err(fail)
}

/// Where Claude Code's history is indexed (one line per conversation, rebuilt for files that
/// changed only).
const CONV_INDEX_KEY: &str = "conversations.index";

/// The paths of the projects in Baguette.
fn project_paths(state: &AppState) -> CmdResult<Vec<String>> {
    Ok(state.store.list_projects().map_err(fail)?.into_iter().map(|p| p.path).collect())
}

/// The index of Claude Code's conversations, brought up to date (read-only on its files).
async fn conv_index(state: &AppState) -> CmdResult<Arc<conversations::Index>> {
    let Some(dir) = history::projects_dir() else { return Ok(Arc::new(conversations::Index::default())) };
    let old = {
        let cached = state.conv_index.lock().expect("lock").clone();
        match cached {
            Some(i) => i,
            None => Arc::new(state.store.get_value(CONV_INDEX_KEY).map_err(fail)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()),
        }
    };
    let known = project_paths(state)?;
    let prev = old.clone();
    let fresh = tauri::async_runtime::spawn_blocking(move || conversations::refresh(&dir, &prev, &history::Hide::usual(known))).await.map_err(blocking_failed)?;
    let fresh = if fresh == *old {
        old
    } else {
        if let Ok(json) = serde_json::to_string(&fresh) {
            let _ = state.store.set_value(CONV_INDEX_KEY, &json);
        }
        let _ = state.store.set_history_calibration(&conversations::history_calibration(&fresh));
        Arc::new(fresh)
    };
    *state.conv_index.lock().expect("lock") = Some(fresh.clone());
    Ok(fresh)
}

/// Folders the user worked in with Claude Code (read from its own history, never changed)
/// that are not projects in Baguette yet, newest first. A conversation counts where it really
/// worked, not where it started.
#[tauri::command]
async fn claude_code_projects(state: State<'_, AppState>) -> CmdResult<Vec<history::PastProject>> {
    let index = conv_index(&state).await?;
    let known = project_paths(&state)?;
    Ok(conversations::suggestions(&index, &known, &history::Hide::usual(known.clone())))
}

#[derive(Serialize)]
struct ConversationsView {
    items: Vec<conversations::ConversationSummary>,
    /// How many days Claude Code keeps its conversations before deleting them.
    keep_days: u32,
}

/// Baguette's tasks of a project by the Claude Code conversation they ran in: (task, request).
fn task_sessions(state: &AppState, project_id: &str) -> CmdResult<HashMap<String, (String, String)>> {
    let tasks = sync_pipeline(state, |p| p.list(Some(project_id), 1000))?;
    let mut map = HashMap::new();
    for t in tasks {
        for a in &t.attempts {
            if let Some(s) = &a.session_id {
                map.insert(s.clone(), (t.id.clone(), t.request.clone()));
            }
        }
    }
    Ok(map)
}

fn blocking_failed(e: impl ToString) -> ErrorPayload {
    fail(Error::Io(std::io::Error::other(e.to_string())))
}

/// Every conversation Claude Code kept for this project, with or without Baguette (read-only):
/// those that worked in its folder, unless another project is closer.
#[tauri::command]
async fn conversations_list(state: State<'_, AppState>, project_id: String) -> CmdResult<ConversationsView> {
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let tasks = task_sessions(&state, &project_id)?;
    let keep_days = conversations::config_dir().map_or(conversations::DEFAULT_KEEP_DAYS, |d| conversations::keep_days(&d));
    let index = conv_index(&state).await?;
    let items = conversations::list(&index, &project.path, &project_paths(&state)?, &tasks, &conv_meta(&state)?);
    Ok(ConversationsView { items, keep_days })
}

/// Names, pins and hidden marks the person gave conversations (Baguette's own, by id).
const CONV_META_KEY: &str = "conversations.meta";

fn conv_meta(state: &AppState) -> CmdResult<HashMap<String, conversations::Meta>> {
    Ok(state.store.get_value(CONV_META_KEY).map_err(fail)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

/// What to change on a conversation; a field left out stays as it is. An empty name gives
/// back the one Claude Code gave it.
#[derive(Deserialize)]
struct MetaChange {
    title: Option<String>,
    pinned: Option<bool>,
    hidden: Option<bool>,
}

/// Renames, pins or hides a conversation in Baguette (Claude Code's files are not changed).
#[tauri::command]
fn conversation_meta_set(state: State<'_, AppState>, id: String, change: MetaChange) -> CmdResult<()> {
    let mut all = conv_meta(&state)?;
    let mut meta = all.remove(&id).unwrap_or_default();
    if let Some(t) = change.title {
        meta.title = Some(t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>()).filter(|t| !t.is_empty());
    }
    meta.pinned = change.pinned.unwrap_or(meta.pinned);
    meta.hidden = change.hidden.unwrap_or(meta.hidden);
    if !meta.is_empty() {
        all.insert(id, meta);
    }
    let json = serde_json::to_string(&all).map_err(|e| fail(Error::Invalid(e.to_string())))?;
    state.store.set_value(CONV_META_KEY, &json).map_err(fail)
}

#[derive(Serialize)]
struct SearchHit {
    #[serde(flatten)]
    hit: conversations::Hit,
    project_id: String,
    project_name: String,
}

/// The conversations of every project whose messages, answers or plans say `query`.
#[tauri::command]
async fn conversations_search(state: State<'_, AppState>, query: String) -> CmdResult<Vec<SearchHit>> {
    let projects = state.store.list_projects().map_err(fail)?;
    let paths: Vec<String> = projects.iter().map(|p| p.path.clone()).collect();
    let index = conv_index(&state).await?;
    let meta = conv_meta(&state)?;
    let hits = tauri::async_runtime::spawn_blocking(move || conversations::search(&index, &query, &paths, &meta)).await.map_err(blocking_failed)?;
    Ok(hits
        .into_iter()
        .filter_map(|hit| {
            let p = projects.iter().find(|p| p.path == hit.project)?;
            Some(SearchHit { project_id: p.id.clone(), project_name: p.name.clone(), hit })
        })
        .collect())
}

/// "Start fresh with a summary": a new session that gets a summary of the conversation instead
/// of reading all of it again at every answer.
#[tauri::command]
async fn conversation_restart(state: State<'_, AppState>, project_id: String, id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let c = read_conversation(&state, &project_id, id.clone()).await?;
    let title = conv_meta(&state)?.remove(&id).and_then(|m| m.title).unwrap_or_else(|| c.title.clone());
    let handover = conversations::handover(&c);
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:conv:{id}");
    let rx = register_cancel(&state, &key);
    let r = p.restart_with_summary(&project, &handover, &title, &request, rx).await;
    unregister_cancel(&state, &key);
    r.map_err(fail)
}

/// "Continue here": prepares a new request in a conversation had with Claude Code alone.
#[tauri::command]
async fn conversation_continue(state: State<'_, AppState>, project_id: String, id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let index = conv_index(&state).await?;
    let info = index.files.iter().find(|f| f.id == id).cloned().ok_or_else(|| fail(Error::NotFound("conversation".into())))?;
    let title = conv_meta(&state)?.remove(&id).and_then(|m| m.title).or(info.title.clone()).or(info.first_prompt.clone()).unwrap_or_default();
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:conv:{id}");
    let rx = register_cancel(&state, &key);
    let r = p.continue_conversation(&project, Path::new(&info.file), &title, &request, rx).await;
    unregister_cancel(&state, &key);
    r.map_err(fail)
}

async fn read_conversation(state: &AppState, project_id: &str, id: String) -> CmdResult<conversations::Conversation> {
    let title = task_sessions(state, project_id)?.remove(&id).map(|(_, request)| request);
    let index = conv_index(state).await?;
    let info = index.files.iter().find(|f| f.id == id).cloned().ok_or_else(|| fail(Error::NotFound("conversation".into())))?;
    tauri::async_runtime::spawn_blocking(move || conversations::read(&info, title))
        .await
        .map_err(blocking_failed)?
        .ok_or_else(|| fail(Error::NotFound("conversation".into())))
}

/// One conversation in plain words, from its first message to its last (compactions
/// included): messages, plans, step lists, actions, files written.
#[tauri::command]
async fn conversation_get(state: State<'_, AppState>, project_id: String, id: String) -> CmdResult<conversations::Conversation> {
    read_conversation(&state, &project_id, id).await
}

/// A file the conversation wrote, checked against its own list: the text (small text files
/// only), or None after showing it in its folder.
#[tauri::command]
async fn conversation_file(state: State<'_, AppState>, project_id: String, id: String, path: String, reveal: bool) -> CmdResult<Option<String>> {
    let c = read_conversation(&state, &project_id, id).await?;
    if !c.files.iter().any(|f| f.path == path && f.exists) {
        return Err(fail(Error::NotFound("file".into())));
    }
    if reveal {
        tauri_plugin_opener::reveal_item_in_dir(&path).map_err(blocking_failed)?;
        return Ok(None);
    }
    const MAX: u64 = 300 * 1024;
    let size = std::fs::metadata(&path).map_err(|e| fail(e.into()))?.len();
    if size > MAX {
        return Err(fail(Error::Invalid("file_too_big".into())));
    }
    let bytes = std::fs::read(&path).map_err(|e| fail(e.into()))?;
    let text = String::from_utf8(bytes).map_err(|_| fail(Error::Invalid("file_not_text".into())))?;
    Ok(Some(baguette_core::redact::redact(&text).into_owned()))
}

/// Sets how many days Claude Code keeps its conversations (its own setting, nothing else).
#[tauri::command]
fn claude_keep_days_set(days: u32) -> CmdResult<u32> {
    let dir = conversations::config_dir().ok_or_else(|| fail(Error::NotFound("claude_config".into())))?;
    conversations::set_keep_days(&dir, days.clamp(1, 36_500)).map_err(fail)?;
    Ok(conversations::keep_days(&dir))
}

/// Takes a project out of the list; nothing is deleted, and opening the folder brings it back.
#[tauri::command]
fn hide_project(state: State<'_, AppState>, project_id: String) -> CmdResult<Vec<Project>> {
    state.store.hide_project(&project_id).map_err(fail)?;
    state.store.list_projects().map_err(fail)
}

#[tauri::command]
fn forget_memory(state: State<'_, AppState>, project_id: String, key: String) -> CmdResult<Vec<MemoryItem>> {
    state.store.forget(&project_id, &key).map_err(fail)?;
    state.store.memory(&project_id).map_err(fail)
}

fn make_runner(state: &AppState, settings: &Settings) -> Result<Runner, Error> {
    let bin = locate::find_claude().ok_or(Error::ClaudeNotFound)?;
    let mut runner = match settings.connection_mode {
        ConnectionMode::ApiKey => {
            let key = state.secrets.get(secrets::ANTHROPIC_API_KEY)?.ok_or(Error::NoApiKey)?;
            Runner::new(bin, ConnectionMode::ApiKey, Some(key))
        }
        ConnectionMode::Subscription => {
            if !subscription_mode_enabled(&state.store) {
                return Err(Error::SubscriptionModeDisabled);
            }
            Runner::new(bin, ConnectionMode::Subscription, None)
        }
    }?;
    // Every run tells how much of the 5-hour window and of the week is used: keep the latest.
    let store = state.store.clone();
    runner.on_rate_limit = Some(RateLimitHook(Arc::new(move |info| {
        let _ = usage::record(&store, info, baguette_core::store::now_ts());
    })));
    Ok(runner)
}

/// New requests only: refused while today's share of the weekly limit is used up.
fn check_daily_share(state: &AppState, settings: &Settings) -> Result<(), ErrorPayload> {
    usage::check_new_request(&state.store, settings.daily_week_pct, now_secs()).map_err(fail)
}

fn register_cancel(state: &AppState, key: &str) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    state.running.lock().expect("lock").insert(key.to_string(), tx);
    rx
}

fn unregister_cancel(state: &AppState, key: &str) {
    state.running.lock().expect("lock").remove(key);
}

#[tauri::command]
fn task_cancel(state: State<'_, AppState>, key: String) -> CmdResult<bool> {
    Ok(state.running.lock().expect("lock").get(&key).map(|tx| tx.send(true).is_ok()).unwrap_or(false))
}

#[tauri::command]
async fn task_start(state: State<'_, AppState>, project_id: String, request: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{project_id}");
    let rx = register_cancel(&state, &key);
    let r = p.start(&project, &request, rx).await;
    unregister_cancel(&state, &key);
    r.map_err(fail)
}

#[tauri::command]
async fn task_plan(state: State<'_, AppState>, task_id: String, answers: Vec<Answer>) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(&state, &task_id);
    let r = p.plan(&task_id, answers, rx).await;
    unregister_cancel(&state, &task_id);
    r.map_err(fail)
}

fn sync_pipeline<T>(state: &AppState, f: impl FnOnce(&Pipeline<'_>) -> Result<T, Error>) -> CmdResult<T> {
    let settings = state.store.load_settings().map_err(fail)?;
    // Offline operations never start Claude Code: a placeholder runner is enough.
    let runner = Runner::new(PathBuf::from("claude"), ConnectionMode::Subscription, None).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    f(&p).map_err(fail)
}

#[tauri::command]
fn task_override(state: State<'_, AppState>, task_id: String, overrides: RouteOverrides) -> CmdResult<TaskRecord> {
    sync_pipeline(&state, |p| p.override_route(&task_id, overrides))
}

#[tauri::command]
fn task_edit_prompt(state: State<'_, AppState>, task_id: String, prompt: String) -> CmdResult<TaskRecord> {
    sync_pipeline(&state, |p| p.edit_prompt(&task_id, &prompt))
}

#[tauri::command]
fn task_get(state: State<'_, AppState>, task_id: String) -> CmdResult<TaskRecord> {
    sync_pipeline(&state, |p| p.load(&task_id))
}

#[tauri::command]
fn task_list(state: State<'_, AppState>, project_id: Option<String>) -> CmdResult<Vec<TaskRecord>> {
    sync_pipeline(&state, |p| p.list(project_id.as_deref(), 100))
}

#[tauri::command]
fn task_approve_command(state: State<'_, AppState>, task_id: String, command: String) -> CmdResult<TaskRecord> {
    sync_pipeline(&state, |p| p.approve_command(&task_id, &command))
}

#[tauri::command]
fn task_set_manual(state: State<'_, AppState>, task_id: String, criterion_id: String, passed: bool) -> CmdResult<TaskRecord> {
    sync_pipeline(&state, |p| p.set_manual(&task_id, &criterion_id, passed))
}

fn emitter(app: AppHandle) -> impl FnMut(LiveEvent) + Send {
    move |ev: LiveEvent| {
        if !matches!(ev.event, Event::Other { .. }) {
            let _ = app.emit("task-event", &ev);
        }
    }
}

/// Something finished that the person may be waiting for: the window shows a desktop
/// notification (in their language) when it is not in front.
#[derive(Serialize, Clone)]
struct Notice {
    /// "task_done", "task_failed", "answered", "waiting_sent", "waiting_failed", "night_done".
    kind: &'static str,
    /// The request, in the person's words.
    title: String,
    project_id: Option<String>,
    task_id: Option<String>,
}

fn notify(app: &AppHandle, kind: &'static str, title: &str, project_id: Option<&str>, task_id: Option<&str>) {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
    let _ = app.emit("notice", Notice { kind, title, project_id: project_id.map(str::to_string), task_id: task_id.map(str::to_string) });
}

/// After a run: done, or failed (a stopped run was stopped by the person: nothing to say).
fn notify_run(app: &AppHandle, r: &Result<TaskRecord, Error>) {
    let Ok(t) = r else { return };
    let kind = match (t.kind, t.status) {
        (_, TaskStatus::Stopped) => return,
        (TaskKind::Question, _) => "answered",
        (_, TaskStatus::Failed) => "task_failed",
        (_, TaskStatus::Done) => "task_done",
        _ => return,
    };
    notify(app, kind, &t.request, Some(&t.project_id), Some(&t.id));
}

#[tauri::command]
async fn task_run(app: AppHandle, state: State<'_, AppState>, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(&state, &task_id);
    let mut on_event = emitter(app.clone());
    let r = p.execute(&task_id, rx, &mut on_event).await;
    unregister_cancel(&state, &task_id);
    notify_run(&app, &r);
    r.map_err(fail)
}

#[tauri::command]
async fn task_retry(app: AppHandle, state: State<'_, AppState>, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(&state, &task_id);
    let mut on_event = emitter(app.clone());
    let r = p.retry(&task_id, rx, &mut on_event).await;
    unregister_cancel(&state, &task_id);
    notify_run(&app, &r);
    r.map_err(fail)
}

/// Question mode: read-only answer about the project. Events go out as "task-event";
/// stop it with task_cancel("ask:<project id>").
#[tauri::command]
async fn task_ask(app: AppHandle, state: State<'_, AppState>, project_id: String, question: String) -> CmdResult<TaskRecord> {
    // Input first, so the user hears about their question before any setup problem.
    if question.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("ask:{project_id}");
    let rx = register_cancel(&state, &key);
    let mut on_event = emitter(app.clone());
    let r = p.ask(&project, &question, rx, &mut on_event).await;
    unregister_cancel(&state, &key);
    notify_run(&app, &r);
    r.map_err(fail)
}

/// "Continue this task": prepares a new request in the same Claude Code session.
#[tauri::command]
async fn task_follow_up(state: State<'_, AppState>, task_id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    state.store.task_json(&task_id).map_err(fail)?;
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{task_id}");
    let rx = register_cancel(&state, &key);
    let r = p.follow_up(&task_id, &request, rx).await;
    unregister_cancel(&state, &key);
    r.map_err(fail)
}

/// Replaces an express brief by the usual preparation (questions, full brief).
#[tauri::command]
async fn task_prepare_full(state: State<'_, AppState>, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{task_id}");
    let rx = register_cancel(&state, &key);
    let r = p.prepare_fully(&task_id, rx).await;
    unregister_cancel(&state, &key);
    r.map_err(fail)
}

#[tauri::command]
async fn task_verify(state: State<'_, AppState>, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(&state, &task_id);
    let r = p.verify(&task_id, rx).await;
    unregister_cancel(&state, &task_id);
    r.map_err(fail)
}

// ---------- usage: daily share of the weekly limit, waiting line ----------

const WAITING_KEY: &str = "waiting";

#[derive(Serialize)]
struct WaitingRow {
    #[serde(flatten)]
    item: usage::Waiting,
    /// When it goes out (unix seconds), with the latest usage figures.
    due_at: i64,
}

#[derive(Serialize)]
struct WaitingView {
    usage: usage::UsageView,
    items: Vec<WaitingRow>,
    /// A waiting request is being sent right now.
    sending: bool,
}

fn waiting_view(state: &AppState) -> CmdResult<WaitingView> {
    let settings = state.store.load_settings().map_err(fail)?;
    let v = usage::current_view(&state.store, settings.daily_week_pct, now_secs()).map_err(fail)?;
    let items = usage::waiting(&state.store).map_err(fail)?.into_iter().map(|item| WaitingRow { due_at: usage::due_at(&item, &v), item }).collect();
    Ok(WaitingView { usage: v, items, sending: state.running.lock().expect("lock").contains_key(WAITING_KEY) })
}

#[tauri::command]
fn waiting_get(state: State<'_, AppState>) -> CmdResult<WaitingView> {
    waiting_view(&state)
}

#[tauri::command]
fn waiting_add(state: State<'_, AppState>, project_id: String, text: String, question: bool, when: usage::When) -> CmdResult<WaitingView> {
    state.store.get_project(&project_id).map_err(fail)?;
    usage::add_waiting(&state.store, &project_id, &text, question, when, now_secs()).map_err(fail)?;
    waiting_view(&state)
}

#[tauri::command]
fn waiting_remove(state: State<'_, AppState>, id: String) -> CmdResult<WaitingView> {
    usage::remove_waiting(&state.store, &id).map_err(fail)?;
    waiting_view(&state)
}

/// Sends a waiting request the way the user would have: a task is prepared (questions or quote,
/// then it waits for the user's approval as usual); a question is answered.
async fn send_waiting(app: &AppHandle, state: &AppState, item: &usage::Waiting) -> Result<TaskRecord, Error> {
    let project = state.store.get_project(&item.project_id)?;
    let settings = state.store.load_settings()?;
    let runner = make_runner(state, &settings)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("waiting:{}", item.id);
    let rx = register_cancel(state, &key);
    let r = if item.question {
        let mut on_event = emitter(app.clone());
        p.ask(&project, &item.text, rx, &mut on_event).await
    } else {
        match p.start(&project, &item.text, rx.clone()).await {
            // A clear request is planned at once, as when the user presses Prepare.
            Ok(t) if t.questions.is_empty() && t.status == TaskStatus::Draft => p.plan(&t.id, Vec::new(), rx).await,
            other => other,
        }
    };
    unregister_cancel(state, &key);
    r
}

fn mark_sent(app: &AppHandle, state: &AppState, item: &usage::Waiting, r: &Result<TaskRecord, Error>) {
    let result = r.as_ref().map(|t| t.id.clone()).map_err(|e| e.code().to_string());
    let _ = usage::mark_sent(&state.store, &item.id, now_secs(), result);
    match r {
        Ok(t) if t.kind == TaskKind::Question => notify_run(app, r),
        Ok(t) => notify(app, "waiting_sent", &item.text, Some(&item.project_id), Some(&t.id)),
        Err(_) => notify(app, "waiting_failed", &item.text, Some(&item.project_id), None),
    }
}

/// "Send now": the daily share still applies.
#[tauri::command]
async fn waiting_send_now(app: AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<WaitingView> {
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(&state, &settings)?;
    let item = usage::waiting(&state.store).map_err(fail)?.into_iter().find(|i| i.id == id).ok_or_else(|| fail(Error::NotFound(id.clone())))?;
    let r = send_waiting(&app, &state, &item).await;
    mark_sent(&app, &state, &item, &r);
    let _ = app.emit("waiting-changed", ());
    r.map_err(fail)?;
    waiting_view(&state)
}

/// Sends the requests whose time has come, one after another (checked every 30 seconds while the
/// app is open; a request whose time passed while it was closed goes out when it opens).
async fn waiting_tick(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut running = state.running.lock().expect("lock");
        if running.contains_key(WAITING_KEY) {
            return;
        }
        let Ok(settings) = state.store.load_settings() else { return };
        let now = now_secs();
        let Ok(v) = usage::current_view(&state.store, settings.daily_week_pct, now) else { return };
        let Ok(items) = usage::waiting(&state.store) else { return };
        if usage::due(&items, &v, now).is_empty() {
            return;
        }
        running.insert(WAITING_KEY.into(), watch::channel(false).0);
    }
    let _ = app.emit("waiting-changed", ());
    loop {
        let Ok(settings) = state.store.load_settings() else { break };
        let now = now_secs();
        let Ok(v) = usage::current_view(&state.store, settings.daily_week_pct, now) else { break };
        let Ok(items) = usage::waiting(&state.store) else { break };
        // Recomputed after each one: the one before may have used up today's share.
        let Some(item) = usage::due(&items, &v, now).into_iter().next() else { break };
        let r = send_waiting(app, &state, &item).await;
        mark_sent(app, &state, &item, &r);
        let _ = app.emit("waiting-changed", ());
    }
    unregister_cancel(&state, WAITING_KEY);
    let _ = app.emit("waiting-changed", ());
}

// ---------- Phase 3: health, setup, timeline, skills ----------

#[tauri::command]
async fn doctor_run(state: State<'_, AppState>) -> CmdResult<Vec<baguette_core::doctor::Item>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let api_key_set = state.secrets.get(secrets::ANTHROPIC_API_KEY).map(|k| k.is_some()).unwrap_or(false);
    Ok(baguette_core::doctor::run(settings.connection_mode, api_key_set).await)
}

/// Installs or updates a tool. Output lines are sent as "setup-log" events.
#[tauri::command]
async fn setup_run(app: AppHandle, tool: baguette_core::setup::Tool, update: bool) -> CmdResult<bool> {
    use baguette_core::setup::{self as s, Tool};
    let plan = match (tool, update) {
        (Tool::ClaudeCode, true) => s::claude_update_plan(&locate::find_claude().ok_or_else(|| fail(Error::ClaudeNotFound))?),
        (Tool::ClaudeCode, false) => s::claude_install_plan(),
        (Tool::Git, _) => s::git_install_plan().ok_or_else(|| fail(Error::Invalid("no_git_installer".into())))?,
    };
    s::run_plan(&plan, |line| {
        let _ = app.emit("setup-log", line);
    })
    .await
    .map_err(fail)
}

#[tauri::command]
async fn mcp_remove(name: String) -> CmdResult<bool> {
    baguette_core::doctor::remove_mcp(&name).await.map_err(fail)
}

fn offline_runner() -> Result<Runner, ErrorPayload> {
    Runner::new(PathBuf::from("claude"), ConnectionMode::Subscription, None).map_err(fail)
}

#[tauri::command]
async fn timeline_list(state: State<'_, AppState>, project_id: String) -> CmdResult<Vec<baguette_core::timeline::Snapshot>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = offline_runner()?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    p.timeline_list(&project_id).await.map_err(fail)
}

#[tauri::command]
async fn timeline_restore(state: State<'_, AppState>, project_id: String, snapshot_id: String) -> CmdResult<String> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = offline_runner()?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    p.timeline_restore(&project_id, &snapshot_id).await.map_err(fail)
}

#[tauri::command]
fn skill_scan(path: String) -> CmdResult<baguette_core::skillscan::ScanReport> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(fail(Error::NotFound(format!("folder {path}"))));
    }
    Ok(baguette_core::skillscan::scan_dir(&dir))
}

/// Installs a scanned skill for one project (`project_id`) or for every project (None).
#[tauri::command]
fn skill_install(state: State<'_, AppState>, path: String, project_id: Option<String>) -> CmdResult<String> {
    let settings = state.store.load_settings().map_err(fail)?;
    let src = PathBuf::from(&path);
    let report = baguette_core::skillscan::scan_dir(&src);
    let scope = match project_id {
        Some(id) => PathBuf::from(state.store.get_project(&id).map_err(fail)?.path),
        None => PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok_or_else(|| fail(Error::Invalid("no home".into())))?),
    };
    baguette_core::skillscan::install(&src, &report, settings.skill_policy, &scope).map(|p| p.display().to_string()).map_err(fail)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Skills of the catalog that fit this project, installed or not.
#[tauri::command]
fn skills_suggested(state: State<'_, AppState>, project_id: String) -> CmdResult<Vec<baguette_core::skillhub::Suggestion>> {
    let dir = PathBuf::from(state.store.get_project(&project_id).map_err(fail)?.path);
    let stack = baguette_core::engine::project::scan(&dir).stack;
    Ok(baguette_core::skillhub::suggestions(&dir, &stack, home_dir().as_deref()))
}

/// Downloads suggested skills from their official repository, has the antivirus read them and
/// installs in the project those the security level allows.
#[tauri::command]
async fn skills_install_suggested(state: State<'_, AppState>, project_id: String, ids: Vec<String>) -> CmdResult<Vec<baguette_core::skillhub::Outcome>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let dir = PathBuf::from(state.store.get_project(&project_id).map_err(fail)?.path);
    let mut out = Vec::new();
    for id in ids {
        out.push(baguette_core::skillhub::install(&baguette_core::skillhub::Curl, &id, &dir, settings.skill_policy).await);
    }
    Ok(out)
}

// ---------- Phase 4: screenshots, night pilot, freelance ----------

/// Returns a screenshot as a data URL. Only PNG files inside the app's screens folder.
#[tauri::command]
fn task_screenshot(state: State<'_, AppState>, path: String) -> CmdResult<String> {
    let root = state.store.data_path("screens").ok_or_else(|| fail(Error::NotFound("screens".into())))?;
    baguette_core::screens::data_url(&PathBuf::from(path), &root).map_err(fail)
}

const NIGHT_KEY: &str = "night";

#[derive(Serialize)]
struct NightView {
    queue: Vec<TaskRecord>,
    running: bool,
    last: Option<night::NightReport>,
}

fn night_view(state: &AppState) -> CmdResult<NightView> {
    let ids = night::queue(&state.store).map_err(fail)?;
    let queue = sync_pipeline(state, |p| Ok(ids.iter().filter_map(|id| p.load(id).ok()).collect()))?;
    Ok(NightView {
        queue,
        running: state.running.lock().expect("lock").contains_key(NIGHT_KEY),
        last: night::last_report(&state.store).map_err(fail)?,
    })
}

#[tauri::command]
fn night_get(state: State<'_, AppState>) -> CmdResult<NightView> {
    night_view(&state)
}

#[tauri::command]
fn night_enqueue(state: State<'_, AppState>, task_id: String) -> CmdResult<NightView> {
    sync_pipeline(&state, |p| night::enqueue(p, &task_id))?;
    night_view(&state)
}

#[tauri::command]
fn night_dequeue(state: State<'_, AppState>, task_id: String) -> CmdResult<NightView> {
    night::dequeue(&state.store, &task_id).map_err(fail)?;
    night_view(&state)
}

#[tauri::command]
fn night_move(state: State<'_, AppState>, task_id: String, delta: i32) -> CmdResult<NightView> {
    night::move_in_queue(&state.store, &task_id, delta).map_err(fail)?;
    night_view(&state)
}

/// Runs the queue now. Progress goes out as "night-event" (and "task-event" for the live run);
/// stop it with `task_cancel("night")`. The computer is kept awake meanwhile.
#[tauri::command]
async fn night_start(app: AppHandle, state: State<'_, AppState>, options: night::NightOptions) -> CmdResult<night::NightReport> {
    if state.running.lock().expect("lock").contains_key(NIGHT_KEY) {
        return Err(fail(Error::Invalid("night_running".into())));
    }
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = make_runner(&state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(&state, NIGHT_KEY);
    let _awake = awake::KeepAwake::start();
    let mut on_task = emitter(app.clone());
    let night_app = app.clone();
    let mut on_night = move |ev: night::NightEvent| {
        let _ = night_app.emit("night-event", &ev);
    };
    let r = night::run(&p, &options, rx, &mut on_task, &mut on_night).await;
    unregister_cancel(&state, NIGHT_KEY);
    if let Ok(report) = &r {
        if !report.cancelled {
            notify(&app, "night_done", &report.items.len().to_string(), None, None);
        }
    }
    r.map_err(fail)
}

#[tauri::command]
fn freelance_get(state: State<'_, AppState>, project_id: String) -> CmdResult<Option<freelance::Profile>> {
    freelance::profile(&state.store, &project_id).map_err(fail)
}

#[tauri::command]
fn freelance_save(state: State<'_, AppState>, project_id: String, profile: freelance::Profile) -> CmdResult<freelance::Profile> {
    sync_pipeline(&state, |p| freelance::save_profile(p, &project_id, &profile))
}

#[tauri::command]
fn freelance_quote(state: State<'_, AppState>, task_id: String) -> CmdResult<Option<freelance::ClientQuote>> {
    sync_pipeline(&state, |p| freelance::quote_for_task(p, &task_id))
}

#[tauri::command]
fn freelance_set_minutes(state: State<'_, AppState>, task_id: String, minutes: u32) -> CmdResult<()> {
    sync_pipeline(&state, |p| freelance::set_task_minutes(p, &task_id, minutes))
}

#[tauri::command]
fn freelance_statement(state: State<'_, AppState>, project_id: String, from: i64, to: i64) -> CmdResult<freelance::Statement> {
    sync_pipeline(&state, |p| freelance::statement(p, &project_id, from, to))
}

/// Writes a demo GIF where the user chose in the save dialog. Only GIF data, only *.gif.
#[tauri::command]
fn demo_save(path: String, data: Vec<u8>) -> CmdResult<()> {
    let p = PathBuf::from(&path);
    let is_gif_name = p.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("gif"));
    if !is_gif_name || !data.starts_with(b"GIF89a") || data.len() > 50 * 1024 * 1024 {
        return Err(fail(Error::Invalid("demo_file".into())));
    }
    std::fs::write(&p, &data).map_err(|e| fail(e.into()))
}

// ---------- Phase 5: licence and remote flags ----------
// The interface talks to the licence server; every answer it brings back is a signed token
// checked here with the public key built into the app.

fn now_secs() -> i64 {
    baguette_core::store::now_ts()
}

fn verifying_key() -> Result<licence::VerifyingKey, Error> {
    licence::public_key(product::LICENCE_PUBLIC_KEY)
}

/// Development builds can force a plan with BAGUETTE_PLAN=community|trial|pro. Never in releases.
fn dev_plan_override() -> Option<Plan> {
    if !cfg!(debug_assertions) {
        return None;
    }
    match std::env::var("BAGUETTE_PLAN").as_deref() {
        Ok("community") => Some(Plan::Community),
        Ok("trial") => Some(Plan::Trial),
        Ok("pro") => Some(Plan::Pro),
        _ => None,
    }
}

fn licence_status_of(store: &Store, secrets: &dyn SecretStore) -> Result<licence::Status, Error> {
    let has_key = secrets.get(licence::KEY_SECRET)?.is_some();
    // Early access: everything is free and the trial clock does not start, so a full 14-day
    // trial is still there when paid plans open.
    if product::EARLY_ACCESS {
        return Ok(licence::Status { plan: Plan::Pro, kind: None, until: None, days_left: None, trial_refused: false, has_key });
    }
    let key = verifying_key()?;
    let device = licence::device_id(store)?;
    let token = secrets.get(licence::TOKEN_SECRET)?;
    licence::status(store, token.as_ref().map(|t| t.expose()), has_key, &key, &device, now_secs())
}

fn current_plan(store: &Store, secrets: &dyn SecretStore) -> Plan {
    dev_plan_override().unwrap_or_else(|| licence_status_of(store, secrets).map(|s| s.plan).unwrap_or(Plan::Community))
}

#[derive(Serialize)]
struct LicenceView {
    status: licence::Status,
    /// Every Pro feature free, no licence network call (product::EARLY_ACCESS).
    early_access: bool,
    /// Anonymous hash of this computer, sent to the licence server.
    device: String,
    key_masked: Option<String>,
    api_base: &'static str,
    site_url: &'static str,
}

fn licence_view(state: &AppState) -> CmdResult<LicenceView> {
    let status = licence_status_of(&state.store, state.secrets.as_ref()).map_err(fail)?;
    let plan = dev_plan_override().unwrap_or(status.plan);
    *state.entitlements.lock().expect("lock") = Entitlements::new(plan);
    let key_masked = state.secrets.get(licence::KEY_SECRET).map_err(fail)?.map(|k| licence::mask_key(k.expose()));
    Ok(LicenceView {
        status: licence::Status { plan, ..status },
        early_access: product::EARLY_ACCESS,
        device: licence::device_id(&state.store).map_err(fail)?,
        key_masked,
        api_base: product::API_BASE,
        site_url: product::SITE_URL,
    })
}

#[tauri::command]
fn licence_get(state: State<'_, AppState>) -> CmdResult<LicenceView> {
    licence_view(&state)
}

/// Installs a token returned by the server (trial or activation). With `key`, the key is kept
/// in the keychain so the token can be refreshed later.
#[tauri::command]
fn licence_install(state: State<'_, AppState>, token: String, key: Option<String>) -> CmdResult<LicenceView> {
    let vk = verifying_key().map_err(fail)?;
    let device = licence::device_id(&state.store).map_err(fail)?;
    licence::verify_licence(&token, &vk, &device, now_secs()).map_err(fail)?;
    if let Some(k) = key {
        let k = k.trim().to_uppercase();
        if !licence::looks_like_key(&k) {
            return Err(fail(Error::Invalid("licence_key_format".into())));
        }
        state.secrets.set(licence::KEY_SECRET, &Secret::new(k)).map_err(fail)?;
    }
    state.secrets.set(licence::TOKEN_SECRET, &Secret::new(token)).map_err(fail)?;
    licence_view(&state)
}

/// What the interface needs to refresh the licence: the key (the user's own) and the device.
#[derive(Serialize)]
struct RefreshRequest {
    key: Option<String>,
    device: String,
    /// Expiry of the token in place, if any (refresh when it gets close).
    token_exp: Option<i64>,
}

#[tauri::command]
fn licence_refresh_request(state: State<'_, AppState>) -> CmdResult<RefreshRequest> {
    let device = licence::device_id(&state.store).map_err(fail)?;
    let vk = verifying_key().map_err(fail)?;
    let token_exp = state
        .secrets
        .get(licence::TOKEN_SECRET)
        .map_err(fail)?
        .and_then(|t| licence::verify_licence(t.expose(), &vk, &device, now_secs()).ok())
        .map(|c| c.exp);
    let key = state.secrets.get(licence::KEY_SECRET).map_err(fail)?.map(|k| k.expose().to_string());
    Ok(RefreshRequest { key, device, token_exp })
}

/// The server said the trial was already used on this computer.
#[tauri::command]
fn licence_trial_refused(state: State<'_, AppState>) -> CmdResult<LicenceView> {
    licence::refuse_trial(&state.store).map_err(fail)?;
    licence_view(&state)
}

/// Removes the licence from this computer (after freeing the seat on the server, or when the
/// server says the key is no longer valid).
#[tauri::command]
fn licence_forget(state: State<'_, AppState>, keep_key: bool) -> CmdResult<LicenceView> {
    state.secrets.delete(licence::TOKEN_SECRET).map_err(fail)?;
    if !keep_key {
        state.secrets.delete(licence::KEY_SECRET).map_err(fail)?;
    }
    licence_view(&state)
}

/// Applies the signed remote flags (kill switch of the subscription mode).
#[tauri::command]
fn flags_apply(state: State<'_, AppState>, token: String) -> CmdResult<bool> {
    let vk = verifying_key().map_err(fail)?;
    let f = licence::apply_flags(&state.store, &token, &vk, now_secs()).map_err(fail)?;
    Ok(f.subscription_mode)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    locate::adopt_login_shell_path();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let store = Store::open(&dir.join("baguette.db"))?;
            let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::default());
            let plan = current_plan(&store, secrets.as_ref());
            app.manage(AppState {
                store: Arc::new(store),
                secrets,
                running: Mutex::new(HashMap::new()),
                entitlements: Mutex::new(Entitlements::new(plan)),
                conv_index: Mutex::new(None),
            });
            // The history is read once at start: the first quote already knows what work costs.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let _ = conv_index(&state).await;
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    waiting_tick(&handle).await;
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            conversations_list,
            conversations_search,
            conversation_meta_set,
            conversation_continue,
            conversation_restart,
            conversation_get,
            conversation_file,
            claude_keep_days_set,
            save_settings,
            set_api_key,
            clear_api_key,
            start_login,
            open_project,
            list_projects,
            claude_code_projects,
            hide_project,
            forget_memory,
            task_start,
            task_plan,
            task_override,
            task_edit_prompt,
            task_get,
            task_list,
            task_run,
            task_retry,
            task_verify,
            task_ask,
            task_follow_up,
            task_prepare_full,
            task_cancel,
            task_approve_command,
            task_set_manual,
            doctor_run,
            setup_run,
            mcp_remove,
            timeline_list,
            timeline_restore,
            skill_scan,
            skill_install,
            skills_suggested,
            skills_install_suggested,
            task_screenshot,
            night_get,
            night_enqueue,
            night_dequeue,
            night_move,
            night_start,
            freelance_get,
            freelance_save,
            freelance_quote,
            freelance_set_minutes,
            freelance_statement,
            demo_save,
            licence_get,
            licence_install,
            licence_refresh_request,
            licence_trial_refused,
            licence_forget,
            flags_apply,
            waiting_get,
            waiting_add,
            waiting_remove,
            waiting_send_now
        ])
        .run(tauri::generate_context!())
        .expect("error while running the application");
}
