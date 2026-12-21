//! Everything Baguette can do, whatever shows it: the desktop window and the terminal call the
//! same functions here, on the same database. Each command is listed once, in `commands!` at the
//! end of this file: a function added there exists for both.
//! Errors cross the boundary as `{ code, message }` (message redacted, code translated by the UI).

use baguette_core::budget::Spent;
use baguette_core::claude::{auth, conversations, history, locate, mcp, AuthEnv, ConnectionMode, Event, RateLimitHook, Runner};
use baguette_core::engine::grill::Answer;
use baguette_core::engine::{freelance, night};
use baguette_core::licence;
use baguette_core::engine::project::{self, ProjectStats};
use baguette_core::engine::routing::RouteOverrides;
use baguette_core::engine::task::{LiveEvent, Pipeline, TaskKind, TaskRecord, TaskStatus};
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::error::ErrorPayload;
use baguette_core::secrets::{self, Secret, SecretStore};
use baguette_core::settings::{Settings, SubscriptionPlan};
use baguette_core::store::{MemoryItem, Project, Spending, Store};
use baguette_core::{product, usage, Error};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

mod awake;
pub mod launch;

/// What the program around does with an event ("task-event", "notice"...).
pub type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// Shows a file in its folder.
pub type Reveal = Arc<dyn Fn(&Path) -> std::io::Result<()> + Send + Sync>;

pub struct AppState {
    store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
    running: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// "Don't wait": ends the wait of a deferred request, by the same keys.
    hurry: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Recomputed when a licence is installed or removed.
    entitlements: Mutex<Entitlements>,
    /// Claude Code's conversations, indexed (loaded from the store on first use).
    conv_index: Mutex<Option<Arc<conversations::Index>>>,
    emit: Emit,
    reveal: Reveal,
    /// This running program, for the work only one program may do at a time.
    owner: String,
}

impl AppState {
    /// Opens Baguette's data folder (created if needed).
    pub fn open(data_dir: &Path, secrets: Arc<dyn SecretStore>, emit: Emit, reveal: Reveal) -> Result<Self, Error> {
        let store = Store::open(&data_dir.join("baguette.db"))?;
        let plan = current_plan(&store, secrets.as_ref());
        Ok(AppState {
            store: Arc::new(store),
            secrets,
            running: Mutex::new(HashMap::new()),
            hurry: Mutex::new(HashMap::new()),
            entitlements: Mutex::new(Entitlements::new(plan)),
            conv_index: Mutex::new(None),
            emit,
            reveal,
            owner: uuid::Uuid::new_v4().to_string(),
        })
    }

    pub fn emit(&self, event: &str, payload: impl Serialize) {
        (self.emit)(event, serde_json::to_value(payload).unwrap_or_default());
    }

    /// The history is read once at start: the first quote already knows what work costs.
    pub async fn warm_up(&self) {
        let _ = conv_index(self).await;
    }

    /// The saved settings alone (`app_status` also asks Claude Code, which takes a moment).
    pub fn settings(&self) -> CmdResult<Settings> {
        self.store.load_settings().map_err(fail)
    }

    /// Nothing was ever chosen in the settings.
    pub fn first_start(&self) -> bool {
        self.store.get_value("settings").is_ok_and(|v| v.is_none())
    }

    /// A line in the error log next to the database.
    pub fn store_note(&self, what: &str) {
        self.store.note(what);
    }

    pub fn api_key_set(&self) -> bool {
        self.secrets.get(secrets::ANTHROPIC_API_KEY).is_ok_and(|k| k.is_some())
    }

    fn ent(&self) -> Entitlements {
        *self.entitlements.lock().expect("lock")
    }
}

/// The version of Baguette (the same for the window and the terminal).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub type CmdResult<T> = Result<T, ErrorPayload>;

fn fail(e: Error) -> ErrorPayload {
    ErrorPayload::from(&e)
}

#[derive(Serialize)]
pub struct ClaudeStatus {
    pub found: bool,
    pub version: Option<String>,
    pub version_ok: bool,
    pub subscription_signed_in: bool,
    pub auth_method: String,
    pub plan: Option<SubscriptionPlan>,
}

#[derive(Serialize)]
pub struct AppStatus {
    pub product: &'static str,
    pub version: &'static str,
    pub settings: Settings,
    pub claude: ClaudeStatus,
    pub api_key_set: bool,
    pub plan: Plan,
    /// Trial days left, Pro until… (None if it cannot be read).
    pub licence: Option<licence::Status>,
    pub spent: Spent,
    pub subscription_mode_enabled: bool,
    /// Before paid plans: every feature free (product::EARLY_ACCESS).
    pub early_access: bool,
    /// For the feedback form: operating system and processor, nothing personal.
    pub os: String,
    pub repo_url: &'static str,
}

#[derive(Serialize)]
pub struct ProjectView {
    pub project: Project,
    pub stats: ProjectStats,
    pub memory: Vec<MemoryItem>,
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

pub async fn app_status(state: &AppState) -> CmdResult<AppStatus> {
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
        version: VERSION,
        settings,
        claude,
        api_key_set,
        licence: licence_view(state).ok().map(|v| v.status),
        plan: state.ent().plan,
        spent: state.store.spent().map_err(fail)?,
        subscription_mode_enabled: subscription_mode_enabled(&state.store),
        early_access: product::EARLY_ACCESS,
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        repo_url: product::REPO_URL,
    })
}

pub fn save_settings(state: &AppState, settings: Settings) -> CmdResult<Settings> {
    state.store.save_settings(&settings).map_err(fail)?;
    state.store.load_settings().map_err(fail)
}

pub fn set_api_key(state: &AppState, key: String) -> CmdResult<()> {
    let key = key.trim().to_string();
    if !secrets::looks_like_anthropic_key(&key) {
        return Err(fail(Error::Invalid("api_key_format".into())));
    }
    state.secrets.set(secrets::ANTHROPIC_API_KEY, &Secret::new(key)).map_err(fail)
}

pub fn clear_api_key(state: &AppState) -> CmdResult<()> {
    state.secrets.delete(secrets::ANTHROPIC_API_KEY).map_err(fail)
}

/// Starts Anthropic's own sign-in flow (browser). The app never sees the credentials; it only
/// relays the public sign-in page address in case the browser did not open by itself.
pub async fn start_login(state: &AppState) -> CmdResult<()> {
    let bin = locate::find_claude().ok_or_else(|| fail(Error::ClaudeNotFound))?;
    let mut child = auth::login_command(&bin).spawn().map_err(|e| fail(e.into()))?;
    let stdout = child.stdout.take();
    let emit = state.emit.clone();
    tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(i) = line.find("https://") {
                    let url: String = line[i..].split_whitespace().next().unwrap_or_default().to_string();
                    if url.starts_with("https://claude.com/") || url.starts_with("https://claude.ai/") {
                        emit("login-url", url.into());
                    }
                }
            }
        }
        let ok = matches!(child.wait().await, Ok(s) if s.success());
        emit("login-finished", ok.into());
    });
    Ok(())
}

pub fn open_project(state: &AppState, path: String) -> CmdResult<ProjectView> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(fail(Error::NotFound(format!("folder {path}"))));
    }
    let project = state.store.upsert_project(&dir).map_err(fail)?;
    let memory = state.store.memory(&project.id).map_err(fail)?;
    Ok(ProjectView { stats: project::scan(&dir), project, memory })
}

/// Where projects made in one click go: Documents/Baguette, or Baguette in the home folder
/// when there is no Documents folder.
fn new_projects_home() -> Option<PathBuf> {
    let home = home_dir()?;
    let docs = home.join("Documents");
    Some(if docs.is_dir() { docs } else { home }.join("Baguette"))
}

const PROJECTS_HOME_KEY: &str = "projects.home";

/// Where new projects go: the folder chosen the last time, or Documents/Baguette.
fn projects_home(state: &AppState) -> Option<PathBuf> {
    state.store.get_value(PROJECTS_HOME_KEY).ok().flatten().map(PathBuf::from).filter(|p| p.is_dir()).or_else(new_projects_home)
}

pub fn new_projects_folder(state: &AppState) -> CmdResult<String> {
    Ok(projects_home(state).map(|p| p.display().to_string()).unwrap_or_default())
}

/// A new empty project: a folder named `name` (or `name 2`, `name 3`… when that one exists)
/// made in `folder` (remembered for the next one), or where the last one went, or
/// Documents/Baguette; then opened. No folder that exists is ever reused.
pub fn new_project(state: &AppState, name: String, folder: Option<String>) -> CmdResult<ProjectView> {
    let base = match folder.map(|f| f.trim().to_string()).filter(|f| !f.is_empty()) {
        Some(f) => {
            let p = PathBuf::from(&f);
            if !p.is_absolute() {
                return Err(fail(Error::Invalid("the folder must be a full path".into())));
            }
            let _ = state.store.set_value(PROJECTS_HOME_KEY, &p.display().to_string());
            p
        }
        None => projects_home(state).ok_or_else(|| fail(Error::NotFound("home folder".into())))?,
    };
    new_project_in(state, &base, &name)
}

fn new_project_in(state: &AppState, base: &Path, name: &str) -> CmdResult<ProjectView> {
    // Only what every system accepts in a folder name.
    let kept: String = name.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).collect();
    let kept = kept.trim().trim_end_matches(['.', ' ']);
    let kept = if kept.is_empty() { "Project" } else { kept };
    std::fs::create_dir_all(base).map_err(|e| fail(e.into()))?;
    for n in 1..1000 {
        let dir = base.join(if n == 1 { kept.to_string() } else { format!("{kept} {n}") });
        match std::fs::create_dir(&dir) {
            Ok(()) => return open_project(state, dir.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(e.into())),
        }
    }
    Err(fail(Error::Invalid("too many projects with this name".into())))
}

