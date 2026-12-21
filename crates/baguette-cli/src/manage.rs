//! Around the tasks: projects, conversations, timeline, waiting requests, night pilot, skills.

use crate::app::{blue, caution, faint, mark, pick, short, strong, Choice, Cli, Cost, Res, Stop};
use crate::args::Args;
use crate::flow::{name, title};
use crate::text::{self, compact, date, one_line};
use baguette_app::{ConversationsView, MetaChange, WaitingView};
use baguette_core::claude::conversations::{Conversation, Entry, HEAVY_CONTEXT};
use baguette_core::claude::mcp::{Origin, Scope, State};
use baguette_core::claude::ConnectionMode;

/// Where the connectors of a claude.ai account are managed.
pub const ACCOUNT_CONNECTORS: &str = "https://claude.ai/settings/connectors";
use baguette_core::engine::night::{ItemOutcome, NightOptions, NightReport};
use baguette_core::engine::task::{TaskRecord, TaskStatus};
use baguette_core::skillhub::SkillSuggest;
use baguette_core::skillscan::{ScanReport, Verdict};
use baguette_core::usage::When;
use std::path::PathBuf;

/// Messages of a conversation shown unless `--all` is given.
const SHOWN: usize = 250;

impl Cli {
    // ---------- projects ----------

    pub async fn projects(&mut self, a: &Args) -> Res {
        let list = baguette_app::list_projects(&self.state)?;
        match a.word(1).unwrap_or("show") {
            "show" => {
                let p = self.project()?;
                let v = baguette_app::open_project(&self.state, p.path.clone())?;
                if self.json(&v) {
                    return Ok(());
                }
                self.title(&p.name);
                self.hint(&p.path);
                let s = &v.stats;
                self.say(if s.files == 0 { self.t("project.empty") } else { format!("{} {}", self.tv("project.files", &[("count", &s.files.to_string())]), faint(s.stack.join(" · "))) });
                self.title(self.t("project.memory"));
                if v.memory.is_empty() {
                    self.hint(self.t("project.memoryEmpty"));
                }
                for (i, m) in v.memory.iter().enumerate() {
                    self.say(format!("{:>3}  {} {}", i + 1, m.question, strong(&m.answer)));
                }
            }
            "list" => {
                if self.json(&list) {
                    return Ok(());
                }
                self.title(self.t("project.recent"));
                let working = baguette_app::running_projects(&self.state)?;
                for (i, p) in list.iter().enumerate() {
                    let busy = if working.contains(&p.id) { format!(" {}", self.t("project.working")) } else { String::new() };
                    self.say(format!("{:>3}  {}{busy} {}", i + 1, strong(&p.name), faint(&p.path)));
                }
                self.hint(self.t("project.hideHint"));
                let home = baguette_app::new_projects_folder(&self.state)?;
                self.hint(self.tv("project.homeHint", &[("path", &home)]));
            }
            "open" => {
                let wanted = a.rest(2);
                if wanted.is_empty() {
                    return Err(Stop::Usage("project"));
                }
                // A number of the list, else a folder.
                let folder = match pick(&list, &wanted, |p| &p.id) {
                    Some(p) => PathBuf::from(&p.path),
                    None => std::path::absolute(expand(&wanted)).unwrap_or_default(),
                };
                let p = self.change_project(folder)?;
                if !self.json(&p) {
                    self.ok(format!("{} {}", p.name, faint(&p.path)));
                }
            }
            "new" => {
                let name = a.rest(2);
                let name = if name.is_empty() { self.t("project.newName") } else { name };
                let made = baguette_app::new_project(&self.state, name, a.value("in").map(str::to_string))?;
                let p = self.change_project(PathBuf::from(&made.project.path))?;
                if !self.json(&p) {
                    self.ok(format!("{} {}", p.name, faint(&p.path)));
                    self.hint(self.t("project.newDone"));
                }
            }
            "stop" => {
                let n = a.word(2).ok_or(Stop::Usage("project"))?;
                let p = self.found(pick(&list, n, |p| &p.id), n)?;
                let tasks = baguette_app::running_tasks(&self.state, p.id.clone())?;
                let stopped = baguette_app::stop_project(&self.state, p.id.clone())?;
                if !self.json(&serde_json::json!({ "stopped": stopped, "tasks": tasks })) {
                    self.ok(self.tv("project.stopped", &[("n", &stopped.to_string())]));
                }
            }
            "delete" => {
                let n = a.word(2).ok_or(Stop::Usage("project"))?;
                let p = self.found(pick(&list, n, |p| &p.id), n)?;
                let files = a.has("files");
                // The folder goes to the recycle bin: asked first, unless --yes.
                if files && !self.confirm(&self.tv("project.deleteFilesConfirm", &[("path", &p.path)]), a).await? {
                    return Ok(());
                }
                let left = baguette_app::delete_project(&self.state, p.id.clone(), files)?;
                if !self.json(&left) {
                    self.ok(&p.name);
                    self.hint(self.t(if files { "project.deletedFiles" } else { "project.hideHint" }));
                }
            }
            "hide" => {
                let n = a.word(2).ok_or(Stop::Usage("project"))?;
                let p = self.found(pick(&list, n, |p| &p.id), n)?;
                let left = baguette_app::hide_project(&self.state, p.id.clone())?;
                if !self.json(&left) {
                    self.ok(&p.name);
                    self.hint(self.t("project.hideHint"));
                }
            }
            // What Baguette and Claude Code remember of the project, a fact both hold once.
            "memory" => {
                let p = self.project()?;
                let facts = baguette_app::memory_view(&self.state, p.id)?;
                if self.json(&facts) {
                    return Ok(());
                }
                self.title(self.t("memory.title"));
                self.hint(self.t("memory.intro"));
                if facts.is_empty() {
                    self.say(self.t("memory.empty"));
                }
                for (i, f) in facts.iter().enumerate() {
                    let from = match (&f.baguette_key, &f.claude_file) {
                        (Some(_), Some(_)) => self.t("memory.both"),
                        (Some(_), None) => "Baguette".into(),
                        _ => "Claude Code".into(),
                    };
                    self.say(format!("{:>3}  {} {}", i + 1, one_line(&f.text, 100), faint(format!("[{from}]"))));
                }
            }
            "forget" => {
                let n = a.word(2).ok_or(Stop::Usage("project"))?;
                let p = self.project()?;
                let facts = baguette_app::memory_view(&self.state, p.id.clone())?;
                let f = n.parse::<usize>().ok().and_then(|i| i.checked_sub(1)).and_then(|i| facts.get(i)).or_else(|| facts.iter().find(|f| f.baguette_key.as_deref() == Some(n)));
                let f = self.found(f, n)?.clone();
                let warn = if f.baguette_key.is_some() && f.claude_file.is_some() { "memory.forgetBoth" } else { "memory.forgetOne" };
                if !self.confirm(&format!("{} — {}", one_line(&f.text, 80), self.t(warn)), a).await? {
                    return Ok(());
                }
                // Only Baguette holds it: its own list comes back, as before.
                let shown = match (&f.baguette_key, &f.claude_file) {
                    (Some(key), None) => self.json(&baguette_app::forget_memory(&self.state, p.id, key.clone())?),
                    _ => self.json(&baguette_app::memory_forget(&self.state, p.id, f.baguette_key.clone(), f.claude_file.clone())?),
                };
                if !shown {
                    self.ok(one_line(&f.text, 80));
                }
            }
            "past" => {
                let past = self.work(&self.t("app.loading"), "", Cost::default(), baguette_app::claude_code_projects(&self.state)).await?;
                if self.json(&past) {
                    return Ok(());
                }
                self.title(self.t("project.claudeTitle"));
                self.hint(self.t("project.claudeText"));
                let unnamed = past.iter().filter(|p| !p.named).count();
                let shown: Vec<_> = past.iter().filter(|p| p.named || a.has("all")).collect();
                for (i, p) in shown.iter().enumerate() {
                    self.say(format!("{:>3}  {} {}", i + 1, strong(&p.name), faint(&p.path)));
                    self.hint(format!("     {} · {}", one_line(p.title.as_deref().unwrap_or_default(), 70), self.tv("project.claudeMeta", &[("count", &p.conversations.to_string()), ("date", &text::day(p.last_used))])));
                }
                if unnamed > 0 && !a.has("all") {
                    self.hint(format!("{} (--all)", self.tv("project.showUnnamed", &[("count", &unnamed.to_string())])));
                }
                if self.ui().interactive && !shown.is_empty() {
                    self.hint(self.t("cli.typeNumber"));
                    if let Some(Some(p)) = self.ui().prompt(&format!("{} ", blue("›"))).await.map(|n| pick(&shown, &n, |p| &p.path).copied()) {
                        let p = self.change_project(PathBuf::from(&p.path))?;
                        self.ok(format!("{} {}", p.name, faint(&p.path)));
                    }
                }
            }
            _ => return Err(Stop::Usage("project")),
        }
        Ok(())
    }

