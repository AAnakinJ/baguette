//! Copies of the database: one a day (the last seven kept), the newest sound one put back when the
//! database cannot be read, and the whole of Baguette carried to another computer (export, import).
//! Nothing is ever deleted here except backups older than the last seven: a database that cannot be
//! read, or the one replaced by an import, is moved aside into `set-aside/`.

use crate::{Error, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Folder of the daily copies, next to the database.
pub const BACKUPS: &str = "backups";
/// Folder of the databases moved aside (unreadable, or replaced by an import).
pub const SET_ASIDE: &str = "set-aside";
/// A database chosen to import, put in place at the next start.
pub const PENDING_IMPORT: &str = "baguette.db.import";
/// Daily copies kept.
pub const KEEP: usize = 7;
/// Sub-folder of the second folder chosen for the copies: nothing else there is ever touched.
pub const MIRROR: &str = "baguette-backups";

/// One daily copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    /// "2026-12-15".
    pub day: String,
    pub bytes: u64,
}

fn backup_name(day: &str) -> String {
    format!("baguette-{day}.db")
}

fn day_of(name: &str) -> Option<&str> {
    let day = name.strip_prefix("baguette-")?.strip_suffix(".db")?;
    (day.len() == 10 && day.chars().all(|c| c.is_ascii_digit() || c == '-')).then_some(day)
}

/// The check SQLite makes of its own file ("ok" when sound).
pub fn quick_check(conn: &Connection) -> bool {
    conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).is_ok_and(|s| s == "ok")
}

/// A Baguette database that SQLite reads without fault (opened without creating anything).
pub fn sound(path: &Path) -> bool {
    let Ok(conn) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return false;
    };
    let ours = conn
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('settings', 'projects', 'tasks')", [], |r| r.get::<_, i64>(0))
        .is_ok_and(|n| n == 3);
    ours && quick_check(&conn)
}

/// Writes a copy of the open database to `to` (whole and compact; replaces `to`).
pub fn copy_to(conn: &Connection, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Written beside it first: a copy cut short never takes the place of a good one.
    let part = to.with_extension(format!("part-{}", uuid::Uuid::new_v4().simple()));
    let r = conn.execute("VACUUM INTO ?1", [part.to_string_lossy()]).map_err(Error::from).and_then(|_| {
        if to.exists() {
            std::fs::remove_file(to)?;
        }
        std::fs::rename(&part, to)?;
        Ok(())
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// Today's copy, when there is none yet (`force`: made again). The oldest past the last seven go.
pub fn daily(conn: &Connection, data_dir: &Path, day: &str, force: bool) -> Result<bool> {
    let dir = data_dir.join(BACKUPS);
    let path = dir.join(backup_name(day));
    if path.exists() && !force {
        return Ok(false);
    }
    copy_to(conn, &path)?;
    for old in list(data_dir).into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(dir.join(backup_name(&old.day)));
    }
    Ok(true)
}

/// Puts the newest daily copy in `<folder>/baguette-backups/` too, when it is not there yet
/// (`force`: again). Only the last seven of Baguette's own copies are kept there. Returns its day.
pub fn mirror(data_dir: &Path, folder: &Path, force: bool) -> Result<Option<String>> {
    if !folder.is_dir() {
        return Err(Error::NotFound(format!("folder {}", folder.display())));
    }
    let Some(newest) = list(data_dir).into_iter().next() else { return Ok(None) };
    let dir = folder.join(MIRROR);
    std::fs::create_dir_all(&dir)?;
    let to = dir.join(backup_name(&newest.day));
    if !to.exists() || force {
        let part = to.with_extension("part");
        std::fs::copy(data_dir.join(BACKUPS).join(backup_name(&newest.day)), &part)?;
        if to.exists() {
            std::fs::remove_file(&to)?;
        }
        std::fs::rename(&part, &to)?;
    }
    for old in list_in(&dir).into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(dir.join(backup_name(&old.day)));
    }
    Ok(Some(newest.day))
}

/// The copies in the second folder, newest first.
pub fn mirrored(folder: &Path) -> Vec<Backup> {
    list_in(&folder.join(MIRROR))
}

/// The daily copies, newest first.
pub fn list(data_dir: &Path) -> Vec<Backup> {
    list_in(&data_dir.join(BACKUPS))
}

fn list_in(dir: &Path) -> Vec<Backup> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Backup> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let day = day_of(&name)?.to_string();
            Some(Backup { day, bytes: e.metadata().map_or(0, |m| m.len()) })
        })
        .collect();
    out.sort_by(|a, b| b.day.cmp(&a.day));
    out
}