pub fn list_projects(state: &AppState) -> CmdResult<Vec<Project>> {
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
    let fresh = tokio::task::spawn_blocking(move || conversations::refresh(&dir, &prev, &history::Hide::usual(known))).await.map_err(blocking_failed)?;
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
pub async fn claude_code_projects(state: &AppState) -> CmdResult<Vec<history::PastProject>> {
    let index = conv_index(state).await?;
    let known = project_paths(state)?;
    Ok(conversations::suggestions(&index, &known, &history::Hide::usual(known.clone())))
}

#[derive(Serialize)]
pub struct ConversationsView {
    pub items: Vec<conversations::ConversationSummary>,
    /// How many days Claude Code keeps its conversations before deleting them.
    pub keep_days: u32,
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
pub async fn conversations_list(state: &AppState, project_id: String) -> CmdResult<ConversationsView> {
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let tasks = task_sessions(state, &project_id)?;
    let keep_days = conversations::config_dir().map_or(conversations::DEFAULT_KEEP_DAYS, |d| conversations::keep_days(&d));
    let index = conv_index(state).await?;
    let items = conversations::list(&index, &project.path, &project_paths(state)?, &tasks, &conv_meta(state)?);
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
pub struct MetaChange {
    pub title: Option<String>,
    pub pinned: Option<bool>,
    pub hidden: Option<bool>,
}

/// Renames, pins or hides a conversation in Baguette (Claude Code's files are not changed).
pub fn conversation_meta_set(state: &AppState, id: String, change: MetaChange) -> CmdResult<()> {
    let mut all = conv_meta(state)?;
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
pub struct SearchHit {
    #[serde(flatten)]
    pub hit: conversations::Hit,
    pub project_id: String,
    pub project_name: String,
}

/// The conversations of every project whose messages, answers or plans say `query`.
pub async fn conversations_search(state: &AppState, query: String) -> CmdResult<Vec<SearchHit>> {
    let projects = state.store.list_projects().map_err(fail)?;
    let paths: Vec<String> = projects.iter().map(|p| p.path.clone()).collect();
    let index = conv_index(state).await?;
    let meta = conv_meta(state)?;
    let hits = tokio::task::spawn_blocking(move || conversations::search(&index, &query, &paths, &meta)).await.map_err(blocking_failed)?;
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
pub async fn conversation_restart(state: &AppState, project_id: String, id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let c = read_conversation(state, &project_id, id.clone()).await?;
    let title = conv_meta(state)?.remove(&id).and_then(|m| m.title).unwrap_or_else(|| c.title.clone());
    let handover = conversations::handover(&c);
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let runner = make_runner(state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:conv:{id}");
    let rx = register_cancel(state, &key);
    let r = p.restart_with_summary(&project, &handover, &title, &request, rx).await;
    unregister_cancel(state, &key);
    r.map_err(fail)
}

/// "Continue here": prepares a new request in a conversation had with Claude Code alone.
pub async fn conversation_continue(state: &AppState, project_id: String, id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let index = conv_index(state).await?;
    let info = index.files.iter().find(|f| f.id == id).cloned().ok_or_else(|| fail(Error::NotFound("conversation".into())))?;
    let title = conv_meta(state)?.remove(&id).and_then(|m| m.title).or(info.title.clone()).or(info.first_prompt.clone()).unwrap_or_default();
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let runner = make_runner(state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:conv:{id}");
    let rx = register_cancel(state, &key);
    let r = p.continue_conversation(&project, Path::new(&info.file), &title, &request, rx).await;
    unregister_cancel(state, &key);
    r.map_err(fail)
}

async fn read_conversation(state: &AppState, project_id: &str, id: String) -> CmdResult<conversations::Conversation> {
    let title = task_sessions(state, project_id)?.remove(&id).map(|(_, request)| request);
    let index = conv_index(state).await?;
    let info = index.files.iter().find(|f| f.id == id).cloned().ok_or_else(|| fail(Error::NotFound("conversation".into())))?;
    tokio::task::spawn_blocking(move || conversations::read(&info, title))
        .await
        .map_err(blocking_failed)?
        .ok_or_else(|| fail(Error::NotFound("conversation".into())))
}

/// One conversation in plain words, from its first message to its last (compactions
/// included): messages, plans, step lists, actions, files written.
pub async fn conversation_get(state: &AppState, project_id: String, id: String) -> CmdResult<conversations::Conversation> {
    read_conversation(state, &project_id, id).await
}

/// A file the conversation wrote, checked against its own list: the text (small text files
/// only), or None after showing it in its folder.
pub async fn conversation_file(state: &AppState, project_id: String, id: String, path: String, reveal: bool) -> CmdResult<Option<String>> {
    let c = read_conversation(state, &project_id, id).await?;
    if !c.files.iter().any(|f| f.path == path && f.exists) {
        return Err(fail(Error::NotFound("file".into())));
    }
    if reveal {
        (state.reveal)(Path::new(&path)).map_err(|e| fail(e.into()))?;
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
pub fn claude_keep_days_set(_state: &AppState, days: u32) -> CmdResult<u32> {
    let dir = conversations::config_dir().ok_or_else(|| fail(Error::NotFound("claude_config".into())))?;
    conversations::set_keep_days(&dir, days.clamp(1, 36_500)).map_err(fail)?;
    Ok(conversations::keep_days(&dir))
}

/// Takes a project out of the list; nothing is deleted, and opening the folder brings it back.
pub fn hide_project(state: &AppState, project_id: String) -> CmdResult<Vec<Project>> {
    state.store.hide_project(&project_id).map_err(fail)?;
    state.store.list_projects().map_err(fail)
}

/// Deletes a project: taken out of Baguette's list, and with `folder` its folder goes to the
/// recycle bin (never deleted for good: it can be put back from there). Refused while work runs
/// in it, and for a folder that holds more than a project (a drive, the home folder, Documents,
/// Desktop, Downloads, or one holding Baguette's own data).
pub fn delete_project(state: &AppState, project_id: String, folder: bool) -> CmdResult<Vec<Project>> {
    let p = state.store.get_project(&project_id).map_err(fail)?;
    if folder {
        let dir = PathBuf::from(&p.path);
        if dir.is_dir() {
            if project_busy(state, &project_id) {
                return Err(ErrorPayload { code: "project_busy".into(), message: p.path.clone() });
            }
            if protected_folder(state, &dir) {
                return Err(ErrorPayload { code: "folder_protected".into(), message: p.path.clone() });
            }
            trash::delete(&dir).map_err(|e| ErrorPayload { code: "trash_failed".into(), message: crate_redact(&e.to_string()) })?;
        }
    }
    hide_project(state, project_id)
}

fn crate_redact(s: &str) -> String {
    baguette_core::redact::redact(s).into_owned()
}

/// Work under way in this project (a task, a question, a preparation).
fn project_busy(state: &AppState, project_id: &str) -> bool {
    let keys: Vec<String> = state.running.lock().expect("lock").keys().cloned().collect();
    if keys.iter().any(|k| k.contains(project_id)) {
        return true;
    }
    let ids: std::collections::HashSet<String> = state
        .store
        .list_task_json(Some(project_id), 100_000)
        .unwrap_or_default()
        .iter()
        .filter_map(|j| serde_json::from_str::<serde_json::Value>(j).ok()?.get("id")?.as_str().map(str::to_string))
        .collect();
    keys.iter().any(|k| ids.contains(k.trim_start_matches("draft:")))
}

/// A folder that holds more than a project: never sent to the recycle bin from here.
fn protected_folder(state: &AppState, dir: &Path) -> bool {
    let Ok(dir) = dunce_canonical(dir) else { return true };
    if dir.parent().is_none() || dir.components().count() <= 2 {
        return true;
    }
    let mut kept: Vec<PathBuf> = Vec::new();
    if let Some(home) = home_dir() {
        for sub in ["", "Documents", "Desktop", "Downloads", "Pictures", "Music", "Videos", "OneDrive", "Documents/Baguette"] {
            kept.push(if sub.is_empty() { home.clone() } else { home.join(sub) });
        }
    }
    if let Some(data) = state.store.snapshots_dir().and_then(|s| s.parent().map(Path::to_path_buf)) {
        kept.push(data);
    }
    kept.iter().filter_map(|k| dunce_canonical(k).ok()).any(|k| k == dir || k.starts_with(&dir))
}

/// The real path, without Windows' \\?\ prefix (so it compares with the usual form).
fn dunce_canonical(p: &Path) -> std::io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    let s = c.display().to_string();
    // A folder of the network: \\?\UNC\server\share is \\server\share.
    if let Some(share) = s.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{share}")));
    }
    Ok(PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s)))
}

/// The "Memory" page of a project: Baguette's memory and Claude Code's, a fact both hold once.
pub fn memory_view(state: &AppState, project_id: String) -> CmdResult<Vec<baguette_core::memory::Fact>> {
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let ours = state.store.memory(&project_id).map_err(fail)?;
    let theirs = history::projects_dir()
        .and_then(|d| baguette_core::memory::claude_dir(&d, Path::new(&project.path)))
        .map(|d| baguette_core::memory::read_claude(&d))
        .unwrap_or_default();
    Ok(baguette_core::memory::merge(&ours, &theirs))
}

/// Forgets a fact of the "Memory" page, on each side that holds it.
pub fn memory_forget(state: &AppState, project_id: String, baguette_key: Option<String>, claude_file: Option<String>) -> CmdResult<Vec<baguette_core::memory::Fact>> {
    let project = state.store.get_project(&project_id).map_err(fail)?;
    if let Some(key) = &baguette_key {
        state.store.forget(&project_id, key).map_err(fail)?;
    }
    if let Some(file) = &claude_file {
        let dir = history::projects_dir()
            .and_then(|d| baguette_core::memory::claude_dir(&d, Path::new(&project.path)))
            .ok_or_else(|| fail(Error::NotFound("memory".into())))?;
        baguette_core::memory::forget_claude(&dir, file).map_err(|e| fail(e.into()))?;
    }
    memory_view(state, project_id)
}

pub fn forget_memory(state: &AppState, project_id: String, key: String) -> CmdResult<Vec<MemoryItem>> {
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

/// Sent when a deferred request starts and stops waiting for its answer.
#[derive(Serialize, Clone)]
struct BatchEvent {
    /// The key of the work under way: `batch_hurry` takes it.
    key: String,
    waiting: bool,
}

/// Makes deferred requests possible for this work (setting on, API key). Which steps really are
/// deferred is the engine's decision, and only for requests marked as not urgent.
fn allow_batches(state: &AppState, settings: &Settings, runner: &mut Runner, key: &str) {
    if !settings.batch {
        return;
    }
    runner.allow_batches();
    let Some(b) = runner.batch.as_mut() else { return };
    let (tx, rx) = watch::channel(false);
    state.hurry.lock().expect("lock").insert(key.to_string(), tx);
    b.hurry = Some(rx);
    let (emit, key) = (state.emit.clone(), key.to_string());
    b.on_wait = Some(Arc::new(move |waiting| {
        emit("batch-event", serde_json::to_value(BatchEvent { key: key.clone(), waiting }).unwrap_or_default());
    }));
}

/// "Don't wait": the deferred request is cancelled and sent at the normal price.
pub fn batch_hurry(state: &AppState, key: String) -> CmdResult<bool> {
    Ok(state.hurry.lock().expect("lock").get(&key).map(|tx| tx.send(true).is_ok()).unwrap_or(false))
}

fn register_cancel(state: &AppState, key: &str) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    state.running.lock().expect("lock").insert(key.to_string(), tx);
    state.emit("running-changed", ());
    rx
}

fn unregister_cancel(state: &AppState, key: &str) {
    state.running.lock().expect("lock").remove(key);
    state.hurry.lock().expect("lock").remove(key);
    state.emit("running-changed", ());
}

/// The projects where something is under way now (a request being prepared, a task or a
/// question running, one sent from the waiting line): the window shows them as working.
pub fn running_projects(state: &AppState) -> CmdResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for w in running_work(state)? {
        if !out.contains(&w.project) {
            out.push(w.project);
        }
    }
    Ok(out)
}

/// One piece of work running now: its stop key, its project, and its task when it has one.
struct Work {
    key: String,
    project: String,
    task: Option<String>,
}

fn running_work(state: &AppState) -> CmdResult<Vec<Work>> {
    let keys: Vec<String> = state.running.lock().expect("lock").keys().cloned().collect();
    let projects: std::collections::HashSet<String> = state.store.list_projects().map_err(fail)?.into_iter().map(|p| p.id).collect();
    let waiting = usage::waiting(&state.store).unwrap_or_default();
    let mut out = Vec::new();
    for key in keys {
        let id = key.split_once(':').map_or(key.as_str(), |(_, id)| id);
        let (project, task) = if projects.contains(id) {
            (Some(id.to_string()), None)
        } else if let Some(t) = load_task(state, id) {
            (Some(t.project_id), Some(t.id))
        } else {
            (waiting.iter().find(|w| w.id == id).map(|w| w.project_id.clone()), None)
        };
        if let Some(project) = project {
            out.push(Work { key: key.clone(), project, task });
        }
    }
    Ok(out)
}

/// The tasks running now in a project: the discussion thread shows their progress.
pub fn running_tasks(state: &AppState, project_id: String) -> CmdResult<Vec<String>> {
    Ok(running_work(state)?.into_iter().filter(|w| w.project == project_id).filter_map(|w| w.task).collect())
}

/// "Stop": everything under way in the project stops (what was done is kept; a task stopped
/// this way can be continued later). Says how many were stopped.
pub fn stop_project(state: &AppState, project_id: String) -> CmdResult<usize> {
    let keys: Vec<String> = running_work(state)?.into_iter().filter(|w| w.project == project_id).map(|w| w.key).collect();
    let running = state.running.lock().expect("lock");
    Ok(keys.iter().filter(|k| running.get(*k).is_some_and(|tx| tx.send(true).is_ok())).count())
}

pub fn task_cancel(state: &AppState, key: String) -> CmdResult<bool> {
    Ok(state.running.lock().expect("lock").get(&key).map(|tx| tx.send(true).is_ok()).unwrap_or(false))
}

pub async fn task_start(state: &AppState, project_id: String, request: String, deferred: Option<bool>) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &format!("draft:{project_id}"));
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{project_id}");
    let rx = register_cancel(state, &key);
    let r = if deferred == Some(true) { p.start_deferred(&project, &request, rx).await } else { p.start(&project, &request, rx).await };
    unregister_cancel(state, &key);
    notify_prepared(state, &r);
    r.map_err(fail)
}

pub async fn task_plan(state: &AppState, task_id: String, answers: Vec<Answer>) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let r = p.plan(&task_id, answers, rx).await;
    unregister_cancel(state, &task_id);
    notify_prepared(state, &r);
    r.map_err(fail)
}

fn sync_pipeline<T>(state: &AppState, f: impl FnOnce(&Pipeline<'_>) -> Result<T, Error>) -> CmdResult<T> {
    let settings = state.store.load_settings().map_err(fail)?;
    // Offline operations never start Claude Code: a placeholder runner is enough.
    let runner = Runner::new(PathBuf::from("claude"), ConnectionMode::Subscription, None).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    f(&p).map_err(fail)
}

pub fn task_override(state: &AppState, task_id: String, overrides: RouteOverrides) -> CmdResult<TaskRecord> {
    sync_pipeline(state, |p| p.override_route(&task_id, overrides))
}

pub fn task_edit_prompt(state: &AppState, task_id: String, prompt: String) -> CmdResult<TaskRecord> {
    sync_pipeline(state, |p| p.edit_prompt(&task_id, &prompt))
}

pub fn task_get(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    sync_pipeline(state, |p| p.load(&task_id))
}

/// The folder a project's connectors are read in (its own come with it), or the home folder.
fn connector_folder(state: &AppState, project_id: Option<&str>) -> CmdResult<PathBuf> {
    match project_id {
        Some(id) => Ok(PathBuf::from(state.store.get_project(id).map_err(fail)?.path)),
        None => home_dir().ok_or_else(|| fail(Error::NotFound("home folder".into()))),
    }
}

/// The person's connectors, checked by Claude Code (a few seconds). Their names are kept so that
/// a request naming one keeps the connectors (see `routing::names_one_of`).
pub async fn connectors_list(state: &AppState, project_id: Option<String>) -> CmdResult<Vec<mcp::Connector>> {
    let bin = locate::find_claude().ok_or(Error::ClaudeNotFound).map_err(fail)?;
    let list = mcp::list(&bin, &connector_folder(state, project_id.as_deref())?).await.map_err(fail)?;
    let names: Vec<String> = list.iter().map(|c| c.label.clone()).collect();
    state.store.set_connector_names(&names).map_err(fail)?;
    let _ = state.store.set_value(&connectors_key(state, project_id.as_deref())?, &serde_json::to_string(&list).unwrap_or_default());
    Ok(list)
}

fn connectors_key(state: &AppState, project_id: Option<&str>) -> CmdResult<String> {
    Ok(format!("connectors.last:{}", connector_folder(state, project_id)?.display()))
}

/// The list Claude Code gave last time for this folder: shown at once while it checks again.
pub fn connectors_cached(state: &AppState, project_id: Option<String>) -> CmdResult<Option<Vec<mcp::Connector>>> {
    let key = connectors_key(state, project_id.as_deref())?;
    Ok(state.store.get_value(&key).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()))
}

pub async fn connector_add(state: &AppState, project_id: Option<String>, name: String, url: String, scope: mcp::Scope) -> CmdResult<()> {
    let bin = locate::find_claude().ok_or(Error::ClaudeNotFound).map_err(fail)?;
    mcp::add(&bin, &connector_folder(state, project_id.as_deref())?, name.trim(), url.trim(), scope).await.map_err(fail)
}

pub async fn connector_remove(state: &AppState, project_id: Option<String>, name: String) -> CmdResult<()> {
    let bin = locate::find_claude().ok_or(Error::ClaudeNotFound).map_err(fail)?;
    mcp::remove(&bin, &connector_folder(state, project_id.as_deref())?, &name).await.map_err(fail)
}

/// Opens the service's sign-in page (Claude Code does it) and waits for the person.
pub async fn connector_sign_in(state: &AppState, project_id: Option<String>, name: String) -> CmdResult<()> {
    let bin = locate::find_claude().ok_or(Error::ClaudeNotFound).map_err(fail)?;
    mcp::sign_in(&bin, &connector_folder(state, project_id.as_deref())?, &name).await.map_err(fail)
}

/// Where the money went: the last 6 months, and this month by project, model and step.
pub fn spending(state: &AppState) -> CmdResult<Spending> {
    state.store.spending(6).map_err(fail)
}

pub fn task_list(state: &AppState, project_id: Option<String>) -> CmdResult<Vec<TaskRecord>> {
    sync_pipeline(state, |p| p.list(project_id.as_deref(), 100))
}

pub fn task_approve_command(state: &AppState, task_id: String, command: String) -> CmdResult<TaskRecord> {
    sync_pipeline(state, |p| p.approve_command(&task_id, &command))
}

pub fn task_set_manual(state: &AppState, task_id: String, criterion_id: String, passed: bool) -> CmdResult<TaskRecord> {
    sync_pipeline(state, |p| p.set_manual(&task_id, &criterion_id, passed))
}

fn emitter(state: &AppState) -> impl FnMut(LiveEvent) + Send {
    let emit = state.emit.clone();
    move |ev: LiveEvent| {
        if !matches!(ev.event, Event::Other { .. }) {
            emit("task-event", serde_json::to_value(&ev).unwrap_or_default());
        }
    }
}

/// Something finished that the person may be waiting for: the window shows a desktop
/// notification (in their language) when it is not in front.
#[derive(Serialize, Clone)]
struct Notice {
    /// "task_done", "task_failed", "answered", "waiting_sent", "waiting_failed", "night_done",
    /// "prepared", "spend_alert" (the title is then the month's spending in USD), "share_near" (the
    /// title is then what is left of today's share, in points of the week).
    kind: &'static str,
    /// The request, in the person's words.
    title: String,
    project_id: Option<String>,
    task_id: Option<String>,
}

fn notify(state: &AppState, kind: &'static str, title: &str, project_id: Option<&str>, task_id: Option<&str>) {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
    state.emit("notice", Notice { kind, title, project_id: project_id.map(str::to_string), task_id: task_id.map(str::to_string) });
    if kind != "spend_alert" && kind != "share_near" {
        notify_spending(state);
    }
}

/// The month's spending reached the amount chosen in the settings: said once a month. Today's share
/// of the weekly limit is nearly used: said once a day.
fn notify_spending(state: &AppState) {
    let Ok(settings) = state.store.load_settings() else { return };
    if let Ok(Some(spent)) = state.store.spend_alert_due(settings.spend_alert_usd) {
        notify(state, "spend_alert", &format!("{spent:.4}"), None, None);
    }
    if let Ok(Some(left)) = usage::near_due(&state.store, settings.daily_week_pct, now_secs()) {
        notify(state, "share_near", &format!("{left}"), None, None);
    }
}

/// A task cut short by the usage limit (5-hour window, week): put in the waiting line, to
/// continue by itself in the same session once Claude Code says the limit is reset (setting
/// resume_after_limit). Said once, as a notice. Night work waits for the reset by itself.
/// A run cut short by the limit ends with an error (rate_limit): the task is then read back
/// from the store by its id.
fn resume_later(state: &AppState, task_id: Option<&str>, r: &Result<TaskRecord, Error>) {
    let loaded;
    let t = match (r, task_id) {
        (Ok(t), _) => t,
        (Err(_), Some(id)) => match load_task(state, id) {
            Some(t) => {
                loaded = t;
                &loaded
            }
            None => return,
        },
        (Err(_), None) => return,
    };
    if t.kind == TaskKind::Question || !matches!(t.status, TaskStatus::Failed | TaskStatus::Stopped) {
        return;
    }
    if !state.store.load_settings().is_ok_and(|s| s.resume_after_limit) {
        return;
    }
    let now = now_secs();
    let Some((until, reason)) = t.last_attempt().and_then(|a| night::quota_wait(a, now, t.mode, false)) else { return };
    // An outage is not a limit: the person may try again at once.
    if reason == "overloaded" {
        return;
    }
    if let Ok(Some(_)) = usage::add_resume(&state.store, &t.project_id, &t.id, &t.request, until, now) {
        state.emit("waiting-changed", ());
        notify(state, "waiting_resume", &t.request, Some(&t.project_id), Some(&t.id));
    }
}

/// After a run: done, or failed (a stopped run was stopped by the person: nothing to say).
fn notify_run(state: &AppState, task_id: Option<&str>, r: &Result<TaskRecord, Error>) {
    resume_later(state, task_id, r);
    let Ok(t) = r else {
        notify_spending(state);
        return;
    };
    if t.status == TaskStatus::Stopped {
        notify_spending(state);
    }
    let asks = t.last_attempt().is_some_and(|a| a.stopped == Some(baguette_core::claude::StopReason::Question));
    let kind = match (t.kind, t.status) {
        (_, TaskStatus::Stopped) if asks => "task_question",
        (_, TaskStatus::Stopped) => return,
        (TaskKind::Question, _) => "answered",
        (_, TaskStatus::Failed) => "task_failed",
        (_, TaskStatus::Done) => "task_done",
        _ => return,
    };
    notify(state, kind, &t.request, Some(&t.project_id), Some(&t.id));
}

/// A deferred preparation may have taken an hour: say that the questions or the quote are there.
fn notify_prepared(state: &AppState, r: &Result<TaskRecord, Error>) {
    if let Ok(t) = r {
        if t.deferred && t.saved_usd > 0.0 && matches!(t.status, TaskStatus::Draft | TaskStatus::Planned | TaskStatus::Blocked) {
            notify(state, "prepared", &t.request, Some(&t.project_id), Some(&t.id));
        }
    }
}

pub async fn task_run(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let mut on_event = emitter(state);
    let r = p.execute(&task_id, rx, &mut on_event).await;
    unregister_cancel(state, &task_id);
    notify_run(state, Some(&task_id), &r);
    r.map_err(fail)
}

pub async fn task_retry(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let mut on_event = emitter(state);
    let r = p.retry(&task_id, rx, &mut on_event).await;
    unregister_cancel(state, &task_id);
    notify_run(state, Some(&task_id), &r);
    r.map_err(fail)
}

/// "Continue now": a task cut short (usage limit, stopped) goes on in its own session, where it
/// stopped. A resume waiting for the reset is no longer needed.
pub async fn task_resume(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    if let Ok(items) = usage::waiting(&state.store) {
        for i in items.iter().filter(|i| i.sent_at.is_none() && i.resume_task.as_deref() == Some(task_id.as_str())) {
            let _ = usage::remove_waiting(&state.store, &i.id);
        }
        state.emit("waiting-changed", ());
    }
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let mut on_event = emitter(state);
    let r = p.resume_interrupted(&task_id, rx, &mut on_event).await;
    unregister_cancel(state, &task_id);
    notify_run(state, Some(&task_id), &r);
    r.map_err(fail)
}

/// The person answers what Claude asked during the work: the work goes on in its session.
pub async fn task_answer(state: &AppState, task_id: String, answer: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let mut on_event = emitter(state);
    let r = p.answer_questions(&task_id, &answer, rx, &mut on_event).await;
    unregister_cancel(state, &task_id);
    notify_run(state, Some(&task_id), &r);
    r.map_err(fail)
}

/// Starts what a task made: its `index`-th way to start it (a button each), as the task's
/// record holds it. The command runs in a terminal window of its own, in the project folder.
pub async fn task_launch(state: &AppState, task_id: String, index: u32) -> CmdResult<()> {
    let t = load_task(state, &task_id).ok_or_else(|| fail(Error::NotFound("task".into())))?;
    let l = t
        .attempts
        .iter()
        .rev()
        .find(|a| !a.launches.is_empty())
        .and_then(|a| a.launches.get(index as usize).cloned())
        .ok_or_else(|| fail(Error::NotFound("launch".into())))?;
    let project = state.store.get_project(&t.project_id).map_err(fail)?;
    let dir = PathBuf::from(&project.path);
    let open = launch::target(&dir, &l.open);
    if l.command.trim().is_empty() && open.is_none() {
        return Err(fail(Error::NotFound("launch".into())));
    }
    let title = format!("{} · {}", project.name, if l.label.is_empty() { "Baguette" } else { &l.label });
    launch::start(dir, title, l.command.clone(), open).await.map_err(|e| fail(e.into()))
}

/// Is this task's work running now (in this window, the waiting line or the night)? A task
/// opened from elsewhere then shows its live progress.
pub fn task_running(state: &AppState, task_id: String) -> CmdResult<bool> {
    Ok(state.running.lock().expect("lock").contains_key(&task_id))
}

fn load_task(state: &AppState, id: &str) -> Option<TaskRecord> {
    serde_json::from_str(&state.store.task_json(id).ok()?).ok()
}

/// Question mode: read-only answer about the project. Events go out as "task-event";
/// stop it with task_cancel("ask:<project id>").
pub async fn task_ask(state: &AppState, project_id: String, question: String, deferred: Option<bool>) -> CmdResult<TaskRecord> {
    // Input first, so the user hears about their question before any setup problem.
    if question.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    let project = state.store.get_project(&project_id).map_err(fail)?;
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &format!("ask:{project_id}"));
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("ask:{project_id}");
    let rx = register_cancel(state, &key);
    let mut on_event = emitter(state);
    let r = if deferred == Some(true) { p.ask_deferred(&project, &question, rx, &mut on_event).await } else { p.ask(&project, &question, rx, &mut on_event).await };
    unregister_cancel(state, &key);
    notify_run(state, None, &r);
    r.map_err(fail)
}