    // ---------- conversations ----------

    async fn conversations_of(&self, project_id: &str) -> Res<ConversationsView> {
        self.work(&self.t("app.loading"), "", Cost::default(), baguette_app::conversations_list(&self.state, project_id.to_string())).await
    }

    /// A conversation by its number in the list, or by its identifier in any project.
    async fn find_conversation(&mut self, n: Option<&str>) -> Res<(String, String, String)> {
        let n = n.ok_or(Stop::Usage("conversations"))?;
        let here = self.project().ok();
        if let Some(p) = &here {
            let v = self.conversations_of(&p.id).await?;
            let all: Vec<_> = v.items.iter().filter(|c| !c.hidden).chain(v.items.iter().filter(|c| c.hidden)).collect();
            if let Some(c) = pick(&all, n, |c| &c.id) {
                return Ok((p.id.clone(), c.id.clone(), c.title.clone()));
            }
        }
        if n.len() > 3 {
            for p in baguette_app::list_projects(&self.state)? {
                if here.as_ref().is_none_or(|h| h.id != p.id) {
                    if let Some(c) = pick(&self.conversations_of(&p.id).await?.items, n, |c| &c.id) {
                        return Ok((p.id, c.id.clone(), c.title.clone()));
                    }
                }
            }
        }
        Err(Stop::Said(self.tv("cli.notFound", &[("value", n)])))
    }

    async fn conversation(&self, project: &str, id: &str) -> Res<Conversation> {
        self.work(&self.t("app.loading"), "", Cost::default(), baguette_app::conversation_get(&self.state, project.into(), id.into())).await
    }

    pub async fn conversations(&mut self, a: &Args) -> Res<Option<TaskRecord>> {
        match a.word(1).unwrap_or("list") {
            "list" => self.conversation_list(a).await?,
            "search" => {
                let words = a.rest(2);
                if words.chars().count() < 2 {
                    return Err(Stop::Said(self.t("conversations.searchShort")));
                }
                let hits = self.work(&self.t("conversations.searching"), "", Cost::default(), baguette_app::conversations_search(&self.state, words.clone())).await?;
                if self.json(&hits) {
                    return Ok(None);
                }
                self.title(self.tv("conversations.searchResults", &[("query", &words)]));
                if hits.is_empty() {
                    self.hint(self.t("conversations.searchNone"));
                }
                for h in &hits {
                    self.say(format!("{}  {}", blue(short(&h.hit.id)), strong(one_line(&h.hit.title, 90))));
                    self.say(format!("          {}", one_line(&h.hit.snippet, 160)));
                    self.hint(format!("          {} · {} · {}", h.project_name, date(h.hit.updated_at), self.tv("conversations.searchCount", &[("count", &h.hit.count.to_string())])));
                }
            }
            "show" => {
                let (p, id, _) = self.find_conversation(a.word(2)).await?;
                let c = self.conversation(&p, &id).await?;
                if !self.json(&c) {
                    self.conversation_head(&c);
                    self.entries(&c.entries, a.has("all"));
                }
            }
            "plans" => {
                let (p, id, _) = self.find_conversation(a.word(2)).await?;
                let c = self.conversation(&p, &id).await?;
                let plans: Vec<_> = c.entries.into_iter().filter(|e| matches!(e, Entry::Plan { .. })).collect();
                if !self.json(&plans) {
                    if plans.is_empty() {
                        self.hint(self.t("conversations.noPlan"));
                    }
                    self.entries(&plans, true);
                }
            }
            "files" => {
                let (p, id, _) = self.find_conversation(a.word(2)).await?;
                let c = self.conversation(&p, &id).await?;
                if self.json(&c.files) {
                    return Ok(None);
                }
                if c.files.is_empty() {
                    self.hint(self.t("conversations.noFile"));
                }
                for (i, f) in c.files.iter().enumerate() {
                    let state = if !f.exists { "conversations.gone" } else if f.written { "conversations.written" } else { "conversations.edited" };
                    self.say(format!("{:>3}  {} {}", i + 1, f.path, faint(format!("[{}]", self.t(state)))));
                }
            }
            "file" | "reveal" => {
                let reveal = a.word(1) == Some("reveal");
                let (p, id, _) = self.find_conversation(a.word(2)).await?;
                let c = self.conversation(&p, &id).await?;
                let n = a.word(3).ok_or(Stop::Usage("conversations"))?;
                let f = self.found(pick(&c.files, n, |f| &f.path), n)?;
                if let Some(text) = baguette_app::conversation_file(&self.state, p, id, f.path.clone(), reveal).await? {
                    if !self.json(&text) {
                        self.say(&text);
                    }
                }
            }
            what @ ("rename" | "pin" | "unpin" | "hide" | "unhide") => {
                let (_, id, _) = self.find_conversation(a.word(2)).await?;
                let change = match what {
                    // No name: the one Claude Code gave it comes back.
                    "rename" => MetaChange { title: Some(a.rest(3)), pinned: None, hidden: None },
                    "pin" | "unpin" => MetaChange { title: None, pinned: Some(what == "pin"), hidden: None },
                    _ => MetaChange { title: None, pinned: None, hidden: Some(what == "hide") },
                };
                baguette_app::conversation_meta_set(&self.state, id, change)?;
                self.ok(self.t("settings.saved"));
            }
            what @ ("continue" | "restart") => {
                let (p, id, _) = self.find_conversation(a.word(2)).await?;
                let mut fresh = what == "restart";
                if self.ui().interactive && !fresh {
                    let context = self.conversation(&p, &id).await?.context_tokens;
                    if context >= HEAVY_CONTEXT {
                        self.warn(self.tv("conversations.heavy", &[("tokens", &compact(context))]));
                        self.hint(self.t("conversations.restartHelp"));
                        match self.choose(&[self.t("conversations.restartButton"), self.t("conversations.continueAnyway")], false).await? {
                            Choice::Number(n) => fresh = n == 0,
                            _ => return Ok(None),
                        }
                    }
                }
                let mut request = a.rest(3);
                if request.is_empty() && self.ui().interactive {
                    request = self.ui().prompt_text(&format!("{} {} ", self.t("conversations.continuePlaceholder"), blue("›"))).await.ok_or(Stop::Quit)?;
                }
                if request.is_empty() {
                    return Err(Stop::Usage("conversations"));
                }
                let label = self.t("conversations.continuePreparing");
                let key = format!("draft:conv:{id}");
                let t = if fresh {
                    self.work(&label, &key, Cost::default(), baguette_app::conversation_restart(&self.state, p, id, request)).await?
                } else {
                    self.work(&label, &key, Cost::default(), baguette_app::conversation_continue(&self.state, p, id, request)).await?
                };
                return self.drive(t, a).await.map(Some);
            }
            "keep" => {
                let days = a.word(2).and_then(|d| d.parse().ok()).ok_or(Stop::Usage("conversations"))?;
                let days = baguette_app::claude_keep_days_set(&self.state, days)?;
                if !self.json(&days) {
                    self.ok(self.tv("conversations.keepDays", &[("count", &days.to_string())]));
                }
            }
            "thread" => {
                let p = self.project()?;
                let mut list = self.conversations_of(&p.id).await?.items;
                list.retain(|c| !c.hidden);
                list.sort_by_key(|c| (c.started_at, c.updated_at));
                if self.json(&list) {
                    return Ok(None);
                }
                self.title(format!("{} · {}", self.t("thread.title"), p.name));
                if list.is_empty() {
                    self.hint(self.t("thread.empty"));
                }
                // The latest session, or all of them one after the other.
                let from = if a.has("all") { 0 } else { list.len().saturating_sub(1) };
                if from > 0 {
                    self.hint(format!("{} (--all)", self.tv("thread.olderSessions", &[("count", &from.to_string())])));
                }
                for s in &list[from..] {
                    let c = self.conversation(&p.id, &s.id).await?;
                    self.conversation_head(&c);
                    self.entries(&c.entries, a.has("all"));
                }
            }
            _ => return Err(Stop::Usage("conversations")),
        }
        Ok(None)
    }

