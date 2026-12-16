import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, applyTheme } from "../lib/api";
import type { AppStatus, Autonomy, Caps, Currency, Settings, SubscriptionPlan } from "../lib/types";
import { applyLanguage, LANGUAGES } from "../i18n";
import { Card, ErrorBanner, Explained, Segmented, settingName } from "../lib/ui";
import { ConnectionChooser } from "./Onboarding";
import { LicenceCard } from "./LicenceCard";
import { UpdateCard } from "./Updates";
import { DataCard } from "./DataCard";

/** The draft with what was saved elsewhere since `before` (only the fields that changed). */
export function mergeSaved(draft: Settings, before: Settings, now: Settings): Settings {
  const next = { ...draft };
  for (const k of Object.keys(now) as (keyof Settings)[]) {
    if (JSON.stringify(now[k]) !== JSON.stringify(before[k])) (next as Record<string, unknown>)[k] = now[k];
  }
  return next;
}

function CapInput({ label, value, onChange, locked, rate, currency }: { label: string; value: number | null; onChange: (v: number | null) => void; locked: boolean; rate: number; currency: Currency }) {
  const { t } = useTranslation();
  // Caps are stored in USD; shown in the user's currency.
  const shown = value === null ? "" : String(Math.round((currency === "eur" ? value * rate : value) * 100) / 100);
  return (
    <label className="field">
      <span>
        {label} {locked && <em className="badge">{t("settings.proOnly")}</em>}
      </span>
      <div className="row">
        <input
          type="number"
          min={0}
          step={0.5}
          disabled={locked}
          value={shown}
          placeholder={t("settings.noCap")}
          onChange={(e) => {
            const v = e.target.value === "" ? null : Number(e.target.value);
            onChange(v === null || Number.isNaN(v) ? null : currency === "eur" ? v / rate : v);
          }}
        />
        <span className="muted">{currency === "eur" ? "€" : "$"}</span>
      </div>
    </label>
  );
}

