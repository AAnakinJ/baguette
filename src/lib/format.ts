import type { Settings, TaskRecord } from "./types";

/** Money in the user's currency (quotes are computed in USD at list price). */
export function money(usd: number, s: Pick<Settings, "currency" | "usd_to_eur">, lang: string): string {
  const eur = s.currency === "eur";
  const value = eur ? usd * s.usd_to_eur : usd;
  // Below a cent, its first digit ("0,002 €"), not "0,00 €" as if it were free.
  const tiny = value > 0 && value < 0.005;
  return new Intl.NumberFormat(locale(lang), {
    style: "currency",
    currency: eur ? "EUR" : "USD",
    ...(tiny ? { maximumSignificantDigits: 1 } : { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
  }).format(value);
}

/** An amount already in the display currency (freelance prices). */
export function amount(value: number, currency: "eur" | "usd", lang: string): string {
  return new Intl.NumberFormat(locale(lang), { style: "currency", currency: currency === "eur" ? "EUR" : "USD", minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(value);
}

/** A number with a short time unit in the user's language ("7 s", "7 秒", "7 ث"). */
function unit(value: number, u: "hour" | "minute" | "second", lang: string): string {
  return new Intl.NumberFormat(locale(lang), { style: "unit", unit: u, unitDisplay: "short" }).format(value);
}

/** A model id as people say it: "claude-opus-5-5[1m]" -> "Opus 5.5", "claude-haiku-4-5-20251001" -> "Haiku 4.5". */
export function modelName(id: string): string {
  const m = id.split("[")[0].match(/^claude-([a-z]+)((?:-\d{1,2})*)/);
  if (!m) return id;
  const version = m[2].split("-").filter(Boolean).join(".");
  return `${m[1][0].toUpperCase()}${m[1].slice(1)}${version ? ` ${version}` : ""}`;
}

/** Minutes as "1 h 5 min" or "45 min". */
export function minutes(total: number, lang: string): string {
  const h = Math.floor(total / 60);
  const m = Math.round(total % 60);
  if (h === 0) return unit(m, "minute", lang);
  return m > 0 ? `${unit(h, "hour", lang)} ${unit(m, "minute", lang)}` : unit(h, "hour", lang);
}

/** Share of the 5-hour window per dollar for a task run with a subscription, from its quote; null otherwise. */
export function windowShare(task: Pick<TaskRecord, "mode" | "quote">): number | null {
  const q = task.quote;
  return task.mode === "subscription" && q?.quota && q.likely_usd > 0 ? q.quota.likely_pct / q.likely_usd : null;
}

/**
 * What the spending bar shows while a task runs (0 to 1), always the amount written next to it:
 * out of the cap if there is one, else of the 5-hour window (subscription) or of the quote's maximum.
 */
export function spendRatio(task: Pick<TaskRecord, "mode" | "quote" | "cap_check">, spent: number): { ratio: number; cap: number | null; share: number | null } {
  const c = task.cap_check;
  const cap = c?.status === "ok" || c?.status === "warn" ? c.effective_cap_usd : null;
  const share = windowShare(task);
  const of = cap ? spent / cap : share !== null ? (spent * share) / 100 : task.quote ? spent / Math.max(task.quote.high_usd, 0.01) : 0;
  return { ratio: Math.min(1, Math.max(0, of)), cap: cap || null, share };
}

/** Share of the subscription window, e.g. "11 %". */
export function percent(pct: number, lang: string): string {
  return new Intl.NumberFormat(locale(lang), {
    style: "percent",
    maximumFractionDigits: pct < 10 ? 1 : 0,
  }).format(Math.max(0, pct) / 100);
}

export function duration(ms: number, lang: string): string {
  const s = Math.round(ms / 1000);
  return s < 60 ? unit(s, "second", lang) : `${unit(Math.floor(s / 60), "minute", lang)} ${unit(s % 60, "second", lang)}`;
}

export function date(ts: number, lang: string): string {
  return new Intl.DateTimeFormat(locale(lang), { dateStyle: "medium", timeStyle: "short" }).format(new Date(ts * 1000));
}

/** Day only, e.g. "25 nov. 2026". */
export function day(ts: number, lang: string): string {
  return new Intl.DateTimeFormat(locale(lang), { dateStyle: "medium" }).format(new Date(ts * 1000));
}

/** Short past date for lists: "14:05" today, "8 déc." this year, "8 déc. 2025" before. */
export function shortDay(ts: number, lang: string, now: Date = new Date()): string {
  const d = new Date(ts * 1000);
  if (d.toDateString() === now.toDateString()) return clock(ts, lang);
  const opts: Intl.DateTimeFormatOptions = d.getFullYear() === now.getFullYear() ? { day: "numeric", month: "short" } : { dateStyle: "medium" };
  return new Intl.DateTimeFormat(locale(lang), opts).format(d);
}

/** Clock time, e.g. "07:00". */
export function clock(ts: number, lang: string): string {
  return new Intl.DateTimeFormat(locale(lang), { hour: "2-digit", minute: "2-digit" }).format(new Date(ts * 1000));
}

/** Next time the clock shows "HH:MM" after `nowMs` (today or tomorrow), in unix seconds. */
export function nextAt(hhmm: string, nowMs: number = Date.now()): number | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(hhmm.trim());
  if (!m) return null;
  const [h, min] = [Number(m[1]), Number(m[2])];
  if (h > 23 || min > 59) return null;
  const d = new Date(nowMs);
  d.setHours(h, min, 0, 0);
  if (d.getTime() <= nowMs) d.setDate(d.getDate() + 1);
  return Math.floor(d.getTime() / 1000);
}

/** A moment soon: "23:10" today, "tomorrow 00:29", "Wed 09:00" later. */
export function moment(unix: number, lang: string, now: Date = new Date()): string {
  const d = new Date(unix * 1000);
  const time = d.toLocaleTimeString(locale(lang), { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === now.toDateString()) return time;
  const tomorrow = new Date(now);
  tomorrow.setDate(now.getDate() + 1);
  if (d.toDateString() === tomorrow.toDateString()) return `${new Intl.RelativeTimeFormat(locale(lang), { numeric: "auto" }).format(1, "day")} ${time}`;
  return d.toLocaleString(locale(lang), { weekday: "short", hour: "2-digit", minute: "2-digit" });
}

export function locale(lang: string): string {
  return lang === "pt" ? "pt-BR" : lang;
}

export const RTL_LANGUAGES = new Set(["ar"]);

export function direction(lang: string): "rtl" | "ltr" {
  return RTL_LANGUAGES.has(lang) ? "rtl" : "ltr";
}

/** A large count, short: "950", "12 k", "6,2 Md" (French), "6.2B" (English). */
export function compact(n: number, lang: string): string {
  return new Intl.NumberFormat(locale(lang), { notation: "compact", maximumFractionDigits: 1 }).format(n);
}

/** Dollars at the API list price, short: "$0.42", "$1,234". */
export function dollars(usd: number, lang: string): string {
  return new Intl.NumberFormat(locale(lang), { style: "currency", currency: "USD", maximumFractionDigits: usd < 10 ? 2 : 0 }).format(usd);
}

/** The sentence shown when Claude Code tries a request again: its sign-in being renewed (refused
 * with 401) is not a connection problem. Same rule as `retry_key` in the engine. */
export function retryKey(reason: string | undefined): string {
  const r = (reason ?? "").toLowerCase();
  return r.includes("401") || r.includes("authentication_error") || r.includes("oauth") ? "event.retryingSignIn" : "event.retrying";
}