    async fn conversation_list(&mut self, a: &Args) -> Res {
        let p = self.project()?;
        let v = self.conversations_of(&p.id).await?;
        if self.json(&v) {
            return Ok(());
        }
        self.title(format!("{} · {}", self.t("conversations.title"), p.name));
        let longer = if v.keep_days < 365 { " baguette conversations keep 365" } else { "" };
        self.hint(format!("{}{longer}", self.tv("conversations.keepDays", &[("count", &v.keep_days.to_string())])));
        if v.items.is_empty() {
            self.hint(self.t("conversations.empty"));
            return Ok(());
        }
        let w = self.text();
        let total: u64 = v.items.iter().map(|c| c.tokens).sum();
        if total > 0 {
            self.say(self.tv("conversations.projectTotal", &[("tokens", &compact(total)), ("cost", &w.dollars(v.items.iter().map(|c| c.cost_usd).sum()))]));
        }
        // "alone", "baguette", then words of the title. Numbers are those of the whole list.
        let words = a.rest(2).to_lowercase();
        let (source, words) = match words.split_once(' ').unwrap_or((&words, "")) {
            (s @ ("alone" | "baguette"), rest) => (Some(s == "baguette"), rest.to_string()),
            _ => (None, words.clone()),
        };
        let hidden = v.items.iter().filter(|c| c.hidden).count();
        let mut some = false;
        for (i, c) in v.items.iter().filter(|c| !c.hidden).chain(v.items.iter().filter(|c| c.hidden)).enumerate() {
            let says = |t: &str| t.to_lowercase().contains(words.trim());
            if (c.hidden && !a.has("all")) || source.is_some_and(|b| b != c.task_id.is_some()) || !(says(&c.title) || says(c.subtitle.as_deref().unwrap_or_default())) {
                continue;
            }
            some = true;
            let pin = if c.pinned { "📌 " } else { "" };
            self.say(format!("{:>3}  {pin}{}", i + 1, strong(one_line(&c.title, 90))));
            if let Some(s) = &c.subtitle {
                self.say(format!("     {}", one_line(s, 100)));
            }
            let mut foot = vec![short(&c.id).to_string(), date(c.updated_at), if c.task_id.is_some() { "Baguette".into() } else { "Claude Code".into() }];
            if c.tokens > 0 {
                foot.push(self.tv("conversations.tokens", &[("tokens", &compact(c.tokens))]));
            }
            if c.compactions > 0 {
                foot.push(self.tv("conversations.compactions", &[("count", &c.compactions.to_string())]));
            }
            if c.hidden {
                foot.push(self.t("conversations.hiddenTag"));
            }
            self.hint(format!("     {}", foot.join(" · ")));
        }
        if !some {
            self.hint(self.t("conversations.noMatch"));
        }
        if hidden > 0 && !a.has("all") {
            self.hint(format!("{} (--all)", self.tv("conversations.showHidden", &[("count", &hidden.to_string())])));
        }
        Ok(())
    }

    fn conversation_head(&self, c: &Conversation) {
        let t = &c.tokens;
        self.title(format!("── {} · {}", c.title, date(c.started_at)));
        let total = t.input_tokens + t.output_tokens + t.cache_read_input_tokens + t.cache_creation_input_tokens;
        if total > 0 {
            self.hint(self.tv(
                "conversations.tokensDetail",
                &[
                    ("tokens", &compact(total)),
                    ("input", &compact(t.input_tokens)),
                    ("output", &compact(t.output_tokens)),
                    ("read", &compact(t.cache_read_input_tokens)),
                    ("written", &compact(t.cache_creation_input_tokens)),
                    ("cost", &self.text().dollars(c.cost_usd)),
                ],
            ));
        }
    }