/// The database and its two side files.
fn with_side_files(db: &Path) -> Vec<PathBuf> {
    let name = db.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    ["", "-wal", "-shm"].iter().map(|s| db.with_file_name(format!("{name}{s}"))).collect()
}

/// Moves the database (and its side files) into `set-aside/<label>-<time>/`. Returns that folder.
fn set_aside(db: &Path, data_dir: &Path, label: &str) -> Result<PathBuf> {
    let at = chrono::Local::now().format("%Y-%m-%d-%H%M%S");
    let dir = data_dir.join(SET_ASIDE).join(format!("{label}-{at}"));
    std::fs::create_dir_all(&dir)?;
    let mut moved = Vec::new();
    for f in with_side_files(db).into_iter().filter(|f| f.exists()) {
        let to = dir.join(f.file_name().unwrap_or_default());
        if let Err(e) = std::fs::rename(&f, &to) {
            // Another program holds it: everything goes back as it was.
            for (from, to) in moved {
                let _ = std::fs::rename(to, from);
            }
            let _ = std::fs::remove_dir(&dir);
            return Err(e.into());
        }
        moved.push((f, to));
    }
    Ok(dir)
}

/// The database cannot be read: it is moved aside and the newest sound copy takes its place.
/// Returns the day of that copy (None: no sound copy, nothing touched).
pub fn restore(db: &Path, data_dir: &Path) -> Result<Option<String>> {
    let Some(good) = list(data_dir).into_iter().find(|b| sound(&data_dir.join(BACKUPS).join(backup_name(&b.day)))) else {
        return Ok(None);
    };
    set_aside(db, data_dir, "unreadable")?;
    std::fs::copy(data_dir.join(BACKUPS).join(backup_name(&good.day)), db)?;
    Ok(Some(good.day))
}

/// Checks a file chosen to import and keeps it until the next start (the open database cannot be
/// replaced while Baguette runs).
pub fn stage_import(from: &Path, data_dir: &Path) -> Result<()> {
    if !from.is_file() || !sound(from) {
        return Err(Error::Invalid("not a Baguette export".into()));
    }
    let to = data_dir.join(PENDING_IMPORT);
    let part = to.with_extension("part");
    std::fs::copy(from, &part)?;
    std::fs::rename(&part, &to)?;
    Ok(())
}