/// "Continue this task": prepares a new request in the same Claude Code session.
pub async fn task_follow_up(state: &AppState, task_id: String, request: String) -> CmdResult<TaskRecord> {
    if request.trim().is_empty() {
        return Err(fail(Error::Invalid("empty request".into())));
    }
    state.store.task_json(&task_id).map_err(fail)?;
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let runner = make_runner(state, &settings).map_err(fail)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{task_id}");
    let rx = register_cancel(state, &key);
    let r = p.follow_up(&task_id, &request, rx).await;
    unregister_cancel(state, &key);
    r.map_err(fail)
}

/// Replaces an express brief by the usual preparation (questions, full brief).
pub async fn task_prepare_full(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &format!("draft:{task_id}"));
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let key = format!("draft:{task_id}");
    let rx = register_cancel(state, &key);
    let r = p.prepare_fully(&task_id, rx).await;
    unregister_cancel(state, &key);
    r.map_err(fail)
}

pub async fn task_verify(state: &AppState, task_id: String) -> CmdResult<TaskRecord> {
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, &task_id);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, &task_id);
    let r = p.verify(&task_id, rx).await;
    unregister_cancel(state, &task_id);
    r.map_err(fail)
}

/// Work that only one program may do at a time (the window and a terminal share the same data).
/// Renewed while it is held, given back when dropped; a program that died loses it by itself.
struct Lease {
    store: Arc<Store>,
    key: &'static str,
    owner: String,
    renew: tokio::task::JoinHandle<()>,
}