    fn entries(&self, list: &[Entry], all: bool) {
        let from = if all { 0 } else { list.len().saturating_sub(SHOWN) };
        if from > 0 {
            self.hint(format!("{} (--all)", self.tv("conversations.older", &[("count", &from.to_string())])));
        }
        if list.is_empty() {
            self.hint(self.t("conversations.nothing"));
        }
        for e in &list[from..] {
            match e {
                Entry::You { text, at } => self.say(format!("\n{} {}\n{text}", blue(self.t("conversations.you")), faint(date(*at)))),
                Entry::Claude { text, at } => self.say(format!("\n{} {}\n{text}", strong("Claude"), faint(date(*at)))),
                Entry::Plan { text, at } => self.say(format!("\n{} {}\n{text}", strong(self.t("conversations.plan")), faint(date(*at)))),
                Entry::Steps { steps, .. } => {
                    for s in steps {
                        let m = match s.status.as_str() {
                            "completed" => mark(true),
                            "in_progress" => blue("▸"),
                            _ => "·".into(),
                        };
                        self.say(format!("  {m} {}", s.text));
                    }
                }
                Entry::Action { tool, what, .. } => {
                    let key = format!("event.{tool}");
                    let t = self.text();
                    self.hint(format!("  · {}", if t.find(&key).is_some() { t.tv(&key, &[("target", what)]) } else { format!("{tool} {what}") }));
                }
                Entry::Compacted { text, .. } => {
                    self.say(format!("\n{}", caution(format!("── {}", self.t("conversations.compacted")))));
                    self.hint(text);
                }
            }
        }
    }

    // ---------- timeline ----------

    pub async fn timeline(&mut self, a: &Args) -> Res {
        let p = self.project()?;
        let list = self.work(&self.t("app.loading"), "", Cost::default(), baguette_app::timeline_list(&self.state, p.id.clone())).await?;
        match a.word(1).unwrap_or("list") {
            "list" => {
                if self.json(&list) {
                    return Ok(());
                }
                self.title(self.t("timeline.title"));
                self.hint(self.t(if list.is_empty() { "timeline.empty" } else { "timeline.intro" }));
                for (i, s) in list.iter().enumerate() {
                    self.say(format!("{:>3}  {} {}", i + 1, faint(date(s.at)), self.snapshot(&s.label)));
                }
            }
            "restore" => {
                let n = a.word(2).ok_or(Stop::Usage("timeline"))?;
                let s = self.found(pick(&list, n, |s| &s.id), n)?;
                self.say(format!("{} {}", faint(date(s.at)), self.snapshot(&s.label)));
                if self.confirm(&self.t("timeline.confirm"), a).await? {
                    let id = baguette_app::timeline_restore(&self.state, p.id, s.id.clone()).await?;
                    if !self.json(&id) {
                        self.ok(self.t("timeline.restored"));
                    }
                }
            }
            _ => return Err(Stop::Usage("timeline")),
        }
        Ok(())
    }

    /// "before:<task>:<title>" as a sentence.
    fn snapshot(&self, label: &str) -> String {
        let mut parts = label.splitn(3, ':');
        let (kind, title) = (parts.next().unwrap_or_default(), parts.nth(1).unwrap_or_default());
        match kind {
            "before" | "after" => self.tv(&format!("timeline.{kind}"), &[("title", title)]),
            "restore" => self.t("timeline.restorePoint"),
            _ => label.to_string(),
        }
    }

    // ---------- requests that wait ----------

    /// Puts a request on hold until the end of the 5-hour window, or tomorrow.
    pub fn hold(&self, project: &str, text: String, question: bool, when: When) -> Res {
        let v = baguette_app::waiting_add(&self.state, project.to_string(), text, question, when, None)?;
        if !self.json(&v) {
            self.show_waiting(&v);
        }
        Ok(())
    }

    /// What is used of the subscription, as last seen.
    pub fn show_usage(&self, v: &WaitingView) {
        let (u, w) = (&v.usage, self.text());
        if let Some(f) = &u.five_hour {
            let pct = w.percent(f.pct);
            self.say(match f.resets_at {
                Some(at) => self.tv("waiting.window", &[("pct", &pct), ("time", &text::moment(at))]),
                None => self.tv("waiting.windowNoTime", &[("pct", &pct)]),
            });
        }
        if let Some(s) = &u.seven_day {
            self.say(self.tv("waiting.week", &[("pct", &w.percent(s.pct))]));
        }
        if let Some(used) = u.used_today_pct {
            let used = w.percent(used);
            match u.daily_limit_pct {
                Some(l) => {
                    let limit = w.percent(l);
                    self.say(self.tv("waiting.todayLimit", &[("used", &used), ("limit", &limit)]));
                    if let Some(left) = u.near_left_pct {
                        self.warn(self.tv("notice.share_near", &[("left", &w.percent(left))]));
                    }
                    if let Some(until) = u.blocked_until {
                        self.warn(self.tv("waiting.blocked", &[("used", &used), ("limit", &limit), ("time", &text::moment(until))]));
                    }
                }
                None => self.say(self.tv("waiting.today", &[("used", &used)])),
            }
        }
    }

    fn show_waiting(&self, v: &WaitingView) {
        self.title(self.t("waiting.title"));
        self.hint(self.t("waiting.intro"));
        if self.subscription() {
            self.show_usage(v);
        }
        for (i, r) in v.items.iter().enumerate() {
            let w = &r.item;
            let at = text::moment(r.due_at);
            let state = match (&w.error, w.sent_at) {
                (Some(e), _) => self.tv("waiting.failed", &[("reason", &self.t(&format!("errors.{e}")))]),
                (None, Some(sent)) => self.tv("waiting.sent", &[("time", &text::moment(sent))]),
                _ => self.tv(match w.when { When::FiveHour => "waiting.dueWindow", When::NextDay => "waiting.dueNextDay", When::At => "waiting.dueAt" }, &[("time", &at)]),
            };
            let kind = if w.question {
                format!("[{}] ", self.t("history.question"))
            } else if w.resume_task.is_some() {
                format!("[{}] ", self.t("waiting.resume"))
            } else {
                String::new()
            };
            self.say(format!("{:>3}  {kind}{}", i + 1, strong(one_line(&w.text, 100))));
            let task = w.task_id.as_deref().map(|t| format!(" · baguette task {}", short(t))).unwrap_or_default();
            self.hint(format!("     {state}{task}"));
        }
    }

    pub async fn waiting(&mut self, a: &Args) -> Res {
        let v = baguette_app::waiting_get(&self.state)?;
        let item = |c: &Cli| -> Res<_> {
            let n = a.word(2).ok_or(Stop::Usage("waiting"))?;
            Ok(c.found(pick(&v.items, n, |r| &r.item.id), n)?.item.clone())
        };
        let v = match a.word(1).unwrap_or("list") {
            "list" => v,
            "send" => {
                let it = item(self)?;
                // A resumed task is stopped with its own key.
                let key = it.resume_task.clone().unwrap_or_else(|| format!("waiting:{}", it.id));
                let id = it.id;
                self.work(&self.t("waiting.sending"), &key, Cost::default(), baguette_app::waiting_send_now(&self.state, id)).await?
            }
            "remove" => baguette_app::waiting_remove(&self.state, item(self)?.id)?,
            "anyway" => {
                let v = baguette_app::daily_share_anyway(&self.state)?;
                self.ok(self.t("waiting.anywayDone"));
                v
            }
            "edit" => {
                let old = item(self)?;
                let mut text = a.rest(3);
                if text.is_empty() && self.ui().interactive {
                    self.hint(&old.text);
                    text = self.ui().prompt_text(&format!("{} ", blue("›"))).await.ok_or(Stop::Quit)?;
                }
                if text.is_empty() {
                    return Err(Stop::Usage("waiting"));
                }
                // Added before the old one goes: nothing is lost if it is refused.
                baguette_app::waiting_add(&self.state, old.project_id, text, old.question, old.when, old.at)?;
                baguette_app::waiting_remove(&self.state, old.id)?
            }
            "watch" => {
                self.show_waiting(&v);
                self.hint(self.t("cli.watching"));
                let mut stops = self.ui().stops();
                stops.borrow_and_update();
                loop {
                    tokio::select! {
                        _ = stops.changed() => return Ok(()),
                        _ = async {
                            baguette_app::waiting_tick(&self.state).await;
                            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        } => {}
                    }
                }
            }
            _ => return Err(Stop::Usage("waiting")),
        };
        if !self.json(&v) {
            self.show_waiting(&v);
        }
        Ok(())
    }

