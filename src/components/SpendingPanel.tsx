import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import { modelName, money } from "../lib/format";
import type { AppStatus, SpendLine, Spending } from "../lib/types";
import { Card, ErrorBanner, Spinner } from "../lib/ui";

/** Where the money went: this month, the last months, and this month by project, model and step. */
export function SpendingPanel({ status, goSettings }: { status: AppStatus; goSettings: () => void }) {
  const { t, i18n } = useTranslation();
  const [data, setData] = useState<Spending | null>(null);
  const [error, setError] = useState<unknown>(null);
  const s = status.settings;
  const fmt = (usd: number) => money(usd, s, i18n.language);
  const monthKey = `${status.spent.today_usd}:${status.spent.month_usd}`;

  useEffect(() => {
    api.spending().then(setData, setError);
  }, [monthKey]);

  if (!data) return error ? <ErrorBanner error={error} t={t} /> : <Spinner label={t("app.loading")} />;
  const alert = s.spend_alert_usd ?? null;
  const reached = alert !== null && data.month_usd >= alert;
  const monthLabel = (key: string) => {
    const [y, m] = key.split("-").map(Number);
    return new Intl.DateTimeFormat(i18n.language, { month: "short", year: "2-digit" }).format(new Date(y, m - 1, 1));
  };

  return (
    <div className="stack narrow">
      <Card title={t("spending.title")} tone={reached ? "warn" : undefined}>
        <div className="grid-3">
          <Stat label={t("status.today")} value={fmt(data.today_usd)} />
          <Stat label={t("status.month")} value={fmt(data.month_usd)} />
          <Stat label={t("spending.alertLabel")} value={alert === null ? "—" : fmt(alert)} />
        </div>
        {alert !== null && (
          <div className="bar" aria-hidden="true">
            <span className={reached ? "hot" : ""} style={{ width: `${Math.min(100, (data.month_usd / alert) * 100)}%` }} />
          </div>
        )}
        <p className={reached ? "small warn-text" : "small muted"}>
          {reached ? t("spending.alertReached", { amount: fmt(alert) }) : alert !== null ? t("spending.alert", { amount: fmt(alert) }) : t("spending.alertNone")}{" "}
          <button className="link" onClick={goSettings}>
            {t("spending.alertChange")}
          </button>
        </p>
        {s.connection_mode === "subscription" && <p className="small muted">{t("spending.subscriptionNote")}</p>}
      </Card>

      <Card title={t("spending.months")}>
        <Bars lines={data.months} label={monthLabel} fmt={fmt} current={data.month} />
      </Card>

      {data.month_usd > 0 ? (
        <>
          <Card title={t("spending.byProject")}>
            <Lines lines={data.by_project} name={(k) => k || t("spending.noProject")} fmt={fmt} count={(n) => t("spending.tasks", { count: n })} />
          </Card>
          <Card title={t("spending.byModel")}>
            <Lines lines={data.by_model} name={(k) => (k ? modelName(k) : t("spending.unknownModel"))} fmt={fmt} count={(n) => t("spending.tasks", { count: n })} />
          </Card>
          <Card title={t("spending.byStep")}>
            <Lines lines={data.by_step} name={(k) => t(`spending.step.${k}`)} fmt={fmt} count={(n) => t("spending.tasks", { count: n })} />
          </Card>
        </>
      ) : (
        <p className="muted">{t("spending.empty")}</p>
      )}
    </div>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="stat">
      <span className="stat-value num">{value}</span>
      <span className="small muted">{label}</span>
    </div>
  );
}

/** One column per month, the current one highlighted. */
function Bars({ lines, label, fmt, current }: { lines: SpendLine[]; label: (k: string) => string; fmt: (usd: number) => string; current: string }) {
  const top = Math.max(...lines.map((l) => l.usd), 0);
  return (
    <div className="spend-months">
      {lines.map((l) => (
        <div key={l.key} className={`spend-month${l.key === current ? " current" : ""}`} title={fmt(l.usd)}>
          <span className="small num">{l.usd > 0 ? fmt(l.usd) : "—"}</span>
          <div className="spend-col">
            <span style={{ height: `${top > 0 ? Math.max(2, (l.usd / top) * 100) : 0}%` }} />
          </div>
          <span className="small muted">{label(l.key)}</span>
        </div>
      ))}
    </div>
  );
}

/** A list with the amount, a bar for its share and the number of requests. */
function Lines({ lines, name, fmt, count }: { lines: SpendLine[]; name: (k: string) => string; fmt: (usd: number) => string; count: (n: number) => string }) {
  const total = lines.reduce((a, l) => a + l.usd, 0);
  return (
    <ul className="spend-lines">
      {lines.map((l) => (
        <li key={l.key}>
          <div className="row between">
            <span>{name(l.key)}</span>
            <span className="num">
              <b>{fmt(l.usd)}</b> <span className="small muted">{count(l.tasks)}</span>
            </span>
          </div>
          <div className="bar" aria-hidden="true">
            <span style={{ width: `${total > 0 ? (l.usd / total) * 100 : 0}%` }} />
          </div>
        </li>
      ))}
    </ul>
  );
}
