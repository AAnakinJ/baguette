import type { TFunction } from "i18next";
import { useId, useState, type ReactNode } from "react";
import { isApiError } from "./api";

export function errorText(e: unknown, t: TFunction): string {
  if (isApiError(e)) return t(`errors.${e.code}`, { defaultValue: t("errors.unknown") });
  return t("errors.unknown");
}

/** What Claude Code said (or did not say) of its failure: worth copying into a report. */
export function errorDetail(e: unknown): string {
  return isApiError(e) && ["claude_failed", "bad_structured_output", "database", "io"].includes(e.code) ? e.message.trim() : "";
}

export function ErrorBanner({ error, t, onClose }: { error: unknown; t: TFunction; onClose?: () => void }) {
  if (!error) return null;
  return (
    <div className="banner banner-bad" role="alert">
      <div className="grow">
        <span>{errorText(error, t)}</span>
        {errorDetail(error) && (
          <details>
            <summary className="small muted">…</summary>
            <pre className="evidence">{errorDetail(error)}</pre>
          </details>
        )}
      </div>
      {onClose && (
        <button className="btn-ghost btn-small" onClick={onClose} aria-label="close">
          ×
        </button>
      )}
    </div>
  );
}

export function Spinner({ label }: { label: string }) {
  return (
    <div className="spinner-row" role="status" aria-live="polite">
      <span className="spinner" aria-hidden="true" />
      <span>{label}</span>
    </div>
  );
}

export function Card({ title, children, actions, tone }: { title?: ReactNode; children: ReactNode; actions?: ReactNode; tone?: "ok" | "warn" | "bad" }) {
  return (
    <section className={`card${tone ? ` card-${tone}` : ""}`}>
      {(title || actions) && (
        <header className="card-head">
          {title && <h2>{title}</h2>}
          {actions && <div className="card-actions">{actions}</div>}
        </header>
      )}
      {children}
    </section>
  );
}

/** A setting with a small arrow that unfolds what it does. */
export function Explained({ name, help, t, children }: { name: string; help: string; t: TFunction; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <div className="explained">
      <div className="explained-line">
        <div className="grow">{children}</div>
        <button type="button" className={`why${open ? " on" : ""}`} aria-expanded={open} aria-controls={id} aria-label={t("settings.explain", { name })} title={t("settings.explain", { name })} onClick={() => setOpen(!open)}>
          <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M6 3l5 5-5 5" />
          </svg>
        </button>
      </div>
      <p id={id} className="explained-text small" hidden={!open}>
        {help}
      </p>
    </div>
  );
}

/** Title of a setting: in Expert mode, its technical name when it has one. */
export function settingName(t: TFunction, expert: boolean, key: string): string {
  return expert ? t(`pro.${key}`, { defaultValue: t(key) }) : t(key);
}

export function Segmented<T extends string>({ value, options, onChange, label }: { value: T; options: { value: T; label: string }[]; onChange: (v: T) => void; label: string }) {
  return (
    <div className="segmented" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <button key={o.value} role="radio" aria-checked={value === o.value} className={value === o.value ? "on" : ""} onClick={() => onChange(o.value)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}