    // ---------- night pilot ----------

    pub async fn night(&mut self, a: &Args) -> Res {
        let v = baguette_app::night_get(&self.state)?;
        let queued = |c: &Cli| -> Res<String> {
            let n = a.word(2).ok_or(Stop::Usage("night"))?;
            Ok(c.found(pick(&v.queue, n, |t| &t.id), n)?.id.clone())
        };
        let v = match a.word(1).unwrap_or("list") {
            "list" => v,
            "add" => {
                let t = self.find_task(a.word(2))?;
                baguette_app::night_enqueue(&self.state, t.id)?
            }
            "remove" => baguette_app::night_dequeue(&self.state, queued(self)?)?,
            "up" => baguette_app::night_move(&self.state, queued(self)?, -1)?,
            "down" => baguette_app::night_move(&self.state, queued(self)?, 1)?,
            "start" => return self.night_start(a, false).await,
            "report" => {
                if !self.json(&v.last) {
                    match &v.last {
                        Some(r) => self.night_report(r),
                        None => self.hint(self.t("night.empty")),
                    }
                }
                return Ok(());
            }
            _ => return Err(Stop::Usage("night")),
        };
        if self.json(&v) {
            return Ok(());
        }
        self.title(self.t("night.title"));
        self.hint(self.t("night.intro"));
        if v.running {
            self.warn(self.t("night.runningTitle"));
        }
        self.title(self.tv("night.queueTitle", &[("count", &v.queue.len().to_string())]));
        if v.queue.is_empty() {
            self.hint(self.t("night.empty"));
            return Ok(());
        }
        for (i, t) in v.queue.iter().enumerate() {
            let likely = self.money(t.quote.as_ref().map_or(0.0, |q| q.likely_usd));
            let blocked = if t.status == TaskStatus::Blocked { caution(format!(" {}", self.t("night.note.blocked"))) } else { String::new() };
            self.say(format!("{:>3}  {} {}{blocked}", i + 1, strong(title(t)), faint(self.tv("night.likely", &[("amount", &likely)]))));
        }
        let total: f64 = v.queue.iter().filter_map(|t| t.quote.as_ref()).map(|q| q.likely_usd).sum();
        self.hint(self.tv("night.totalLikely", &[("amount", &self.money(total))]));
        if self.ui().interactive && a.word(1).is_none() && !v.running {
            self.ui().gap();
            if let Choice::Number(_) = self.choose(&[self.tv("night.start", &[("count", &v.queue.len().to_string())])], false).await? {
                return self.night_start(a, true).await;
            }
        }
        Ok(())
    }

    /// `ask`: the three questions of the window (budget, hour, second try).
    async fn night_start(&self, a: &Args, ask: bool) -> Res {
        let s = self.settings();
        let mut budget = a.value("budget").map(str::to_string);
        let mut stop_at = a.value("stop-at").map(str::to_string);
        let mut retry = !a.has("no-retry");
        if ask {
            let typed = |v: String| (!v.is_empty()).then_some(v);
            let label = |k: &str, h: &str| format!("{}\n{} {} ", faint(self.t(h)), self.t(k), blue("›"));
            budget = typed(self.ui().prompt(&label("night.budget", "night.budgetHelp")).await.ok_or(Stop::Quit)?);
            stop_at = typed(self.ui().prompt(&label("night.stopAt", "night.stopAtHelp").replace('›', "(07:00) ›")).await.ok_or(Stop::Quit)?);
            self.say(self.t("night.retry"));
            retry = !matches!(self.choose(&[self.t("task.yes"), self.t("task.no")], false).await?, Choice::Number(1));
        }
        let budget_usd = budget.map(|b| self.amount_typed(&b)).transpose()?.map(|b| b / self.rate(&s));
        let stop_at = match stop_at {
            Some(h) => Some(text::next_at(&h).ok_or_else(|| Stop::Said(self.tv("cli.values", &[("values", "07:00")])))?),
            None => None,
        };
        self.hint(self.t("night.keepOpen"));
        let options = NightOptions { budget_usd, stop_at, retry_failed: retry, resume_margin_secs: 90 };
        let r = self.work(&self.t("night.preparing"), "night", Cost::default(), baguette_app::night_start(&self.state, options)).await?;
        if !self.json(&r) {
            self.night_report(&r);
        }
        Ok(())
    }

    fn night_report(&self, r: &NightReport) {
        self.title(self.t("night.reportTitle"));
        self.hint(self.tv("night.reportWhen", &[("start", &date(r.started_at)), ("end", &r.finished_at.map_or("…".into(), text::moment))]));
        for i in &r.items {
            let ok = match i.outcome {
                ItemOutcome::Done => mark(true),
                ItemOutcome::Failed | ItemOutcome::Stopped => mark(false),
                _ => caution("–"),
            };
            let mut foot = vec![self.t(&format!("night.outcome.{}", name(i.outcome))), self.money(i.cost_usd)];
            if i.pauses > 0 {
                foot.push(self.tv("night.pausedCount", &[("count", &i.pauses.to_string())]));
            }
            if i.retried {
                foot.push(self.t("night.retried"));
            }
            if let Some(n) = &i.note {
                foot.push(self.text().find(&format!("night.note.{n}")).unwrap_or(n).to_string());
            }
            self.say(format!("{ok} {} {}", strong(&i.title), faint(format!("{} · baguette task {}", foot.join(" · "), short(&i.task_id)))));
        }
        self.say(format!("{}{}", self.label("night.spent"), self.money(r.total_cost_usd)));
        if let Some(p) = r.pauses.last() {
            self.hint(self.tv("night.pausesLine", &[("count", &r.pauses.len().to_string()), ("time", &text::moment(p.until))]));
        }
        if r.cancelled {
            self.warn(self.t("night.cancelled"));
        }
    }

    // ---------- skills ----------

