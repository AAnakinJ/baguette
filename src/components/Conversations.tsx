import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import { cutShort, HEAVY_CONTEXT } from "../lib/types";
import { LiveWork } from "./LiveWork";
import { Timeline } from "./Timeline";
import type { Conversation, ConversationSummary, ConversationsView, ConvEntry, ConvMeta, ConvStep, ProjectView, SearchHit, TaskRecord } from "../lib/types";
import { compact, date, dollars } from "../lib/format";
import { Markdown } from "../lib/markdown";
import { Card, ErrorBanner, Segmented, Spinner } from "../lib/ui";

type Source = "all" | "alone" | "baguette";
type Tab = "chat" | "plans" | "files";

/** Groups shown at first, and added by each "older" click, in a long conversation. */
const PAGE = 250;

/** Every conversation Claude Code kept for this project, with or without Baguette. */
export function Conversations({ project, reload, onOpen, onChanged }: { project: ProjectView; reload: number; onOpen: (c: ConversationSummary) => void; onChanged: () => void }) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const projectId = project.project.id;
  const [view, setView] = useState<ConversationsView | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [query, setQuery] = useState("");
  const [source, setSource] = useState<Source>("all");
  const [showHidden, setShowHidden] = useState(false);

  useEffect(() => {
    api.conversationsList(projectId).then(setView).catch(setError);
  }, [projectId, reload]);

  const items = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (view?.items ?? []).filter(
      (c) =>
        (showHidden || !c.hidden) &&
        (source === "all" || (source === "baguette") === (c.task_id !== null)) &&
        (!q || c.title.toLowerCase().includes(q) || (c.subtitle ?? "").toLowerCase().includes(q)),
    );
  }, [view, query, source, showHidden]);
  const hiddenCount = (view?.items ?? []).filter((c) => c.hidden).length;
  const totalTokens = (view?.items ?? []).reduce((n, c) => n + c.tokens, 0);
  const totalCost = (view?.items ?? []).reduce((n, c) => n + c.cost_usd, 0);

  const keepLonger = async () => {
    try {
      const days = await api.claudeKeepDaysSet(365);
      setView((v) => (v ? { ...v, keep_days: days } : v));
    } catch (e) {
      setError(e);
    }
  };

  return (
    <Card title={`${t("conversations.title")} · ${project.project.name}`}>
      <ErrorBanner error={error} t={t} />
      <p className="muted small">{t("conversations.intro")}</p>
      {view && view.keep_days < 365 && (
        <div className="conv-keep small">
          <span>{t("conversations.keepDays", { count: view.keep_days })}</span>
          <button className="btn-ghost btn-small" onClick={keepLonger}>
            {t("conversations.keepYear")}
          </button>
        </div>
      )}
      {!view && !error && <Spinner label={t("app.loading")} />}
      {view && view.items.length === 0 && <p className="muted">{t("conversations.empty")}</p>}
      {view && view.items.length > 0 && (
        <>
          {totalTokens > 0 && (
            <p className="conv-total small" title={t("conversations.tokensHelp")}>
              {t("conversations.projectTotal", { tokens: compact(totalTokens, lang), cost: dollars(totalCost, lang) })}
            </p>
          )}
          <div className="conv-filters">
            <input type="search" placeholder={t("conversations.search")} value={query} onChange={(e) => setQuery(e.target.value)} aria-label={t("conversations.search")} />
            <Segmented
              label={t("conversations.source")}
              value={source}
              options={[
                { value: "all", label: t("conversations.all") },
                { value: "alone", label: t("conversations.alone") },
                { value: "baguette", label: "Baguette" },
              ]}
              onChange={setSource}
            />
          </div>
          {hiddenCount > 0 && (
            <label className="toggle small">
              <input type="checkbox" checked={showHidden} onChange={(e) => setShowHidden(e.target.checked)} />
              <span>{t("conversations.showHidden", { count: hiddenCount })}</span>
            </label>
          )}
          {items.length === 0 && <p className="muted">{t("conversations.noMatch")}</p>}
          <ul className="history">
            {items.map((c) => (
              <li key={c.id} className={`conv-item${c.hidden ? " conv-hidden" : ""}`}>
                <button className="link-row" onClick={() => onOpen(c)}>
                  <span className="grow conv-row">
                    <strong>
                      {c.pinned && <span aria-label={t("conversations.pinned")}>📌 </span>}
                      {c.title}
                    </strong>
                    {c.subtitle && <span className="conv-sub">{c.subtitle}</span>}
                    <span className="muted small">
                      {date(c.updated_at, lang)}
                      {c.tokens > 0 && ` · ${t("conversations.tokens", { tokens: compact(c.tokens, lang) })}`}
                      {c.compactions > 0 && ` · ${t("conversations.compactions", { count: c.compactions })}`}
                      {c.hidden && ` · ${t("conversations.hiddenTag")}`}
                    </span>
                  </span>
                  <span className={`tag ${c.task_id ? "tag-done" : ""}`}>{c.task_id ? "Baguette" : "Claude Code"}</span>
                </button>
                <ConvMenu c={c} onChanged={onChanged} onError={setError} />
              </li>
            ))}
          </ul>
        </>
      )}
    </Card>
  );
}

