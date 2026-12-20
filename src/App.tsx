import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, applyTheme, isApiError, notifyDesktop, on, openUrl, pickFolder } from "./lib/api";
import { feedbackUrl } from "./lib/feedback";
import { money, percent } from "./lib/format";
import { syncLicence } from "./lib/licence";
import type { AppStatus, Notice, Project, ProjectView, Settings } from "./lib/types";
import { applyLanguage } from "./i18n";
import { ErrorBanner, Spinner } from "./lib/ui";
import { Header } from "./components/Header";
import { Onboarding } from "./components/Onboarding";
import { ProjectPicker } from "./components/ProjectPicker";
import { TaskFlow } from "./components/TaskFlow";
import { NewProject } from "./components/NewProject";
import { History } from "./components/History";
import { ConversationDetail, Conversations, ProjectThread, SearchResults } from "./components/Conversations";
import { ProjectTree } from "./components/ProjectTree";
import { SettingsPanel } from "./components/SettingsPanel";
import { SpendingPanel } from "./components/SpendingPanel";
import { ConnectorsPanel } from "./components/ConnectorsPanel";
import { HealthPanel } from "./components/HealthPanel";
import { SkillsBanner, SkillsPanel } from "./components/SkillsPanel";
import { Moon } from "./components/Logo";
import { NightPanel } from "./components/NightPanel";
import { FreelancePanel } from "./components/FreelancePanel";
import { UpdateBanner } from "./components/Updates";
import { DataNotice } from "./components/DataCard";
import { WhatsNew } from "./components/WhatsNew";
import { useSkillUpdates } from "./lib/skillUpdates";

type View = "task" | "open" | "history" | "thread" | "conversations" | "conversation" | "search" | "client" | "night" | "settings" | "health" | "skills" | "spending" | "connectors";

/** The last failures at start (code and message), kept in this window for a report. */
function noteStartError(code: string, message: string) {
  try {
    const list = JSON.parse(localStorage.getItem("baguette.startErrors") ?? "[]") as unknown[];
    list.push({ at: new Date().toISOString(), code, message: message.slice(0, 500) });
    localStorage.setItem("baguette.startErrors", JSON.stringify(list.slice(-5)));
  } catch {
    // Nothing to keep it in: the retry goes on.
  }
}

/** A call at start, tried again twice when the local database or a file was busy for a moment. */
async function again<T>(f: () => Promise<T>): Promise<T> {
  for (let i = 0; ; i++) {
    try {
      return await f();
    } catch (e) {
      const passing = isApiError(e) && (e.code === "database" || e.code === "io");
      if (isApiError(e)) noteStartError(e.code, e.message);
      if (!passing || i >= 2) throw e;
      await new Promise((ok) => setTimeout(ok, 1500 * (i + 1)));
    }
  }
}

/** The task left under way in this project, found again after a restart. */
function savedTask(projectId: string): string | null {
  return localStorage.getItem(`task.open.${projectId}`);
}