    /// The person's connectors, through Claude Code's own commands.
    pub async fn connectors(&mut self, a: &Args) -> Res {
        let p = self.project()?;
        let list = || baguette_app::connectors_list(&self.state, Some(p.id.clone()));
        let pid = Some(p.id.clone());
        match a.word(1).unwrap_or("list") {
            "list" => {
                // --last: the list Claude Code gave last time, at once (without asking it again).
                let last = if a.has("last") { baguette_app::connectors_cached(&self.state, pid.clone())? } else { None };
                let all = match last {
                    Some(l) => {
                        self.hint(self.t("connectors.lastKnown"));
                        l
                    }
                    None => self.work(&self.t("connectors.checking"), "", Cost::default(), list()).await?,
                };
                if self.json(&all) {
                    return Ok(());
                }
                self.title(self.t("connectors.title"));
                self.hint(self.t("connectors.intro"));
                for (i, c) in all.iter().enumerate() {
                    let from = match c.origin {
                        Origin::Account => self.t("connectors.origin.account"),
                        Origin::Plugin => self.tv("connectors.origin.plugin", &[("name", c.plugin.as_deref().unwrap_or_default())]),
                        Origin::Own => self.t("connectors.origin.own"),
                    };
                    let state = self.t(&format!("connectors.state.{}", name(c.state)));
                    let state = if c.state == State::Connected { format!("{} {state}", mark(true)) } else { caution(state) };
                    self.say(format!("{:>3}  {}  {state}  {}", i + 1, strong(&c.label), faint(from)));
                    if let Some(d) = &c.detail {
                        self.hint(format!("     {d}"));
                    }
                }
                self.ui().gap();
                self.hint(self.t("connectors.cliHint"));
            }
            "add" => {
                let (Some(n), Some(url)) = (a.word(2), a.word(3)) else { return Err(Stop::Usage("connectors")) };
                let scope = if a.has("account") { Scope::Account } else if a.has("everywhere") { Scope::Everywhere } else { Scope::Project };
                self.work(&self.t("connectors.adding"), "", Cost::default(), baguette_app::connector_add(&self.state, pid, n.to_string(), url.to_string(), scope)).await?;
                self.ok(self.tv("connectors.added", &[("name", n)]));
                self.hint(self.tv("connectors.signInNext", &[("name", n)]));
            }
            what @ ("remove" | "sign-in") => {
                let Some(n) = a.word(2) else { return Err(Stop::Usage("connectors")) };
                let all = self.work(&self.t("connectors.checking"), "", Cost::default(), list()).await?;
                let c = self.found(pick(&all, n, |c| &c.label).or_else(|| all.iter().find(|c| c.name == n || c.label.eq_ignore_ascii_case(n))), n)?.clone();
                if what == "sign-in" {
                    self.say(self.tv("connectors.signingIn", &[("name", &c.label)]));
                    self.work(&self.t("connectors.waitingBrowser"), "", Cost::default(), baguette_app::connector_sign_in(&self.state, pid, c.name.clone())).await?;
                    self.ok(self.tv("connectors.signedIn", &[("name", &c.label)]));
                    return Ok(());
                }
                match c.origin {
                    Origin::Account => {
                        self.say(self.t("connectors.accountRemove"));
                        self.open(ACCOUNT_CONNECTORS);
                        return Ok(());
                    }
                    Origin::Plugin => return Err(Stop::Said(self.tv("connectors.pluginRemove", &[("name", c.plugin.as_deref().unwrap_or_default())]))),
                    Origin::Own => {}
                }
                if !self.confirm(&self.tv("connectors.removeAsk", &[("name", &c.label)]), a).await? {
                    return Ok(());
                }
                self.work(&self.t("connectors.removing"), "", Cost::default(), baguette_app::connector_remove(&self.state, pid, c.name.clone())).await?;
                self.ok(self.tv("connectors.removed", &[("name", &c.label)]));
            }
            _ => return Err(Stop::Usage("connectors")),
        }
        Ok(())
    }

