// Deferred requests (Anthropic's batch API): half the price, answered later. Only requests the
// person marks as not urgent, and of these only the steps that can be deferred.
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import { useEvent } from "../lib/useEvent";
import type { BatchEvent, Settings } from "../lib/types";

/** Deferred requests are billed to an API account: a subscription has none. */
export function canDefer(s: Pick<Settings, "batch" | "connection_mode">): boolean {
  return s.batch === true && s.connection_mode === "api_key";
}

/** Next to the button that sends: this request can wait. Never ticked by itself. */
export function NotUrgent({ checked, question, onChange }: { checked: boolean; question: boolean; onChange: (v: boolean) => void }) {
  const { t } = useTranslation();
  return (
    <div className="not-urgent">
      <label className="toggle">
        <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
        <span>{t("batch.notUrgent")}</span>
      </label>
      {checked && <small className="muted">{question ? t("batch.questionHint") : t("batch.taskHint")}</small>}
    </div>
  );
}

/** While an answer is awaited: what is going on, and the way out. */
export function BatchWait({ keys }: { keys: string[] }) {
  const { t } = useTranslation();
  const [waiting, setWaiting] = useState<string | null>(null);
  const [hurried, setHurried] = useState(false);
  useEvent<BatchEvent>("batch-event", (e) => {
    setWaiting((now) => (e.waiting ? e.key : now === e.key ? null : now));
    setHurried(false);
  });
  if (waiting === null || !keys.includes(waiting)) return null;
  return (
    <div className="batch-wait row between wrap" role="status">
      <span className="grow">⏳ {t("batch.waiting")}</span>
      <button
        className="btn-ghost btn-small"
        disabled={hurried}
        onClick={() => {
          setHurried(true);
          api.batchHurry(waiting).catch(() => setHurried(false));
        }}
      >
        {t("batch.dontWait")}
      </button>
    </div>
  );
}
