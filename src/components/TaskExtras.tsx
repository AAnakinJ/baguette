import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, openUrl } from "../lib/api";
import type { TaskHelp, TaskRecord } from "../lib/types";
import { Card, ErrorBanner } from "../lib/ui";

/** "Claude asks you": the questions Claude stopped on (or ended with), and the box to answer. */
export function QuestionCard({ task, busy, onAnswer }: { task: TaskRecord; busy: boolean; onAnswer: (text: string) => void }) {
  const { t } = useTranslation();
  const a = task.attempts?.[task.attempts.length - 1];
  const [text, setText] = useState("");
  if (!a?.questions?.length || !a.session_id) return null;
  const paused = a.stopped === "question";
  const ready = text.trim().length > 0 && !busy;
  return (
    <Card title={`❓ ${t("task.asksTitle")}`} tone={paused ? "warn" : undefined}>
      <ul className="asks">
        {a.questions.map((q, i) => (
          <li key={i}>{q}</li>
        ))}
      </ul>
      {paused && <p className="muted small">{t("task.asksHint")}</p>}
      <textarea
        rows={3}
        value={text}
        placeholder={t("task.answerPlaceholder")}
        aria-label={t("task.asksTitle")}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && ready) onAnswer(text.trim());
        }}
        autoFocus={paused}
      />
      <div className="row end">
        <button className="btn" disabled={!ready} onClick={() => onAnswer(text.trim())}>
          {t("task.answerSend")}
        </button>
      </div>
    </Card>
  );
}

/** "Launch": one button per way to start what the task made (Browser, Android...). */
export function LaunchBar({ task }: { task: TaskRecord }) {
  const { t } = useTranslation();
  const a = task.attempts?.[task.attempts.length - 1];
  const [started, setStarted] = useState<number | null>(null);
  const [error, setError] = useState<unknown>(null);
  const launches = a?.stopped === "question" ? [] : (a?.launches ?? []);
  if (launches.length === 0) return null;
  return (
    <Card title={t("task.launchTitle")}>
      <div className="row wrap launch-bar">
        {launches.map((l, i) => (
          <button
            key={i}
            className={i === 0 ? "btn" : "btn-ghost"}
            title={[l.command, l.open].filter(Boolean).join("  →  ")}
            onClick={async () => {
              setError(null);
              try {
                await api.taskLaunch(task.id, i);
                setStarted(i);
              } catch (e) {
                setError(e);
              }
            }}
          >
            ▶ {l.label ? t("task.launchAs", { label: l.label }) : t("task.launch")}
          </button>
        ))}
      </div>
      <p className="muted small">{started !== null ? `✓ ${t("task.launchStarted")}` : t("task.launchHint")}</p>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
    </Card>
  );
}

const ACCOUNT_CONNECTORS = "https://claude.ai/settings/connectors";

/** Before a task runs: the skills that may help it, and the services it names that are not
 * connected to Claude yet. Nothing is installed or connected without a click. */
export function HelpCard({ task, projectId }: { task: TaskRecord; projectId: string }) {
  const { t } = useTranslation();
  const [help, setHelp] = useState<TaskHelp | null>(null);
  const [installed, setInstalled] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState(false);
  const [error, setError] = useState<unknown>(null);
  useEffect(() => {
    let live = true;
    api
      .taskSuggestions(task.id)
      .then((h) => live && setHelp(h))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [task.id]);
  if (closed || !help || (help.skills.length === 0 && help.connectors.length === 0)) return null;
  const left = help.skills.filter((s) => !installed.includes(s.id));
  return (
    <Card title={t("help.title")} actions={<button className="btn-ghost btn-small" onClick={() => setClosed(true)}>{t("help.later")}</button>}>
      {left.length > 0 && (
        <div className="stack">
          <p className="small">{t("help.skills", { names: left.map((s) => s.id).join(", ") })}</p>
          <div className="row">
            <button
              className="btn-small"
              disabled={busy}
              onClick={async () => {
                setBusy(true);
                try {
                  const out = await api.skillsInstallSuggested(projectId, left.map((s) => s.id));
                  setInstalled((x) => [...x, ...out.filter((o) => o.path).map((o) => o.id)]);
                } catch (e) {
                  setError(e);
                } finally {
                  setBusy(false);
                }
              }}
            >
              {busy ? "…" : t("help.install")}
            </button>
            {left.map((s) => (
              <button key={s.id} className="btn-ghost btn-small" onClick={() => openUrl(s.url)}>
                {t("help.read", { name: s.id })}
              </button>
            ))}
          </div>
        </div>
      )}
      {installed.length > 0 && <p className="ok-text small">✓ {t("help.installed", { names: installed.join(", ") })}</p>}
      {help.connectors.length > 0 && (
        <div className="stack">
          <p className="small">{t("help.connectors", { names: help.connectors.join(", ") })}</p>
          <div className="row">
            <button className="btn-ghost btn-small" onClick={() => openUrl(ACCOUNT_CONNECTORS)}>
              {t("help.connect")}
            </button>
          </div>
        </div>
      )}
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
    </Card>
  );
}

/** "Opus 5.5" from "claude-opus-5-5". */
export function modelName(id: string): string {
  const m = /claude-([a-z]+)-(\d+)(?:-(\d+))?/.exec(id);
  if (!m) return id;
  const name = m[1].charAt(0).toUpperCase() + m[1].slice(1);
  return m[3] && m[3].length <= 2 ? `${name} ${m[2]}.${m[3]}` : `${name} ${m[2]}`;
}

/** The model of the run and why it was chosen. */
export function ModelLine({ task }: { task: TaskRecord }) {
  const { t } = useTranslation();
  const q = task.quote;
  const route = task.route;
  if (!q || !route) return null;
  const why = route.model !== "default" && !["haiku", "opus"].includes(route.model) ? "chosen" : q.size === "tiny" && route.model === "haiku" ? "tiny" : q.size === "huge" && route.model === "opus" ? "huge" : "default";
  return <p className="small muted">{t("task.modelLine", { model: modelName(q.model), why: t(`task.modelWhy.${why}`) })}</p>;
}