    pub async fn skills(&mut self, a: &Args) -> Res {
        match a.word(1).unwrap_or("list") {
            "list" => {
                let p = self.project()?;
                let list = baguette_app::skills_suggested(&self.state, p.id)?;
                if self.json(&list) {
                    return Ok(());
                }
                self.title(self.t("skills.suggest.title"));
                self.hint(self.t(if list.is_empty() { "skills.suggest.none" } else { "skills.suggest.intro" }));
                for (i, s) in list.iter().enumerate() {
                    let state = if s.installed { format!(" {}", mark(true)) } else { String::new() };
                    self.say(format!("{:>3}  {}{state} {}", i + 1, strong(&s.id), faint(format!("{} · {}", self.t(&format!("skills.source.{}", s.source)), s.license))));
                    self.say(format!("     {}", self.t(&format!("skills.catalog.{}", s.id))));
                    self.hint(format!("     {}", s.url));
                }
            }
            "find" => {
                let q = a.rest(2);
                if q.trim().is_empty() {
                    return Err(Stop::Usage("skills"));
                }
                let found = self.work(&self.t("skills.find.searching"), "", Cost::default(), baguette_app::skill_find(&self.state, q)).await?;
                if self.json(&found) {
                    return Ok(());
                }
                self.title(self.t("skills.find.title"));
                if found.is_empty() {
                    self.hint(self.t("skills.find.none"));
                    return Ok(());
                }
                for (i, s) in found.iter().enumerate() {
                    let known = if s.known { format!(" {}", mark(true)) } else { String::new() };
                    let lic = s.license.clone().unwrap_or_else(|| self.t("skills.find.noLicense"));
                    let stars = s.stars.map_or(String::new(), |n| format!(" · ★ {n}"));
                    self.say(format!("{:>3}  {}{known} {}", i + 1, strong(&s.name), faint(format!("{} · {lic}{stars}", s.repo))));
                    if !s.description.is_empty() {
                        self.say(format!("     {}", s.description));
                    }
                    self.hint(format!("     {}", s.url));
                }
                self.ui().gap();
                self.hint(self.t("skills.find.cliNext"));
            }
            "get" => {
                let Some(n) = a.word(2) else { return Err(Stop::Usage("skills")) };
                let found = baguette_app::skills_found(&self.state);
                let s = self.found(pick(&found, n, |s| &s.name), n)?.clone();
                let pid = if a.has("everywhere") { None } else { Some(self.project()?.id) };
                let o = self.work(&self.t("skills.find.installing"), "", Cost::default(), baguette_app::skill_install_found(&self.state, pid, s.clone())).await?;
                if self.json(&o) {
                    return Ok(());
                }
                match (&o.path, o.error.as_deref()) {
                    (Some(p), _) => self.ok(self.tv("skills.installed", &[("path", p)])),
                    (_, Some("skill_blocked_by_policy")) => self.warn(self.tv("skills.suggest.blocked", &[("score", &o.report.as_ref().map_or(0, |r| r.score).to_string())])),
                    (_, Some("skill_exists")) => self.ok(self.t("skills.suggest.installed")),
                    _ => self.warn(self.t("skills.suggest.failed")),
                }
            }
            "install" => {
                let p = self.project()?;
                let list = baguette_app::skills_suggested(&self.state, p.id.clone())?;
                let mut ids = Vec::new();
                for n in a.words.get(2..).unwrap_or_default() {
                    if n == "all" {
                        ids.extend(list.iter().filter(|s| !s.installed).map(|s| s.id.clone()));
                    } else {
                        ids.push(self.found(pick(&list, n, |s| &s.id), n)?.id.clone());
                    }
                }
                if ids.is_empty() && a.word(2).is_none() {
                    return Err(Stop::Usage("skills"));
                }
                self.install_skills(&p.id, ids).await?;
            }
            "installed" => {
                let list = self.installed_skills()?;
                if self.json(&list) {
                    return Ok(());
                }
                self.title(self.t("skills.mine.title"));
                if list.is_empty() {
                    self.hint(self.t("skills.mine.none"));
                    return Ok(());
                }
                for (i, s) in list.iter().enumerate() {
                    let from = s.source.as_ref().map_or_else(|| self.t("skills.mine.handmade"), |src| src.repo.clone());
                    self.say(format!("{:>3}  {} {}", i + 1, strong(&s.name), faint(format!("{} · {from}", self.t(&format!("skills.mine.{}", s.scope))))));
                    if !s.description.is_empty() {
                        self.say(format!("     {}", one_line(&s.description, 160)));
                    }
                }
                self.ui().gap();
                self.hint(self.t("skills.mine.cliNext"));
            }
            "remove" => {
                let Some(n) = a.word(2) else { return Err(Stop::Usage("skills")) };
                let list = self.installed_skills()?;
                let s = self.found(pick(&list, n, |s| &s.name).or_else(|| list.iter().find(|s| s.name == n)), n)?.clone();
                if !self.confirm(&self.tv("skills.mine.removeAsk", &[("name", &s.name), ("path", &s.path)]), a).await? {
                    return Ok(());
                }
                let pid = self.project().ok().map(|p| p.id);
                baguette_app::skill_remove(&self.state, pid, s.scope.clone(), s.name.clone())?;
                self.ok(self.tv("skills.mine.removed", &[("name", &s.name)]));
            }
            "updates" => {
                let pid = self.project().ok().map(|p| p.id);
                let found = self.work(&self.t("skills.mine.checking"), "", Cost::default(), baguette_app::skills_updates(&self.state, pid)).await?;
                if self.json(&found) {
                    return Ok(());
                }
                if found.is_empty() {
                    self.ok(self.t("skills.mine.upToDate"));
                    return Ok(());
                }
                self.title(self.tv("skills.mine.updatesFound", &[("count", &found.len().to_string())]));
                for (i, u) in found.iter().enumerate() {
                    self.say(format!("{:>3}  {} {}", i + 1, strong(&u.name), faint(format!("{} · {}", self.t(&format!("skills.mine.{}", u.scope)), &u.commit[..7.min(u.commit.len())]))));
                }
                self.ui().gap();
                self.hint(self.t("skills.mine.updateNext"));
            }
            "update" => {
                let Some(n) = a.word(2) else { return Err(Stop::Usage("skills")) };
                let pid = self.project().ok().map(|p| p.id);
                let list = self.installed_skills()?;
                let chosen: Vec<_> = if n == "all" {
                    let newer = self.work(&self.t("skills.mine.checking"), "", Cost::default(), baguette_app::skills_updates(&self.state, pid.clone())).await?;
                    if newer.is_empty() {
                        self.ok(self.t("skills.mine.upToDate"));
                        return Ok(());
                    }
                    newer.into_iter().map(|u| (u.scope, u.name)).collect()
                } else {
                    let s = self.found(pick(&list, n, |s| &s.name).or_else(|| list.iter().find(|s| s.name == n)), n)?;
                    vec![(s.scope.clone(), s.name.clone())]
                };
                for (scope, name) in chosen {
                    let o = self.work(&self.t("skills.mine.updating"), "", Cost::default(), baguette_app::skill_update(&self.state, pid.clone(), scope, name.clone())).await?;
                    match (&o.path, o.error.as_deref()) {
                        (Some(_), _) => self.ok(self.tv("skills.mine.updated", &[("name", &name)])),
                        (_, Some("up_to_date")) => self.ok(format!("{name}: {}", self.t("skills.mine.upToDate"))),
                        (_, Some("no_source")) => self.warn(format!("{name}: {}", self.t("skills.mine.noSource"))),
                        (_, Some("skill_blocked_by_policy")) => self.warn(format!("{name}: {}", self.tv("skills.mine.blocked", &[("score", &o.report.as_ref().map_or(0, |r| r.score).to_string())]))),
                        _ => self.warn(format!("{name}: {}", self.t("skills.suggest.failed"))),
                    }
                }
            }
            "scan" => {
                let dir = self.skill_folder(a)?;
                let r = baguette_app::skill_scan(&self.state, dir)?;
                if !self.json(&r) {
                    self.scan_report(&r);
                }
            }
            "add" => {
                let dir = self.skill_folder(a)?;
                let r = baguette_app::skill_scan(&self.state, dir.clone())?;
                self.scan_report(&r);
                let policy = self.settings().skill_policy;
                if r.has_skill_md && !policy.allows(&r) {
                    return Err(Stop::Said(self.tv("skills.blocked", &[("min", &policy.min_score().to_string())])));
                }
                let project = if a.has("everywhere") { None } else { Some(self.project()?.id) };
                let path = baguette_app::skill_install(&self.state, dir, project)?;
                if !self.json(&path) {
                    self.ok(self.tv("skills.installed", &[("path", &path)]));
                }
            }
            _ => return Err(Stop::Usage("skills")),
        }
        Ok(())
    }

    /// The skills installed in this project (when the folder is one) and for every project.
    fn installed_skills(&mut self) -> Res<Vec<baguette_core::skillhub::Installed>> {
        let pid = self.project().ok().map(|p| p.id);
        Ok(baguette_app::skills_installed(&self.state, pid)?)
    }

    fn skill_folder(&self, a: &Args) -> Res<String> {
        let f = a.rest(2);
        if f.is_empty() {
            return Err(Stop::Usage("skills"));
        }
        Ok(std::path::absolute(expand(&f)).unwrap_or_default().display().to_string())
    }

    async fn install_skills(&self, project: &str, ids: Vec<String>) -> Res {
        let out = self.work(&self.t("skills.suggest.installing"), "", Cost::default(), baguette_app::skills_install_suggested(&self.state, project.to_string(), ids)).await?;
        if self.json(&out) {
            return Ok(());
        }
        for o in &out {
            let why = match (&o.path, &o.report) {
                (Some(path), _) => {
                    self.ok(format!("{} {}", o.id, faint(self.tv("skills.installed", &[("path", path)]))));
                    continue;
                }
                (None, Some(r)) => self.tv("skills.suggest.blocked", &[("score", &r.score.to_string())]),
                (None, None) => self.t("skills.suggest.failed"),
            };
            self.warn(format!("{}: {why}", o.id));
        }
        Ok(())
    }

