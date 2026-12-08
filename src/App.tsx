import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, applyTheme, openUrl, pickFolder } from "./lib/api";
import { feedbackUrl } from "./lib/feedback";
import { syncLicence } from "./lib/licence";
import type { AppStatus, Project, ProjectView, Settings } from "./lib/types";
import { applyLanguage } from "./i18n";
import { ErrorBanner, Spinner } from "./lib/ui";
import { Header } from "./components/Header";
import { Onboarding } from "./components/Onboarding";
import { ProjectPicker } from "./components/ProjectPicker";
import { TaskFlow } from "./components/TaskFlow";
import { History } from "./components/History";
import { ConversationDetail, Conversations } from "./components/Conversations";
import { ProjectTree } from "./components/ProjectTree";
import { SettingsPanel } from "./components/SettingsPanel";
import { HealthPanel } from "./components/HealthPanel";
import { SkillsPanel } from "./components/SkillsPanel";
import { Moon } from "./components/Logo";
import { NightPanel } from "./components/NightPanel";
import { FreelancePanel } from "./components/FreelancePanel";
import { UpdateBanner } from "./components/Updates";

type View = "task" | "open" | "history" | "conversations" | "conversation" | "client" | "night" | "settings" | "health" | "skills";

export default function App() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<AppStatus | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [project, setProject] = useState<ProjectView | null>(null);
  const [view, setView] = useState<View>("task");
  const [openTaskId, setOpenTaskId] = useState<string | null>(null);
  const [taskKey, setTaskKey] = useState(0);
  const [openConv, setOpenConv] = useState<{ id: string; taskId: string | null } | null>(null);
  // Bumped when conversations may have changed: the sidebar reads them again.
  const [convReload, setConvReload] = useState(0);
  const [error, setError] = useState<unknown>(null);

  const refresh = useCallback(async () => {
    try {
      const s = await api.status();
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
    api.listProjects().then(setProjects).catch(setError);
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
      setOpenTaskId(null);
      setTaskKey((k) => k + 1);
    } catch (e) {
      setError(e);
    }
  }, []);

  const hideProject = useCallback(async (id: string) => {
    try {
      setProjects(await api.hideProject(id));
      setProject((p) => (p?.project.id === id ? null : p));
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
        {error ? <ErrorBanner error={error} t={t} /> : <Spinner label={t("app.loading")} />}
      </div>
    );
  }

  if (!status.settings.onboarded) {
    return <Onboarding status={status} refresh={refresh} save={saveSettings} />;
  }

  return (
    <div className="shell">
      <Header status={status} save={saveSettings} onSettings={() => setView("settings")} />
      <aside className="sidebar">
        <nav aria-label={t("nav.projects")}>
          <h3>{t("nav.projects")}</h3>
          <ProjectTree
            projects={projects}
            currentId={project?.project.id ?? null}
            openConvId={view === "conversation" ? (openConv?.id ?? null) : null}
            reload={convReload}
            onOpenProject={(p) => openProject(p.path)}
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
          <button className={`btn-ghost btn-block${view === "open" ? " active" : ""}`} onClick={() => setView("open")}>
            + {t("nav.openFolder")}
          </button>
        </nav>
        <nav className="views">
          <button
            className={view === "task" ? "active" : ""}
            disabled={!project}
            onClick={() => {
              setView("task");
              setOpenTaskId(null);
              setTaskKey((k) => k + 1);
            }}
          >
            {t("nav.newTask")}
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
        <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
        {view === "settings" ? (
          <SettingsPanel status={status} save={saveSettings} refresh={refresh} />
        ) : view === "health" ? (
          <HealthPanel refresh={refresh} goSettings={() => setView("settings")} />
        ) : view === "night" ? (
          <NightPanel
            status={status}
            onOpenTask={async (taskId, projectId) => {
              const p = projects.find((x) => x.id === projectId);
              if (p) await openProject(p.path);
              setOpenTaskId(taskId);
              setView("task");
              setTaskKey((k) => k + 1);
            }}
          />
        ) : view === "skills" ? (
          <SkillsPanel status={status} project={project} save={saveSettings} />
        ) : view === "open" || !project ? (
          <ProjectPicker projects={projects} onPick={chooseFolder} onOpen={openProject} onHide={hideProject} />
        ) : view === "client" ? (
          <FreelancePanel key={project.project.id} project={project} status={status} />
        ) : view === "conversations" ? (
          <Conversations
            project={project}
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
              setOpenTaskId(id);
              setView("task");
              setTaskKey((k) => k + 1);
            }}
          />
        ) : view === "history" ? (
          <History
            project={project}
            status={status}
            onOpen={(id) => {
              setOpenTaskId(id);
              setView("task");
              setTaskKey((k) => k + 1);
            }}
          />
        ) : (
          <TaskFlow key={taskKey} project={project} status={status} taskId={openTaskId} onChanged={refresh} onNew={() => { setOpenTaskId(null); setTaskKey((k) => k + 1); }} />
        )}
      </main>
    </div>
  );
}
