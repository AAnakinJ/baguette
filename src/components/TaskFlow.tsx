import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, isApiError, on } from "../lib/api";
import type { Answer, AppStatus, ClientQuote, Effort, LiveEvent, ProjectView, TaskRecord, TaskSpec } from "../lib/types";
import { cutShort, HEAVY_CONTEXT } from "../lib/types";
import { HelpCard, LaunchBar, ModelLine, QuestionCard } from "./TaskExtras";
import { amount, duration, minutes, moment, money, percent, retryKey, spendRatio } from "../lib/format";
import { Card, ErrorBanner, Segmented, Spinner } from "../lib/ui";
import { BatchWait, canDefer, NotUrgent } from "./Batch";
import { Moon } from "./Logo";
import { Report } from "./Report";
import { DailyLimitNotice, HoldBar, ResumeNotice, UsageLine, WaitingList, useDraft, useWaiting } from "./Waiting";
import type { WaitWhen } from "../lib/types";

type Busy = null | "preparing" | "planning" | "running" | "verifying" | "asking";

// "default" / "" = keep Claude Code's own choice (shown as "auto").
const MODELS = ["default", "haiku", "sonnet", "opus", "fable"];
const EFFORTS: (Effort | "")[] = ["", "low", "medium", "high", "xhigh", "max"];