    fn scan_report(&self, r: &ScanReport) {
        self.title(&r.name);
        self.say(&r.description);
        if !r.has_skill_md {
            self.warn(self.t("skills.noSkillMd"));
        }
        let verdict = self.t(&format!("skills.verdict.{}", name(r.verdict)));
        let verdict = if r.verdict == Verdict::Trusted { format!("{} {verdict}", mark(true)) } else { caution(verdict) };
        self.say(format!("{}{}/100 · {verdict} · {}", self.label("skills.score"), strong(r.score.to_string()), self.tv("skills.files", &[("count", &r.files.to_string())])));
        if r.findings.is_empty() {
            self.hint(self.t("skills.none"));
        }
        for f in &r.findings {
            self.say(format!("  {} {}:{}", caution(self.t(&format!("skills.finding.{}", f.kind))), f.path, f.line));
            self.hint(format!("    {}", one_line(&f.excerpt, 160)));
        }
    }

    /// When a project opens: what suits it, suggested or installed as the settings say.
    /// What is new in this version, once, after an update.
    pub fn whats_new(&self) {
        if !baguette_app::whats_new(&self.state, "terminal".into()).unwrap_or(false) {
            return;
        }
        let key = format!("whatsNew.v{}", baguette_app::VERSION.replace('.', "_"));
        let Some(lines) = self.text().find(&key).map(str::to_string) else { return };
        self.title(self.tv("whatsNew.title", &[("version", baguette_app::VERSION)]));
        for l in lines.lines() {
            self.say(format!("  • {l}"));
        }
        self.ui().gap();
    }

    /// The daily copies, the error log, and moving Baguette to another computer.
    pub async fn data(&mut self, a: &Args) -> Res {
        let size = |b: u64| if b >= 1_048_576 { format!("{:.1} MB", b as f64 / 1_048_576.0) } else { format!("{} kB", b.div_ceil(1024)) };
        match a.word(1).unwrap_or("show") {
            "show" | "log" => {
                let d = baguette_app::data_safety(&self.state)?;
                if self.json(&d) {
                    return Ok(());
                }
                if a.word(1) != Some("log") {
                    self.title(self.t("data.title"));
                    self.hint(self.t("data.intro"));
                    if let Some(day) = &d.opened.restored_from {
                        self.warn(self.tv("data.restored", &[("day", day)]));
                    }
                    if d.opened.imported {
                        self.ok(self.t("data.imported"));
                    }
                    self.say(strong(self.t("data.backupsTitle")));
                    if d.backups.is_empty() {
                        self.hint(self.t("data.noBackup"));
                    }
                    for b in &d.backups {
                        self.say(format!("  {}  {}", b.day, faint(size(b.bytes))));
                    }
                    self.hint(self.tv("data.folder", &[("path", &d.folder)]));
                    match (&d.mirror_folder, &d.mirror_error) {
                        (Some(f), None) => self.hint(self.tv("data.mirrorOn", &[("path", f), ("count", &d.mirrored.len().to_string())])),
                        (Some(f), Some(_)) => self.warn(self.tv("data.mirrorFailed", &[("path", f)])),
                        (None, _) => self.hint(self.t("data.mirrorOff")),
                    }
                    self.ui().gap();
                }
                self.say(strong(self.t("data.logTitle")));
                if d.log.is_empty() {
                    self.hint(self.t("data.logEmpty"));
                }
                let all = a.word(1) == Some("log") || a.has("all");
                for l in d.log.iter().take(if all { usize::MAX } else { 10 }) {
                    self.say(format!("  {}  {}", faint(date(l.at)), l.text));
                }
                self.ui().gap();
                self.hint(self.t("data.cliNext"));
            }
            "mirror" => {
                let folder = match a.word(2) {
                    None => return Err(Stop::Usage("data")),
                    Some("off") => None,
                    Some(f) => Some(std::path::absolute(expand(f)).unwrap_or_else(|_| expand(f)).to_string_lossy().to_string()),
                };
                let asked = folder.clone().unwrap_or_default();
                let d = baguette_app::data_mirror_set(&self.state, folder).map_err(|_| Stop::Said(self.tv("data.mirrorMissing", &[("path", &asked)])))?;
                if self.json(&d) {
                    return Ok(());
                }
                match (&d.mirror_folder, &d.mirror_error) {
                    (Some(f), None) => self.ok(self.tv("data.mirrorOn", &[("path", f), ("count", &d.mirrored.len().to_string())])),
                    (Some(f), Some(_)) => self.warn(self.tv("data.mirrorFailed", &[("path", f)])),
                    (None, _) => self.ok(self.t("data.mirrorOff")),
                }
            }
            "backup" => {
                let list = baguette_app::data_backup(&self.state)?;
                if self.json(&list) {
                    return Ok(());
                }
                self.ok(self.t("data.backedUp"));
            }
            "export" => {
                let Some(to) = a.word(2) else { return Err(Stop::Usage("data")) };
                let to = expand(to);
                baguette_app::data_export(&self.state, to.to_string_lossy().to_string())?;
                self.ok(self.tv("data.exported", &[("path", &to.to_string_lossy())]));
            }
            "import" => {
                let Some(from) = a.word(2) else { return Err(Stop::Usage("data")) };
                let from = expand(from);
                if !self.confirm(&self.tv("data.importAsk", &[("path", &from.to_string_lossy())]), a).await? {
                    return Ok(());
                }
                baguette_app::data_import(&self.state, from.to_string_lossy().to_string()).map_err(|_| Stop::Said(self.t("data.importBad")))?;
                self.ok(self.t("data.importReadyCli"));
            }
            _ => return Err(Stop::Usage("data")),
        }
        Ok(())
    }

    pub async fn skills_banner(&mut self) -> Res {
        let mode = self.settings().skill_suggest;
        let p = self.project()?;
        if mode == SkillSuggest::Off {
            return Ok(());
        }
        let missing: Vec<_> = baguette_app::skills_suggested(&self.state, p.id.clone())?.into_iter().filter(|s| !s.installed).map(|s| s.id).collect();
        if missing.is_empty() {
            return Ok(());
        }
        if mode == SkillSuggest::Auto {
            return self.install_skills(&p.id, missing).await;
        }
        self.hint(format!("{}  → /skills", self.tv("skills.suggest.banner", &[("names", &missing.join(", "))])));
        Ok(())
    }

    /// The exchange rate of the currency shown.
    pub fn rate(&self, s: &baguette_core::settings::Settings) -> f64 {
        if s.currency == baguette_core::settings::Currency::Eur { s.usd_to_eur } else { 1.0 }
    }

    /// "2.5", "2,5" or "2,50 €".
    pub fn amount_typed(&self, v: &str) -> Res<f64> {
        let n: String = v.chars().filter(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | '-')).collect();
        n.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0).ok_or_else(|| Stop::Said(self.tv("cli.values", &[("values", "2.50")])))
    }

    /// What was used today (subscription) or spent (API key), in one line.
    pub fn connection_name(&self) -> String {
        self.t(if self.settings().connection_mode == ConnectionMode::Subscription { "onboarding.subscription" } else { "onboarding.apiKey" })
    }
}

/// `~/site` typed by hand in conversation mode, where no shell replaces it.
pub fn expand(path: &str) -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match (path.strip_prefix('~'), home) {
        (Some(rest), Some(h)) if rest.is_empty() || rest.starts_with(['/', '\\']) => PathBuf::from(h).join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(path),
    }
}