export function SettingsPanel({ status, save, refresh }: { status: AppStatus; save: (s: Settings) => Promise<void>; refresh: () => Promise<void> }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<Settings>(status.settings);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<unknown>(null);
  // Other controls save at once (connection, Beginner/Expert in the header): take only what they
  // changed, so edits not saved yet on this page are kept.
  const [base, setBase] = useState<Settings>(status.settings);
  useEffect(() => {
    setDraft((d) => mergeSaved(d, base, status.settings));
    setBase(status.settings);
  }, [status.settings]);
  const name = (key: string) => settingName(t, draft.ui_mode === "expert", key);
  const community = status.plan === "community";
  // The theme shows at once while chosen; leaving without saving brings the saved one back.
  const savedTheme = useRef(status.settings.theme ?? "auto");
  savedTheme.current = status.settings.theme ?? "auto";
  useEffect(() => {
    applyTheme(draft.theme ?? "auto");
  }, [draft.theme]);
  useEffect(() => () => applyTheme(savedTheme.current), []);

  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => {
    setSaved(false);
    setDraft({ ...draft, [k]: v });
  };
  const setCap = (k: keyof Caps, v: number | null) => set("caps", { ...draft.caps, [k]: v });
  const setIrr = (k: keyof Settings["irreversible"], v: boolean) => set("irreversible", { ...draft.irreversible, [k]: v });
  // The page is long: a change made far below the Save button must not be lost by leaving the page.
  const dirty = JSON.stringify(draft) !== JSON.stringify(status.settings);
  const sub = status.settings.connection_mode === "subscription";

  async function saveDraft() {
    try {
      await save(draft);
      applyLanguage(draft.language);
      setSaved(true);
    } catch (e) {
      setError(e);
    }
  }

  return (
    <div className="stack narrow">
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <Card
        title={t("settings.title")}
        actions={
          <button className="btn" onClick={saveDraft}>
            {saved ? `✓ ${t("settings.saved")}` : t("settings.save")}
          </button>
        }
      >
        <div className="grid-2">
          <Explained t={t} name={t("settings.language")} help={t("settings.help.language")}>
            <label className="field">
              <span>{t("settings.language")}</span>
              <select value={draft.language} onChange={(e) => set("language", e.target.value)}>
                {LANGUAGES.map((l) => (
                  <option key={l.code} value={l.code}>
                    {l.name}
                  </option>
                ))}
              </select>
            </label>
          </Explained>
          <Explained t={t} name={t("settings.currency")} help={t("settings.help.currency")}>
            <label className="field">
              <span>{t("settings.currency")}</span>
              <select value={draft.currency} onChange={(e) => set("currency", e.target.value as Currency)}>
                <option value="eur">EUR (€)</option>
                <option value="usd">USD ($)</option>
              </select>
            </label>
          </Explained>
        </div>
        <Explained t={t} name={t("settings.mode")} help={t("settings.modeHelp")}>
          <div className="field">
            <span>{t("settings.mode")}</span>
            <Segmented
              label={t("settings.mode")}
              value={draft.ui_mode}
              options={[
                { value: "beginner", label: t("mode.beginner") },
                { value: "expert", label: t("mode.expert") },
              ]}
              onChange={(v) => set("ui_mode", v)}
            />
          </div>
        </Explained>
        <Explained t={t} name={t("settings.theme")} help={t("settings.help.theme")}>
          <div className="field">
            <span>{t("settings.theme")}</span>
            <Segmented
              label={t("settings.theme")}
              value={draft.theme ?? "auto"}
              options={[
                { value: "auto", label: t("settings.themeAuto") },
                { value: "light", label: t("settings.themeLight") },
                { value: "black", label: t("settings.themeBlack") },
              ]}
              onChange={(v) => set("theme", v)}
            />
          </div>
        </Explained>
        <Explained t={t} name={name("settings.notify")} help={t("settings.notifyHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.notify ?? true} onChange={(e) => set("notify", e.target.checked)} />
            <span>{name("settings.notify")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("skills.suggest.mode")} help={draft.skill_suggest === "auto" ? t("skills.suggest.autoHelp") : t("skills.suggest.settingHelp")}>
          <div className="field">
            <span>{name("skills.suggest.mode")}</span>
            <Segmented
              label={name("skills.suggest.mode")}
              value={draft.skill_suggest ?? "suggest"}
              options={[
                { value: "off", label: t("skills.suggest.off") },
                { value: "suggest", label: t("skills.suggest.suggest") },
                { value: "auto", label: t("skills.suggest.auto") },
              ]}
              onChange={(v) => set("skill_suggest", v)}
            />
          </div>
        </Explained>
        <Explained t={t} name={name("settings.autonomy")} help={t("settings.help.autonomy")}>
          <div className="field">
            <span>{name("settings.autonomy")}</span>
            <div className="choice-grid three">
              {(["careful", "balanced", "autopilot"] as Autonomy[]).map((a) => (
                <button key={a} className={`choice ${draft.autonomy === a ? "on" : ""}`} onClick={() => set("autonomy", a)}>
                  <strong>{t(`settings.${a}`)}</strong>
                  <span>{t(`settings.${a}Desc`)}</span>
                </button>
              ))}
            </div>
          </div>
        </Explained>
      </Card>

      <LicenceCard onChanged={refresh} />

      <UpdateCard status={status} />

      <DataCard onSettingsChanged={refresh} />

      <Card title={name("settings.caps")}>
        <p className="muted small">{t("settings.capsHelp")}</p>
        {sub && <p className="muted small">{t("settings.capsSubscription")}</p>}
        <div className="grid-3">
          <Explained t={t} name={name("settings.perTask")} help={t("settings.help.perTask")}>
            <CapInput label={name("settings.perTask")} value={draft.caps.per_task_usd} onChange={(v) => setCap("per_task_usd", v)} locked={false} rate={draft.usd_to_eur} currency={draft.currency} />
          </Explained>
          <Explained t={t} name={name("settings.perDay")} help={t("settings.help.perDay")}>
            <CapInput label={name("settings.perDay")} value={draft.caps.per_day_usd} onChange={(v) => setCap("per_day_usd", v)} locked={community} rate={draft.usd_to_eur} currency={draft.currency} />
          </Explained>
          <Explained t={t} name={name("settings.perMonth")} help={t("settings.help.perMonth")}>
            <CapInput label={name("settings.perMonth")} value={draft.caps.per_month_usd} onChange={(v) => setCap("per_month_usd", v)} locked={community} rate={draft.usd_to_eur} currency={draft.currency} />
          </Explained>
        </div>
        <Explained t={t} name={name("settings.spendAlert")} help={t("settings.spendAlertHelp")}>
          <CapInput label={name("settings.spendAlert")} value={draft.spend_alert_usd ?? null} onChange={(v) => set("spend_alert_usd", v)} locked={false} rate={draft.usd_to_eur} currency={draft.currency} />
        </Explained>
        <Explained t={t} name={name("settings.cheaperNearCap")} help={t("settings.cheaperNearCapHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={!!draft.cheaper_near_cap} onChange={(e) => set("cheaper_near_cap", e.target.checked)} />
            <span>{name("settings.cheaperNearCap")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.resumeAfterLimit")} help={t("settings.resumeAfterLimitHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.resume_after_limit !== false} onChange={(e) => set("resume_after_limit", e.target.checked)} />
            <span>{name("settings.resumeAfterLimit")}</span>
          </label>
        </Explained>
      </Card>

      {sub && (
        <Card title={name("settings.dailyShare")}>
          <Explained t={t} name={name("settings.dailyShareOn")} help={t("settings.dailyShareHelp")}>
            <label className="toggle">
              <input type="checkbox" checked={draft.daily_week_pct !== null} onChange={(e) => set("daily_week_pct", e.target.checked ? 15 : null)} />
              <span>{name("settings.dailyShareOn")}</span>
            </label>
          </Explained>
          {draft.daily_week_pct !== null && (
            <label className="field short">
              <span>{name("settings.dailyShareLabel")}</span>
              <div className="row">
                <input
                  type="number"
                  min={1}
                  max={100}
                  step={1}
                  value={draft.daily_week_pct}
                  onChange={(e) => {
                    const v = Number(e.target.value);
                    if (e.target.value !== "" && !Number.isNaN(v)) set("daily_week_pct", Math.min(100, Math.max(1, v)));
                  }}
                />
                <span className="muted">%</span>
              </div>
            </label>
          )}
        </Card>
      )}

      <Card title={name("batch.title")}>
        <Explained t={t} name={name("batch.setting")} help={t("batch.settingMore")}>
          <label className="toggle">
            <input type="checkbox" disabled={sub} checked={!!draft.batch && !sub} onChange={(e) => set("batch", e.target.checked)} />
            <span>{name("batch.setting")}</span>
          </label>
        </Explained>
        <small className="muted">{t("batch.settingHelp")}</small>
        {sub && <p className="muted small">{t("batch.needsKey")}</p>}
      </Card>

      <Card title={name("settings.proof")}>
        <Explained t={t} name={name("settings.screenshots")} help={t("settings.screenshotsHelp")}>
          <label className="toggle">
            <input type="checkbox" disabled={community} checked={draft.screenshots && !community} onChange={(e) => set("screenshots", e.target.checked)} />
            <span>
              {name("settings.screenshots")} {community && <em className="badge">{t("settings.proOnly")}</em>}
            </span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.autoRetry")} help={t("settings.autoRetryHelp")}>
          <label className="toggle">
            <input type="checkbox" disabled={community} checked={draft.auto_retry && !community} onChange={(e) => set("auto_retry", e.target.checked)} />
            <span>{name("settings.autoRetry")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.express")} help={t("settings.expressHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.express} onChange={(e) => set("express", e.target.checked)} />
            <span>{name("settings.express")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.lean")} help={t("settings.leanHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.lean} onChange={(e) => set("lean", e.target.checked)} />
            <span>{name("settings.lean")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.connectors")} help={t("settings.connectorsHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.connectors_when_needed ?? true} onChange={(e) => set("connectors_when_needed", e.target.checked)} />
            <span>{name("settings.connectors")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.skillsNeeded")} help={t("settings.skillsNeededHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.skills_when_needed ?? true} onChange={(e) => set("skills_when_needed", e.target.checked)} />
            <span>{name("settings.skillsNeeded")}</span>
          </label>
        </Explained>
        <Explained t={t} name={name("settings.fallback")} help={t("settings.fallbackHelp")}>
          <label className="toggle">
            <input type="checkbox" checked={draft.fallback_model ?? true} onChange={(e) => set("fallback_model", e.target.checked)} />
            <span>{name("settings.fallback")}</span>
          </label>
        </Explained>
      </Card>

      <Card title={name("settings.irreversible")}>
        <p className="muted small">{t("settings.irreversibleHelp")}</p>
        {(
          [
            ["allow_git_push", "allowGitPush"],
            ["allow_deploy", "allowDeploy"],
            ["allow_publish", "allowPublish"],
            ["allow_destructive_delete", "allowDelete"],
          ] as const
        ).map(([k, label]) => (
          <Explained key={k} t={t} name={name(`settings.${label}`)} help={t(`settings.help.${label}`)}>
            <label className="toggle">
              <input type="checkbox" checked={draft.irreversible[k]} onChange={(e) => setIrr(k, e.target.checked)} />
              <span>{name(`settings.${label}`)}</span>
            </label>
          </Explained>
        ))}
      </Card>

      <Card title={name("settings.connection")}>
        <Explained t={t} name={name("settings.connection")} help={t("settings.help.connection")}>
          <ConnectionChooser status={status} save={save} refresh={refresh} />
        </Explained>
        {status.settings.connection_mode === "subscription" && (
          <Explained t={t} name={name("settings.plan")} help={t("settings.help.plan")}>
            <label className="field">
              <span>{name("settings.plan")}</span>
              <select value={draft.plan} onChange={(e) => set("plan", e.target.value as SubscriptionPlan)}>
                {["pro", "max5x", "max20x", "ultra", "team"].map((p) => (
                  <option key={p} value={p}>
                    {p.toUpperCase()}
                  </option>
                ))}
              </select>
            </label>
          </Explained>
        )}
        {status.settings.connection_mode === "api_key" && status.api_key_set && (
          <button
            className="btn-ghost"
            onClick={async () => {
              await api.clearApiKey();
              await refresh();
            }}
          >
            {t("settings.removeKey")}
          </button>
        )}
      </Card>

      {dirty && (
        <div className="save-bar" role="status">
          <span>{t("settings.unsaved")}</span>
          <button className="btn" onClick={saveDraft}>
            {t("settings.save")}
          </button>
        </div>
      )}
    </div>
  );
}