const LEASE_SECS: i64 = 90;

impl Lease {
    fn take(state: &AppState, key: &'static str) -> Option<Lease> {
        let (store, owner) = (state.store.clone(), state.owner.clone());
        if !store.lease(key, &owner, now_secs(), LEASE_SECS).unwrap_or(false) {
            return None;
        }
        let (s, o) = (store.clone(), owner.clone());
        let renew = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(LEASE_SECS as u64 / 3)).await;
                let _ = s.lease(key, &o, now_secs(), LEASE_SECS);
            }
        });
        Some(Lease { store, key, owner, renew })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.renew.abort();
        let _ = self.store.release(self.key, &self.owner);
    }
}

// ---------- usage: daily share of the weekly limit, waiting line ----------

const WAITING_KEY: &str = "waiting";

#[derive(Serialize)]
pub struct WaitingRow {
    #[serde(flatten)]
    pub item: usage::Waiting,
    /// When it goes out (unix seconds), with the latest usage figures.
    pub due_at: i64,
}

#[derive(Serialize)]
pub struct WaitingView {
    pub usage: usage::UsageView,
    pub items: Vec<WaitingRow>,
    /// A waiting request is being sent right now.
    pub sending: bool,
}

fn waiting_view(state: &AppState) -> CmdResult<WaitingView> {
    let settings = state.store.load_settings().map_err(fail)?;
    let v = usage::current_view(&state.store, settings.daily_week_pct, now_secs()).map_err(fail)?;
    let items = usage::waiting(&state.store).map_err(fail)?.into_iter().map(|item| WaitingRow { due_at: usage::due_at(&item, &v), item }).collect();
    Ok(WaitingView { usage: v, items, sending: state.running.lock().expect("lock").contains_key(WAITING_KEY) })
}

pub fn waiting_get(state: &AppState) -> CmdResult<WaitingView> {
    waiting_view(state)
}

/// Today's share is used up, the person goes on anyway: new requests go out until tomorrow.
pub fn daily_share_anyway(state: &AppState) -> CmdResult<WaitingView> {
    usage::go_on_anyway(&state.store, now_secs()).map_err(fail)?;
    state.emit("waiting-changed", ());
    waiting_view(state)
}

pub fn waiting_add(state: &AppState, project_id: String, text: String, question: bool, when: usage::When, at: Option<i64>) -> CmdResult<WaitingView> {
    state.store.get_project(&project_id).map_err(fail)?;
    usage::add_waiting(&state.store, &project_id, &text, question, when, at, now_secs()).map_err(fail)?;
    waiting_view(state)
}

pub fn waiting_remove(state: &AppState, id: String) -> CmdResult<WaitingView> {
    usage::remove_waiting(&state.store, &id).map_err(fail)?;
    waiting_view(state)
}

/// Sends a waiting request the way the user would have: a task is prepared (questions or quote,
/// then it waits for the user's approval as usual); a question is answered.
async fn send_waiting(state: &AppState, item: &usage::Waiting) -> Result<TaskRecord, Error> {
    let project = state.store.get_project(&item.project_id)?;
    let settings = state.store.load_settings()?;
    let runner = make_runner(state, &settings)?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    // A resumed task can be stopped from its own page.
    let key = item.resume_task.clone().unwrap_or_else(|| format!("waiting:{}", item.id));
    let rx = register_cancel(state, &key);
    let r = if let Some(task_id) = &item.resume_task {
        let mut on_event = emitter(state);
        match p.load(task_id) {
            // Already continued or finished by hand: nothing left to do.
            Ok(t) if !matches!(t.status, TaskStatus::Failed | TaskStatus::Stopped) => Ok(t),
            _ => p.resume_interrupted(task_id, rx, &mut on_event).await,
        }
    } else if item.question {
        let mut on_event = emitter(state);
        p.ask(&project, &item.text, rx, &mut on_event).await
    } else {
        let planned = match p.start(&project, &item.text, rx.clone()).await {
            // A clear request is planned at once, as when the user presses Prepare.
            Ok(t) if t.questions.is_empty() && t.status == TaskStatus::Draft => p.plan(&t.id, Vec::new(), rx.clone()).await,
            other => other,
        };
        // Planned for a time: done by itself when nothing waits on the person (no question,
        // the quote within the caps). Otherwise it waits for them, with a notice.
        match planned {
            Ok(t) if item.when == usage::When::At && t.status == TaskStatus::Planned => {
                let mut on_event = emitter(state);
                let id = t.id.clone();
                unregister_cancel(state, &key);
                let rx = register_cancel(state, &id);
                let r = p.execute(&id, rx, &mut on_event).await;
                unregister_cancel(state, &id);
                notify_run(state, Some(&id), &r);
                return r;
            }
            other => other,
        }
    };
    unregister_cancel(state, &key);
    r
}

