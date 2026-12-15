import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { api, openUrl, pickFolder } from "../lib/api";
import { savedUpdates, saveUpdates } from "../lib/skillUpdates";
import type { AppStatus, FoundSkill, InstalledSkill, ProjectView, ScanReport, Settings, SkillOutcome, SkillPolicy, SkillSuggest, SkillSuggestion, SkillUpdate } from "../lib/types";
import { Card, Explained, ErrorBanner, Segmented, Spinner, settingName } from "../lib/ui";

const MIN: Record<SkillPolicy, number> = { strict: 90, standard: 70, open: 40 };

export function SkillsPanel({ status, project, save }: { status: AppStatus; project: ProjectView | null; save: (s: Settings) => Promise<void> }) {
  const { t } = useTranslation();
  const s = status.settings;
  const [path, setPath] = useState<string | null>(null);
  const [report, setReport] = useState<ScanReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);
  // Bumped when a skill is installed elsewhere on this screen: the installed list reads again.
  const [installs, setInstalls] = useState(0);
  const bump = () => setInstalls((n) => n + 1);
  const allowed = !!report && report.has_skill_md && report.score >= MIN[s.skill_policy];

  async function pick() {
    const p = await pickFolder();
    if (!p) return;
    setPath(p);
    setReport(null);
    setDone(null);
    setBusy(true);
    try {
      setReport(await api.skillScan(p));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  }

  async function install(projectId: string | null) {
    if (!path) return;
    try {
      const where = await api.skillInstall(path, projectId);
      setDone(t("skills.installed", { path: where }));
      bump();
    } catch (e) {
      setError(e);
    }
  }

  return (
    <div className="stack narrow">
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <InstalledSkills projectId={project?.project.id ?? null} installs={installs} />
      <FindSkill key={project?.project.id ?? "none"} project={project} onInstalled={bump} />
      {project && <SuggestedSkills key={project.project.id} status={status} project={project} save={save} onInstalled={bump} />}
      <Card title={t("skills.title")}>
        <p className="muted small">{t("skills.intro")}</p>
        <Explained t={t} name={settingName(t, s.ui_mode === "expert", "skills.policy")} help={t("skills.policyHelp")}>
          <div className="field">
            <span>{settingName(t, s.ui_mode === "expert", "skills.policy")}</span>
            <Segmented
              label={settingName(t, s.ui_mode === "expert", "skills.policy")}
              value={s.skill_policy}
              options={[
                { value: "strict", label: t("skills.policyStrict") },
                { value: "standard", label: t("skills.policyStandard") },
                { value: "open", label: t("skills.policyOpen") },
              ]}
              onChange={(v) => save({ ...s, skill_policy: v })}
            />
          </div>
        </Explained>
        <div className="row">
          <button className="btn" onClick={pick} disabled={busy}>
            {t("skills.pick")}
          </button>
          {path && <span className="muted mono small">{path}</span>}
        </div>
        {busy && <Spinner label={t("skills.scanning")} />}
      </Card>

      {report && (
        <Card
          title={report.name}
          tone={report.verdict === "trusted" ? "ok" : report.verdict === "caution" ? "warn" : "bad"}
          actions={<span className="tag">{t("skills.files", { count: report.files })}</span>}
        >
          {report.description && <p className="muted">{report.description}</p>}
          <div className="quote">
            <div className="quote-main">
              <span className="muted small">{t("skills.score")}</span>
              <span className="quote-value">{report.score}/100</span>
              <span className={report.verdict === "trusted" ? "ok-text" : report.verdict === "caution" ? "warn-text" : "bad-text"}>
                {t(`skills.verdict.${report.verdict}`)}
              </span>
            </div>
          </div>
          {!report.has_skill_md && <p className="bad-text small">{t("skills.noSkillMd")}</p>}
          {report.findings.length === 0 ? (
            <p className="ok-text small">✓ {t("skills.none")}</p>
          ) : (
            <ul className="report">
              {report.findings.map((f, i) => (
                <li key={i} className={`report-item st-${f.severity === "high" ? "failed" : "manual"}`}>
                  <span className="icon" aria-hidden="true">
                    {f.severity === "high" ? "✗" : "!"}
                  </span>
                  <div className="grow">
                    <div className="row between">
                      <span>{t(`skills.finding.${f.kind}`, { defaultValue: f.kind })}</span>
                      <span className="tag">{f.severity}</span>
                    </div>
                    <code className="small">
                      {f.path}
                      {f.line ? `:${f.line}` : ""}
                    </code>
                    {f.excerpt && <pre className="evidence">{f.excerpt}</pre>}
                  </div>
                </li>
              ))}
            </ul>
          )}
          {!allowed && report.has_skill_md && <p className="warn-text small">{t("skills.blocked", { min: MIN[s.skill_policy] })}</p>}
          <div className="row end wrap">
            <button className="btn-ghost" disabled={!allowed} onClick={() => install(null)}>
              {t("skills.installUser")}
            </button>
            <button className="btn" disabled={!allowed || !project} onClick={() => install(project!.project.id)}>
              {t("skills.installProject")}
            </button>
          </div>
          {done && <p className="ok-text small">✓ {done}</p>}
        </Card>
      )}
    </div>
  );
}

