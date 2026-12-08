import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import type { Conversation, ConversationSummary, ConversationsView, ConvEntry, ConvStep, ProjectView } from "../lib/types";
import { date } from "../lib/format";
import { Markdown } from "../lib/markdown";
import { Card, ErrorBanner, Segmented, Spinner } from "../lib/ui";

type Source = "all" | "alone" | "baguette";
type Tab = "chat" | "plans" | "files";

/** Groups shown at first, and added by each "older" click, in a long conversation. */
const PAGE = 250;

/** Every conversation Claude Code kept for this project, with or without Baguette. */
export function Conversations({ project, onOpen }: { project: ProjectView; onOpen: (c: ConversationSummary) => void }) {
  const { t, i18n } = useTranslation();
  const projectId = project.project.id;
  const [view, setView] = useState<ConversationsView | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [query, setQuery] = useState("");
  const [source, setSource] = useState<Source>("all");

  useEffect(() => {
    setView(null);
    api.conversationsList(projectId).then(setView).catch(setError);
  }, [projectId]);

  const items = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (view?.items ?? []).filter(
      (c) =>
        (source === "all" || (source === "baguette") === (c.task_id !== null)) &&
        (!q || c.title.toLowerCase().includes(q) || (c.subtitle ?? "").toLowerCase().includes(q)),
    );
  }, [view, query, source]);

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
          {items.length === 0 && <p className="muted">{t("conversations.noMatch")}</p>}
          <ul className="history">
            {items.map((c) => (
              <li key={c.id}>
                <button className="link-row" onClick={() => onOpen(c)}>
                  <span className="grow conv-row">
                    <strong>{c.title}</strong>
                    {c.subtitle && <span className="conv-sub">{c.subtitle}</span>}
                    <span className="muted small">
                      {date(c.updated_at, i18n.language)}
                      {c.compactions > 0 && ` · ${t("conversations.compactions", { count: c.compactions })}`}
                    </span>
                  </span>
                  <span className={`tag ${c.task_id ? "tag-done" : ""}`}>{c.task_id ? "Baguette" : "Claude Code"}</span>
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
    </Card>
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
export function ConversationDetail({ projectId, id, taskId, onBack, onOpenTask }: { projectId: string; id: string; taskId: string | null; onBack: () => void; onOpenTask: (taskId: string) => void }) {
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
