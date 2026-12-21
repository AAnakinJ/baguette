//! What the subscription has used, as Claude Code reports it (the 5-hour window and the week),
//! the optional daily share of the weekly limit, and the waiting line of requests sent later:
//! at the end of the 5-hour window, or the next day.
//!
//! The daily share only stops NEW requests. Work already started (a quote to approve, a run, a
//! check, a retry) always goes on.

use crate::claude::{RateLimitInfo, WindowInfo};
use crate::store::Store;
use crate::{Error, Result};
use chrono::{Local, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

pub const STATE_KEY: &str = "usage.state";
pub const WAITING_KEY: &str = "usage.waiting";
/// Past this part of today's share, the person is told what is left (once a day).
pub const NEAR_SHARE: f64 = 0.8;
/// Store key of the last day the person was told today's share is nearly used.
pub const NEAR_SENT_KEY: &str = "usage.near_sent";
/// Extra wait after an announced reset, so a request does not arrive a little early.
pub const RESET_MARGIN_SECS: i64 = 90;
/// Sent requests stay in the line (with a link to their task) this long.
const KEEP_SENT_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// 0..100
    pub pct: f64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

impl Window {
    fn of(w: &WindowInfo) -> Window {
        // Rounded to a tenth of a point: 0.52 is 52 %, not 52.000000000000004 %.
        Window { pct: ((w.utilization * 1000.0).round() / 10.0).clamp(0.0, 100.0), resets_at: w.resets_at }
    }
    /// None once its reset time has passed (Claude Code drops it too).
    fn current(self, now: i64) -> Option<Window> {
        match self.resets_at {
            Some(t) if t <= now => None,
            _ => Some(self),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageState {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
    pub observed_at: i64,
    /// Local day ("2026-12-07") the daily share is counted for, and the week's use at the first
    /// reading of that day.
    pub day: String,
    pub day_start_pct: f64,
}

/// A local calendar day and when the next one starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub key: String,
    pub next_start: i64,
}

pub fn local_day(now: i64) -> Day {
    let dt = Local.timestamp_opt(now, 0).single().unwrap_or_else(Local::now);
    let date = dt.date_naive();
    let next = date.succ_opt().unwrap_or(date).and_time(NaiveTime::MIN);
    let next_start = Local.from_local_datetime(&next).earliest().map_or(now + 86_400, |d| d.timestamp());
    Day { key: date.format("%Y-%m-%d").to_string(), next_start }
}

/// Takes in a new rate-limit event. The first reading of a day is where that day's share starts;
/// when the week starts again during the day, everything since counts for today.
pub fn update(prev: &UsageState, info: &RateLimitInfo, now: i64, day: &str) -> UsageState {
    let five = info.window("five_hour").map(|w| Window::of(&w));
    let week = info.window("seven_day").map(|w| Window::of(&w));
    if five.is_none() && week.is_none() {
        return prev.clone();
    }
    let mut s = prev.clone();
    if five.is_some() {
        s.five_hour = five;
    }
    if let Some(w) = week {
        let old = prev.seven_day.and_then(|p| p.current(now));
        let new_week = match (old, prev.seven_day) {
            (Some(p), _) => w.pct + 1.0 < p.pct || matches!((p.resets_at, w.resets_at), (Some(a), Some(b)) if b > a + 86_400),
            (None, Some(_)) => true,
            (None, None) => false,
        };
        if s.day != day {
            s.day = day.to_string();
            s.day_start_pct = if new_week { 0.0 } else { w.pct };
        } else if new_week {
            s.day_start_pct = 0.0;
        }
        s.seven_day = Some(w);
    }
    s.observed_at = now;
    s
}

/// Share of the weekly limit used today, in points of the week. None = not known yet.
pub fn used_today(s: &UsageState, now: i64, day: &str) -> Option<f64> {
    let week = s.seven_day?;
    let Some(w) = week.current(now) else { return Some(0.0) };
    Some(if s.day == day { ((w.pct - s.day_start_pct) * 10.0).round().max(0.0) / 10.0 } else { 0.0 })
}

/// Not before `t`, and not before the 5-hour window running at that time is over.
fn after_window(t: i64, five: Option<Window>) -> i64 {
    match five.and_then(|w| w.resets_at) {
        Some(r) if r + RESET_MARGIN_SECS > t => r + RESET_MARGIN_SECS,
        _ => t,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageView {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
    pub used_today_pct: Option<f64>,
    /// The setting: at most this share of the week per day (None = off).
    pub daily_limit_pct: Option<f64>,
    /// Today's share is used up: new requests wait until then (the next day, after the 5-hour
    /// window running at midnight).
    pub blocked_until: Option<i64>,
    /// Today's share is nearly used (80 % of it or more) but not yet: what is left, in points of
    /// the week. None otherwise.
    pub near_left_pct: Option<f64>,
    pub observed_at: i64,
}

pub fn view(s: &UsageState, limit: Option<f64>, now: i64, day: &Day) -> UsageView {
    let five_hour = s.five_hour.and_then(|w| w.current(now));
    let used = used_today(s, now, &day.key);
    let limit = limit.filter(|l| *l > 0.0);
    let blocked = matches!((limit, used), (Some(l), Some(u)) if u >= l);
    let near_left_pct = match (limit, used) {
        (Some(l), Some(u)) if !blocked && u >= l * NEAR_SHARE => Some(((l - u) * 10.0).round() / 10.0),
        _ => None,
    };
    UsageView {
        five_hour,
        seven_day: s.seven_day.and_then(|w| w.current(now)),
        used_today_pct: used,
        daily_limit_pct: limit,
        blocked_until: blocked.then(|| after_window(day.next_start, five_hour)),
        near_left_pct,
        observed_at: s.observed_at,
    }
}

pub fn state(store: &Store) -> Result<UsageState> {
    Ok(store.get_value(STATE_KEY)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

/// Records a rate-limit event (called for every run).
pub fn record(store: &Store, info: &RateLimitInfo, now: i64) -> Result<()> {
    let prev = state(store)?;
    let next = update(&prev, info, now, &local_day(now).key);
    if next != prev {
        store.set_value(STATE_KEY, &serde_json::to_string(&next)?)?;
    }
    Ok(())
}

/// Today's share is nearly used and the person was not told yet today: what is left (and it is
/// marked as told).
pub fn near_due(store: &Store, limit: Option<f64>, now: i64) -> Result<Option<f64>> {
    let Some(left) = current_view(store, limit, now)?.near_left_pct else { return Ok(None) };
    let day = local_day(now).key;
    if store.get_value(NEAR_SENT_KEY)?.as_deref() == Some(day.as_str()) {
        return Ok(None);
    }
    store.set_value(NEAR_SENT_KEY, &day)?;
    Ok(Some(left))
}

/// The day the person chose to go on anyway, today's share used up (its key).
const ANYWAY_KEY: &str = "usage.share_anyway";

pub fn current_view(store: &Store, limit: Option<f64>, now: i64) -> Result<UsageView> {
    let today = local_day(now);
    let mut v = view(&state(store)?, limit, now, &today);
    // "Start anyway today": the share stops nothing more until tomorrow. Claude's own limits
    // (5 hours, week) still apply: a task they cut short continues after their reset.
    if v.blocked_until.is_some() && store.get_value(ANYWAY_KEY)?.as_deref() == Some(today.key.as_str()) {
        v.blocked_until = None;
    }
    Ok(v)
}

/// Today's share used up, new requests go out anyway until tomorrow.
pub fn go_on_anyway(store: &Store, now: i64) -> Result<()> {
    store.set_value(ANYWAY_KEY, &local_day(now).key)
}

/// Refuses a new request while today's share is used up.
pub fn check_new_request(store: &Store, limit: Option<f64>, now: i64) -> Result<()> {
    match current_view(store, limit, now)?.blocked_until {
        Some(until) => Err(Error::DailyLimit(until)),
        None => Ok(()),
    }
}

// ---------- the waiting line ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// When the 5-hour window running now is over.
    FiveHour,
    /// The next day, once the 5-hour window running at midnight is over.
    NextDay,
    /// At the time the person chose ("Plan"): the task is then prepared and, when nothing needs
    /// their answer and the quote is within the caps, done by itself.
    At,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub id: String,
    pub project_id: String,
    pub text: String,
    /// Question mode (read-only answer) instead of a task.
    #[serde(default)]
    pub question: bool,
    pub when: When,
    pub created_at: i64,
    /// When the day after the one it was put on hold starts.
    pub next_day_start: i64,
    /// The 5-hour window's end known when it was put on hold.
    #[serde(default)]
    pub window_end: Option<i64>,
    /// Once sent: the task it became, or why sending failed.
    #[serde(default)]
    pub sent_at: Option<i64>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// Not a new request: the task cut short by the usage limit, to continue where it stopped.
    #[serde(default)]
    pub resume_task: Option<String>,
    /// The time chosen for a planned request (`When::At`), unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// A task is resumed by itself at most this many times (then it is left to the person).
pub const MAX_RESUMES: usize = 5;

/// When a waiting request goes out (unix seconds). The 5-hour window's end is taken from the
/// latest reading when there is one, so a request put on hold before any reading still waits
/// for the window that was running. The daily share, when used up, delays it further.
pub fn due_at(w: &Waiting, v: &UsageView) -> i64 {
    let five = v.five_hour.or(w.window_end.map(|r| Window { pct: 0.0, resets_at: Some(r) }));
    let base = match w.when {
        When::FiveHour => after_window(w.created_at, five),
        When::NextDay => after_window(w.next_day_start, five),
        // A planned time is kept as it is, even if the window then still runs.
        When::At => w.at.unwrap_or(w.created_at),
    };
    // A resumed task never goes before the reset Claude Code announced, even when the latest
    // reading is older than the limit that stopped it.
    let base = match (&w.resume_task, w.window_end) {
        (Some(_), Some(end)) => base.max(end + RESET_MARGIN_SECS),
        _ => base,
    };
    base.max(v.blocked_until.unwrap_or(0))
}

pub fn waiting(store: &Store) -> Result<Vec<Waiting>> {
    Ok(store.get_value(WAITING_KEY)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

fn save_waiting(store: &Store, items: &[Waiting]) -> Result<()> {
    store.set_value(WAITING_KEY, &serde_json::to_string(items)?)
}

pub fn add_waiting(store: &Store, project_id: &str, text: &str, question: bool, when: When, at: Option<i64>, now: i64) -> Result<Waiting> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::Invalid("empty request".into()));
    }
    let at = match when {
        When::At => Some(at.filter(|a| *a > now - 60).ok_or_else(|| Error::Invalid("plan_time".into()))?),
        _ => None,
    };
    let five = state(store)?.five_hour.and_then(|w| w.current(now)).and_then(|w| w.resets_at);
    let w = Waiting {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: project_id.into(),
        text: text.into(),
        question,
        when,
        created_at: now,
        next_day_start: local_day(now).next_start,
        window_end: five,
        sent_at: None,
        task_id: None,
        error: None,
        resume_task: None,
        at,
    };
    let mut items = waiting(store)?;
    items.retain(|i| i.sent_at.map_or(true, |t| now - t < KEEP_SENT_SECS));
    items.push(w.clone());
    save_waiting(store, &items)?;
    Ok(w)
}

/// Puts a task cut short by the usage limit in the waiting line, to continue after `until`
/// (the reset Claude Code announced). None when it already waits, or was resumed too often.
pub fn add_resume(store: &Store, project_id: &str, task_id: &str, title: &str, until: i64, now: i64) -> Result<Option<Waiting>> {
    let mut items = waiting(store)?;
    items.retain(|i| i.sent_at.is_none_or(|t| now - t < KEEP_SENT_SECS));
    let mine = items.iter().filter(|i| i.resume_task.as_deref() == Some(task_id));
    if mine.clone().any(|i| i.sent_at.is_none()) || mine.count() >= MAX_RESUMES {
        return Ok(None);
    }
    let w = Waiting {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: project_id.into(),
        text: title.trim().into(),
        question: false,
        when: When::FiveHour,
        created_at: now,
        next_day_start: local_day(now).next_start,
        window_end: Some(until),
        sent_at: None,
        task_id: None,
        error: None,
        resume_task: Some(task_id.into()),
        at: None,
    };
    items.push(w.clone());
    save_waiting(store, &items)?;
    Ok(Some(w))
}

pub fn remove_waiting(store: &Store, id: &str) -> Result<Vec<Waiting>> {
    let mut items = waiting(store)?;
    items.retain(|i| i.id != id);
    save_waiting(store, &items)?;
    Ok(items)
}

/// Marks a request as sent (with its task) or as failed (it stays, to be sent again by hand).
pub fn mark_sent(store: &Store, id: &str, now: i64, result: std::result::Result<String, String>) -> Result<()> {
    let mut items = waiting(store)?;
    if let Some(i) = items.iter_mut().find(|i| i.id == id) {
        i.sent_at = Some(now);
        match result {
            Ok(task) => {
                i.task_id = Some(task);
                i.error = None;
            }
            Err(code) => i.error = Some(code),
        }
    }
    save_waiting(store, &items)
}

/// Requests whose time has come, oldest first (never sent, or failed but not by hand).
pub fn due(items: &[Waiting], v: &UsageView, now: i64) -> Vec<Waiting> {
    items.iter().filter(|i| i.sent_at.is_none() && due_at(i, v) <= now).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn ev(five: Option<(f64, i64)>, week: Option<(f64, i64)>) -> RateLimitInfo {
        let mut windows = Vec::new();
        if let Some((u, r)) = five {
            windows.push(WindowInfo { kind: "five_hour".into(), utilization: u, resets_at: Some(r) });
        }
        if let Some((u, r)) = week {
            windows.push(WindowInfo { kind: "seven_day".into(), utilization: u, resets_at: Some(r) });
        }
        RateLimitInfo { status: "allowed".into(), windows, ..Default::default() }
    }

    fn day(key: &str, next_start: i64) -> Day {
        Day { key: key.into(), next_start }
    }

    #[test]
    fn the_day_counts_from_its_first_reading() {
        let s = update(&UsageState::default(), &ev(None, Some((0.40, 10 * DAY))), 1_000, "d1");
        assert_eq!(s.day_start_pct, 40.0);
        let s = update(&s, &ev(None, Some((0.52, 10 * DAY))), 2_000, "d1");
        assert_eq!(used_today(&s, 2_000, "d1"), Some(12.0));
        // Next day: nothing used yet until a reading says otherwise.
        assert_eq!(used_today(&s, 2_000, "d2"), Some(0.0));
        let s = update(&s, &ev(None, Some((0.55, 10 * DAY))), 3_000, "d2");
        assert_eq!(used_today(&s, 3_000, "d2"), Some(0.0));
        let s = update(&s, &ev(None, Some((0.60, 10 * DAY))), 4_000, "d2");
        assert_eq!(used_today(&s, 4_000, "d2"), Some(5.0));
    }

    #[test]
    fn a_new_week_during_the_day_counts_from_zero() {
        let s = update(&UsageState::default(), &ev(None, Some((0.90, 5_000))), 1_000, "d1");
        // The week reset at 5 000; the next reading is in the new week.
        let s = update(&s, &ev(None, Some((0.03, 5_000 + 7 * DAY))), 6_000, "d1");
        assert_eq!(used_today(&s, 6_000, "d1"), Some(3.0));
    }

    #[test]
    fn events_without_windows_change_nothing() {
        let s = update(&UsageState::default(), &ev(Some((0.2, 9_000)), Some((0.4, DAY))), 1_000, "d1");
        assert_eq!(update(&s, &RateLimitInfo::default(), 2_000, "d1"), s);
        assert_eq!(used_today(&UsageState::default(), 1_000, "d1"), None);
    }

    #[test]
    fn the_daily_share_blocks_until_the_next_day_after_the_window() {
        let s = update(&UsageState::default(), &ev(Some((0.5, 9_000)), Some((0.40, 10 * DAY))), 1_000, "d1");
        let s = update(&s, &ev(Some((0.9, 9_000)), Some((0.56, 10 * DAY))), 2_000, "d1");
        // 16 points used today: a 15 % limit is reached, 20 % is not, no limit never blocks.
        assert_eq!(view(&s, Some(20.0), 2_000, &day("d1", 50_000)).blocked_until, None);
        assert_eq!(view(&s, None, 2_000, &day("d1", 50_000)).blocked_until, None);
        assert_eq!(view(&s, Some(15.0), 2_000, &day("d1", 50_000)).blocked_until, Some(50_000));
        // The 5-hour window still runs at midnight: wait for its end too.
        assert_eq!(view(&s, Some(15.0), 2_000, &day("d1", 8_000)).blocked_until, Some(9_000 + RESET_MARGIN_SECS));
    }

    #[test]
    fn the_person_is_told_when_today_s_share_is_nearly_used() {
        let s = update(&UsageState::default(), &ev(Some((0.5, 9_000)), Some((0.40, 10 * DAY))), 1_000, "d1");
        let s = update(&s, &ev(Some((0.9, 9_000)), Some((0.56, 10 * DAY))), 2_000, "d1");
        // 16 points used: 80 % of a 20 % share is reached (4 points left), 15 % is used up, 25 % is far.
        assert_eq!(view(&s, Some(20.0), 2_000, &day("d1", 50_000)).near_left_pct, Some(4.0));
        assert_eq!(view(&s, Some(15.0), 2_000, &day("d1", 50_000)).near_left_pct, None);
        assert_eq!(view(&s, Some(25.0), 2_000, &day("d1", 50_000)).near_left_pct, None);
        assert_eq!(view(&s, None, 2_000, &day("d1", 50_000)).near_left_pct, None);
        // Said once a day.
        let st = Store::open_in_memory().unwrap();
        st.set_value(STATE_KEY, &serde_json::to_string(&UsageState { day: local_day(2_000).key, ..s.clone() }).unwrap()).unwrap();
        assert_eq!(near_due(&st, Some(20.0), 2_000).unwrap(), Some(4.0));
        assert_eq!(near_due(&st, Some(20.0), 2_000).unwrap(), None);
    }

    fn item(when: When, created_at: i64, next_day_start: i64, window_end: Option<i64>) -> Waiting {
        Waiting { id: "w".into(), project_id: "p".into(), text: "x".into(), question: false, when, created_at, next_day_start, window_end, sent_at: None, task_id: None, error: None, resume_task: None, at: None }
    }

    #[test]
    fn the_person_can_go_on_anyway_once_today_s_share_is_used() {
        let st = Store::open_in_memory().unwrap();
        // 16 points used today, 15 % allowed: used up.
        let s = update(&UsageState::default(), &ev(Some((0.5, 9_000)), Some((0.40, 10 * DAY))), 1_000, "d1");
        let s = update(&s, &ev(Some((0.9, 9_000)), Some((0.56, 10 * DAY))), 2_000, "d1");
        st.set_value(STATE_KEY, &serde_json::to_string(&UsageState { day: local_day(2_000).key, ..s }).unwrap()).unwrap();
        assert!(current_view(&st, Some(15.0), 2_000).unwrap().blocked_until.is_some());
        assert!(check_new_request(&st, Some(15.0), 2_000).is_err());
        go_on_anyway(&st, 2_000).unwrap();
        assert!(current_view(&st, Some(15.0), 2_000).unwrap().blocked_until.is_none());
        assert!(check_new_request(&st, Some(15.0), 2_000).is_ok());
        // Only for that day.
        st.set_value(ANYWAY_KEY, "another day").unwrap();
        assert!(check_new_request(&st, Some(15.0), 2_000).is_err());
    }

    #[test]
    fn a_task_cut_short_by_the_limit_waits_for_the_announced_reset() {
        let st = Store::open_in_memory().unwrap();
        // The latest reading is older than the limit: the reset Claude Code announced wins.
        let old = update(&UsageState::default(), &ev(Some((0.5, 2_000)), None), 1_000, "d1");
        let v = view(&old, None, 3_000, &day("d1", 50_000));
        let w = add_resume(&st, "p", "t1", "Site", 9_000, 3_000).unwrap().unwrap();
        assert_eq!(w.resume_task.as_deref(), Some("t1"));
        assert_eq!(due_at(&w, &v), 9_000 + RESET_MARGIN_SECS);
        assert!(due(&waiting(&st).unwrap(), &v, 9_000).is_empty());
        assert_eq!(due(&waiting(&st).unwrap(), &v, 9_000 + RESET_MARGIN_SECS).len(), 1);
        // Not twice while it waits.
        assert!(add_resume(&st, "p", "t1", "Site", 9_500, 3_100).unwrap().is_none());
        // Resumed, then stopped again: it waits once more, but not forever.
        for n in 1..MAX_RESUMES {
            let id = waiting(&st).unwrap().into_iter().find(|i| i.sent_at.is_none()).unwrap().id;
            mark_sent(&st, &id, 9_200 + n as i64, Ok("t1".into())).unwrap();
            assert!(add_resume(&st, "p", "t1", "Site", 20_000, 9_300 + n as i64).unwrap().is_some(), "{n}");
        }
        let id = waiting(&st).unwrap().into_iter().find(|i| i.sent_at.is_none()).unwrap().id;
        mark_sent(&st, &id, 9_900, Ok("t1".into())).unwrap();
        assert!(add_resume(&st, "p", "t1", "Site", 30_000, 10_000).unwrap().is_none());
        // Another task is not held back by this one.
        assert!(add_resume(&st, "p", "t2", "Jeu", 30_000, 10_000).unwrap().is_some());
    }

    #[test]
    fn waiting_requests_go_out_at_the_right_time() {
        let s = update(&UsageState::default(), &ev(Some((0.9, 9_000)), Some((0.40, 10 * DAY))), 1_000, "d1");
        let v = view(&s, None, 1_000, &day("d1", 50_000));
        // End of the 5-hour window (plus the margin).
        assert_eq!(due_at(&item(When::FiveHour, 1_000, 50_000, Some(9_000)), &v), 9_000 + RESET_MARGIN_SECS);
        // Next day: at midnight when no window runs then...
        assert_eq!(due_at(&item(When::NextDay, 1_000, 50_000, Some(9_000)), &v), 50_000);
        // ...after the window when it still runs at midnight.
        assert_eq!(due_at(&item(When::NextDay, 1_000, 5_000, Some(9_000)), &v), 9_000 + RESET_MARGIN_SECS);
        // No window known: at once.
        let empty = view(&UsageState::default(), None, 1_000, &day("d1", 50_000));
        assert_eq!(due_at(&item(When::FiveHour, 1_000, 50_000, None), &empty), 1_000);
        // Today's share used up: a "five hour" request waits for the next day too.
        let blocked = UsageView { blocked_until: Some(60_000), ..v.clone() };
        assert_eq!(due_at(&item(When::FiveHour, 1_000, 50_000, Some(9_000)), &blocked), 60_000);
        // Only unsent requests whose time has come.
        let mut sent = item(When::FiveHour, 1_000, 50_000, Some(9_000));
        sent.sent_at = Some(9_500);
        let list = vec![item(When::FiveHour, 1_000, 50_000, Some(9_000)), item(When::NextDay, 1_000, 50_000, Some(9_000)), sent];
        assert_eq!(due(&list, &v, 9_200).len(), 1);
        assert_eq!(due(&list, &v, 50_000).len(), 2);
        // A planned time is kept, even inside a window.
        let planned = Waiting { at: Some(7_000), ..item(When::At, 1_000, 50_000, Some(9_000)) };
        assert_eq!(due_at(&planned, &v), 7_000);
    }

    #[test]
    fn local_days_follow_each_other() {
        let now = 1_796_676_000;
        let d = local_day(now);
        assert!(d.next_start > now && d.next_start <= now + DAY + 3600);
        assert_ne!(local_day(d.next_start).key, d.key);
        assert_eq!(local_day(d.next_start - 1).key, d.key);
    }
}