export function TaskFlow({
  project,
  status,
  taskId,
  onChanged,
  onNew,
  onTask,
  resumeOnOpen,
  latest,
}: {
  /** The latest conversation of the project's thread: a new request goes on in it. */
  latest?: { id: string; contextTokens: number } | null;
  project: ProjectView;
  status: AppStatus;
  taskId: string | null;
  onChanged: () => void;
  onNew: () => void;
  /** The task on this page, and whether it is still under way: the page is found again later. */
  onTask?: (id: string | null, active: boolean) => void;
  /** "Continue" was written in its conversation: a task cut short goes on at once. */
  resumeOnOpen?: boolean;
}) {
  const { t } = useTranslation();
  const expert = status.settings.ui_mode === "expert";
  const [task, setTask] = useState<TaskRecord | null>(null);
  // What is being written survives closing the app.
  const [request, setRequest] = useDraft(`compose.${project.project.id}`);
  const [waiting, setWaiting, refreshWaiting] = useWaiting();
  const blocked = !!waiting?.usage.blocked_until;
  const changed = () => {
    onChanged();
    refreshWaiting();
  };
  const [busy, setBusy] = useState<Busy>(null);
  const [error, setError] = useState<unknown>(null);
  const [choice, setChoice] = useState<Record<string, number>>({});
  const [other, setOther] = useState<Record<string, string>>({});
  const [events, setEvents] = useState<LiveEvent[]>([]);
  const [liveCost, setLiveCost] = useState(0);
  const [promptDraft, setPromptDraft] = useState("");
  // "task": change the project, with quote and proof. "question": read-only answer.
  const [mode, setMode] = useState<"task" | "question">("task");
  // "Not urgent": for this request only.
  const [later, setLater] = useState(false);
  const deferred = later && canDefer(status.settings);

  const resumedOnOpen = useRef(false);
  useEffect(() => {
    if (!taskId) return;
    api
      .taskGet(taskId)
      .then((t) => {
        // Gone since (the page was kept from an earlier visit): a new request instead.
        if (!t?.id) return onTask?.(null, false);
        setTask(t);
        if (resumeOnOpen && cutShort(t) && !resumedOnOpen.current) {
          resumedOnOpen.current = true;
          void resume(t);
        }
      })
      .catch((e) => {
        onTask?.(null, false);
        if (!(isApiError(e) && e.code === "not_found")) setError(e);
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId]);

  // Work running without this page (started before it was opened, the waiting line, the night):
  // its progress is followed here until it ends.
  const [attached, setAttached] = useState(false);
  useEffect(() => {
    if (!task || busy) return;
    let gone = false;
    let off: (() => void) | undefined;
    let timer: ReturnType<typeof setInterval> | undefined;
    void api.taskRunning(task.id).then(async (running) => {
      if (gone || !running) return;
      setAttached(true);
      setEvents([]);
      const f = await on<LiveEvent>("task-event", (ev) => {
        if (ev.task_id !== task.id) return;
        setEvents((list) => [...list.slice(-300), ev]);
        setLiveCost(ev.cost_so_far_usd);
      });
      if (gone) return f();
      off = f;
      timer = setInterval(async () => {
        const still = await api.taskRunning(task.id).catch(() => false);
        if (still || gone) return;
        clearInterval(timer);
        off?.();
        off = undefined;
        setAttached(false);
        const r = await api.taskGet(task.id).catch(() => null);
        if (r && !gone) setTask(r);
        changed();
      }, 2000);
    }, () => undefined);
    return () => {
      gone = true;
      off?.();
      if (timer) clearInterval(timer);
      setAttached(false);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [task?.id, task?.status, task?.attempts?.length, busy]);

  useEffect(() => {
    const active = !!busy || attached || (!!task && (["draft", "planned", "blocked", "running", "verifying"].includes(task.status) || cutShort(task)));
    onTask?.(task?.id ?? null, active);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [task?.id, task?.status, busy, attached]);

  useEffect(() => setPromptDraft(task?.prompt ?? ""), [task?.prompt]);

  async function guard<T>(kind: Busy, f: () => Promise<T>): Promise<T | undefined> {
    setBusy(kind);
    setError(null);
    try {
      return await f();
    } catch (e) {
      setError(e);
      return undefined;
    } finally {
      setBusy(null);
    }
  }

  /** Without `start`: the request written in the box (cleared once it became a task). In a
   * thread that already has a conversation, the request goes on in it (with a summary instead,
   * when that conversation has grown very long), so the project stays one conversation. */
  async function prepare(start?: () => Promise<TaskRecord>, fresh = false): Promise<boolean> {
    const pid = project.project.id;
    const fallback = () =>
      latest && !deferred
        ? (fresh !== latest.contextTokens >= HEAVY_CONTEXT ? api.conversationRestart(pid, latest.id, request) : api.conversationContinue(pid, latest.id, request))
        : api.taskStart(pid, request, deferred);
    const started = await guard("preparing", start ?? fallback);
    if (!started) return false;
    if (!start) {
      setRequest("");
      setLater(false);
    }
    setTask(started);
    // "Continue" after a task was cut short: that task goes on where it stopped.
    if (cutShort(started)) {
      await resume(started);
      return true;
    }
    setChoice(Object.fromEntries(started.questions.map((q) => [q.key, 0])));
    // Clear requests come back already quoted (one combined call); only drafts need planning.
    if (started.questions.length === 0 && started.status === "draft") await plan(started, []);
    else changed();
    return true;
  }

  async function hold(when: WaitWhen, at?: number) {
    try {
      setWaiting(await api.waitingAdd(project.project.id, request, mode === "question", when, at));
      setRequest("");
    } catch (e) {
      setError(e);
    }
  }

  /** The answers to what Claude asked: the work goes on where it stopped. */
  async function answerQuestions(tk: TaskRecord, text: string) {
    setEvents([]);
    setLiveCost(0);
    const off = await on<LiveEvent>("task-event", (ev) => {
      if (ev.task_id !== tk.id) return;
      setEvents((list) => [...list.slice(-300), ev]);
      setLiveCost(ev.cost_so_far_usd);
    });
    const done = await guard("running", () => api.taskAnswer(tk.id, text));
    off();
    if (done) setTask(done);
    else api.taskGet(tk.id).then(setTask).catch(() => undefined);
    changed();
  }

  async function plan(tk: TaskRecord, answers: Answer[]) {
    const planned = await guard("planning", () => api.taskPlan(tk.id, answers));
    if (planned) setTask(planned);
    changed();
  }

  function collectAnswers(tk: TaskRecord): Answer[] {
    return tk.questions.map((q) => {
      const c = choice[q.key] ?? 0;
      // Open question: what was typed, possibly nothing (the app then uses marked placeholders).
      if (q.open) return { key: q.key, question: q.question, answer: (other[q.key] ?? "").trim() };
      const answer = c === -1 ? (other[q.key] ?? "").trim() : q.options[c]?.label ?? q.options[0].label;
      return { key: q.key, question: q.question, answer: answer || q.options[0].label };
    });
  }

  async function run(retry = false) {
    if (!task) return;
    setEvents([]);
    setLiveCost(0);
    const off = await on<LiveEvent>("task-event", (ev) => {
      if (ev.task_id !== task.id) return;
      setEvents((list) => [...list.slice(-300), ev]);
      setLiveCost(ev.cost_so_far_usd);
    });
    const done = await guard("running", () => (retry ? api.taskRetry(task.id) : api.taskRun(task.id)));
    off();
    if (done) setTask(done);
    else api.taskGet(task.id).then(setTask).catch(() => undefined);
    changed();
  }

  /** A task cut short (usage limit…) goes on in its own session, where it stopped. */
  async function resume(tk: TaskRecord) {
    setEvents([]);
    setLiveCost(0);
    const off = await on<LiveEvent>("task-event", (ev) => {
      if (ev.task_id !== tk.id) return;
      setEvents((list) => [...list.slice(-300), ev]);
      setLiveCost(ev.cost_so_far_usd);
    });
    const done = await guard("running", () => api.taskResume(tk.id));
    off();
    if (done) setTask(done);
    else api.taskGet(tk.id).then(setTask).catch(() => undefined);
    changed();
  }

  /** Question mode: read-only, streamed like a run, answered in one go. */
  async function ask() {
    setEvents([]);
    setLiveCost(0);
    const off = await on<LiveEvent>("task-event", (ev) => {
      setEvents((list) => [...list.slice(-300), ev]);
      setLiveCost(ev.cost_so_far_usd);
    });
    const answered = await guard("asking", () => api.taskAsk(project.project.id, request, deferred));
    off();
    if (answered) {
      setTask(answered);
      setRequest("");
      setLater(false);
    }
    changed();
  }

  /** "Continue this task": a new request in the same Claude Code session. */
  async function followUp(text: string): Promise<boolean> {
    if (!task) return false;
    const parent = task.id;
    setEvents([]);
    return prepare(() => api.taskFollowUp(parent, text));
  }

  function askAnother() {
    setTask(null);
    setRequest("");
    setMode("question");
  }

  const stage = busy === "asking" ? "asking" : !task ? "compose" : task.kind === "question" ? "answer" : busy === "running" || attached ? "running" : task.status === "draft" ? "grill" : task.status === "planned" || task.status === "blocked" ? "quote" : "report";
  // Each new step (questions, quote, work, report) starts at its top, under the thread.
  const root = useRef<HTMLDivElement>(null);
  const firstStage = useRef(true);
  useEffect(() => {
    if (firstStage.current) {
      firstStage.current = false;
      return;
    }
    root.current?.scrollIntoView({ block: "start" });
  }, [stage]);
  const asks = !!task?.attempts?.[task.attempts.length - 1]?.questions?.length;
  const question = mode === "question";
  const submit = () => (question ? ask() : prepare());
  const canSubmit = !!request.trim() && !blocked;

  return (
    <div className="flow" ref={root}>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <BatchWait keys={[`draft:${project.project.id}`, `ask:${project.project.id}`, ...(task ? [task.id, `draft:${task.id}`] : [])]} />

      {stage === "compose" && (
        <Card
          title={question ? t("ask.title") : t("task.composeTitle")}
          actions={
            <Segmented
              label={t("ask.modeLabel")}
              value={mode}
              options={[
                { value: "task", label: t("ask.modeTask") },
                { value: "question", label: t("ask.modeQuestion") },
              ]}
              onChange={setMode}
            />
          }
        >
          <HoldBar usage={waiting?.usage ?? null} disabled={!request.trim()} onHold={hold} />
          <textarea
            className="compose"
            rows={question ? 3 : 5}
            value={request}
            placeholder={question ? t("ask.placeholder") : t("task.composePlaceholder")}
            onChange={(e) => setRequest(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && canSubmit) void submit();
            }}
            autoFocus
          />
          <p className="muted small">{question ? t("ask.hint") : t("task.composeHint")}</p>
          {waiting && <DailyLimitNotice usage={waiting.usage} onView={setWaiting} />}
          {!expert && !question && (
            <div className="chips" aria-label={t("task.examples")}>
              {["example1", "example2", "example3"].map((k) => (
                <button key={k} className="chip-btn" onClick={() => setRequest(t(`task.${k}`))}>
                  {t(`task.${k}`)}
                </button>
              ))}
            </div>
          )}
          {canDefer(status.settings) && busy === null && <NotUrgent checked={later} question={question} onChange={setLater} />}
          {latest && !question && <p className="muted small">{t(latest.contextTokens >= HEAVY_CONTEXT ? "thread.goesOnHeavy" : "thread.goesOn")}</p>}
          <div className="row end">
            {busy === "preparing" ? (
              <Spinner label={t("task.preparing")} />
            ) : (
              <>
                {latest && !question && (
                  <button className="btn-ghost btn-small" disabled={!canSubmit} title={t("conversations.restartHelp")} onClick={() => void prepare(undefined, true)}>
                    {latest.contextTokens >= HEAVY_CONTEXT ? t("conversations.continueAnyway") : t("conversations.restartButton")}
                  </button>
                )}
                <button className="btn" disabled={!canSubmit} onClick={() => void submit()}>
                  {question ? t("ask.submit") : t("task.prepare")}
                </button>
              </>
            )}
          </div>
          {waiting && <UsageLine usage={waiting.usage} />}
        </Card>
      )}

      {stage === "compose" && waiting && (
        <WaitingList
          view={waiting}
          projectId={project.project.id}
          setView={setWaiting}
          setError={setError}
          onEdit={async (item) => {
            setRequest(item.text);
            setMode(item.question ? "question" : "task");
            try {
              setWaiting(await api.waitingRemove(item.id));
            } catch (e) {
              setError(e);
            }
          }}
          onOpen={(id) => api.taskGet(id).then(setTask).catch(setError)}
        />
      )}

      {stage === "asking" && (
        <Card
          title={t("ask.searching")}
          actions={
            <button className="btn-danger" onClick={() => api.taskCancel(`ask:${project.project.id}`)}>
              {t("task.stop")}
            </button>
          }
        >
          <p className="muted small prewrap">{request}</p>
          <EventFeed events={events} />
          <Spinner label={t("ask.reading")} />
        </Card>
      )}

      {stage === "answer" && task && <AnswerCard task={task} status={status} onAnother={askAnother} onNew={onNew} />}

      {stage === "grill" && task && (
        <Card title={t("task.grillTitle")}>
          <p className="muted">{t("task.grillIntro")}</p>
          <div className="questions">
            {task.questions.map((q) => (
              <fieldset key={q.key} className="question">
                <legend>{q.question}</legend>
                {q.why && <p className="muted small">{q.why}</p>}
                {q.open && (
                  <textarea
                    className="compose"
                    rows={3}
                    aria-label={q.question}
                    value={other[q.key] ?? ""}
                    placeholder={t("task.openPlaceholder")}
                    onChange={(e) => setOther({ ...other, [q.key]: e.target.value })}
                  />
                )}
                {q.options.map((o, i) => (
                  <label key={i} className={`option ${choice[q.key] === i ? "on" : ""}`}>
                    <input type="radio" name={q.key} checked={choice[q.key] === i} onChange={() => setChoice({ ...choice, [q.key]: i })} />
                    <span>
                      <strong>{o.label}</strong>
                      {i === 0 && <em className="reco">{t("task.recommended")}</em>}
                      <small>{o.description}</small>
                    </span>
                  </label>
                ))}
                {!q.open && <label className={`option ${choice[q.key] === -1 ? "on" : ""}`}>
                  <input type="radio" name={q.key} checked={choice[q.key] === -1} onChange={() => setChoice({ ...choice, [q.key]: -1 })} />
                  <span className="grow">
                    <strong>{t("task.other")}</strong>
                    {choice[q.key] === -1 && (
                      <input className="other" value={other[q.key] ?? ""} placeholder={t("task.otherPlaceholder")} onChange={(e) => setOther({ ...other, [q.key]: e.target.value })} autoFocus />
                    )}
                  </span>
                </label>}
              </fieldset>
            ))}
          </div>
          <div className="row end">
            {busy === "planning" ? (
              <Spinner label={t("task.planning")} />
            ) : (
              <button className="btn" onClick={() => plan(task, collectAnswers(task))}>
                {t("task.continue")}
              </button>
            )}
          </div>
        </Card>
      )}

      {stage === "quote" && task && <HelpCard task={task} projectId={project.project.id} />}

      {stage === "quote" && task && task.quote && task.spec && (
        <QuoteStage
          task={task}
          status={status}
          busy={busy}
          expert={expert}
          promptDraft={promptDraft}
          setPromptDraft={setPromptDraft}
          onRun={() => run(false)}
          onFullPrep={() => prepare(() => api.taskPrepareFull(task.id))}
          onEdit={() => {
            setRequest(task.request);
            setTask(null);
          }}
          onOverride={async (model, effort, maxTurns) => {
            const r = await guard(null, () => api.taskOverride(task.id, { model, effort, max_turns: maxTurns }));
            if (r) setTask(r);
          }}
          onSavePrompt={async () => {
            const r = await guard(null, () => api.taskEditPrompt(task.id, promptDraft));
            if (r) setTask(r);
          }}
        />
      )}

      {stage === "running" && task && (
        <Card
          title={t("task.liveTitle")}
          actions={
            <button className="btn-danger" onClick={() => api.taskCancel(task.id)}>
              {t("task.stop")}
            </button>
          }
        >
          <CostBar task={task} status={status} spent={liveCost} />
          <EventFeed events={events} />
          <Spinner label={t("task.running")} />
        </Card>
      )}

      {stage === "report" && task && asks && <QuestionCard task={task} busy={!!busy} onAnswer={(text) => void answerQuestions(task, text)} />}

      {stage === "report" && task && <LaunchBar task={task} />}

      {stage === "report" && task && !asks && (
        <ResumeNotice
          task={task}
          onResume={() => void resume(task)}
          onResumed={async () => {
            const r = await api.taskGet(task.id).catch(() => null);
            if (r) setTask(r);
          }}
        />
      )}

      {stage === "report" && task && (
        <Report
          task={task}
          status={status}
          busy={busy}
          onTask={setTask}
          onRetry={() => run(true)}
          onVerify={async () => {
            const r = await guard("verifying", () => api.taskVerify(task.id));
            if (r) setTask(r);
          }}
          onNew={onNew}
          onFollowUp={followUp}
          setError={setError}
        />
      )}

      {stage === "compose" && <MemoryCard project={project} />}
    </div>
  );
}

/** Express path: no questions, no brief call, checked by the project's tests only. */
function ExpressNote({ spec, correction, busy, onFullPrep }: { spec: TaskSpec; correction: boolean; busy: Busy; onFullPrep: () => void }) {
  const { t } = useTranslation();
  const check = spec.success_criteria[0]?.check;
  const command = check && check.kind === "command" ? check.command : "";
  // The command is shown as code inside the translated sentence.
  const [before, after = ""] = t("express.hint", { command: "\u0000" }).split("\u0000");
  return (
    <div className="express-note row between wrap">
      <p className="small">
        <strong>⚡ {t("express.badge")}</strong> ·{" "}
        {correction ? (
          t("express.correction")
        ) : (
          <>
            {before}
            <code>{command}</code>
            {after}
          </>
        )}
      </p>
      {busy === "preparing" ? (
        <Spinner label={t("task.preparing")} />
      ) : (
        <button className="btn-ghost btn-small" disabled={busy !== null} onClick={onFullPrep}>
          {t("express.full")}
        </button>
      )}
    </div>
  );
}

/** The answer of a question (read-only mode). */
function AnswerCard({ task, status, onAnother, onNew }: { task: TaskRecord; status: AppStatus; onAnother: () => void; onNew: () => void }) {
  const { t, i18n } = useTranslation();
  const a = task.attempts[task.attempts.length - 1];
  const ok = task.status === "done" && !!a?.summary;
  return (
    <Card title={t("ask.answerTitle")} tone={ok ? undefined : "warn"}>
      <p className="muted small prewrap">{task.request}</p>
      {ok ? <div className="answer prewrap">{a!.summary}</div> : <p className="warn-text">{task.status === "stopped" ? t("task.stoppedUser") : t("ask.failed")}</p>}
      <div className="row between wrap">
        <span className="muted small num">
          {task.mode === "subscription"
            ? t("task.quotaApi", { amount: money(task.total_cost_usd, status.settings, i18n.language) })
            : money(task.total_cost_usd, status.settings, i18n.language)}
          {a && a.duration_ms > 0 && ` · ${duration(a.duration_ms, i18n.language)}`} · {t("ask.readOnly")}
          {ok && task.deferred && ` · ${task.saved_usd ? t("batch.saved", { amount: money(task.saved_usd, status.settings, i18n.language) }) : t("batch.direct")}`}
        </span>
        <span className="row">
          <button className="btn-ghost" onClick={onNew}>
            {t("task.newTask")}
          </button>
          <button className="btn" onClick={onAnother}>
            {t("ask.another")}
          </button>
        </span>
      </div>
    </Card>
  );
}

function MemoryCard({ project }: { project: ProjectView }) {
  const { t } = useTranslation();
  const [items, setItems] = useState(project.memory);
  return (
    <Card title={t("project.memory")}>
      {items.length === 0 ? (
        <p className="muted small">{t("project.memoryEmpty")}</p>
      ) : (
        <ul className="memory">
          {items.map((m) => (
            <li key={m.key}>
              <span>
                <span className="muted">{m.question}</span> <b>{m.answer}</b>
              </span>
              <button className="btn-ghost btn-small" onClick={async () => setItems(await api.forgetMemory(project.project.id, m.key))}>
                {t("project.forget")}
              </button>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

/** Freelance mode: the price to announce to the client (only when the project has a client). */
function ClientPrice({ taskId, quoteKey }: { taskId: string; quoteKey: string }) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const [cq, setCq] = useState<ClientQuote | null>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    let cancelled = false;
    api
      .freelanceQuote(taskId)
      .then((r) => !cancelled && setCq(r))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [taskId, quoteKey]);
  if (!cq) return null;
  const fmt = (v: number) => amount(v, cq.currency, lang);
  const text = t("freelance.clientPrice", { likely: fmt(cq.total_likely), low: fmt(cq.total_low), high: fmt(cq.total_high) });
  return (
    <div className="client-price">
      <div className="grow">
        <span className="muted small">{t("freelance.clientPriceLabel")}</span>
        <div>
          <strong className="num">{fmt(cq.total_likely)}</strong>{" "}
          <span className="muted small num">{t("task.quoteRange", { low: fmt(cq.total_low), high: fmt(cq.total_high) })}</span>
        </div>
        <span className="muted small">{t("freelance.clientPriceDetail", { time: minutes(cq.human_minutes, lang), labour: fmt(cq.labour), ai: fmt(cq.ai_likely) })}</span>
      </div>
      <button className="btn-ghost btn-small" onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(true))}>
        {copied ? `✓ ${t("freelance.copied")}` : t("freelance.copyPrice")}
      </button>
    </div>
  );
}

/** Puts a prepared task in tonight's queue instead of running it now. */
function NightButton({ task, status, disabled }: { task: TaskRecord; status: AppStatus; disabled: boolean }) {
  const { t } = useTranslation();
  const [state, setState] = useState<"idle" | "queued" | "error">("idle");
  const community = status.plan === "community";
  if (state === "queued") return <span className="ok-text small">✓ {t("night.queued")}</span>;
  return (
    <>
      {state === "error" && <span className="bad-text small">{t("errors.unknown")}</span>}
      <button
        className="btn-ghost"
        disabled={disabled || community}
        title={community ? t("settings.proOnly") : t("night.addHint")}
        onClick={async () => {
          try {
            await api.nightEnqueue(task.id);
            setState("queued");
          } catch {
            setState("error");
          }
        }}
      >
        <Moon /> {t("night.add")} {community && <em className="badge">{t("settings.proOnly")}</em>}
      </button>
    </>
  );
}

function QuoteStage({
  task,
  status,
  busy,
  expert,
  promptDraft,
  setPromptDraft,
  onRun,
  onFullPrep,
  onEdit,
  onOverride,
  onSavePrompt,
}: {
  task: TaskRecord;
  status: AppStatus;
  busy: Busy;
  expert: boolean;
  promptDraft: string;
  setPromptDraft: (v: string) => void;
  onRun: () => void;
  onFullPrep: () => void;
  onEdit: () => void;
  onOverride: (model: string, effort: Effort | null, maxTurns: number) => void;
  onSavePrompt: () => void;
}) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const s = status.settings;
  const q = task.quote!;
  const spec = task.spec!;
  const route = task.route!;
  const sub = task.mode === "subscription" && q.quota;
  // Likely more than what is left of the 5-hour window: the task will be done in several goes.
  const [waitingView] = useWaiting();
  const five = waitingView?.usage.five_hour;
  const windowLeft = sub && five?.resets_at && five.resets_at * 1000 > Date.now() ? Math.max(0, 100 - five.pct) : null;
  const split = windowLeft !== null && q.quota!.likely_pct > windowLeft;
  const [model, setModel] = useState(route.model);
  const [effort, setEffort] = useState<Effort | "">(route.effort ?? "");
  const [turns, setTurns] = useState(route.max_turns);
  const cap = task.cap_check;
  const pctPerUsd = sub && q.likely_usd > 0 ? q.quota!.likely_pct / q.likely_usd : null;
  const fmtCap = (usd: number) => (pctPerUsd ? percent(usd * pctPerUsd, lang) : money(usd, s, lang));
  const capAmount = cap ? fmtCap(cap.status === "blocked" ? cap.remaining_usd : cap.effective_cap_usd ?? 0) : "";
  const blocked = cap?.status === "blocked";

  return (
    <div className="stack">
      <Card title={t("task.quoteTitle")} tone={blocked ? "bad" : cap?.status === "warn" ? "warn" : undefined}>
        <div className="quote">
          <div className="quote-main">
            <span className="muted small">{t("task.quoteLikely")}</span>
            <span className="quote-value">{sub ? t("task.quotaShare", { pct: percent(q.quota!.likely_pct, lang) }) : money(q.likely_usd, s, lang)}</span>
            <span className="muted">
              {sub
                ? t("task.quoteRange", { low: percent(q.quota!.low_pct, lang), high: percent(q.quota!.high_pct, lang) })
                : t("task.quoteRange", { low: money(q.low_usd, s, lang), high: money(q.high_usd, s, lang) })}
            </span>
            {sub && <span className="muted small">{t("task.quotaApi", { amount: money(q.likely_usd, s, lang) })}</span>}
          </div>
          <div className="quote-notes small muted">
            <p>
              {q.from_history
                ? t("task.calibratedHistory", { count: q.samples })
                : q.calibrated
                  ? t("task.calibrated", { count: q.samples })
                  : t("task.estimateNote")}
            </p>
            {sub && !q.quota!.measured && <p>{t("task.estimateUnmeasured")}</p>}
            <ModelLine task={task} />
          </div>
        </div>
        {split && (
          <p className="cap cap-warn">
            {t(s.resume_after_limit === false ? "task.splitWindowOff" : "task.splitWindow", { left: percent(windowLeft!, lang), time: moment(five!.resets_at!, lang) })}
          </p>
        )}
        {spec.express && <ExpressNote spec={spec} correction={!!task.parent_id} busy={busy} onFullPrep={onFullPrep} />}
        {cap && !(cap.status === "ok" && cap.effective_cap_usd === null) && (
          <p className={`cap cap-${cap.status}`}>
            {cap.status === "ok" ? t("task.capOk", { cap: capAmount }) : cap.status === "warn" ? t("task.capWarn", { cap: capAmount }) : t("task.capBlocked", { cap: capAmount })}
          </p>
        )}
        <ClientPrice taskId={task.id} quoteKey={`${q.likely_usd}`} />
        <div className="row between">
          <button className="btn-ghost" onClick={onEdit}>
            {t("task.edit")}
          </button>
          <div className="row">
            <NightButton task={task} status={status} disabled={blocked || busy !== null} />
            <button className="btn btn-big" disabled={blocked || busy !== null} onClick={onRun}>
              {t("task.run")}
            </button>
          </div>
        </div>
      </Card>

      <Card title={t("task.briefTitle")}>
        <h3 className="spec-title">{spec.title}</h3>
        <p>{spec.objective}</p>
        <h4>{t("task.criteriaTitle")}</h4>
        <ul className="criteria">
          {spec.success_criteria.map((c) => (
            <li key={c.id}>
              <span className="kind">{t(`task.kind.${c.check.kind}`)}</span>
              {c.description}
            </li>
          ))}
        </ul>
      </Card>

      {expert && (
        <Card title={t("task.routeTitle")}>
          <div className="grid-3">
            <label className="field">
              <span>{t("task.model")}</span>
              <select value={model} onChange={(e) => setModel(e.target.value)}>
                {[...new Set([route.model, ...MODELS])].map((m) => (
                  <option key={m} value={m}>
                    {m === "default" ? "auto" : m}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>{t("task.effort")}</span>
              <select value={effort} onChange={(e) => setEffort(e.target.value as Effort | "")}>
                {EFFORTS.map((e) => (
                  <option key={e || "auto"} value={e}>
                    {e || "auto"}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>{t("task.maxTurns")}</span>
              <input type="number" min={1} max={1000} value={turns} onChange={(e) => setTurns(Number(e.target.value))} />
            </label>
          </div>
          <div className="row end">
            <button className="btn-ghost" onClick={() => onOverride(model, effort || null, turns)}>
              {t("task.recompute")}
            </button>
          </div>
          <label className="field">
            <span>{t("task.prompt")}</span>
            <textarea className="mono prompt" rows={14} value={promptDraft} onChange={(e) => setPromptDraft(e.target.value)} />
          </label>
          <div className="row end">
            <button className="btn-ghost" disabled={promptDraft === task.prompt} onClick={onSavePrompt}>
              {t("task.savePrompt")}
            </button>
          </div>
        </Card>
      )}
    </div>
  );
}

function CostBar({ task, status, spent }: { task: TaskRecord; status: AppStatus; spent: number }) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const { ratio, cap, share } = spendRatio(task, spent);
  const q = task.quote;
  const fmt = (usd: number) => (share !== null ? percent(usd * share, lang) : money(usd, status.settings, lang));
  const now = cap || share === null ? fmt(spent) : t("task.quotaShare", { pct: fmt(spent) });
  const max = cap ?? (share === null && q ? q.high_usd : null);
  return (
    <div className="costbar">
      <div className="row between small">
        <span>{t("task.spentSoFar")}</span>
        <b>
          {now}
          {max ? ` / ${fmt(max)}` : ""}
        </b>
      </div>
      <div className="bar" role="progressbar" aria-label={t("task.spentSoFar")} aria-valuenow={Math.round(ratio * 100)} aria-valuemin={0} aria-valuemax={100}>
        <span style={{ width: `${ratio * 100}%` }} className={ratio > 0.85 ? "hot" : ""} />
      </div>
      <p className="muted small">
        {t("task.spendNotProgress")}
        {q ? ` ${t("task.spendQuoted", { low: fmt(q.low_usd), high: fmt(q.high_usd) })}` : ""}
      </p>
    </div>
  );
}

export function EventFeed({ events }: { events: LiveEvent[] }) {
  const { t, i18n } = useTranslation();
  const lines = useMemo(
    () =>
      events.flatMap((e, i) => {
        const ev = e.event;
        switch (ev.kind) {
          case "tool_use": {
            if (ev.name === "StructuredOutput") return [];
            const known = i18n.exists(`event.${ev.name}`);
            return [{ i, kind: "tool", text: known ? t(`event.${ev.name}`, { target: ev.summary }) : t("event.other", { name: ev.name }) }];
          }
          case "text":
            return [{ i, kind: "text", text: ev.text }];
          case "rate_limit":
            return ev.info.status === "rejected" && ev.info.resets_at
              ? [{ i, kind: "warn", text: t("event.rateLimited", { time: new Date(ev.info.resets_at * 1000).toLocaleTimeString(i18n.language) }) }]
              : [];
          case "retry":
            return [{ i, kind: "warn", text: t(retryKey(ev.reason)) }];
          case "model_switched":
            return [{ i, kind: "warn", text: t("event.modelSwitched", { model: ev.model }) }];
          case "needs_person":
            return [{ i, kind: "warn", text: `❓ ${ev.detail}` }];
          default:
            return [];
        }
      }),
    [events, t, i18n],
  );
  return (
    <ol className="feed" aria-live="polite">
      {lines.map((l) => (
        <li key={l.i} className={`feed-${l.kind}`}>
          {l.text}
        </li>
      ))}
    </ol>
  );
}