/// Puts a staged import in place of the database (the old one moved aside). False: none staged.
/// Fails, keeping the import staged, while another program has the database open.
pub fn apply_import(db: &Path, data_dir: &Path) -> Result<bool> {
    let staged = data_dir.join(PENDING_IMPORT);
    if !staged.exists() {
        return Ok(false);
    }
    if !sound(&staged) {
        set_aside(&staged, data_dir, "import-unreadable")?;
        return Err(Error::Invalid("the file to import cannot be read".into()));
    }
    if db.exists() {
        set_aside(db, data_dir, "before-import")?;
    }
    std::fs::rename(&staged, db)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_db(path: &Path, name: &str) {
        let c = Connection::open(path).unwrap();
        c.pragma_update(None, "journal_mode", "WAL").unwrap();
        c.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT); CREATE TABLE projects (id TEXT); CREATE TABLE tasks (id TEXT);").unwrap();
        c.execute("INSERT INTO settings VALUES ('who', ?1)", [name]).unwrap();
    }

    fn who(path: &Path) -> String {
        Connection::open(path).unwrap().query_row("SELECT value FROM settings WHERE key = 'who'", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn one_copy_a_day_and_seven_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("baguette.db");
        make_db(&db, "me");
        let c = Connection::open(&db).unwrap();
        for d in 1..=9 {
            assert!(daily(&c, dir.path(), &format!("2026-12-{d:02}"), false).unwrap());
        }
        assert!(!daily(&c, dir.path(), "2026-12-09", false).unwrap(), "made once a day");
        assert!(daily(&c, dir.path(), "2026-12-09", true).unwrap(), "made again when asked");
        let kept = list(dir.path());
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept[0].day, "2026-12-09");
        assert_eq!(kept[6].day, "2026-12-03");
        assert!(sound(&dir.path().join(BACKUPS).join("baguette-2026-12-09.db")));
        assert_eq!(who(&dir.path().join(BACKUPS).join("baguette-2026-12-09.db")), "me");
    }

    #[test]
    fn the_newest_copy_goes_to_a_second_folder_too() {
        let (dir, usb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let db = dir.path().join("baguette.db");
        make_db(&db, "me");
        let c = Connection::open(&db).unwrap();
        std::fs::write(usb.path().join("my-photo.jpg"), b"not ours").unwrap();
        assert!(mirror(dir.path(), &usb.path().join("unplugged"), false).is_err());
        assert_eq!(mirror(dir.path(), usb.path(), false).unwrap(), None, "no copy yet");
        for d in 1..=9 {
            daily(&c, dir.path(), &format!("2026-12-{d:02}"), false).unwrap();
            assert_eq!(mirror(dir.path(), usb.path(), false).unwrap().as_deref(), Some(format!("2026-12-{d:02}").as_str()));
        }
        let there = mirrored(usb.path());
        assert_eq!(there.len(), KEEP);
        assert_eq!(there[0].day, "2026-12-09");
        assert!(sound(&usb.path().join(MIRROR).join("baguette-2026-12-09.db")));
        assert_eq!(std::fs::read(usb.path().join("my-photo.jpg")).unwrap(), b"not ours", "nothing else touched");
    }

    #[test]
    fn an_unreadable_database_is_set_aside_and_the_last_good_copy_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("baguette.db");
        make_db(&db, "yesterday");
        {
            let c = Connection::open(&db).unwrap();
            daily(&c, dir.path(), "2026-12-14", false).unwrap();
        }
        // A copy that is itself broken is passed over.
        std::fs::write(dir.path().join(BACKUPS).join("baguette-2026-12-15.db"), b"not a database").unwrap();
        std::fs::write(&db, b"broken beyond repair").unwrap();
        assert!(!sound(&db));
        assert_eq!(restore(&db, dir.path()).unwrap().as_deref(), Some("2026-12-14"));
        assert_eq!(who(&db), "yesterday");
        let aside: Vec<_> = std::fs::read_dir(dir.path().join(SET_ASIDE)).unwrap().flatten().collect();
        assert_eq!(aside.len(), 1, "the broken one is kept, not deleted");
        assert_eq!(std::fs::read(aside[0].path().join("baguette.db")).unwrap(), b"broken beyond repair");
    }

    #[test]
    fn no_good_copy_leaves_everything_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("baguette.db");
        std::fs::write(&db, b"broken").unwrap();
        assert_eq!(restore(&db, dir.path()).unwrap(), None);
        assert_eq!(std::fs::read(&db).unwrap(), b"broken");
    }

    #[test]
    fn an_export_is_imported_at_the_next_start() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let old = here.path().join("baguette.db");
        make_db(&old, "old computer");
        let file = here.path().join("my-baguette.baguette");
        copy_to(&Connection::open(&old).unwrap(), &file).unwrap();
        let new = there.path().join("baguette.db");
        make_db(&new, "new computer");
        // Anything else is refused.
        let junk = here.path().join("junk.baguette");
        std::fs::write(&junk, b"hello").unwrap();
        assert!(stage_import(&junk, there.path()).is_err());
        assert!(!apply_import(&new, there.path()).unwrap(), "nothing staged");
        stage_import(&file, there.path()).unwrap();
        assert!(apply_import(&new, there.path()).unwrap());
        assert_eq!(who(&new), "old computer");
        assert!(!there.path().join(PENDING_IMPORT).exists());
        let aside = std::fs::read_dir(there.path().join(SET_ASIDE)).unwrap().flatten().next().unwrap().path();
        assert_eq!(who(&aside.join("baguette.db")), "new computer", "the replaced one is kept");
    }
}
