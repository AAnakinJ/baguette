// Daily share of the weekly limit and the waiting line: requests put on hold go out at the end
// of the 5-hour window or the next day. Only new requests wait; work already started goes on.
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, on } from "../lib/api";
import type { TaskRecord, UsageView, WaitWhen, WaitingItem, WaitingView } from "../lib/types";
import { cutShort } from "../lib/types";
import { moment, percent } from "../lib/format";
import { Card } from "../lib/ui";

/** The latest usage figures and waiting line, refreshed when something is sent and every minute. */
export function useWaiting(): [WaitingView | null, (v: WaitingView) => void, () => void] {
  const [view, setView] = useState<WaitingView | null>(null);
  const refresh = useCallback(() => {
    api.waitingGet().then(setView).catch(() => undefined);
  }, []);
  useEffect(() => {
    refresh();
    const timer = window.setInterval(refresh, 60_000);
    let off: (() => void) | undefined;
    let gone = false;
    void on("waiting-changed", refresh).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      window.clearInterval(timer);
      off?.();
    };
  }, [refresh]);
  return [view, setView, refresh];
}

/** On a task cut short by the usage limit: when it continues by itself, with "now" and "do not". */
export function ResumeNotice({ task, onResumed, onResume }: { task: TaskRecord; onResumed: () => void; onResume: () => void }) {
  const taskId = task.id;
  const { t, i18n } = useTranslation();
  const [view, setView] = useWaiting();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const item = view?.items.find((i) => i.resume_task === taskId && !i.sent_at) ?? null;
  const sent = view?.items.some((i) => i.resume_task === taskId && i.sent_at && !i.error) ?? false;
  // Continued while the page is open: the task is read again.
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    if (item) setSeen(true);
    else if (seen && sent) {
      setSeen(false);
      onResumed();
    }
  }, [item, sent, seen, onResumed]);
  if (!item) {
    if (!cutShort(task)) return null;
    return (
      <div className="notice-box resume">
        <p>{t("task.cutShort")}</p>
        <div className="row">
          <button className="btn btn-small" disabled={!!view?.usage.blocked_until} onClick={onResume}>
            {t("waiting.resumeNow")}
          </button>
        </div>
      </div>
    );
  }
  const act = async (f: () => Promise<WaitingView>) => {
    setBusy(true);
    try {
      setView(await f());
      onResumed();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="notice-box resume">
      <p>{t("waiting.resumeNotice", { time: moment(item.due_at, i18n.language) })}</p>
      {error ? <p className="warn-text">{t("waiting.resumeFailed")}</p> : null}
      <div className="row">
        <button className="btn btn-small" disabled={busy || view?.sending || !!view?.usage.blocked_until} onClick={onResume}>
          {t("waiting.resumeNow")}
        </button>
        <button className="btn-ghost btn-small" disabled={busy} onClick={() => act(() => api.waitingRemove(item.id))}>
          {t("waiting.resumeCancel")}
        </button>
      </div>
    </div>
  );
}

/** "Today: 9 % of the week (limit 15 %) · Week: 52 % · 5-hour window: 90 % until 23:10". */
export function UsageLine({ usage }: { usage: UsageView }) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const parts: string[] = [];
  if (usage.used_today_pct !== null) {
    parts.push(
      usage.daily_limit_pct !== null
        ? t("waiting.todayLimit", { used: percent(usage.used_today_pct, lang), limit: percent(usage.daily_limit_pct, lang) })
        : t("waiting.today", { used: percent(usage.used_today_pct, lang) }),
    );
  }
  if (usage.seven_day) parts.push(t("waiting.week", { pct: percent(usage.seven_day.pct, lang) }));
  if (usage.five_hour) {
    parts.push(
      usage.five_hour.resets_at
        ? t("waiting.window", { pct: percent(usage.five_hour.pct, lang), time: moment(usage.five_hour.resets_at, lang) })
        : t("waiting.windowNoTime", { pct: percent(usage.five_hour.pct, lang) }),
    );
  }
  if (parts.length === 0) return null;
  return <p className="usage-line muted small num">{parts.join(" · ")}</p>;
}

/** Today's share of the weekly limit is used up, or nearly. */
export function DailyLimitNotice({ usage, onView }: { usage: UsageView; onView?: (v: WaitingView) => void }) {
  const { t, i18n } = useTranslation();
  if (!usage.blocked_until && usage.near_left_pct != null) {
    return (
      <p className="cap" role="status">
        {t("notice.share_near", { left: percent(usage.near_left_pct, i18n.language) })}
      </p>
    );
  }
  if (!usage.blocked_until) return null;
  return (
    <div className="cap cap-blocked" role="status">
      <p>
        {t("waiting.blocked", {
          used: percent(usage.used_today_pct ?? 0, i18n.language),
          limit: percent(usage.daily_limit_pct ?? 0, i18n.language),
          time: moment(usage.blocked_until, i18n.language),
        })}
      </p>
      <button className="btn-ghost btn-small" title={t("waiting.anywayHelp")} onClick={() => void api.dailyShareAnyway().then((v) => onView?.(v), () => undefined)}>
        {t("waiting.anyway")}
      </button>
    </div>
  );
}