fn mark_sent(state: &AppState, item: &usage::Waiting, r: &Result<TaskRecord, Error>) {
    let result = r.as_ref().map(|t| t.id.clone()).map_err(|e| e.code().to_string());
    let _ = usage::mark_sent(&state.store, &item.id, now_secs(), result);
    match r {
        // A question answered, or a task resumed: done or failed, and cut short again maybe.
        // A resumed task cut short again (an error) waits for the next reset.
        _ if item.resume_task.is_some() => notify_run(state, item.resume_task.as_deref(), r),
        Ok(t) if t.kind == TaskKind::Question => notify_run(state, None, r),
        Ok(t) => notify(state, "waiting_sent", &item.text, Some(&item.project_id), Some(&t.id)),
        Err(_) => notify(state, "waiting_failed", &item.text, Some(&item.project_id), None),
    }
}

/// "Send now": the daily share still applies.
pub async fn waiting_send_now(state: &AppState, id: String) -> CmdResult<WaitingView> {
    let settings = state.store.load_settings().map_err(fail)?;
    check_daily_share(state, &settings)?;
    let item = usage::waiting(&state.store).map_err(fail)?.into_iter().find(|i| i.id == id).ok_or_else(|| fail(Error::NotFound(id.clone())))?;
    let r = send_waiting(state, &item).await;
    mark_sent(state, &item, &r);
    state.emit("waiting-changed", ());
    r.map_err(fail)?;
    waiting_view(state)
}

/// Sends the requests whose time has come, one after another (checked every 30 seconds while the
/// app is open; a request whose time passed while it was closed goes out when it opens).
pub async fn waiting_tick(state: &AppState) {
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
    // The window and a terminal may both be open: only one of them sends.
    let Some(_lease) = Lease::take(state, WAITING_KEY) else {
        unregister_cancel(state, WAITING_KEY);
        return;
    };
    state.emit("waiting-changed", ());
    loop {
        let Ok(settings) = state.store.load_settings() else { break };
        let now = now_secs();
        let Ok(v) = usage::current_view(&state.store, settings.daily_week_pct, now) else { break };
        let Ok(items) = usage::waiting(&state.store) else { break };
        // Recomputed after each one: the one before may have used up today's share.
        let Some(item) = usage::due(&items, &v, now).into_iter().next() else { break };
        let r = send_waiting(state, &item).await;
        mark_sent(state, &item, &r);
        state.emit("waiting-changed", ());
    }
    unregister_cancel(state, WAITING_KEY);
    state.emit("waiting-changed", ());
}

// ---------- Phase 3: health, setup, timeline, skills ----------

pub async fn doctor_run(state: &AppState) -> CmdResult<Vec<baguette_core::doctor::Item>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let api_key_set = state.secrets.get(secrets::ANTHROPIC_API_KEY).map(|k| k.is_some()).unwrap_or(false);
    Ok(baguette_core::doctor::run(settings.connection_mode, api_key_set).await)
}

/// Installs or updates a tool. Output lines are sent as "setup-log" events.
pub async fn setup_run(state: &AppState, tool: baguette_core::setup::Tool, update: bool) -> CmdResult<bool> {
    use baguette_core::setup::{self as s, Tool};
    let plan = match (tool, update) {
        (Tool::ClaudeCode, true) => s::claude_update_plan(&locate::find_claude().ok_or_else(|| fail(Error::ClaudeNotFound))?),
        (Tool::ClaudeCode, false) => s::claude_install_plan(),
        (Tool::Git, _) => s::git_install_plan().ok_or_else(|| fail(Error::Invalid("no_git_installer".into())))?,
    };
    s::run_plan(&plan, |line| {
        state.emit("setup-log", line);
    })
    .await
    .map_err(fail)
}

pub async fn mcp_remove(_state: &AppState, name: String) -> CmdResult<bool> {
    baguette_core::doctor::remove_mcp(&name).await.map_err(fail)
}

fn offline_runner() -> Result<Runner, ErrorPayload> {
    Runner::new(PathBuf::from("claude"), ConnectionMode::Subscription, None).map_err(fail)
}

pub async fn timeline_list(state: &AppState, project_id: String) -> CmdResult<Vec<baguette_core::timeline::Snapshot>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = offline_runner()?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    p.timeline_list(&project_id).await.map_err(fail)
}

pub async fn timeline_restore(state: &AppState, project_id: String, snapshot_id: String) -> CmdResult<String> {
    let settings = state.store.load_settings().map_err(fail)?;
    let runner = offline_runner()?;
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    p.timeline_restore(&project_id, &snapshot_id).await.map_err(fail)
}

pub fn skill_scan(_state: &AppState, path: String) -> CmdResult<baguette_core::skillscan::ScanReport> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(fail(Error::NotFound(format!("folder {path}"))));
    }
    Ok(baguette_core::skillscan::scan_dir(&dir))
}

/// Installs a scanned skill for one project (`project_id`) or for every project (None).
pub fn skill_install(state: &AppState, path: String, project_id: Option<String>) -> CmdResult<String> {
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
pub fn skills_suggested(state: &AppState, project_id: String) -> CmdResult<Vec<baguette_core::skillhub::Suggestion>> {
    let dir = PathBuf::from(state.store.get_project(&project_id).map_err(fail)?.path);
    let stack = baguette_core::engine::project::scan(&dir).stack;
    Ok(baguette_core::skillhub::suggestions(&dir, &stack, home_dir().as_deref()))
}

/// What may help a task before it runs: skills of the catalog for the project and for the
/// request (a project still empty is known by its request only), and services the request
/// names that are not connected to Claude yet.
#[derive(Debug, Clone, Serialize)]
pub struct TaskHelp {
    pub skills: Vec<baguette_core::skillhub::Suggestion>,
    pub connectors: Vec<String>,
}

pub async fn task_suggestions(state: &AppState, task_id: String) -> CmdResult<TaskHelp> {
    use baguette_core::engine::routing;
    let t = load_task(state, &task_id).ok_or_else(|| fail(Error::NotFound("task".into())))?;
    let project = state.store.get_project(&t.project_id).map_err(fail)?;
    let dir = PathBuf::from(&project.path);
    let mut stack = project::scan(&dir).stack;
    let words = format!("{}\n{}", t.request, t.spec.as_ref().map(|s| format!("{}\n{}", s.title, s.objective)).unwrap_or_default());
    stack.extend(routing::kinds_from_words(&words));
    if stack.iter().any(|s| s == "express" || s == "node") && dir.join("public").is_dir() {
        stack.push("static-web".into());
    }
    let skills = baguette_core::skillhub::suggestions(&dir, &stack, home_dir().as_deref()).into_iter().filter(|s| !s.installed).collect();
    let mut connectors = t.spec.as_ref().map(routing::services_named).unwrap_or_default();
    if !connectors.is_empty() {
        // Those already connected (the last list Claude Code gave) are not suggested again.
        let known: Vec<String> = connectors_cached(state, Some(t.project_id.clone()))
            .ok()
            .flatten()
            .unwrap_or_default()
            .iter()
            .map(|c| c.label.to_lowercase())
            .collect();
        connectors.retain(|s| !known.iter().any(|k| k.contains(s.as_str()) || s.contains(k.as_str())));
    }
    Ok(TaskHelp { skills, connectors })
}

/// Downloads suggested skills from their official repository, has the antivirus read them and
/// installs in the project those the security level allows.
pub async fn skills_install_suggested(state: &AppState, project_id: String, ids: Vec<String>) -> CmdResult<Vec<baguette_core::skillhub::Outcome>> {
    let settings = state.store.load_settings().map_err(fail)?;
    let dir = PathBuf::from(state.store.get_project(&project_id).map_err(fail)?.path);
    let mut out = Vec::new();
    for id in ids {
        out.push(baguette_core::skillhub::install(&baguette_core::skillhub::Curl, &id, &dir, settings.skill_policy).await);
    }
    Ok(out)
}

/// Skills for a name or a GitHub link, from the repositories Baguette knows and public GitHub.
pub async fn skill_find(state: &AppState, query: String) -> CmdResult<Vec<baguette_core::skillhub::Found>> {
    let asked = query.trim().to_lowercase();
    let mut saved: std::collections::BTreeMap<String, (i64, Vec<baguette_core::skillhub::Found>)> =
        state.store.get_value(SKILLS_SEARCHES).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    let now = now_secs();
    saved.retain(|_, (at, _)| now - *at < KEEP_GITHUB_ANSWERS);
    if let Some((_, found)) = saved.get(&asked) {
        let _ = state.store.set_value(SKILLS_FOUND, &serde_json::to_string(found).unwrap_or_default());
        return Ok(found.clone());
    }
    let found = baguette_core::skillhub::find(&baguette_core::skillhub::Curl, &query).await.map_err(|e| {
        let mut p = fail(e);
        // Its own words: GitHub out of reach, or a link that is not a GitHub one.
        if let Some(code) = ["github_unreachable", "skill_link", "skill_query"].into_iter().find(|c| p.message.contains(c)) {
            p.code = code.into();
        }
        p
    })?;
    let _ = state.store.set_value(SKILLS_FOUND, &serde_json::to_string(&found).unwrap_or_default());
    saved.insert(asked, (now, found.clone()));
    while saved.len() > 20 {
        let oldest = saved.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone());
        oldest.map(|k| saved.remove(&k));
    }
    let _ = state.store.set_value(SKILLS_SEARCHES, &serde_json::to_string(&saved).unwrap_or_default());
    Ok(found)
}

const SKILLS_FOUND: &str = "skills.found";
const SKILLS_SEARCHES: &str = "skills.searches";
const SKILLS_UPDATES: &str = "skills.updates";
/// GitHub allows about 60 questions an hour without an account: its answers are kept an hour.
const KEEP_GITHUB_ANSWERS: i64 = 3600;

fn skill_root(state: &AppState, project_id: Option<&str>, scope: &str) -> CmdResult<PathBuf> {
    match (scope, project_id) {
        ("project", Some(id)) => Ok(PathBuf::from(state.store.get_project(id).map_err(fail)?.path)),
        ("everywhere", _) => home_dir().ok_or_else(|| fail(Error::NotFound("home folder".into()))),
        _ => Err(fail(Error::Invalid("scope".into()))),
    }
}