/** "⋯" next to a conversation: rename, pin, hide (kept by Baguette; Claude Code's files are not
 * changed). */
export function ConvMenu({ c, onChanged, onError, small }: { c: ConversationSummary; onChanged: () => void; onError?: (e: unknown) => void; small?: boolean }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [name, setName] = useState(c.title);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) {
        setOpen(false);
        setRenaming(false);
      }
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);

  const change = async (meta: ConvMeta) => {
    try {
      await api.conversationMetaSet(c.id, meta);
      setOpen(false);
      setRenaming(false);
      onChanged();
    } catch (e) {
      onError?.(e);
    }
  };

  return (
    <div className={`conv-menu${small ? " small" : ""}`} ref={box}>
      <button
        className="btn-ghost btn-small conv-menu-btn"
        aria-label={t("conversations.menu")}
        aria-expanded={open}
        title={t("conversations.menu")}
        onClick={(e) => {
          e.stopPropagation();
          setName(c.title);
          setOpen((o) => !o);
        }}
      >
        ⋯
      </button>
      {open && (
        <div className="conv-menu-pop" role="menu">
          {renaming ? (
            <form
              className="conv-rename"
              onSubmit={(e) => {
                e.preventDefault();
                void change({ title: name });
              }}
            >
              <input autoFocus value={name} maxLength={200} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Escape" && setRenaming(false)} aria-label={t("conversations.rename")} />
              <button type="submit" className="btn-small">
                {t("conversations.renameSave")}
              </button>
              <button type="button" className="btn-ghost btn-small" onClick={() => void change({ title: "" })} title={t("conversations.renameResetHelp")}>
                {t("conversations.renameReset")}
              </button>
            </form>
          ) : (
            <>
              <button role="menuitem" onClick={() => setRenaming(true)}>
                ✎ {t("conversations.rename")}
              </button>
              <button role="menuitem" onClick={() => void change({ pinned: !c.pinned })}>
                📌 {c.pinned ? t("conversations.unpin") : t("conversations.pin")}
              </button>
              <button role="menuitem" onClick={() => void change({ hidden: !c.hidden })}>
                {c.hidden ? `👁 ${t("conversations.unhide")}` : `🙈 ${t("conversations.hide")}`}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}

/** What was said in the conversations of every project. */
export function SearchResults({ query, onOpen }: { query: string; onOpen: (hit: SearchHit) => void }) {
  const { t, i18n } = useTranslation();
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    let stale = false;
    setHits(null);
    setError(null);
    api
      .conversationsSearch(query)
      .then((h) => !stale && setHits(h))
      .catch((e) => !stale && setError(e));
    return () => {
      stale = true;
    };
  }, [query]);

  const words = query.trim();
  return (
    <Card title={t("conversations.searchResults", { query: words })}>
      <ErrorBanner error={error} t={t} />
      {words.length < 2 && <p className="muted">{t("conversations.searchShort")}</p>}
      {words.length >= 2 && !hits && !error && <Spinner label={t("conversations.searching")} />}
      {hits && hits.length === 0 && <p className="muted">{t("conversations.searchNone")}</p>}
      {hits && hits.length > 0 && (
        <ul className="history">
          {hits.map((h) => (
            <li key={h.id}>
              <button className="link-row" onClick={() => onOpen(h)}>
                <span className="grow conv-row">
                  <strong>{h.title}</strong>
                  <span className="conv-sub">
                    <Highlight text={h.snippet} query={words} />
                  </span>
                  <span className="muted small">
                    {h.project_name} · {date(h.updated_at, i18n.language)} · {t("conversations.searchCount", { count: h.count })}
                  </span>
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

/** `text` with each place it says `query` marked (case ignored). */
function Highlight({ text, query }: { text: string; query: string }) {
  const q = query.toLowerCase();
  const parts: React.ReactNode[] = [];
  const lower = text.toLowerCase();
  let from = 0;
  for (let at = lower.indexOf(q); q && at !== -1; at = lower.indexOf(q, at + q.length)) {
    parts.push(text.slice(from, at), <mark key={at}>{text.slice(at, at + q.length)}</mark>);
    from = at + q.length;
  }
  parts.push(text.slice(from));
  return <>{parts}</>;
}

/** "Continue here": a new request in this conversation, prepared like any other (quote, proof).
 * When the conversation is heavy, starting fresh with a summary is offered first. */
function ContinueHere({ projectId, id, contextTokens, onPrepared }: { projectId: string; id: string; contextTokens: number; onPrepared: (task: TaskRecord) => void }) {
  const { t, i18n } = useTranslation();
  const [text, setText] = useState("");
  const [busy, setBusy] = useState<"continue" | "restart" | null>(null);
  const [error, setError] = useState<unknown>(null);
  const heavy = contextTokens >= HEAVY_CONTEXT;
  const send = async (how: "continue" | "restart") => {
    setBusy(how);
    setError(null);
    try {
      const request = text.trim();
      onPrepared(await (how === "restart" ? api.conversationRestart(projectId, id, request) : api.conversationContinue(projectId, id, request)));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
    }
  };
  const ready = text.trim().length > 0 && busy === null;
  return (
    <div className="conv-continue">
      <h4>{t("conversations.continueTitle")}</h4>
      {heavy ? (
        <p className="conv-heavy small" role="status">
          {t("conversations.heavy", { tokens: compact(contextTokens, i18n.language) })}
        </p>
      ) : (
        <p className="muted small">{t("conversations.continueHelp")}</p>
      )}
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <textarea
        rows={3}
        value={text}
        placeholder={t("conversations.continuePlaceholder")}
        aria-label={t("conversations.continueTitle")}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && ready) void send(heavy ? "restart" : "continue");
        }}
      />
      <div className="row">
        {heavy ? (
          <>
            <button disabled={!ready} onClick={() => void send("restart")} title={t("conversations.restartHelp")}>
              {busy === "restart" ? t("conversations.continuePreparing") : t("conversations.restartButton")}
            </button>
            <button className="btn-ghost" disabled={!ready} onClick={() => void send("continue")}>
              {busy === "continue" ? t("conversations.continuePreparing") : t("conversations.continueAnyway")}
            </button>
          </>
        ) : (
          <>
            <button disabled={!ready} onClick={() => void send("continue")}>
              {busy === "continue" ? t("conversations.continuePreparing") : t("conversations.continueButton")}
            </button>
            <button className="btn-ghost btn-small" disabled={!ready} onClick={() => void send("restart")} title={t("conversations.restartHelp")}>
              {busy === "restart" ? t("conversations.continuePreparing") : t("conversations.restartButton")}
            </button>
          </>
        )}
      </div>
    </div>
  );
}

/** Items of the project's single thread: a line where each session starts, then its messages. */
type ThreadItem = { kind: "session"; conv: Conversation; summary: ConversationSummary } | { kind: "shown"; shown: Shown; key: string };

/** Every conversation of the project, oldest first, read as one long conversation that goes on:
 * a thin line marks where each session started. The latest sessions load first, older ones on
 * demand. */
/** "Revenir ici" on a Baguette task of the thread: the project goes back to how it was just after
 * that task (the files of now are saved first, so it can be undone). */
function BackHere({ projectId, taskId }: { projectId: string; taskId: string }) {
  const { t } = useTranslation();
  const [step, setStep] = useState<"idle" | "confirm" | "busy" | "done">("idle");
  const [error, setError] = useState<unknown>(null);
  const go = async () => {
    setStep("busy");
    try {
      const task = await api.taskGet(taskId);
      const snap = [...(task.attempts ?? [])].reverse().find((a) => a.snapshot_after)?.snapshot_after;
      if (!snap) throw { code: "not_found", message: t("timeline.empty") };
      await api.timelineRestore(projectId, snap);
      setStep("done");
    } catch (e) {
      setError(e);
      setStep("idle");
    }
  };
  if (step === "done") return <span className="ok-text small">✓ {t("timeline.restored")}</span>;
  return (
    <>
      {step === "confirm" ? (
        <span className="row thread-back">
          <span className="warn-text small">{t("timeline.confirm")}</span>
          <button className="btn-ghost btn-small" onClick={() => setStep("idle")}>
            {t("health.cancel")}
          </button>
          <button className="btn-small" onClick={() => void go()}>
            {t("health.confirm")}
          </button>
        </span>
      ) : (
        <button className="btn-ghost btn-small thread-back" disabled={step === "busy"} onClick={() => setStep("confirm")} title={t("thread.backHint")}>
          ↺ {t("timeline.restore")}
        </button>
      )}
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
    </>
  );
}

export function ProjectThread({ project, reload, onOpenTask, onOpenConversation, onLatest, followed }: { followed?: string | null; project: ProjectView; reload: number; onOpenTask: (taskId: string, resume?: boolean) => void; onOpenConversation: (c: ConversationSummary) => void; onLatest?: (c: { id: string; contextTokens: number } | null) => void }) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const projectId = project.project.id;
  const [sessions, setSessions] = useState<ConversationSummary[] | null>(null);
  const [loaded, setLoaded] = useState<Conversation[]>([]);
  const [count, setCount] = useState(PAGE);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const end = useRef<HTMLDivElement>(null);
  const scrolled = useRef(false);

  useEffect(() => {
    let stale = false;
    setError(null);
    api
      .conversationsList(projectId)
      .then(async (v) => {
        const list = v.items.filter((c) => !c.hidden).sort((a, b) => a.started_at - b.started_at || a.updated_at - b.updated_at);
        if (stale) return;
        setSessions(list);
        setCount(PAGE);
        scrolled.current = false;
        const last = list[list.length - 1];
        setLoaded(last ? [await api.conversationGet(projectId, last.id)] : []);
      })
      .catch((e) => !stale && setError(e));
    return () => {
      stale = true;
    };
  }, [projectId, reload]);

  const items = useMemo<ThreadItem[]>(() => {
    if (!sessions) return [];
    const out: ThreadItem[] = [];
    for (const conv of loaded) {
      const summary = sessions.find((s) => s.id === conv.id);
      if (!summary) continue;
      out.push({ kind: "session", conv, summary });
      group(conv.entries).forEach((shown, i) => out.push({ kind: "shown", shown, key: `${conv.id}-${i}` }));
    }
    return out;
  }, [loaded, sessions]);

  const notLoaded = sessions ? sessions.length - loaded.length : 0;
  const hiddenItems = Math.max(0, items.length - count);

  useEffect(() => {
    if (!scrolled.current && loaded.length > 0) {
      scrolled.current = true;
      // The page of the task under way, or the box for the next request, under the thread.
      const flow = document.querySelector(".main .flow");
      if (flow) flow.scrollIntoView({ block: "start" });
      else end.current?.scrollIntoView({ block: "end" });
    }
  }, [loaded]);

  // The box for the next request, under the thread, goes on in its latest conversation.
  const latestConv = loaded[loaded.length - 1];
  useEffect(() => {
    if (!sessions) return;
    onLatest?.(latestConv ? { id: latestConv.id, contextTokens: latestConv.context_tokens } : null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [latestConv?.id, latestConv?.context_tokens, sessions]);

  const older = async () => {
    if (hiddenItems > 0) {
      setCount((c) => c + PAGE);
      return;
    }
    if (!sessions || notLoaded <= 0) return;
    setLoading(true);
    try {
      const previous = sessions[notLoaded - 1];
      const conv = await api.conversationGet(projectId, previous.id);
      setLoaded((l) => [conv, ...l]);
      setCount((c) => c + PAGE);
    } catch (e) {
      setError(e);
    } finally {
      setLoading(false);
    }
  };

  const totalTokens = (sessions ?? []).reduce((n, c) => n + c.tokens, 0);
  return (
    <>
    <LiveWork projectId={projectId} onOpenTask={onOpenTask} skip={followed ?? null} />
    <Card title={`${t("thread.title")} · ${project.project.name}`}>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      {!sessions && !error && <Spinner label={t("app.loading")} />}
      {sessions && sessions.length === 0 && <p className="muted">{t("thread.empty")}</p>}
      {sessions && sessions.length > 0 && (
        <details className="thread-points">
          <summary className="small muted">{t("thread.allPoints")}</summary>
          <Timeline projectId={projectId} />
        </details>
      )}
      {sessions && sessions.length > 0 && (
        <>
          <p className="muted small">
            {t("thread.intro", { count: sessions.length })}
            {totalTokens > 0 && ` · ${t("conversations.tokens", { tokens: compact(totalTokens, lang) })}`}
          </p>
          <div className="conv">
            {(hiddenItems > 0 || notLoaded > 0) && (
              <button className="btn-ghost conv-older" disabled={loading} onClick={() => void older()}>
                ↑ {hiddenItems > 0 ? t("conversations.older", { count: hiddenItems }) : t("thread.olderSessions", { count: notLoaded })}
              </button>
            )}
            {items.slice(hiddenItems).map((it) =>
              it.kind === "session" ? (
                <div key={`s-${it.conv.id}`} className="thread-session">
                  <span className="thread-line" aria-hidden />
                  <button className="thread-label" onClick={() => onOpenConversation(it.summary)} title={t("thread.openAlone")}>
                    {it.summary.pinned && "📌 "}
                    {it.summary.title} · {date(it.conv.started_at, lang)}
                    {it.summary.task_id ? " · Baguette" : ""}
                  </button>
                  <span className="thread-line" aria-hidden />
                  {it.summary.task_id && <BackHere projectId={projectId} taskId={it.summary.task_id} />}
                </div>
              ) : it.shown.kind === "actions" ? (
                <Actions key={it.key} actions={it.shown.actions} />
              ) : (
                <EntryView key={it.key} entry={it.shown.entry} />
              ),
            )}
          </div>
        </>
      )}
      <div ref={end} />
    </Card>
    </>
  );
}

/** Consecutive actions shown as one foldable line. */
type Shown = { kind: "entry"; entry: ConvEntry } | { kind: "actions"; actions: Extract<ConvEntry, { kind: "action" }>[] };

export function group(entries: ConvEntry[]): Shown[] {
  const out: Shown[] = [];
  for (const e of entries) {
    const last = out[out.length - 1];
    if (e.kind === "action") {
      if (last?.kind === "actions") last.actions.push(e);
      else out.push({ kind: "actions", actions: [e] });
    } else out.push({ kind: "entry", entry: e });
  }
  return out;
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

/** One conversation, from its first message to its last, compactions included. */
export function ConversationDetail({ projectId, id, taskId, onBack, onOpenTask }: { projectId: string; id: string; taskId: string | null; onBack: () => void; onOpenTask: (taskId: string, resume?: boolean) => void }) {
  const tokenLine = (c: Conversation, lang: string) => {
    const u = c.tokens;
    const all = u.input_tokens + u.output_tokens + u.cache_creation_input_tokens + u.cache_read_input_tokens;
    return { all, parts: [u.input_tokens, u.output_tokens, u.cache_read_input_tokens, u.cache_creation_input_tokens].map((n) => compact(n, lang)), cost: dollars(c.cost_usd, lang) };
  };
  const { t, i18n } = useTranslation();
  const [conv, setConv] = useState<Conversation | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [tab, setTab] = useState<Tab>("chat");
  const [shownFile, setShownFile] = useState<{ path: string; text: string } | null>(null);
  const [count, setCount] = useState(PAGE);
  const end = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setConv(null);
    setError(null);
    setTab("chat");
    setShownFile(null);
    setCount(PAGE);
    api.conversationGet(projectId, id).then(setConv).catch(setError);
  }, [projectId, id]);

  const plans = useMemo(() => (conv?.entries ?? []).filter((e): e is Extract<ConvEntry, { kind: "plan" }> => e.kind === "plan"), [conv]);
  const shown = useMemo(() => group(conv?.entries ?? []), [conv]);
  const older = Math.max(0, shown.length - count);

  // Like Claude Code: a conversation opens on its latest messages.
  useEffect(() => {
    if (conv) end.current?.scrollIntoView({ block: "end" });
  }, [conv]);

  const openFile = async (path: string, reveal: boolean) => {
    try {
      const text = await api.conversationFile(projectId, id, path, reveal);
      if (text !== null) setShownFile({ path, text });
    } catch (e) {
      setError(e);
    }
  };

  return (
    <div className="stack">
      <div className="row">
        <button className="btn-ghost" onClick={onBack}>
          ← {t("conversations.back")}
        </button>
        {taskId && (
          <button className="btn-ghost" onClick={() => onOpenTask(taskId)}>
            {t("conversations.openTask")}
          </button>
        )}
      </div>
      <Card title={conv?.title ?? t("conversations.title")}>
        <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
        {!conv && !error && <Spinner label={t("app.loading")} />}
        {conv && (
          <>
            <p className="muted small">
              {date(conv.started_at, i18n.language)} → {date(conv.updated_at, i18n.language)} · <span className="tag">{taskId ? "Baguette" : "Claude Code"}</span>
              {conv.folder && <span className="mono"> · {conv.folder}</span>}
            </p>
            {(() => {
              const tk = tokenLine(conv, i18n.language);
              if (tk.all === 0) return null;
              return (
                <p className="conv-total small" title={t("conversations.tokensHelp")}>
                  {t("conversations.tokensDetail", { tokens: compact(tk.all, i18n.language), input: tk.parts[0], output: tk.parts[1], read: tk.parts[2], written: tk.parts[3], cost: tk.cost })}
                </p>
              );
            })()}
            <Segmented
              label={t("conversations.title")}
              value={tab}
              options={[
                { value: "chat", label: t("conversations.chat") },
                { value: "plans", label: `${t("conversations.plans")} (${plans.length})` },
                { value: "files", label: `${t("conversations.files")} (${conv.files.length})` },
              ]}
              onChange={setTab}
            />
            {tab === "chat" && (
              <div className="conv">
                {older > 0 && (
                  <button className="btn-ghost conv-older" onClick={() => setCount((c) => c + PAGE)}>
                    ↑ {t("conversations.older", { count: older })}
                  </button>
                )}
                {shown.length === 0 && <p className="muted">{t("conversations.nothing")}</p>}
                {shown.slice(older).map((s, i) => (s.kind === "actions" ? <Actions key={older + i} actions={s.actions} /> : <EntryView key={older + i} entry={s.entry} />))}
              </div>
            )}
            {tab === "plans" && (
              <div className="conv">
                {plans.length === 0 && <p className="muted">{t("conversations.noPlan")}</p>}
                {plans.map((p, i) => (
                  <div key={i} className="conv-plan">
                    <span className="muted small">{date(p.at, i18n.language)}</span>
                    <Markdown text={p.text} />
                  </div>
                ))}
              </div>
            )}
            {tab === "files" && (
              <>
                {conv.files.length === 0 && <p className="muted">{t("conversations.noFile")}</p>}
                <ul className="conv-files">
                  {conv.files.map((f) => (
                    <li key={f.path}>
                      <span className="grow">
                        <strong>{fileName(f.path)}</strong>
                        <span className="muted small mono">{f.path}</span>
                      </span>
                      <span className="tag">{f.written ? t("conversations.written") : t("conversations.edited")}</span>
                      {f.exists ? (
                        <>
                          <button className="btn-ghost btn-small" onClick={() => openFile(f.path, false)}>
                            {t("conversations.view")}
                          </button>
                          <button className="btn-ghost btn-small" onClick={() => openFile(f.path, true)}>
                            {t("conversations.reveal")}
                          </button>
                        </>
                      ) : (
                        <span className="muted small">{t("conversations.gone")}</span>
                      )}
                    </li>
                  ))}
                </ul>
                {shownFile && (
                  <div className="conv-file">
                    <div className="row">
                      <strong className="grow mono small">{fileName(shownFile.path)}</strong>
                      <button className="btn-ghost btn-small" onClick={() => setShownFile(null)} aria-label={t("conversations.close")}>
                        ✕
                      </button>
                    </div>
                    <pre>{shownFile.text}</pre>
                  </div>
                )}
              </>
            )}
          </>
        )}
        {conv && tab === "chat" && <ContinueHere projectId={projectId} id={id} contextTokens={conv.context_tokens} onPrepared={(task) => onOpenTask(task.id, cutShort(task))} />}
        <div ref={end} />
      </Card>
    </div>
  );
}

function Actions({ actions }: { actions: Extract<ConvEntry, { kind: "action" }>[] }) {
  const { t } = useTranslation();
  return (
    <details className="conv-actions">
      <summary>
        {t("conversations.actions", { count: actions.length })}
        <span className="muted"> · {[...new Set(actions.map((a) => a.what))].slice(0, 3).join(", ")}</span>
      </summary>
      <ul>
        {actions.map((a, i) => (
          <li key={i}>
            <span className="tag">{a.tool}</span> {a.what}
          </li>
        ))}
      </ul>
    </details>
  );
}

function Steps({ steps }: { steps: ConvStep[] }) {
  return (
    <ul className="conv-steps">
      {steps.map((s, i) => (
        <li key={i} className={s.status}>
          <span aria-hidden>{s.status === "completed" ? "✓" : s.status === "in_progress" ? "▸" : "○"}</span> {s.text}
        </li>
      ))}
    </ul>
  );
}

function EntryView({ entry }: { entry: ConvEntry }) {
  const { t, i18n } = useTranslation();
  switch (entry.kind) {
    case "you":
      return (
        <div className="conv-msg you">
          <span className="conv-who">{t("conversations.you")}</span>
          <p>{entry.text}</p>
        </div>
      );
    case "claude":
      return (
        <div className="conv-msg claude">
          <span className="conv-who">Claude</span>
          <Markdown text={entry.text} />
        </div>
      );
    case "plan":
      return (
        <details className="conv-plan" open>
          <summary>
            {t("conversations.plan")} <span className="muted small">{date(entry.at, i18n.language)}</span>
          </summary>
          <Markdown text={entry.text} />
        </details>
      );
    case "steps":
      return <Steps steps={entry.steps} />;
    case "compacted":
      return (
        <details className="conv-compacted">
          <summary>
            <span>{t("conversations.compacted")}</span>
            <span className="muted small"> · {date(entry.at, i18n.language)}</span>
          </summary>
          <p className="muted small">{t("conversations.compactedHelp")}</p>
          <Markdown text={entry.text} />
        </details>
      );
    default:
      return null;
  }
}