/** Above the text box: put what is written on hold. */
export function HoldBar({ usage, disabled, onHold }: { usage: UsageView | null; disabled: boolean; onHold: (when: WaitWhen, at?: number) => void }) {
  const { t, i18n } = useTranslation();
  const end = usage?.five_hour?.resets_at ?? null;
  const [planning, setPlanning] = useState(false);
  const [when, setWhen] = useState("");
  const at = when ? Math.floor(new Date(when).getTime() / 1000) : NaN;
  const later = Number.isFinite(at) && at * 1000 > Date.now();
  return (
    <div className="hold-bar">
      <span className="muted small">⏸ {t("waiting.hold")}</span>
      <button
        className="btn-ghost btn-small"
        disabled={disabled || end === null}
        title={end === null ? t("waiting.noWindow") : t("waiting.fiveHourHint")}
        onClick={() => onHold("five_hour")}
      >
        {end === null ? t("waiting.fiveHour") : t("waiting.fiveHourAt", { time: moment(end, i18n.language) })}
      </button>
      <button className="btn-ghost btn-small" disabled={disabled} title={t("waiting.nextDayHint")} onClick={() => onHold("next_day")}>
        {t("waiting.nextDay")}
      </button>
      <button className="btn-ghost btn-small" disabled={disabled} title={t("waiting.planHint")} aria-expanded={planning} onClick={() => setPlanning((p) => !p)}>
        🗓 {t("waiting.plan")}
      </button>
      {planning && (
        <span className="row plan-at">
          <input type="datetime-local" value={when} aria-label={t("waiting.planWhen")} onChange={(e) => setWhen(e.target.value)} />
          <button
            className="btn-small"
            disabled={disabled || !later}
            onClick={() => {
              onHold("at", at);
              setPlanning(false);
              setWhen("");
            }}
          >
            {t("waiting.planButton")}
          </button>
        </span>
      )}
    </div>
  );
}

/** The requests of this project waiting to go out, and the ones sent recently. */
export function WaitingList({
  view,
  projectId,
  setView,
  onEdit,
  onOpen,
  setError,
}: {
  view: WaitingView;
  projectId: string;
  setView: (v: WaitingView) => void;
  onEdit: (item: WaitingItem) => void;
  onOpen: (taskId: string) => void;
  setError: (e: unknown) => void;
}) {
  const { t, i18n } = useTranslation();
  const [sending, setSending] = useState<string | null>(null);
  const items = view.items.filter((i) => i.project_id === projectId);
  if (items.length === 0) return null;
  const waiting = items.filter((i) => !i.sent_at || i.error);
  const act = async (f: () => Promise<WaitingView>) => {
    try {
      setView(await f());
    } catch (e) {
      setError(e);
    }
  };
  return (
    <Card title={`${t("waiting.title")} (${waiting.length})`}>
      <p className="muted small">{t("waiting.intro")}</p>
      <ul className="waiting">
        {items.map((i) => (
          <li key={i.id} className={i.sent_at && !i.error ? "sent" : ""}>
            <div className="grow">
              <p className="waiting-text prewrap">{i.text}</p>
              <span className="muted small">
                {i.question ? `${t("ask.modeQuestion")} · ` : i.resume_task ? `${t("waiting.resume")} · ` : ""}
                {i.sent_at && !i.error
                  ? t("waiting.sent", { time: moment(i.sent_at, i18n.language) })
                  : i.error
                    ? t("waiting.failed", { reason: t(`errors.${i.error}`, { defaultValue: t("errors.unknown") }) })
                    : t(i.when === "five_hour" ? "waiting.dueWindow" : i.when === "at" ? "waiting.dueAt" : "waiting.dueNextDay", { time: moment(i.due_at, i18n.language) })}
              </span>
            </div>
            <span className="row">
              {i.sent_at && !i.error && i.task_id ? (
                <button className="btn btn-small" onClick={() => onOpen(i.task_id!)}>
                  {t("waiting.open")}
                </button>
              ) : (
                <>
                  <button className="btn-ghost btn-small" onClick={() => onEdit(i)}>
                    {t("waiting.edit")}
                  </button>
                  <button
                    className="btn-ghost btn-small"
                    disabled={sending !== null || view.sending || !!view.usage.blocked_until}
                    title={view.usage.blocked_until ? t("waiting.blockedShort") : undefined}
                    onClick={async () => {
                      setSending(i.id);
                      await act(() => api.waitingSendNow(i.id));
                      setSending(null);
                    }}
                  >
                    {sending === i.id ? t("waiting.sending") : t("waiting.sendNow")}
                  </button>
                </>
              )}
              <button className="btn-ghost btn-small" aria-label={t("waiting.remove")} title={t("waiting.remove")} onClick={() => act(() => api.waitingRemove(i.id))}>
                ✕
              </button>
            </span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Text written in a box survives closing the app (kept on this computer only). */
export function useDraft(key: string): [string, (v: string) => void] {
  const storageKey = `baguette.draft.${key}`;
  const read = () => {
    try {
      return localStorage.getItem(storageKey) ?? "";
    } catch {
      return "";
    }
  };
  const [text, setText] = useState(read);
  // Another project or task: its own draft.
  const [shownKey, setShownKey] = useState(storageKey);
  if (shownKey !== storageKey) {
    setShownKey(storageKey);
    setText(read());
  }
  const set = useCallback(
    (v: string) => {
      setText(v);
      try {
        if (v.trim()) localStorage.setItem(storageKey, v);
        else localStorage.removeItem(storageKey);
      } catch {
        // Storage full or blocked: the text stays in the box anyway.
      }
    },
    [storageKey],
  );
  return [text, set];
}