/// The skills installed in the project (when one is open) and for every project.
pub fn skills_installed(state: &AppState, project_id: Option<String>) -> CmdResult<Vec<baguette_core::skillhub::Installed>> {
    let project = match &project_id {
        Some(id) => Some(PathBuf::from(state.store.get_project(id).map_err(fail)?.path)),
        None => None,
    };
    Ok(baguette_core::skillhub::installed_skills(project.as_deref(), home_dir().as_deref()))
}

/// Deletes an installed skill (its folder only).
pub fn skill_remove(state: &AppState, project_id: Option<String>, scope: String, name: String) -> CmdResult<()> {
    let root = skill_root(state, project_id.as_deref(), &scope)?;
    baguette_core::skillhub::remove_installed(&root, &name).map_err(fail)
}

// ---------- the safety of the data ----------

/// A line of the error log.
#[derive(Serialize)]
pub struct LogLine {
    /// Seconds since 1970.
    pub at: i64,
    pub text: String,
}

/// Settings → Data: the daily copies, what the opening did, the error log.
#[derive(Serialize)]
pub struct DataSafety {
    /// Baguette's data folder (the database, its copies and errors.log).
    pub folder: String,
    pub backups: Vec<baguette_core::safekeep::Backup>,
    pub opened: baguette_core::store::Opened,
    /// Newest first.
    pub log: Vec<LogLine>,
    /// The second folder that also gets each copy (None: none chosen).
    pub mirror_folder: Option<String>,
    /// The copies in it, newest first.
    pub mirrored: Vec<baguette_core::safekeep::Backup>,
    /// Why the last copy to it failed.
    pub mirror_error: Option<String>,
}

pub fn data_safety(state: &AppState) -> CmdResult<DataSafety> {
    let mut log: Vec<LogLine> = state.store.error_log().into_iter().map(|(at, text)| LogLine { at, text }).collect();
    log.reverse();
    let mirror_folder = state.store.load_settings().map_err(fail)?.backup_folder.filter(|f| !f.trim().is_empty());
    Ok(DataSafety {
        mirrored: mirror_folder.as_deref().map(|f| baguette_core::safekeep::mirrored(Path::new(f))).unwrap_or_default(),
        mirror_error: mirror_folder.as_ref().and_then(|_| state.store.mirror_error()),
        mirror_folder,
        folder: state.store.data_path("").map(|p| p.to_string_lossy().trim_end_matches(['/', '\\']).to_string()).unwrap_or_default(),
        backups: state.store.backups(),
        opened: state.store.opened().clone(),
        log,
    })
}

/// A copy of the database made now (today's is replaced).
pub fn data_backup(state: &AppState) -> CmdResult<Vec<baguette_core::safekeep::Backup>> {
    state.store.backup(true).map_err(fail)?;
    state.store.mirror_backup(true);
    Ok(state.store.backups())
}

/// Chooses (or, with None, forgets) the second folder that also gets each daily copy; the newest
/// copy goes there at once. Nothing already in that folder is touched.
pub fn data_mirror_set(state: &AppState, folder: Option<String>) -> CmdResult<DataSafety> {
    let folder = folder.map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
    if let Some(f) = &folder {
        if !Path::new(f).is_dir() {
            return Err(fail(Error::NotFound(format!("folder {f}"))));
        }
    }
    let mut settings = state.store.load_settings().map_err(fail)?;
    settings.backup_folder = folder;
    state.store.save_settings(&settings).map_err(fail)?;
    state.store.mirror_backup(true);
    data_safety(state)
}

/// Everything Baguette keeps (settings, projects, history, spending) in one file. No secret is in it:
/// the API key and the Claude sign-in stay in the system's keychain.
pub fn data_export(state: &AppState, path: String) -> CmdResult<()> {
    state.store.export_to(Path::new(&path)).map_err(fail)
}

/// A file made by `data_export` replaces this computer's data at the next start (the current data
/// is moved aside, not deleted).
pub fn data_import(state: &AppState, path: String) -> CmdResult<()> {
    state.store.stage_import(Path::new(&path)).map_err(fail)
}

// ---------- what is new ----------

/// Whether to show "what is new in this version" (`who`: "window" or "terminal", each told once).
/// Someone who has not finished the first steps yet is new: nothing to tell, the version is noted.
pub fn whats_new(state: &AppState, who: String) -> CmdResult<bool> {
    if !matches!(who.as_str(), "window" | "terminal") {
        return Err(fail(Error::Invalid("who".into())));
    }
    let key = format!("whats_new.{who}");
    let seen = state.store.get_value(&key).map_err(fail)?;
    let settings = state.store.load_settings().map_err(fail)?;
    let show = match seen.as_deref() {
        Some(v) => v != VERSION,
        None => settings.onboarded,
    };
    if seen.as_deref() != Some(VERSION) {
        state.store.set_value(&key, VERSION).map_err(fail)?;
    }
    Ok(show)
}

/// A newer version of an installed skill.
#[derive(Serialize, Deserialize, Clone)]
pub struct SkillUpdate {
    pub name: String,
    pub scope: String,
    pub commit: String,
}

/// The installed skills whose authors changed them since (asked to GitHub, answers kept an hour).
pub async fn skills_updates(state: &AppState, project_id: Option<String>) -> CmdResult<Vec<SkillUpdate>> {
    let mut saved: std::collections::BTreeMap<String, (i64, Option<String>)> =
        state.store.get_value(SKILLS_UPDATES).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    let now = now_secs();
    saved.retain(|_, (at, _)| now - *at < KEEP_GITHUB_ANSWERS);
    let (mut out, mut asked, mut failed) = (Vec::new(), 0, None);
    for s in skills_installed(state, project_id)? {
        let Some(source) = &s.source else { continue };
        let key = format!("{}@{}/{}", source.repo, source.commit, source.path);
        let newer = match saved.get(&key) {
            Some((_, n)) => n.clone(),
            None => {
                asked += 1;
                match baguette_core::skillhub::newer_version(&baguette_core::skillhub::Curl, source).await {
                    Ok(n) => {
                        saved.insert(key, (now, n.clone()));
                        n
                    }
                    Err(e) => {
                        failed = Some(e);
                        continue;
                    }
                }
            }
        };
        if let Some(commit) = newer {
            out.push(SkillUpdate { name: s.name, scope: s.scope, commit });
        }
    }
    let _ = state.store.set_value(SKILLS_UPDATES, &serde_json::to_string(&saved).unwrap_or_default());
    match failed {
        // GitHub answered none of the questions: say so rather than "all up to date".
        Some(e) if out.is_empty() && asked > 0 => {
            let mut p = fail(e);
            p.code = "github_unreachable".into();
            Err(p)
        }
        _ => Ok(out),
    }
}

/// Puts the newer version of an installed skill in its place, after the antivirus.
pub async fn skill_update(state: &AppState, project_id: Option<String>, scope: String, name: String) -> CmdResult<baguette_core::skillhub::Outcome> {
    let settings = state.store.load_settings().map_err(fail)?;
    let root = skill_root(state, project_id.as_deref(), &scope)?;
    let o = baguette_core::skillhub::update_installed(&baguette_core::skillhub::Curl, &root, &name, settings.skill_policy).await;
    if o.path.is_some() {
        // Its version changed: the next check asks again.
        let _ = state.store.set_value(SKILLS_UPDATES, "{}");
    }
    Ok(o)
}

