//! Local SQLite database: settings, projects, grill memory, tasks, spending ledger,
//! quote calibration and learned model aliases. Nothing secret is stored here.

use crate::budget::Spent;
use crate::redact::redact;
use crate::settings::Settings;
use crate::{Error, Result};
use chrono::{Datelike, Local};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

pub fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub path: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub key: String,
    pub question: String,
    pub answer: String,
}

pub struct Store {
    conn: Mutex<Connection>,
    /// The database file (None in memory): opened again when SQLite reads it wrong.
    path: Option<std::path::PathBuf>,
    /// Folder holding the database (snapshots live next to it). None for in-memory stores.
    data_dir: Option<std::path::PathBuf>,
    /// What happened at the opening: the day of the copy put back, an import put in place.
    opened: Opened,
}

/// What the opening of the database did on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// The database could not be read: this day's copy took its place (the old one moved aside).
    pub restored_from: Option<String>,
    /// A database chosen to import took the place of this one (the old one moved aside).
    pub imported: bool,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, path TEXT UNIQUE NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS memory (project_id TEXT NOT NULL, key TEXT NOT NULL, question TEXT NOT NULL, answer TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (project_id, key));
CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL, cost_usd REAL NOT NULL DEFAULT 0, data TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS tasks_by_project ON tasks (project_id, created_at);
CREATE TABLE IF NOT EXISTS ledger (id INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT, at INTEGER NOT NULL, day TEXT NOT NULL, month TEXT NOT NULL, usd REAL NOT NULL, mode TEXT NOT NULL, kind TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS ledger_by_day ON ledger (day);
CREATE INDEX IF NOT EXISTS ledger_by_month ON ledger (month);
CREATE TABLE IF NOT EXISTS calibration (id INTEGER PRIMARY KEY AUTOINCREMENT, size TEXT NOT NULL, ratio REAL NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS model_aliases (alias TEXT PRIMARY KEY, model TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS hidden_projects (project_id TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS leases (key TEXT PRIMARY KEY, owner TEXT NOT NULL, until INTEGER NOT NULL);
"#;

/// How a folder is compared and stored: forward slashes, no trailing slash, lower case on Windows.
pub fn normalize_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// The folder as it is written on the disk ("C:\Users\Me\My Site"), shown to the user and given to
/// Claude Code; the database keeps the compared form (lower case on Windows). Only the case comes
/// from the disk: when a link would lead to another folder, the stored form stays.
fn on_disk(stored: &str) -> String {
    if !cfg!(windows) {
        return stored.to_string();
    }
    let Ok(real) = std::fs::canonicalize(stored) else { return stored.to_string() };
    let real = real.to_string_lossy();
    let real = real.strip_prefix(r"\\?\").unwrap_or(&real);
    if normalize_path(Path::new(real)) == normalize_path(Path::new(stored)) {
        real.to_string()
    } else {
        stored.to_string()
    }
}

fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let stored: String = r.get(1)?;
    Ok(Project { id: r.get(0)?, path: on_disk(&stored), name: r.get(2)?, created_at: r.get(3)? })
}

/// Settings key of the last spending alert ("2026-12:20.0000": month and amount).
const SPEND_ALERT: &str = "spend_alert.sent";
/// Settings key of the names of the person's connectors (a JSON list).
const CONNECTOR_NAMES: &str = "connectors.names";

/// One line of the spending view: a month, a project, a model or a step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpendLine {
    /// "2026-12", the project's name, the model ("claude-opus-5-5") or the step ("work",
    /// "prepare", "review"). Empty: not known (older lines, a request without a project).
    pub key: String,
    pub usd: f64,
    /// Requests that spent something there.
    pub tasks: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spending {
    pub month: String,
    pub today_usd: f64,
    pub month_usd: f64,
    pub months: Vec<SpendLine>,
    pub by_project: Vec<SpendLine>,
    pub by_model: Vec<SpendLine>,
    pub by_step: Vec<SpendLine>,
}

/// Store key of why the last copy to the second folder failed (empty: it worked).
const MIRROR_ERROR: &str = "backup.mirror_error";

/// Settings key of the calibration read from the Claude Code history.
const HISTORY_CALIBRATION: &str = "calibration.history";

fn is_corrupt(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::DatabaseCorrupt || f.code == rusqlite::ErrorCode::NotADatabase)
}

/// SQLite says the file is broken (not merely busy, held by another program or out of reach).
fn unreadable(conn: &Result<Connection>) -> bool {
    match conn {
        Err(Error::Db(e)) => is_corrupt(e),
        Err(_) => false,
        Ok(c) => match c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)) {
            Ok(s) => s != "ok",
            Err(e) => is_corrupt(&e),
        },
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut opened = Opened::default();
        let mut notes = Vec::new();
        // Baguette brought from another computer, chosen before the last close.
        match crate::safekeep::apply_import(path, &dir) {
            Ok(done) => opened.imported = done,
            Err(e) => notes.push(format!("import not put in place: {e}")),
        }
        let mut conn = Self::connect(path);
        if unreadable(&conn) {
            // Read once more on a new connection (a stale view is not a broken file), then the last
            // good copy is put back.
            drop(conn);
            conn = Self::connect(path);
            if unreadable(&conn) {
                drop(conn);
                match crate::safekeep::restore(path, &dir) {
                    Ok(Some(day)) => {
                        notes.push(format!("database unreadable: moved aside, copy of {day} put back"));
                        opened.restored_from = Some(day);
                    }
                    Ok(None) => notes.push("database unreadable and no good copy".into()),
                    Err(e) => notes.push(format!("database unreadable, copy not put back: {e}")),
                }
                conn = Self::connect(path);
            }
        }
        let mut store = Self::init(conn?, Some(dir), Some(path.to_path_buf()))?;
        store.opened = opened;
        for n in notes {
            store.note(&n);
        }
        // After an import, today's copy is of the data now in use.
        let imported = store.opened.imported;
        if let Err(e) = store.backup(imported) {
            store.note(&format!("daily copy not made: {e}"));
        }
        store.mirror_backup(imported);
        Ok(store)
    }

    /// The newest copy also goes to the second folder chosen in the settings (if any). A failure
    /// (a USB key not plugged in) is kept, shown in Settings, and stops nothing.
    pub fn mirror_backup(&self, force: bool) {
        let (Some(dir), Ok(settings)) = (self.data_dir.as_deref(), self.load_settings()) else { return };
        let Some(folder) = settings.backup_folder.filter(|f| !f.trim().is_empty()) else { return };
        match crate::safekeep::mirror(dir, Path::new(&folder), force) {
            Ok(_) => {
                let _ = self.set_value(MIRROR_ERROR, "");
            }
            Err(e) => {
                let said = format!("copy to {folder} not made: {e}");
                if self.get_value(MIRROR_ERROR).ok().flatten().as_deref() != Some(said.as_str()) {
                    self.note(&said);
                }
                let _ = self.set_value(MIRROR_ERROR, &said);
            }
        }
    }

    /// Why the last copy to the second folder failed (None: it worked, or there is none).
    pub fn mirror_error(&self) -> Option<String> {
        self.get_value(MIRROR_ERROR).ok().flatten().filter(|e| !e.is_empty())
    }

    /// Today's copy of the database (`force`: made again even if there is one). False: none needed.
    pub fn backup(&self, force: bool) -> Result<bool> {
        let Some(dir) = self.data_dir.clone() else { return Ok(false) };
        let day = Local::now().format("%Y-%m-%d").to_string();
        let conn = self.conn.lock().map_err(|_| Error::Invalid("database lock poisoned".into()))?;
        crate::safekeep::daily(&conn, &dir, &day, force)
    }

    /// The daily copies, newest first.
    pub fn backups(&self) -> Vec<crate::safekeep::Backup> {
        self.data_dir.as_deref().map(crate::safekeep::list).unwrap_or_default()
    }

    /// What the opening did on its own (a copy put back, an import put in place).
    pub fn opened(&self) -> &Opened {
        &self.opened
    }

    /// A whole copy of the database in one file, to carry Baguette to another computer.
    pub fn export_to(&self, to: &Path) -> Result<()> {
        let conn = self.conn.lock().map_err(|_| Error::Invalid("database lock poisoned".into()))?;
        crate::safekeep::copy_to(&conn, to)
    }

    /// Checks an exported file and keeps it to take this database's place at the next start.
    pub fn stage_import(&self, from: &Path) -> Result<()> {
        let dir = self.data_dir.as_deref().ok_or_else(|| Error::Invalid("no data folder".into()))?;
        crate::safekeep::stage_import(from, dir)
    }

    /// The lines of `errors.log`, oldest first: (seconds since 1970, text).
    pub fn error_log(&self) -> Vec<(i64, String)> {
        let Some(path) = self.data_path("errors.log") else { return Vec::new() };
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (at, text) = l.split_once(' ')?;
                Some((at.parse().ok()?, text.to_string()))
            })
            .collect()
    }

    fn connect(path: &Path) -> Result<Connection> {
        let conn = Connection::open(path)?;
        // The window, the terminal, an instance closing for an update or an antivirus reading the
        // file may hold it a moment: wait for it (longer than the library's 5 seconds).
        conn.busy_timeout(std::time::Duration::from_secs(8))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Ok(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None, None)
    }

    fn init(conn: Connection, data_dir: Option<std::path::PathBuf>, path: Option<std::path::PathBuf>) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        // The model of each spending, added in 0.1.26: older lines have none.
        let has_model = conn.prepare("SELECT 1 FROM pragma_table_info('ledger') WHERE name = 'model'")?.exists([])?;
        if !has_model {
            conn.execute_batch("ALTER TABLE ledger ADD COLUMN model TEXT")?;
        }
        Ok(Store { conn: Mutex::new(conn), path, data_dir, opened: Opened::default() })
    }

    /// A line in `errors.log`, next to the database (last 100 lines), for a report.
    pub fn note(&self, what: &str) {
        let Some(path) = self.data_path("errors.log") else { return };
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut lines: Vec<String> = old.lines().map(str::to_string).collect();
        lines.push(format!("{at} {}", what.replace('\n', " ")));
        let keep = lines.len().saturating_sub(100);
        let _ = std::fs::write(&path, lines[keep..].join("\n") + "\n");
    }

    /// Where timeline snapshots are kept (None for in-memory stores: no timeline).
    pub fn snapshots_dir(&self) -> Option<std::path::PathBuf> {
        self.data_path("snapshots")
    }

    /// A sub-folder of the app data folder (None for in-memory stores).
    pub fn data_path(&self, name: &str) -> Option<std::path::PathBuf> {
        self.data_dir.as_ref().map(|d| d.join(name))
    }

    fn with<T>(&self, f: impl Fn(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().map_err(|_| Error::Invalid("database lock poisoned".into()))?;
        match f(&conn) {
            // "database disk image is malformed" while the file itself is sound (its check says ok):
            // this connection read a stale view of it. A new connection reads it again, once.
            Err(e) if is_corrupt(&e) => match self.path.as_deref().map(Self::connect) {
                Some(Ok(fresh)) => {
                    self.note(&format!("database read again after: {e}"));
                    *conn = fresh;
                    Ok(f(&conn)?)
                }
                _ => Err(e.into()),
            },
            r => Ok(r?),
        }
    }

    // ---------- one program at a time ----------

    /// Takes (or renews) the right to do something that only one program may do at a time, until
    /// `now + secs`. False when another program has it.
    pub fn lease(&self, key: &str, owner: &str, now: i64, secs: i64) -> Result<bool> {
        let n = self.with(|c| {
            c.execute(
                "INSERT INTO leases (key, owner, until) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET owner = excluded.owner, until = excluded.until WHERE leases.owner = ?2 OR leases.until <= ?4",
                params![key, owner, now + secs, now],
            )
        })?;
        Ok(n > 0)
    }

    pub fn release(&self, key: &str, owner: &str) -> Result<()> {
        self.with(|c| c.execute("DELETE FROM leases WHERE key = ?1 AND owner = ?2", params![key, owner]))?;
        Ok(())
    }

    /// Some program has it right now.
    pub fn leased(&self, key: &str, now: i64) -> Result<bool> {
        self.with(|c| c.query_row("SELECT COUNT(*) FROM leases WHERE key = ?1 AND until > ?2", params![key, now], |r| r.get::<_, i64>(0))).map(|n| n > 0)
    }

    // ---------- settings ----------

    pub fn load_settings(&self) -> Result<Settings> {
        let raw: Option<String> = self.with(|c| {
            c.query_row("SELECT value FROM settings WHERE key = 'settings'", [], |r| r.get(0)).optional()
        })?;
        Ok(raw.and_then(|r| serde_json::from_str::<Settings>(&r).ok()).unwrap_or_default().normalized())
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let json = serde_json::to_string(&s.clone().normalized())?;
        self.with(|c| {
            c.execute(
                "INSERT INTO settings (key, value) VALUES ('settings', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![json],
            )
        })?;
        Ok(())
    }

    pub fn get_value(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| c.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional())
    }

    pub fn set_value(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
        })?;
        Ok(())
    }

    // ---------- projects ----------

    pub fn upsert_project(&self, path: &Path) -> Result<Project> {
        let norm = normalize_path(path);
        if let Some(p) = self.project_by_path(&norm)? {
            // Opened again: back in the list.
            self.with(|c| c.execute("DELETE FROM hidden_projects WHERE project_id = ?1", params![p.id]))?;
            return Ok(p);
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| norm.clone());
        let p = Project { id: uuid::Uuid::new_v4().to_string(), path: path.to_string_lossy().into_owned(), name, created_at: now_ts() };
        self.with(|c| {
            c.execute(
                "INSERT INTO projects (id, path, name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![p.id, norm, p.name, p.created_at],
            )
        })?;
        Ok(p)
    }

    fn project_by_path(&self, norm: &str) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row("SELECT id, path, name, created_at FROM projects WHERE path = ?1", params![norm], project_row)
            .optional()
        })
    }

    pub fn get_project(&self, id: &str) -> Result<Project> {
        self.with(|c| {
            c.query_row("SELECT id, path, name, created_at FROM projects WHERE id = ?1", params![id], project_row)
            .optional()
        })?
        .ok_or_else(|| Error::NotFound(format!("project {id}")))
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT id, path, name, created_at FROM projects WHERE id NOT IN (SELECT project_id FROM hidden_projects) ORDER BY created_at DESC",
            )?;
            let rows = st.query_map([], project_row)?;
            rows.collect()
        })
    }

    /// Takes a project out of the list. Nothing is deleted: not its folder, not its tasks, not
    /// what was spent. Opening the folder again brings it back.
    pub fn hide_project(&self, id: &str) -> Result<()> {
        self.get_project(id)?;
        self.with(|c| c.execute("INSERT OR REPLACE INTO hidden_projects (project_id, at) VALUES (?1, ?2)", params![id, now_ts()]))?;
        Ok(())
    }

    // ---------- grill memory ----------

    pub fn remember(&self, project_id: &str, key: &str, question: &str, answer: &str) -> Result<()> {
        let key = crate::engine::grill::normalize_key(key);
        if key.is_empty() {
            return Ok(());
        }
        let (q, a) = (redact(question).into_owned(), redact(answer).into_owned());
        self.with(|c| {
            c.execute(
                "INSERT INTO memory (project_id, key, question, answer, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(project_id, key) DO UPDATE SET question = excluded.question, answer = excluded.answer, updated_at = excluded.updated_at",
                params![project_id, key, q, a, now_ts()],
            )
        })?;
        Ok(())
    }

    pub fn memory(&self, project_id: &str) -> Result<Vec<MemoryItem>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT key, question, answer FROM memory WHERE project_id = ?1 ORDER BY updated_at, rowid")?;
            let rows = st.query_map(params![project_id], |r| Ok(MemoryItem { key: r.get(0)?, question: r.get(1)?, answer: r.get(2)? }))?;
            rows.collect()
        })
    }

    pub fn forget(&self, project_id: &str, key: &str) -> Result<()> {
        self.with(|c| c.execute("DELETE FROM memory WHERE project_id = ?1 AND key = ?2", params![project_id, key]))?;
        Ok(())
    }

    // ---------- tasks (stored as JSON documents) ----------

    pub fn put_task_json(&self, id: &str, project_id: &str, status: &str, created_at: i64, cost_usd: f64, data: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO tasks (id, project_id, status, created_at, cost_usd, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET status = excluded.status, cost_usd = excluded.cost_usd, data = excluded.data",
                params![id, project_id, status, created_at, cost_usd, data],
            )
        })?;
        Ok(())
    }

    pub fn task_json(&self, id: &str) -> Result<String> {
        self.with(|c| c.query_row("SELECT data FROM tasks WHERE id = ?1", params![id], |r| r.get(0)).optional())?
            .ok_or_else(|| Error::NotFound(format!("task {id}")))
    }

    pub fn list_task_json(&self, project_id: Option<&str>, limit: u32) -> Result<Vec<String>> {
        self.with(|c| match project_id {
            Some(p) => {
                let mut st = c.prepare("SELECT data FROM tasks WHERE project_id = ?1 ORDER BY created_at DESC LIMIT ?2")?;
                let rows = st.query_map(params![p, limit], |r| r.get(0))?;
                rows.collect()
            }
            None => {
                let mut st = c.prepare("SELECT data FROM tasks ORDER BY created_at DESC LIMIT ?1")?;
                let rows = st.query_map(params![limit], |r| r.get(0))?;
                rows.collect()
            }
        })
    }

    // ---------- spending ledger ----------

    pub fn add_spend(&self, task_id: Option<&str>, usd: f64, mode: &str, kind: &str, model: Option<&str>) -> Result<()> {
        if !(usd.is_finite() && usd > 0.0) {
            return Ok(());
        }
        let now = Local::now();
        let (day, month) = (now.format("%Y-%m-%d").to_string(), now.format("%Y-%m").to_string());
        self.with(|c| {
            c.execute(
                "INSERT INTO ledger (task_id, at, day, month, usd, mode, kind, model) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![task_id, now_ts(), day, month, usd, mode, kind, model.filter(|m| !m.is_empty())],
            )
        })?;
        Ok(())
    }

    pub fn spent(&self) -> Result<Spent> {
        let now = Local::now();
        let (day, month) = (now.format("%Y-%m-%d").to_string(), now.format("%Y-%m").to_string());
        self.with(|c| {
            let today: f64 = c.query_row("SELECT COALESCE(SUM(usd), 0) FROM ledger WHERE day = ?1", params![day], |r| r.get(0))?;
            let month: f64 = c.query_row("SELECT COALESCE(SUM(usd), 0) FROM ledger WHERE month = ?1", params![month], |r| r.get(0))?;
            Ok(Spent { today_usd: today, month_usd: month })
        })
    }

    /// Where the money went: the last `months` months (oldest first, empty months included), and
    /// this month by project, by model and by step.
    pub fn spending(&self, months: u32) -> Result<Spending> {
        let now = Local::now();
        let month = now.format("%Y-%m").to_string();
        let spent = self.spent()?;
        let lines = |c: &Connection, sql: &str| -> rusqlite::Result<Vec<SpendLine>> {
            let mut st = c.prepare(sql)?;
            let rows = st.query_map(params![month], |r| Ok(SpendLine { key: r.get(0)?, usd: r.get(1)?, tasks: r.get(2)? }))?;
            rows.collect()
        };
        let (by_project, by_model, by_step, past) = self.with(|c| {
            let by_project = lines(
                c,
                "SELECT COALESCE(p.name, ''), SUM(l.usd), COUNT(DISTINCT l.task_id) FROM ledger l LEFT JOIN tasks t ON t.id = l.task_id \
                 LEFT JOIN projects p ON p.id = t.project_id WHERE l.month = ?1 GROUP BY p.id ORDER BY 2 DESC",
            )?;
            let by_model = lines(c, "SELECT COALESCE(model, ''), SUM(usd), COUNT(DISTINCT task_id) FROM ledger WHERE month = ?1 GROUP BY 1 ORDER BY 2 DESC")?;
            let by_step = lines(
                c,
                "SELECT CASE WHEN kind IN ('grill', 'brief') THEN 'prepare' WHEN kind = 'verify' THEN 'review' ELSE 'work' END, \
                 SUM(usd), COUNT(DISTINCT task_id) FROM ledger WHERE month = ?1 GROUP BY 1 ORDER BY 2 DESC",
            )?;
            let mut st = c.prepare("SELECT month, SUM(usd), COUNT(DISTINCT task_id) FROM ledger GROUP BY month")?;
            let past: Vec<SpendLine> = st.query_map([], |r| Ok(SpendLine { key: r.get(0)?, usd: r.get(1)?, tasks: r.get(2)? }))?.collect::<rusqlite::Result<_>>()?;
            Ok((by_project, by_model, by_step, past))
        })?;
        // The last months, each one even without spending.
        let mut keys = Vec::new();
        let mut d = now.date_naive().with_day(1).unwrap_or(now.date_naive());
        for _ in 0..months.max(1) {
            keys.push(d.format("%Y-%m").to_string());
            d = d.pred_opt().and_then(|p| p.with_day(1)).unwrap_or(d);
        }
        keys.reverse();
        let months = keys
            .into_iter()
            .map(|k| past.iter().find(|l| l.key == k).cloned().unwrap_or(SpendLine { key: k, usd: 0.0, tasks: 0 }))
            .collect();
        Ok(Spending { month, today_usd: spent.today_usd, month_usd: spent.month_usd, months, by_project, by_model, by_step })
    }

    /// The month's spending has reached the alert amount and nobody was told yet this month (or
    /// the amount changed since): returns what was spent, once.
    pub fn spend_alert_due(&self, alert_usd: Option<f64>) -> Result<Option<f64>> {
        let Some(alert) = alert_usd.filter(|a| a.is_finite() && *a > 0.0) else { return Ok(None) };
        let spent = self.spent()?.month_usd;
        if spent < alert {
            return Ok(None);
        }
        let mark = format!("{}:{alert:.4}", Local::now().format("%Y-%m"));
        if self.get_value(SPEND_ALERT)?.as_deref() == Some(mark.as_str()) {
            return Ok(None);
        }
        self.set_value(SPEND_ALERT, &mark)?;
        Ok(Some(spent))
    }

    /// The names of the person's connectors, as last listed (see `claude::mcp`).
    pub fn connector_names(&self) -> Vec<String> {
        self.get_value(CONNECTOR_NAMES).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
    }

    pub fn set_connector_names(&self, names: &[String]) -> Result<()> {
        self.set_value(CONNECTOR_NAMES, &serde_json::to_string(names)?)
    }

    /// Per-task totals of one ledger kind (grill, brief, verify...), most recent first.
    pub fn recent_kind_costs(&self, kind: &str, limit: u32) -> Result<Vec<f64>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT SUM(usd) FROM ledger WHERE kind = ?1 AND task_id IS NOT NULL GROUP BY task_id ORDER BY MAX(id) DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![kind, limit], |r| r.get(0))?;
            rows.collect()
        })
    }

    // ---------- quote calibration ----------

    pub fn add_calibration(&self, size: &str, ratio: f64) -> Result<()> {
        if !(ratio.is_finite() && ratio > 0.0 && ratio < 100.0) {
            return Ok(());
        }
        self.with(|c| c.execute("INSERT INTO calibration (size, ratio, at) VALUES (?1, ?2, ?3)", params![size, ratio, now_ts()]))?;
        Ok(())
    }

    /// What the person's Claude Code history says (see `conversations::history_calibration`).
    pub fn set_history_calibration(&self, ratios: &[f64]) -> Result<()> {
        self.set_value(HISTORY_CALIBRATION, &serde_json::to_string(ratios).unwrap_or_else(|_| "[]".into()))
    }

    pub fn history_calibration(&self) -> Vec<f64> {
        self.get_value(HISTORY_CALIBRATION).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
    }

    /// Last 20 ratios for this size, or for all sizes when there are fewer than 3.
    pub fn calibration(&self, size: &str) -> Result<Vec<f64>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT ratio FROM calibration WHERE size = ?1 ORDER BY id DESC LIMIT 20")?;
            let same: Vec<f64> = st.query_map(params![size], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            if same.len() >= 3 {
                return Ok(same);
            }
            let mut st = c.prepare("SELECT ratio FROM calibration ORDER BY id DESC LIMIT 20")?;
            let all: Vec<f64> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(all)
        })
    }

    // ---------- model aliases learned from the CLI ----------

    pub fn learn_alias(&self, alias: &str, model: &str) -> Result<()> {
        if alias.is_empty() || model.is_empty() || alias == model {
            return Ok(());
        }
        self.with(|c| {
            c.execute(
                "INSERT INTO model_aliases (alias, model, at) VALUES (?1, ?2, ?3) ON CONFLICT(alias) DO UPDATE SET model = excluded.model, at = excluded.at",
                params![alias, model, now_ts()],
            )
        })?;
        Ok(())
    }

    // ---------- price scale learned from the CLI ----------

    /// Remembers how the CLI's own cost compares with the app's estimate for a finished run.
    pub fn learn_price_scale(&self, model: &str, cli_usd: f64, estimated_usd: f64) -> Result<()> {
        let ratio = cli_usd / estimated_usd;
        if model.is_empty() || !ratio.is_finite() || !(0.2..=5.0).contains(&ratio) {
            return Ok(());
        }
        self.set_value(&format!("price_scale:{model}"), &ratio.to_string())
    }

    /// What to multiply the app's estimates by to speak the CLI's prices (1 until a run taught it).
    pub fn price_scale(&self, model: &str) -> f64 {
        self.get_value(&format!("price_scale:{model}")).ok().flatten().and_then(|v| v.parse::<f64>().ok()).filter(|r| (0.2..=5.0).contains(r)).unwrap_or(1.0)
    }

    /// The model Claude Code really ran for an alias, once seen.
    pub fn learned_model(&self, alias: &str) -> Option<String> {
        self.with(|c| c.query_row("SELECT model FROM model_aliases WHERE alias = ?1", params![alias], |r| r.get(0)).optional()).ok().flatten()
    }

    /// Model id behind an alias for pricing: learned value, else the documented default.
    pub fn resolve_model(&self, alias_or_id: &str) -> String {
        self.learned_model(alias_or_id)
            .or_else(|| crate::pricing::default_alias_target(alias_or_id).map(str::to_string))
            .unwrap_or_else(|| alias_or_id.to_string())
    }

    /// The installed Claude Code version, as last read by the app.
    pub fn claude_version(&self) -> Option<(u32, u32, u32)> {
        self.get_value("claude.version").ok().flatten().as_deref().and_then(crate::claude::auth::parse_semver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip() {
        let st = Store::open_in_memory().unwrap();
        assert_eq!(st.load_settings().unwrap(), Settings::default());
        let mut s = Settings::default();
        s.language = "ja".into();
        st.save_settings(&s).unwrap();
        assert_eq!(st.load_settings().unwrap().language, "ja");
    }

    #[test]
    fn projects_are_unique_by_path() {
        let st = Store::open_in_memory().unwrap();
        let a = st.upsert_project(Path::new("/tmp/My App")).unwrap();
        let b = st.upsert_project(Path::new("/tmp/My App/")).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(a.name, "My App");
        assert_eq!(st.list_projects().unwrap().len(), 1);
    }

    #[test]
    fn projects_show_the_folder_as_written_on_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        // The long spelling of the temporary folder (Windows test machines use a short one).
        let base = std::fs::canonicalize(tmp.path()).unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let dir = Path::new(&base).join("My Site");
        std::fs::create_dir_all(&dir).unwrap();
        let st = Store::open_in_memory().unwrap();
        // Opened once with another case (Windows does not mind): one project, shown as on the disk.
        let typed = if cfg!(windows) { std::path::PathBuf::from(dir.to_string_lossy().to_lowercase()) } else { dir.clone() };
        let p = st.upsert_project(&typed).unwrap();
        let listed = &st.list_projects().unwrap()[0];
        assert!(listed.path.ends_with("My Site"), "{}", listed.path);
        assert_eq!(normalize_path(Path::new(&listed.path)), normalize_path(&dir));
        assert_eq!(st.get_project(&p.id).unwrap().path, listed.path);
        assert_eq!(st.upsert_project(Path::new(&listed.path)).unwrap().id, p.id, "opening it again from the list finds it");
        // A folder that is gone keeps its stored form.
        let gone = st.upsert_project(&tmp.path().join("Gone")).unwrap();
        std::fs::remove_dir_all(tmp.path().join("Gone")).ok();
        assert_eq!(normalize_path(Path::new(&st.get_project(&gone.id).unwrap().path)), normalize_path(&tmp.path().join("Gone")));
    }

    #[test]
    fn a_hidden_project_keeps_everything_and_comes_back_when_opened() {
        let st = Store::open_in_memory().unwrap();
        let a = st.upsert_project(Path::new("/tmp/site")).unwrap();
        let b = st.upsert_project(Path::new("/tmp/game")).unwrap();
        st.remember(&a.id, "style", "Which style?", "Minimal").unwrap();
        st.hide_project(&a.id).unwrap();
        assert_eq!(st.list_projects().unwrap().iter().map(|p| p.id.clone()).collect::<Vec<_>>(), vec![b.id.clone()]);
        assert_eq!(st.get_project(&a.id).unwrap().id, a.id, "still known (night tasks, history)");
        assert!(matches!(st.hide_project("no-such-project"), Err(Error::NotFound(_))));
        let again = st.upsert_project(Path::new("/tmp/site")).unwrap();
        assert_eq!(again.id, a.id, "same project, same memory");
        assert_eq!(st.memory(&a.id).unwrap().len(), 1);
        assert_eq!(st.list_projects().unwrap().len(), 2);
    }

    #[test]
    fn memory_never_duplicates_and_redacts() {
        let st = Store::open_in_memory().unwrap();
        st.remember("p", "Visual Style", "Which style?", "Minimal").unwrap();
        st.remember("p", "visual_style", "Which style?", "Colorful").unwrap();
        st.remember("p", "api", "Key?", "sk-ant-api03-abcdefghijklmnopqrstuvwxyz").unwrap();
        let m = st.memory("p").unwrap();
        assert_eq!(m.len(), 2);
        let get = |k: &str| m.iter().find(|x| x.key == k).unwrap().answer.clone();
        assert_eq!(get("visual_style"), "Colorful");
        assert!(!get("api").contains("sk-ant"));
    }

    #[test]
    fn ledger_sums() {
        let st = Store::open_in_memory().unwrap();
        st.add_spend(Some("t"), 0.5, "api_key", "run", Some("claude-opus-5-5")).unwrap();
        st.add_spend(None, 0.25, "api_key", "grill", None).unwrap();
        st.add_spend(None, -3.0, "api_key", "bogus", None).unwrap();
        let s = st.spent().unwrap();
        assert!((s.today_usd - 0.75).abs() < 1e-9);
        assert!((s.month_usd - 0.75).abs() < 1e-9);
    }

    #[test]
    fn spending_by_month_project_model_and_step() {
        let dir = tempfile::tempdir().unwrap();
        let st = Store::open_in_memory().unwrap();
        let p = st.upsert_project(dir.path()).unwrap();
        st.put_task_json("t1", &p.id, "done", 0, 0.0, "{}").unwrap();
        st.add_spend(Some("t1"), 1.0, "api_key", "run", Some("claude-opus-5-5")).unwrap();
        st.add_spend(Some("t1"), 0.1, "api_key", "brief", Some("claude-haiku-5-5")).unwrap();
        st.add_spend(Some("t1"), 0.05, "api_key", "verify", Some("claude-haiku-5-5")).unwrap();
        st.add_spend(None, 0.2, "api_key", "question", None).unwrap();
        let s = st.spending(6).unwrap();
        assert_eq!(s.months.len(), 6);
        assert_eq!(s.months.last().unwrap().key, s.month);
        assert!((s.months.last().unwrap().usd - 1.35).abs() < 1e-9);
        assert!(s.months[..5].iter().all(|m| m.usd == 0.0 && m.key < s.month), "{:?}", s.months);
        assert_eq!(s.by_project[0].key, p.name);
        assert!((s.by_project[0].usd - 1.15).abs() < 1e-9 && s.by_project[0].tasks == 1);
        assert_eq!(s.by_project[1].key, "", "a request outside any project");
        assert_eq!(s.by_model.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["claude-opus-5-5", "", "claude-haiku-5-5"]);
        let step = |k: &str| s.by_step.iter().find(|l| l.key == k).unwrap().usd;
        assert!((step("work") - 1.2).abs() < 1e-9 && (step("prepare") - 0.1).abs() < 1e-9 && (step("review") - 0.05).abs() < 1e-9);
    }

    #[test]
    fn the_spending_alert_comes_once_per_month_and_amount() {
        let st = Store::open_in_memory().unwrap();
        assert_eq!(st.spend_alert_due(Some(1.0)).unwrap(), None);
        st.add_spend(None, 1.2, "api_key", "run", None).unwrap();
        assert_eq!(st.spend_alert_due(None).unwrap(), None, "no alert set");
        assert!((st.spend_alert_due(Some(1.0)).unwrap().unwrap() - 1.2).abs() < 1e-9);
        assert_eq!(st.spend_alert_due(Some(1.0)).unwrap(), None, "once");
        assert!(st.spend_alert_due(Some(1.1)).unwrap().is_some(), "a new amount, reached too");
        assert_eq!(st.spend_alert_due(Some(5.0)).unwrap(), None, "not reached");
    }

    #[test]
    fn older_databases_get_the_model_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE ledger (id INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT, at INTEGER NOT NULL, day TEXT NOT NULL, month TEXT NOT NULL, usd REAL NOT NULL, mode TEXT NOT NULL, kind TEXT NOT NULL); \
             INSERT INTO ledger (task_id, at, day, month, usd, mode, kind) VALUES (NULL, 0, '2026-01-01', '2026-01', 2.0, 'api_key', 'run');").unwrap();
        drop(c);
        let st = Store::open(&path).unwrap();
        st.add_spend(None, 0.5, "api_key", "run", Some("claude-opus-5-5")).unwrap();
        assert_eq!(st.spending(1).unwrap().by_model[0].key, "claude-opus-5-5");
        drop(st);
        Store::open(&path).unwrap();
    }

    #[test]
    fn a_program_waits_while_another_one_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.db");
        let first = Store::open(&path).unwrap();
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE; INSERT INTO settings (key, value) VALUES ('x', '1');").unwrap();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(600));
            other.execute_batch("COMMIT").unwrap();
        });
        // The write waits for the other program instead of failing with "database is locked".
        first.set_value("y", "2").unwrap();
        writer.join().unwrap();
        assert_eq!(first.get_value("x").unwrap().as_deref(), Some("1"));
    }

    #[test]
    fn calibration_falls_back_to_all_sizes() {
        let st = Store::open_in_memory().unwrap();
        st.add_calibration("small", 0.5).unwrap();
        st.add_calibration("large", 0.7).unwrap();
        st.add_calibration("large", 0.9).unwrap();
        assert_eq!(st.calibration("small").unwrap().len(), 3);
        st.add_calibration("small", 0.6).unwrap();
        st.add_calibration("small", 0.4).unwrap();
        assert_eq!(st.calibration("small").unwrap().len(), 3);
    }

    #[test]
    fn aliases() {
        let st = Store::open_in_memory().unwrap();
        assert_eq!(st.resolve_model("haiku"), "claude-haiku-5-5");
        st.learn_alias("haiku", "claude-haiku-4-5-20251001").unwrap();
        assert_eq!(st.resolve_model("haiku"), "claude-haiku-4-5-20251001");
        assert_eq!(st.resolve_model("claude-opus-5-5"), "claude-opus-5-5");
    }

    #[test]
    fn tasks_json() {
        let st = Store::open_in_memory().unwrap();
        st.put_task_json("t1", "p", "draft", 1, 0.0, "{\"a\":1}").unwrap();
        st.put_task_json("t1", "p", "done", 1, 0.2, "{\"a\":2}").unwrap();
        assert_eq!(st.task_json("t1").unwrap(), "{\"a\":2}");
        assert_eq!(st.list_task_json(Some("p"), 10).unwrap().len(), 1);
        assert!(matches!(st.task_json("nope"), Err(Error::NotFound(_))));
    }

    #[test]
    fn only_one_program_holds_a_lease_and_a_dead_one_loses_it() {
        let s = Store::open_in_memory().unwrap();
        assert!(s.lease("night", "window", 1_000, 90).unwrap());
        assert!(!s.lease("night", "terminal", 1_010, 90).unwrap(), "held by the other");
        assert!(s.lease("night", "window", 1_060, 90).unwrap(), "renewed");
        assert!(s.leased("night", 1_100).unwrap());
        s.release("night", "terminal").unwrap();
        assert!(s.leased("night", 1_100).unwrap(), "only its owner gives it back");
        assert!(s.lease("night", "terminal", 1_151, 90).unwrap(), "the window died: free again");
        s.release("night", "terminal").unwrap();
        assert!(!s.leased("night", 1_152).unwrap());
    }
    #[test]
    fn a_broken_database_comes_back_from_its_daily_copy() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("baguette.db");
        {
            let st = Store::open(&db).unwrap();
            st.set_value("kept", "yes").unwrap();
            assert!(st.backup(true).unwrap(), "today's copy made again with the value in it");
            assert_eq!(st.backups().len(), 1);
            assert_eq!(st.opened(), &Opened::default());
        }
        for side in ["baguette.db-wal", "baguette.db-shm"] {
            let _ = std::fs::remove_file(dir.path().join(side));
        }
        std::fs::write(&db, vec![7u8; 8192]).unwrap();
        let st = Store::open(&db).unwrap();
        assert!(st.opened().restored_from.is_some());
        assert_eq!(st.get_value("kept").unwrap().as_deref(), Some("yes"));
        assert!(st.error_log().iter().any(|(_, l)| l.contains("put back")), "{:?}", st.error_log());
        assert!(dir.path().join(crate::safekeep::SET_ASIDE).exists());
    }

    #[test]
    fn an_export_takes_the_place_of_the_database_at_the_next_start() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = a.path().join("me.baguette");
        {
            let st = Store::open(&a.path().join("baguette.db")).unwrap();
            st.set_value("from", "first computer").unwrap();
            st.export_to(&file).unwrap();
        }
        let db = b.path().join("baguette.db");
        {
            let st = Store::open(&db).unwrap();
            st.set_value("from", "second computer").unwrap();
            assert!(st.stage_import(&a.path().join("missing")).is_err());
            st.stage_import(&file).unwrap();
        }
        let st = Store::open(&db).unwrap();
        assert!(st.opened().imported);
        assert_eq!(st.get_value("from").unwrap().as_deref(), Some("first computer"));
    }
}