/** The skills already installed: where they are, newer versions, delete. */
function InstalledSkills({ projectId, installs }: { projectId: string | null; installs: number }) {
  const { t } = useTranslation();
  const [list, setList] = useState<InstalledSkill[] | null>(null);
  // What the daily check found is shown at once.
  const [updates, setUpdatesNow] = useState<SkillUpdate[] | null>(() => savedUpdates(projectId));
  const setUpdates = (f: (u: SkillUpdate[] | null) => SkillUpdate[] | null) =>
    setUpdatesNow((u) => {
      const next = f(u);
      // Saved after this drawing: the Skills tab count changes with it.
      if (next) queueMicrotask(() => saveUpdates(projectId, next, false));
      return next;
    });
  useEffect(() => setUpdatesNow(savedUpdates(projectId)), [projectId]);
  const [busy, setBusy] = useState<string | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [done, setDone] = useState<{ ok: boolean; text: string } | null>(null);
  const [error, setError] = useState<unknown>(null);
  const key = (s: { scope: string; name: string }) => `${s.scope}/${s.name}`;

  useEffect(() => {
    api.skillsInstalled(projectId).then(setList, setError);
  }, [projectId, installs]);

  async function act(k: string, f: () => Promise<{ ok: boolean; text: string }>) {
    setBusy(k);
    setError(null);
    setDone(null);
    try {
      setDone(await f());
      setList(await api.skillsInstalled(projectId));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
      setAsking(null);
    }
  }

  const check = () =>
    act("check", async () => {
      const u = await api.skillsUpdates(projectId);
      saveUpdates(projectId, u);
      setUpdatesNow(u);
      return { ok: true, text: u.length ? t("skills.mine.updatesFound", { count: u.length }) : t("skills.mine.upToDate") };
    });

  const update = (s: InstalledSkill) =>
    act(`up:${key(s)}`, async () => {
      const o = await api.skillUpdate(projectId, s.scope, s.name);
      if (o.path || o.error === "up_to_date") setUpdates((u) => u?.filter((x) => key(x) !== key(s)) ?? null);
      if (o.path) return { ok: true, text: t("skills.mine.updated", { name: s.name }) };
      if (o.error === "up_to_date") return { ok: true, text: t("skills.mine.upToDate") };
      if (o.error === "skill_blocked_by_policy") return { ok: false, text: t("skills.mine.blocked", { score: o.report?.score ?? 0 }) };
      if (o.error === "no_source") return { ok: false, text: t("skills.mine.noSource") };
      return { ok: false, text: t("skills.suggest.failed") };
    });

  const remove = (s: InstalledSkill) =>
    act(`rm:${key(s)}`, async () => {
      await api.skillRemove(projectId, s.scope, s.name);
      setUpdates((u) => u?.filter((x) => key(x) !== key(s)) ?? null);
      return { ok: true, text: t("skills.mine.removed", { name: s.name }) };
    });

  const hasSource = !!list?.some((s) => s.source);
  return (
    <Card
      title={t("skills.mine.title")}
      actions={
        hasSource && (
          <button className="btn-ghost" disabled={busy !== null} onClick={() => void check()}>
            ↻ {t("skills.mine.checkUpdates")}
          </button>
        )
      }
    >
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      {busy === "check" && <Spinner label={t("skills.mine.checking")} />}
      {list === null && !error && <Spinner label={t("skills.scanning")} />}
      {list?.length === 0 && <p className="muted small">{t("skills.mine.none")}</p>}
      {!!list?.length && (
        <ul className="connector-list">
          {list.map((s) => {
            const newer = updates?.some((u) => key(u) === key(s));
            return (
              <li key={key(s)}>
                <div className="row between">
                  <div>
                    <b>{s.name}</b> <span className="tag">{t(`skills.mine.${s.scope}`)}</span>{" "}
                    {newer && <span className="tag warn-text">{t("skills.mine.updateAvailable")}</span>}
                    {s.description && <div className="small">{s.description}</div>}
                    <div className="small muted">
                      {s.source && s.url ? (
                        <button className="link" onClick={() => openUrl(s.url!)}>
                          {s.source.repo}
                          {s.source.path ? `/${s.source.path}` : ""}
                        </button>
                      ) : (
                        t("skills.mine.handmade")
                      )}
                    </div>
                  </div>
                  <div className="row">
                    {newer && (
                      <button disabled={busy !== null} onClick={() => void update(s)}>
                        {busy === `up:${key(s)}` ? t("skills.mine.updating") : t("skills.mine.update")}
                      </button>
                    )}
                    {asking === key(s) ? (
                      <>
                        <span className="small">{t("skills.mine.removeAsk", { name: s.name, path: s.path })}</span>
                        <button className="btn-danger" disabled={busy !== null} onClick={() => void remove(s)}>
                          {t("task.yes")}
                        </button>
                        <button className="btn-ghost" onClick={() => setAsking(null)}>
                          {t("task.no")}
                        </button>
                      </>
                    ) : (
                      <button className="btn-ghost" disabled={busy !== null} onClick={() => setAsking(key(s))}>
                        {t("skills.mine.remove")}
                      </button>
                    )}
                  </div>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {done && <p className={`small ${done.ok ? "ok-text" : "warn-text"}`}>{done.ok ? "✓ " : "! "}{done.text}</p>}
    </Card>
  );
}

/** "I want this skill": a name or a GitHub link, found, then installed after the antivirus. */
function FindSkill({ project, onInstalled }: { project: ProjectView | null; onInstalled: () => void }) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<FoundSkill[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [outcomes, setOutcomes] = useState<Record<string, SkillOutcome>>({});
  const [error, setError] = useState<unknown>(null);
  const key = (s: FoundSkill) => `${s.repo}/${s.path}`;

  async function search() {
    if (!query.trim()) return;
    setBusy("search");
    setError(null);
    setFound(null);
    try {
      setFound(await api.skillFind(query.trim()));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
    }
  }

  async function install(s: FoundSkill, projectId: string | null) {
    setBusy(key(s));
    try {
      const o = await api.skillInstallFound(projectId, s);
      setOutcomes((m) => ({ ...m, [key(s)]: o }));
      if (o.path) onInstalled();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
    }
  }

  return (
    <Card title={t("skills.find.title")}>
      <p className="muted small">{t("skills.find.intro")}</p>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <form
        className="row"
        onSubmit={(e) => {
          e.preventDefault();
          void search();
        }}
      >
        <input className="grow" value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t("skills.find.placeholder")} aria-label={t("skills.find.title")} />
        <button type="submit" disabled={busy !== null || !query.trim()}>
          {t("skills.find.search")}
        </button>
      </form>
      {busy === "search" && <Spinner label={t("skills.find.searching")} />}
      {found && found.length === 0 && <p className="muted small">{t("skills.find.none")}</p>}
      {found && found.length > 0 && (
        <ul className="connector-list">
          {found.map((s) => {
            const o = outcomes[key(s)];
            const res = o ? outcomeText(o, t) : null;
            return (
              <li key={key(s)}>
                <div className="row between">
                  <div>
                    <b>{s.name}</b> {s.known && <span className="tag">{t("skills.find.known")}</span>}
                    {s.description && <div className="small">{s.description}</div>}
                    <div className="small muted">
                      <button className="link" onClick={() => openUrl(s.url)}>
                        {s.repo}
                        {s.path ? `/${s.path}` : ""}
                      </button>
                      {s.license ? ` · ${s.license}` : ` · ${t("skills.find.noLicense")}`}
                      {s.stars !== null ? ` · ★ ${s.stars}` : ""}
                    </div>
                    {res && <div className={`small ${res.ok ? "ok-text" : "warn-text"}`}>{res.ok ? "✓ " : "! "}{res.text}</div>}
                  </div>
                  {!o?.path && (
                    <div className="row">
                      <button className="btn-ghost" disabled={busy !== null} onClick={() => void install(s, null)}>
                        {t("skills.installUser")}
                      </button>
                      <button disabled={busy !== null || !project} onClick={() => void install(s, project!.project.id)}>
                        {busy === key(s) ? t("skills.find.installing") : t("skills.installProject")}
                      </button>
                    </div>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {found && found.some((s) => !s.known) && <p className="muted small">{t("skills.find.unknownNote")}</p>}
    </Card>
  );
}

/** Projects whose suggested skills were already installed by themselves, or set aside, in this session. */
const autoDone = new Set<string>();
const setAside = new Set<string>();

function outcomeText(o: SkillOutcome, t: TFunction): { ok: boolean; text: string } {
  if (o.path || o.error === "skill_exists") return { ok: true, text: t("skills.suggest.installed") };
  if (o.error === "skill_blocked_by_policy") return { ok: false, text: t("skills.suggest.blocked", { score: o.report?.score ?? 0 }) };
  return { ok: false, text: t("skills.suggest.failed") };
}

/** The skills of the catalog that fit the project: read, install one or all. */
function SuggestedSkills({ status, project, save, onInstalled }: { status: AppStatus; project: ProjectView; save: (s: Settings) => Promise<void>; onInstalled: () => void }) {
  const { t } = useTranslation();
  const s = status.settings;
  const mode: SkillSuggest = s.skill_suggest ?? "suggest";
  const [list, setList] = useState<SkillSuggestion[] | null>(null);
  const [busy, setBusy] = useState<string[]>([]);
  const [outcomes, setOutcomes] = useState<Record<string, SkillOutcome>>({});
  const [error, setError] = useState<unknown>(null);
  const projectId = project.project.id;

  useEffect(() => {
    if (mode === "off") return;
    api.skillsSuggested(projectId).then(setList, setError);
  }, [projectId, mode]);

  async function install(ids: string[]) {
    setBusy(ids);
    try {
      const done = await api.skillsInstallSuggested(projectId, ids);
      setOutcomes((o) => ({ ...o, ...Object.fromEntries(done.map((d) => [d.id, d])) }));
      setList(await api.skillsSuggested(projectId));
      if (done.some((d) => d.path)) onInstalled();
    } catch (e) {
      setError(e);
    } finally {
      setBusy([]);
    }
  }

  const missing = (list ?? []).filter((x) => !x.installed).map((x) => x.id);
  return (
    <Card title={t("skills.suggest.title")}>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <p className="muted small">{t("skills.suggest.intro")}</p>
      <div className="field">
        <span>{settingName(t, status.settings.ui_mode === "expert", "skills.suggest.mode")}</span>
        <Segmented
          label={settingName(t, status.settings.ui_mode === "expert", "skills.suggest.mode")}
          value={mode}
          options={[
            { value: "off", label: t("skills.suggest.off") },
            { value: "suggest", label: t("skills.suggest.suggest") },
            { value: "auto", label: t("skills.suggest.auto") },
          ]}
          onChange={(v) => save({ ...s, skill_suggest: v })}
        />
        {mode === "auto" && <span className="muted small">{t("skills.suggest.autoHelp")}</span>}
      </div>
      {mode !== "off" && list === null && <Spinner label={t("skills.scanning")} />}
      {mode !== "off" && list?.length === 0 && <p className="muted small">{t("skills.suggest.none")}</p>}
      {mode !== "off" && !!list?.length && (
        <ul className="skill-suggest">
          {list.map((x) => {
            const o = outcomes[x.id];
            const shown = o ? outcomeText(o, t) : null;
            return (
              <li key={x.id} className="row between wrap">
                <div className="grow">
                  <div className="row wrap">
                    <strong className="mono">{x.id}</strong>
                    <span className="tag">{t(`skills.source.${x.source}`, { defaultValue: x.source })}</span>
                  </div>
                  <span className="muted small">{t(`skills.catalog.${x.id}`, { defaultValue: "" })}</span>
                </div>
                <div className="row">
                  <button className="btn-ghost small" title={x.license} onClick={() => openUrl(x.url)}>
                    {t("skills.suggest.read")}
                  </button>
                  {x.installed ? (
                    <span className="ok-text small">✓ {t("skills.suggest.installed")}</span>
                  ) : busy.includes(x.id) ? (
                    <Spinner label={t("skills.suggest.installing")} />
                  ) : (
                    <button className="btn small" disabled={busy.length > 0} onClick={() => install([x.id])}>
                      {t("skills.suggest.install")}
                    </button>
                  )}
                </div>
                {shown && !shown.ok && <p className="warn-text small full">{shown.text}</p>}
              </li>
            );
          })}
        </ul>
      )}
      {mode !== "off" && missing.length > 1 && busy.length === 0 && (
        <div className="row end">
          <button className="btn" onClick={() => install(missing)}>
            {t("skills.suggest.installAll", { count: missing.length })}
          </button>
        </div>
      )}
    </Card>
  );
}

/**
 * When a project opens: the skills suggested for it, or, in "install by itself" mode, those
 * just installed. Shown once per project and session.
 */
export function SkillsBanner({ status, project, onSee }: { status: AppStatus; project: ProjectView; onSee: () => void }) {
  const { t } = useTranslation();
  const mode: SkillSuggest = status.settings.skill_suggest ?? "suggest";
  const projectId = project.project.id;
  const [missing, setMissing] = useState<string[]>([]);
  const [done, setDone] = useState<SkillOutcome[] | null>(null);
  const [hidden, setHidden] = useState(setAside.has(projectId));

  useEffect(() => {
    if (mode === "off" || setAside.has(projectId)) return;
    let live = true;
    (async () => {
      try {
        const ids = (await api.skillsSuggested(projectId)).filter((x) => !x.installed).map((x) => x.id);
        if (!live || ids.length === 0) return;
        if (mode === "auto" && !autoDone.has(projectId)) {
          autoDone.add(projectId);
          const out = await api.skillsInstallSuggested(projectId, ids);
          if (live) setDone(out);
        } else if (mode === "suggest") {
          setMissing(ids);
        }
      } catch {
        // Suggestions are a help: without the network, nothing is shown.
      }
    })();
    return () => {
      live = false;
    };
  }, [projectId, mode]);

  if (hidden || mode === "off" || (missing.length === 0 && !done)) return null;
  const close = () => {
    setAside.add(projectId);
    setHidden(true);
  };
  const installed = done?.filter((o) => o.path).length ?? 0;
  const refused = done ? done.length - installed : 0;
  return (
    <div className="skills-banner row between wrap" role="status">
      <span>
        {done
          ? [installed > 0 && t("skills.suggest.bannerAuto", { count: installed }), refused > 0 && t("skills.suggest.bannerRefused", { count: refused })].filter(Boolean).join(" ")
          : t("skills.suggest.banner", { count: missing.length, names: missing.join(", ") })}
      </span>
      <span className="row">
        <button
          className="btn small"
          onClick={() => {
            close();
            onSee();
          }}
        >
          {t("skills.suggest.see")}
        </button>
        <button className="btn-ghost small" onClick={close}>
          {t("skills.suggest.later")}
        </button>
      </span>
    </div>
  );
}