/// The skills the last search found (for the terminal's `skills get <n>`).
pub fn skills_found(state: &AppState) -> Vec<baguette_core::skillhub::Found> {
    state.store.get_value(SKILLS_FOUND).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Installs a found skill in the project (or for every project), after the antivirus.
pub async fn skill_install_found(state: &AppState, project_id: Option<String>, found: baguette_core::skillhub::Found) -> CmdResult<baguette_core::skillhub::Outcome> {
    let settings = state.store.load_settings().map_err(fail)?;
    let root = match project_id {
        Some(id) => PathBuf::from(state.store.get_project(&id).map_err(fail)?.path),
        None => home_dir().ok_or_else(|| fail(Error::NotFound("home folder".into())))?,
    };
    Ok(baguette_core::skillhub::install_found(&baguette_core::skillhub::Curl, &found, &root, settings.skill_policy).await)
}

// ---------- Phase 4: screenshots, night pilot, freelance ----------

/// Returns a screenshot as a data URL. Only PNG files inside the app's screens folder.
pub fn task_screenshot(state: &AppState, path: String) -> CmdResult<String> {
    let root = state.store.data_path("screens").ok_or_else(|| fail(Error::NotFound("screens".into())))?;
    baguette_core::screens::data_url(&PathBuf::from(path), &root).map_err(fail)
}

const NIGHT_KEY: &str = "night";

#[derive(Serialize)]
pub struct NightView {
    pub queue: Vec<TaskRecord>,
    pub running: bool,
    pub last: Option<night::NightReport>,
}

fn night_view(state: &AppState) -> CmdResult<NightView> {
    let ids = night::queue(&state.store).map_err(fail)?;
    let queue = sync_pipeline(state, |p| Ok(ids.iter().filter_map(|id| p.load(id).ok()).collect()))?;
    Ok(NightView {
        queue,
        running: state.running.lock().expect("lock").contains_key(NIGHT_KEY) || state.store.leased(NIGHT_KEY, now_secs()).unwrap_or(false),
        last: night::last_report(&state.store).map_err(fail)?,
    })
}

pub fn night_get(state: &AppState) -> CmdResult<NightView> {
    night_view(state)
}

pub fn night_enqueue(state: &AppState, task_id: String) -> CmdResult<NightView> {
    sync_pipeline(state, |p| night::enqueue(p, &task_id))?;
    night_view(state)
}

pub fn night_dequeue(state: &AppState, task_id: String) -> CmdResult<NightView> {
    night::dequeue(&state.store, &task_id).map_err(fail)?;
    night_view(state)
}

pub fn night_move(state: &AppState, task_id: String, delta: i32) -> CmdResult<NightView> {
    night::move_in_queue(&state.store, &task_id, delta).map_err(fail)?;
    night_view(state)
}

/// Runs the queue now. Progress goes out as "night-event" (and "task-event" for the live run);
/// stop it with `task_cancel("night")`. The computer is kept awake meanwhile.
pub async fn night_start(state: &AppState, options: night::NightOptions) -> CmdResult<night::NightReport> {
    let running = || fail(Error::Invalid("night_running".into()));
    if state.running.lock().expect("lock").contains_key(NIGHT_KEY) {
        return Err(running());
    }
    let _lease = Lease::take(state, NIGHT_KEY).ok_or_else(running)?;
    let settings = state.store.load_settings().map_err(fail)?;
    let mut runner = make_runner(state, &settings).map_err(fail)?;
    allow_batches(state, &settings, &mut runner, NIGHT_KEY);
    let p = Pipeline { store: &state.store, runner: &runner, settings: &settings, entitlements: state.ent() };
    let rx = register_cancel(state, NIGHT_KEY);
    let _awake = awake::KeepAwake::start();
    let mut on_task = emitter(state);
    let night_emit = state.emit.clone();
    let mut on_night = move |ev: night::NightEvent| {
        night_emit("night-event", serde_json::to_value(&ev).unwrap_or_default());
    };
    let r = night::run(&p, &options, rx, &mut on_task, &mut on_night).await;
    unregister_cancel(state, NIGHT_KEY);
    if let Ok(report) = &r {
        if !report.cancelled {
            notify(state, "night_done", &report.items.len().to_string(), None, None);
        }
    }
    r.map_err(fail)
}

pub fn freelance_get(state: &AppState, project_id: String) -> CmdResult<Option<freelance::Profile>> {
    freelance::profile(&state.store, &project_id).map_err(fail)
}

pub fn freelance_save(state: &AppState, project_id: String, profile: freelance::Profile) -> CmdResult<freelance::Profile> {
    sync_pipeline(state, |p| freelance::save_profile(p, &project_id, &profile))
}

pub fn freelance_quote(state: &AppState, task_id: String) -> CmdResult<Option<freelance::ClientQuote>> {
    sync_pipeline(state, |p| freelance::quote_for_task(p, &task_id))
}

pub fn freelance_set_minutes(state: &AppState, task_id: String, minutes: u32) -> CmdResult<()> {
    sync_pipeline(state, |p| freelance::set_task_minutes(p, &task_id, minutes))
}

pub fn freelance_statement(state: &AppState, project_id: String, from: i64, to: i64) -> CmdResult<freelance::Statement> {
    sync_pipeline(state, |p| freelance::statement(p, &project_id, from, to))
}

/// Writes a demo GIF where the user chose in the save dialog. Only GIF data, only *.gif.
pub fn demo_save(_state: &AppState, path: String, data: Vec<u8>) -> CmdResult<()> {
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

/// A secret of the licence. A computer without a keychain (Linux without a desktop, over SSH) has
/// none: the same as no licence, not an error that takes features away.
fn licence_secret(secrets: &dyn SecretStore, name: &str) -> Option<Secret> {
    secrets.get(name).ok().flatten()
}

fn licence_status_of(store: &Store, secrets: &dyn SecretStore) -> Result<licence::Status, Error> {
    let has_key = licence_secret(secrets, licence::KEY_SECRET).is_some();
    // Early access: everything is free and the trial clock does not start, so a full 14-day
    // trial is still there when paid plans open.
    if product::EARLY_ACCESS {
        return Ok(licence::Status { plan: Plan::Pro, kind: None, until: None, days_left: None, trial_refused: false, has_key });
    }
    let key = verifying_key()?;
    let device = licence::device_id(store)?;
    let token = licence_secret(secrets, licence::TOKEN_SECRET);
    licence::status(store, token.as_ref().map(|t| t.expose()), has_key, &key, &device, now_secs())
}

fn current_plan(store: &Store, secrets: &dyn SecretStore) -> Plan {
    dev_plan_override().unwrap_or_else(|| licence_status_of(store, secrets).map(|s| s.plan).unwrap_or(Plan::Community))
}

#[derive(Serialize)]
pub struct LicenceView {
    pub status: licence::Status,
    /// Every Pro feature free, no licence network call (product::EARLY_ACCESS).
    pub early_access: bool,
    /// Anonymous hash of this computer, sent to the licence server.
    pub device: String,
    pub key_masked: Option<String>,
    pub api_base: &'static str,
    pub site_url: &'static str,
}

fn licence_view(state: &AppState) -> CmdResult<LicenceView> {
    let status = licence_status_of(&state.store, state.secrets.as_ref()).map_err(fail)?;
    let plan = dev_plan_override().unwrap_or(status.plan);
    *state.entitlements.lock().expect("lock") = Entitlements::new(plan);
    let key_masked = licence_secret(&*state.secrets, licence::KEY_SECRET).map(|k| licence::mask_key(k.expose()));
    Ok(LicenceView {
        status: licence::Status { plan, ..status },
        early_access: product::EARLY_ACCESS,
        device: licence::device_id(&state.store).map_err(fail)?,
        key_masked,
        api_base: product::API_BASE,
        site_url: product::SITE_URL,
    })
}

pub fn licence_get(state: &AppState) -> CmdResult<LicenceView> {
    licence_view(state)
}

/// Installs a token returned by the server (trial or activation). With `key`, the key is kept
/// in the keychain so the token can be refreshed later.
pub fn licence_install(state: &AppState, token: String, key: Option<String>) -> CmdResult<LicenceView> {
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
    licence_view(state)
}

/// What the interface needs to refresh the licence: the key (the user's own) and the device.
#[derive(Serialize)]
pub struct RefreshRequest {
    pub key: Option<String>,
    pub device: String,
    /// Expiry of the token in place, if any (refresh when it gets close).
    pub token_exp: Option<i64>,
}

pub fn licence_refresh_request(state: &AppState) -> CmdResult<RefreshRequest> {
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
pub fn licence_trial_refused(state: &AppState) -> CmdResult<LicenceView> {
    licence::refuse_trial(&state.store).map_err(fail)?;
    licence_view(state)
}

/// Removes the licence from this computer (after freeing the seat on the server, or when the
/// server says the key is no longer valid).
pub fn licence_forget(state: &AppState, keep_key: bool) -> CmdResult<LicenceView> {
    state.secrets.delete(licence::TOKEN_SECRET).map_err(fail)?;
    if !keep_key {
        state.secrets.delete(licence::KEY_SECRET).map_err(fail)?;
    }
    licence_view(state)
}

/// Applies the signed remote flags (kill switch of the subscription mode).
pub fn flags_apply(state: &AppState, token: String) -> CmdResult<bool> {
    let vk = verifying_key().map_err(fail)?;
    let f = licence::apply_flags(&state.store, &token, &vk, now_secs()).map_err(fail)?;
    Ok(f.subscription_mode)
}

// ---------- the list of commands ----------

/// A command takes its arguments by name, as the interface writes them (`projectId`).
fn arg<T: serde::de::DeserializeOwned>(args: &mut Value, name: &str) -> CmdResult<T> {
    let mut camel = String::new();
    let mut up = false;
    for c in name.chars() {
        match c {
            '_' => up = true,
            c if up => {
                camel.extend(c.to_uppercase());
                up = false;
            }
            c => camel.push(c),
        }
    }
    let v = args.get_mut(&camel).map(Value::take).unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| ErrorPayload { code: "invalid".into(), message: format!("{camel}: {e}") })
}

macro_rules! run {
    (wait $e:expr) => {
        $e.await
    };
    (now $e:expr) => {
        $e
    };
}

macro_rules! commands {
    ($($how:ident $name:ident($($a:ident),*);)*) => {
        /// Every command, by name.
        pub const COMMANDS: &[&str] = &[$(stringify!($name)),*];

        /// Runs a command by its name, with its arguments as JSON.
        pub async fn call(state: &AppState, command: &str, mut args: Value) -> CmdResult<Value> {
            let _ = &mut args;
            match command {
                $(stringify!($name) => {
                    let r = run!($how $name(state $(, arg(&mut args, stringify!($a))?)*))?;
                    serde_json::to_value(r).map_err(|e| fail(e.into()))
                })*
                _ => Err(fail(Error::NotFound(format!("command {command}")))),
            }
        }
    };
}

// `wait`: takes time (Claude Code, the network, a large folder); `now`: answers at once.
commands! {
    wait app_status();
    wait conversations_list(project_id);
    wait conversations_search(query);
    now conversation_meta_set(id, change);
    wait conversation_continue(project_id, id, request);
    wait conversation_restart(project_id, id, request);
    wait conversation_get(project_id, id);
    wait conversation_file(project_id, id, path, reveal);
    now claude_keep_days_set(days);
    now save_settings(settings);
    now set_api_key(key);
    now clear_api_key();
    wait start_login();
    now open_project(path);
    now new_project(name, folder);
    now new_projects_folder();
    now daily_share_anyway();
    now list_projects();
    wait claude_code_projects();
    now hide_project(project_id);
    now delete_project(project_id, folder);
    now forget_memory(project_id, key);
    now memory_view(project_id);
    now memory_forget(project_id, baguette_key, claude_file);
    wait task_start(project_id, request, deferred);
    wait task_plan(task_id, answers);
    now task_override(task_id, overrides);
    now task_edit_prompt(task_id, prompt);
    now task_get(task_id);
    now task_list(project_id);
    now spending();
    wait connectors_list(project_id);
    wait connector_add(project_id, name, url, scope);
    wait connector_remove(project_id, name);
    wait connector_sign_in(project_id, name);
    wait task_run(task_id);
    wait task_retry(task_id);
    wait task_resume(task_id);
    wait task_answer(task_id, answer);
    wait task_launch(task_id, index);
    now task_running(task_id);
    now running_projects();
    now running_tasks(project_id);
    now stop_project(project_id);
    wait task_verify(task_id);
    wait task_ask(project_id, question, deferred);
    wait task_follow_up(task_id, request);
    wait task_prepare_full(task_id);
    now task_cancel(key);
    now task_approve_command(task_id, command);
    now task_set_manual(task_id, criterion_id, passed);
    wait doctor_run();
    wait setup_run(tool, update);
    wait mcp_remove(name);
    wait timeline_list(project_id);
    wait timeline_restore(project_id, snapshot_id);
    now skill_scan(path);
    now skill_install(path, project_id);
    now skills_suggested(project_id);
    wait task_suggestions(task_id);
    wait skills_install_suggested(project_id, ids);
    wait skill_find(query);
    now skills_installed(project_id);
    now data_safety();
    now whats_new(who);
    now data_backup();
    now data_mirror_set(folder);
    now data_export(path);
    now data_import(path);
    now skill_remove(project_id, scope, name);
    wait skills_updates(project_id);
    wait skill_update(project_id, scope, name);
    now connectors_cached(project_id);
    wait skill_install_found(project_id, found);
    now task_screenshot(path);
    now batch_hurry(key);
    now night_get();
    now night_enqueue(task_id);
    now night_dequeue(task_id);
    now night_move(task_id, delta);
    wait night_start(options);
    now freelance_get(project_id);
    now freelance_save(project_id, profile);
    now freelance_quote(task_id);
    now freelance_set_minutes(task_id, minutes);
    now freelance_statement(project_id, from, to);
    now demo_save(path, data);
    now licence_get();
    now licence_install(token, key);
    now licence_refresh_request();
    now licence_trial_refused();
    now licence_forget(keep_key);
    now flags_apply(token);
    now waiting_get();
    now waiting_add(project_id, text, question, when, at);
    now waiting_remove(id);
    wait waiting_send_now(id);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoKeychain;
    impl SecretStore for NoKeychain {
        fn get(&self, _: &str) -> Result<Option<Secret>, Error> {
            Err(Error::Secret("no keychain".into()))
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), Error> {
            Err(Error::Secret("no keychain".into()))
        }
        fn delete(&self, _: &str) -> Result<(), Error> {
            Err(Error::Secret("no keychain".into()))
        }
    }

    fn app(dir: &Path) -> AppState {
        AppState::open(dir, Arc::new(secrets::MemoryStore::default()), Arc::new(|_, _| {}), Arc::new(|_| Ok(()))).unwrap()
    }

    #[test]
    fn a_task_cut_short_by_the_limit_is_put_in_the_waiting_line() {
        use baguette_core::claude::RateLimitInfo;
        let dir = tempfile::tempdir().unwrap();
        let s = app(&dir.path().join("data"));
        let p = new_project_in(&s, &dir.path().join("Documents"), "Site").unwrap().project;
        let until = now_secs() + 3_600;
        let mut t: TaskRecord = serde_json::from_value(serde_json::json!({
            "id": "t1", "project_id": p.id, "request": "Un site pour le club", "status": "failed",
            "mode": "subscription", "created_at": 0, "total_cost_usd": 0.0,
        }))
        .unwrap();
        let a = baguette_core::engine::task::Attempt {
            error: Some("rate_limit".into()),
            rate_limit: Some(RateLimitInfo { status: "rejected".into(), resets_at: Some(until), ..Default::default() }),
            ..Default::default()
        };
        t.attempts.push(a);
        resume_later(&s, None, &Ok(t.clone()));
        let w = usage::waiting(&s.store).unwrap();
        assert_eq!((w.len(), w[0].resume_task.as_deref(), w[0].window_end), (1, Some("t1"), Some(until)));
        assert_eq!(w[0].text, "Un site pour le club");
        // Not twice.
        resume_later(&s, None, &Ok(t.clone()));
        assert_eq!(usage::waiting(&s.store).unwrap().len(), 1);
        // Setting off: never.
        usage::remove_waiting(&s.store, &w[0].id).unwrap();
        let mut settings = s.store.load_settings().unwrap();
        settings.resume_after_limit = false;
        s.store.save_settings(&settings).unwrap();
        resume_later(&s, None, &Ok(t.clone()));
        assert!(usage::waiting(&s.store).unwrap().is_empty());
        // Another failure (not the limit): nothing to wait for.
        settings.resume_after_limit = true;
        s.store.save_settings(&settings).unwrap();
        t.attempts[0].error = Some("tests failed".into());
        t.attempts[0].rate_limit = None;
        resume_later(&s, None, &Ok(t.clone()));
        assert!(usage::waiting(&s.store).unwrap().is_empty());
        // The usual case: the limit ends the run with an error; the task is read back by its id.
        t.attempts[0].error = Some("rate_limit".into());
        t.attempts[0].rate_limit = Some(RateLimitInfo { status: "rejected".into(), resets_at: Some(until), ..Default::default() });
        s.store.put_task_json(&t.id, &t.project_id, "failed", 0, 0.0, &serde_json::to_string(&t).unwrap()).unwrap();
        resume_later(&s, Some("t1"), &Err(Error::Invalid("rate_limit".into())));
        assert_eq!(usage::waiting(&s.store).unwrap().len(), 1);
        // Without an id (a question), nothing to read back.
        resume_later(&s, None, &Err(Error::Invalid("rate_limit".into())));
        assert_eq!(usage::waiting(&s.store).unwrap().len(), 1);
    }

    #[test]
    fn a_project_shows_as_working_while_something_runs_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = app(&dir.path().join("data"));
        let p = new_project_in(&s, &dir.path().join("Documents"), "Site").unwrap().project;
        assert!(running_projects(&s).unwrap().is_empty());
        let _rx = register_cancel(&s, &format!("draft:{}", p.id));
        assert_eq!(running_projects(&s).unwrap(), vec![p.id.clone()]);
        unregister_cancel(&s, &format!("draft:{}", p.id));
        let t: TaskRecord = serde_json::from_value(serde_json::json!({
            "id": "t9", "project_id": p.id, "request": "x", "status": "running",
            "mode": "subscription", "created_at": 0, "total_cost_usd": 0.0,
        }))
        .unwrap();
        s.store.put_task_json("t9", &p.id, "running", 0, 0.0, &serde_json::to_string(&t).unwrap()).unwrap();
        let _rx = register_cancel(&s, "t9");
        assert_eq!(running_projects(&s).unwrap(), vec![p.id.clone()]);
        assert_eq!(running_tasks(&s, p.id.clone()).unwrap(), vec!["t9".to_string()]);
        assert!(running_tasks(&s, "other".into()).unwrap().is_empty());
        // Stop: the work is told to stop.
        assert_eq!(stop_project(&s, p.id.clone()).unwrap(), 1);
        assert!(*_rx.borrow());
        unregister_cancel(&s, "t9");
        assert!(running_projects(&s).unwrap().is_empty());
        assert_eq!(stop_project(&s, p.id.clone()).unwrap(), 0);
    }

    #[test]
    fn a_new_project_goes_in_the_folder_chosen_and_the_next_one_too() {
        let dir = tempfile::tempdir().unwrap();
        let s = app(&dir.path().join("data"));
        let there = dir.path().join("Mes jeux");
        let a = new_project(&s, "Quiz".into(), Some(there.display().to_string())).unwrap().project;
        assert_eq!(PathBuf::from(&a.path), there.join("Quiz"));
        assert_eq!(new_projects_folder(&s).unwrap(), there.display().to_string());
        let b = new_project(&s, "Quiz".into(), None).unwrap().project;
        assert_eq!(PathBuf::from(&b.path), there.join("Quiz 2"));
        assert!(new_project(&s, "X".into(), Some("relative/path".into())).is_err());
    }

    #[test]
    fn a_project_is_taken_out_and_its_folder_only_when_asked_and_safe() {
        let dir = tempfile::tempdir().unwrap();
        let s = app(&dir.path().join("data"));
        let base = dir.path().join("projects");
        let keep = new_project_in(&s, &base, "Keep").unwrap().project;
        std::fs::write(PathBuf::from(&keep.path).join("index.html"), "x").unwrap();
        // Out of Baguette only: the files stay.
        let left = delete_project(&s, keep.id.clone(), false).unwrap();
        assert!(left.iter().all(|p| p.id != keep.id));
        assert!(PathBuf::from(&keep.path).join("index.html").exists());
        // Work running in it: the folder is not touched.
        let busy = new_project_in(&s, &base, "Busy").unwrap().project;
        register_cancel(&s, &format!("ask:{}", busy.id));
        assert_eq!(delete_project(&s, busy.id.clone(), true).unwrap_err().code, "project_busy");
        assert!(PathBuf::from(&busy.path).is_dir());
        unregister_cancel(&s, &format!("ask:{}", busy.id));
        // A folder that holds Baguette's data, or a drive: never.
        let data = s.store.upsert_project(&dir.path().join("data")).unwrap();
        assert_eq!(delete_project(&s, data.id, true).unwrap_err().code, "folder_protected");
        assert!(protected_folder(&s, Path::new(if cfg!(windows) { "C:\\" } else { "/" })));
        assert!(!protected_folder(&s, &PathBuf::from(&busy.path)));
    }

    #[test]
    fn a_new_project_is_made_in_one_click_and_never_reuses_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let s = app(&dir.path().join("data"));
        let base = dir.path().join("Documents").join("Baguette");
        let first = new_project_in(&s, &base, "New project").unwrap();
        assert_eq!(PathBuf::from(&first.project.path), base.join("New project"));
        // The name is taken, even by a folder that is not a project: the next number.
        std::fs::create_dir(base.join("New project 2")).unwrap();
        std::fs::write(base.join("New project 2").join("mine.txt"), "x").unwrap();
        let next = new_project_in(&s, &base, "New project").unwrap();
        assert_eq!(PathBuf::from(&next.project.path), base.join("New project 3"));
        assert_eq!(std::fs::read_to_string(base.join("New project 2").join("mine.txt")).unwrap(), "x");
        // What a folder name cannot hold is left out.
        let odd = new_project_in(&s, &base, " a/b:c? ").unwrap();
        assert_eq!(PathBuf::from(&odd.project.path), base.join("abc"));
        assert_eq!(new_project_in(&s, &base, "...").unwrap().project.path, base.join("Project").display().to_string());
        // All are in Baguette's list.
        assert_eq!(list_projects(&s).unwrap().len(), 4);
    }

    #[test]
    fn what_is_new_is_told_once_after_an_update_and_never_to_a_newcomer() {
        let dir = tempfile::tempdir().unwrap();
        let s = app(dir.path());
        // A newcomer: nothing to tell, now or later in this version.
        assert!(!whats_new(&s, "window".into()).unwrap());
        assert!(!whats_new(&s, "window".into()).unwrap());
        // Someone who used an older version: told once, in the window and in the terminal.
        s.store.set_value("whats_new.window", "0.0.1").unwrap();
        assert!(whats_new(&s, "window".into()).unwrap());
        assert!(!whats_new(&s, "window".into()).unwrap());
        let mut settings = s.store.load_settings().unwrap();
        settings.onboarded = true;
        s.store.save_settings(&settings).unwrap();
        assert!(whats_new(&s, "terminal".into()).unwrap(), "used before this version came");
        assert!(!whats_new(&s, "terminal".into()).unwrap());
        assert!(whats_new(&s, "elsewhere".into()).is_err());
    }

    #[test]
    fn a_second_folder_gets_the_copies_and_can_be_forgotten() {
        let (dir, usb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let s = app(dir.path());
        assert!(data_mirror_set(&s, Some(usb.path().join("missing").to_string_lossy().to_string())).is_err());
        let d = data_mirror_set(&s, Some(usb.path().to_string_lossy().to_string())).unwrap();
        assert_eq!(d.mirrored.len(), 1);
        assert_eq!(d.mirror_error, None);
        let d = data_mirror_set(&s, None).unwrap();
        assert_eq!(d.mirror_folder, None);
        assert_eq!(baguette_core::safekeep::mirrored(usb.path()).len(), 1, "copies already made stay");
    }

    #[test]
    fn a_computer_without_a_keychain_keeps_every_feature() {
        let store = Store::open_in_memory().unwrap();
        let with = licence_status_of(&store, &secrets::MemoryStore::default()).unwrap();
        let without = licence_status_of(&store, &NoKeychain).unwrap();
        assert_eq!(without.plan, with.plan);
        assert_ne!(without.plan, Plan::Community);
        assert!(!without.has_key);
    }
}