export default function App() {
  const { t, i18n } = useTranslation();
  const [status, setStatus] = useState<AppStatus | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [project, setProject] = useState<ProjectView | null>(null);
  const [view, setView] = useState<View>("task");
  // Per project, the task page: which task it shows (kept across restarts while it is under way)
  // and whether that task is under way. Leaving the page or the project does not lose it.
  const [flows, setFlows] = useState<Record<string, { key: number; taskId: string | null; active: boolean; resume?: boolean; current?: string | null }>>({});
  const pid = project?.project.id ?? null;
  const flow = pid ? (flows[pid] ?? { key: 0, taskId: savedTask(pid), active: false }) : null;
  const openTask = useCallback(
    (id: string | null, inProject?: string, resume?: boolean) => {
      const p = inProject ?? pid;
      if (!p) return;
      if (!id) localStorage.removeItem(`task.open.${p}`);
      setFlows((f) => ({ ...f, [p]: { key: (f[p]?.key ?? 0) + 1, taskId: id, active: false, resume } }));
      setView("task");
    },
    [pid],
  );
  const taskChanged = useCallback(
    (id: string | null, active: boolean) => {
      if (!pid) return;
      if (id && active) localStorage.setItem(`task.open.${pid}`, id);
      else localStorage.removeItem(`task.open.${pid}`);
      setFlows((f) => {
        const cur = f[pid] ?? { key: 0, taskId: id, active: false };
        return cur.active === active && (cur.current ?? null) === id && f[pid] ? f : { ...f, [pid]: { ...cur, active, current: id } };
      });
    },
    [pid],
  );
  const [openConv, setOpenConv] = useState<{ id: string; taskId: string | null } | null>(null);
  // Bumped when conversations may have changed: the sidebar reads them again.
  const [convReload, setConvReload] = useState(0);
  const bumpConvs = useCallback(() => setConvReload((n) => n + 1), []);
  const [search, setSearch] = useState("");
  const [searched, setSearched] = useState("");
  const [error, setError] = useState<unknown>(null);
  const skillUpdates = useSkillUpdates(project?.project.id ?? null);
  // Projects where something is under way: a moving dot next to their name.
  const [working, setWorking] = useState<string[]>([]);
  useEffect(() => {
    let gone = false;
    let off: (() => void) | undefined;
    const load = () => api.runningProjects().then((w) => !gone && setWorking(w), () => undefined);
    load();
    void on("running-changed", load).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
  }, []);
  // Asked once the status is known: a newcomer is not told what is new, someone who updated is.
  const [news, setNews] = useState(false);
  const askedNews = useRef(false);
  useEffect(() => {
    if (!status || askedNews.current) return;
    askedNews.current = true;
    api.whatsNew().then(setNews, () => undefined);
  }, [status]);

  const refresh = useCallback(async () => {
    try {
      const s = await again(api.status);
      setStatus(s);
      setConvReload((n) => n + 1);
      applyLanguage(s.settings.language);
      applyTheme(s.settings.theme ?? "auto");
    } catch (e) {
      setError(e);
    }
  }, []);

  useEffect(() => {
    void refresh();
    again(api.listProjects).then(setProjects).catch(setError);
  }, [refresh]);

  const retryStart = useCallback(() => {
    setError(null);
    void refresh();
    again(api.listProjects).then(setProjects).catch(setError);
  }, [refresh]);

  // Licence and remote flags: trial, renewal, kill switch. Silent when offline.
  useEffect(() => {
    let stale = false;
    api
      .licenceGet()
      .then(syncLicence)
      .then(() => (stale ? undefined : refresh()))
      .catch(() => undefined);
    return () => {
      stale = true;
    };
  }, [refresh]);

  // A task finished, a waiting request went out: a desktop notification when Baguette is not in
  // front (the setting can turn it off).
  const notifyOn = status?.settings.notify !== false;
  // The alert's amount, in the person's currency (read when it comes, not when listening starts).
  const moneyRef = useRef((usd: number) => `${usd.toFixed(2)}`);
  moneyRef.current = (usd: number) => (status ? money(usd, status.settings, i18n.language) : `${usd.toFixed(2)}`);
  useEffect(() => {
    if (!notifyOn) return;
    let off: (() => void) | undefined;
    let gone = false;
    void on<Notice>("notice", (n) => {
      setConvReload((k) => k + 1);
      if (n.kind === "share_near") {
        void refresh();
        void notifyDesktop(t("notice.share_near", { left: percent(Number(n.title), i18n.language) }), "Baguette");
        return;
      }
      if (n.kind === "spend_alert") {
        void refresh();
        void notifyDesktop(t("notice.spend_alert", { amount: moneyRef.current(Number(n.title)) }), "Baguette");
        return;
      }
      if (document.hasFocus()) return;
      const title = n.kind === "night_done" ? t("notice.night_done", { count: Number(n.title) }) : t(`notice.${n.kind}`);
      void notifyDesktop(title, n.kind === "night_done" ? "Baguette" : n.title);
    }).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
  }, [notifyOn, t, refresh]);

  const saveSettings = useCallback(
    async (next: Settings) => {
      await api.saveSettings(next);
      await refresh();
    },
    [refresh],
  );

  const openProject = useCallback(async (path: string) => {
    try {
      const v = await api.openProject(path);
      setProject(v);
      setProjects(await api.listProjects());
      setView("task");
    } catch (e) {
      setError(e);
    }
  }, []);

  // Taken out of Baguette (its folder in the recycle bin maybe): the start card if it was open.
  const projectDeleted = useCallback(
    (left: Project[], id: string) => {
      setProjects(left);
      localStorage.removeItem(`task.open.${id}`);
      if (project?.project.id === id) {
        setProject(null);
        setView("open");
      }
    },
    [project],
  );

  // A new empty project: named, and made in the folder chosen (the last one by default).
  const [making, setMaking] = useState(false);
  const newProject = useCallback(() => setMaking(true), []);
  const createProject = useCallback(async (name: string, folder: string) => {
    try {
      const v = await api.newProject(name, folder);
      setProject(v);
      setProjects(await api.listProjects());
      setView("task");
      setMaking(false);
    } catch (e) {
      setError(e);
    }
  }, []);

  const chooseFolder = useCallback(async () => {
    const path = await pickFolder();
    if (path) await openProject(path);
  }, [openProject]);

  if (!status) {
    return (
      <div className="center-screen">
        {error ? (
          <div className="stack">
            <ErrorBanner error={error} t={t} />
            <div className="row end">
              <button onClick={retryStart}>{t("app.tryAgain")}</button>
            </div>
          </div>
        ) : (
          <Spinner label={t("app.loading")} />
        )}
      </div>
    );
  }

  if (!status.settings.onboarded) {
    return <Onboarding status={status} refresh={refresh} save={saveSettings} />;
  }

  // The task page stays mounted while another page is shown: work, answers and progress are kept.
  // The discussion thread also shows the task page under it while that page has a task
  // (questions, quote, work in progress, report): clicking the project finds it there.
  const inThread = view === "thread" && !!flow?.current && !!flow?.active;
  const taskPage = !!project && (inThread || (!["settings", "connectors", "spending", "health", "night", "skills", "open", "client", "thread", "search", "conversations", "history"].includes(view) && !(view === "conversation" && openConv)));

  return (
    <div className="shell">
      <Header status={status} save={saveSettings} onSettings={() => setView("settings")} />
      <aside className="sidebar">
        <nav aria-label={t("nav.projects")}>
          <h3>{t("nav.projects")}</h3>
          <form
            className="sidebar-search"
            role="search"
            onSubmit={(e) => {
              e.preventDefault();
              if (search.trim().length < 2) return;
              setSearched(search.trim());
              setView("search");
            }}
          >
            <input type="search" value={search} placeholder={t("conversations.searchAll")} aria-label={t("conversations.searchAll")} onChange={(e) => setSearch(e.target.value)} />
          </form>
          <ProjectTree
            working={working}
            projects={projects}
            currentId={project?.project.id ?? null}
            openConvId={view === "conversation" ? (openConv?.id ?? null) : null}
            reload={convReload}
            onChanged={bumpConvs}
            onDeleted={projectDeleted}
            onError={setError}
            onOpenProject={async (p) => {
              await openProject(p.path);
              setView("thread");
            }}
            onOpenThread={async (p) => {
              if (project?.project.id !== p.id) await openProject(p.path);
              setView("thread");
            }}
            onOpenConversation={async (p, c) => {
              if (project?.project.id !== p.id) await openProject(p.path);
              setOpenConv({ id: c.id, taskId: c.task_id });
              setView("conversation");
            }}
            onSeeAll={async (p) => {
              if (project?.project.id !== p.id) await openProject(p.path);
              setView("conversations");
            }}
          />
          <button className="btn-ghost btn-block" onClick={newProject} title={t("project.newHint")}>
            + {t("nav.newProject")}
          </button>
          <button className={`btn-ghost btn-block${view === "open" ? " active" : ""}`} onClick={() => setView("open")}>
            + {t("nav.openFolder")}
          </button>
        </nav>
        <nav className="views">
          <button
            className={view === "task" ? "active" : ""}
            disabled={!project}
            onClick={() => {
              if (view !== "task" && flow?.active) setView("task");
              else openTask(null);
            }}
          >
            {t("nav.newTask")}
            {pid && working.includes(pid) && <span className="working-dot" title={t("project.working")} aria-label={t("project.working")} />}
          </button>
          <button className={view === "history" ? "active" : ""} disabled={!project} onClick={() => setView("history")}>
            {t("nav.history")}
          </button>
          <button className={view === "client" ? "active" : ""} disabled={!project} onClick={() => setView("client")}>
            {t("nav.client")}
          </button>
          <button className={view === "night" ? "active" : ""} onClick={() => setView("night")}>
            <Moon /> {t("nav.night")}
          </button>
          <button className={view === "skills" ? "active" : ""} onClick={() => setView("skills")}>
            {t("nav.skills")}
            {skillUpdates > 0 && (
              <span className="nav-count" title={t("skills.mine.updatesFound", { count: skillUpdates })}>
                {skillUpdates}
              </span>
            )}
          </button>
          <button className={view === "connectors" ? "active" : ""} onClick={() => setView("connectors")}>
            {t("nav.connectors")}
          </button>
          <button className={view === "spending" ? "active" : ""} onClick={() => setView("spending")}>
            {t("nav.spending")}
          </button>
          <button className={view === "health" ? "active" : ""} onClick={() => setView("health")}>
            {t("nav.health")}
          </button>
          <button className={view === "settings" ? "active" : ""} onClick={() => setView("settings")}>
            {t("nav.settings")}
          </button>
        </nav>
        <button className="feedback-link" title={t("feedback.hint")} onClick={() => openUrl(feedbackUrl(status))}>
          {t("feedback.button")}
        </button>
        <p className="powered">{t("app.poweredBy")}</p>
      </aside>
      <main className="main">
        <UpdateBanner status={status} />
        <DataNotice />
        {news && status && <WhatsNew version={status.version} onClose={() => setNews(false)} />}
        <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
        {making && <NewProject onCreate={createProject} onClose={() => setMaking(false)} />}
        {project && !["settings", "health", "skills", "night", "open", "spending", "connectors"].includes(view) && <SkillsBanner key={`skills-${project.project.id}`} status={status} project={project} onSee={() => setView("skills")} />}
        {/* First, so that in the discussion thread the task under way comes before the conversations. */}
        {project && status && flow && (
          <div hidden={!taskPage}>
            <TaskFlow key={`${project.project.id}:${flow.key}`} project={project} status={status} taskId={flow.taskId} resumeOnOpen={flow.resume} onChanged={refresh} onNew={() => openTask(null)} onTask={taskChanged} />
          </div>
        )}
        {view === "settings" ? (
          <SettingsPanel status={status} save={saveSettings} refresh={refresh} />
        ) : view === "connectors" ? (
          <ConnectorsPanel key={project?.project.id ?? "none"} projectId={project?.project.id ?? null} />
        ) : view === "spending" ? (
          <SpendingPanel status={status} goSettings={() => setView("settings")} />
        ) : view === "health" ? (
          <HealthPanel refresh={refresh} goSettings={() => setView("settings")} />
        ) : view === "night" ? (
          <NightPanel
            status={status}
            onOpenTask={async (taskId, projectId) => {
              const p = projects.find((x) => x.id === projectId);
              if (p) await openProject(p.path);
              openTask(taskId, projectId);
            }}
          />
        ) : view === "skills" ? (
          <SkillsPanel status={status} project={project} save={saveSettings} />
        ) : view === "open" || !project ? (
          <ProjectPicker working={working} projects={projects} onPick={chooseFolder} onNew={newProject} onOpen={openProject} onDeleted={projectDeleted} onError={setError} />
        ) : view === "client" ? (
          <FreelancePanel key={project.project.id} project={project} status={status} />
        ) : view === "thread" ? (
          <ProjectThread
            key={project.project.id}
            followed={inThread ? (flow?.current ?? null) : null}
            project={project}
            reload={convReload}
            onNewTask={() => {
              openTask(null);
            }}
            onOpenTask={(id) => {
              openTask(id);
            }}
            onOpenConversation={(c) => {
              setOpenConv({ id: c.id, taskId: c.task_id });
              setView("conversation");
            }}
          />
        ) : view === "search" ? (
          <SearchResults
            query={searched}
            onOpen={async (hit) => {
              if (project?.project.id !== hit.project_id) {
                const p = projects.find((x) => x.id === hit.project_id);
                if (p) await openProject(p.path);
              }
              setOpenConv({ id: hit.id, taskId: null });
              setView("conversation");
            }}
          />
        ) : view === "conversations" ? (
          <Conversations
            project={project}
            reload={convReload}
            onChanged={bumpConvs}
            onOpen={(c) => {
              setOpenConv({ id: c.id, taskId: c.task_id });
              setView("conversation");
            }}
          />
        ) : view === "conversation" && openConv ? (
          <ConversationDetail
            projectId={project.project.id}
            id={openConv.id}
            taskId={openConv.taskId}
            onBack={() => setView("conversations")}
            onOpenTask={(id) => {
              openTask(id);
            }}
          />
        ) : view === "history" ? (
          <History
            project={project}
            status={status}
            onOpen={(id) => {
              openTask(id);
            }}
          />
        ) : (
          null
        )}
      </main>
    </div>
  );
}
