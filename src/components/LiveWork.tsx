import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, on } from "../lib/api";
import type { LiveEvent, TaskRecord } from "../lib/types";
import { Card, Spinner } from "../lib/ui";
import { EventFeed } from "./TaskFlow";

/** The work running now in a project, followed live wherever it is shown (the discussion
 * thread): what Claude Code does, and a button to stop it. */
export function LiveWork({ projectId, onOpenTask }: { projectId: string; onOpenTask?: (taskId: string) => void }) {
  const { t } = useTranslation();
  const [tasks, setTasks] = useState<string[]>([]);
  const [working, setWorking] = useState(false);
  useEffect(() => {
    let gone = false;
    let off: (() => void) | undefined;
    const load = async () => {
      try {
        const [ids, projects] = await Promise.all([api.runningTasks(projectId), api.runningProjects()]);
        if (gone) return;
        setTasks(ids);
        setWorking(projects.includes(projectId));
      } catch {
        // Nothing shown when it cannot be read.
      }
    };
    void load();
    void on("running-changed", load).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
  }, [projectId]);

  if (tasks.length === 0 && !working) return null;
  return (
    <div className="stack">
      {tasks.map((id) => (
        <LiveTask key={id} id={id} onOpen={onOpenTask} />
      ))}
      {tasks.length === 0 && (
        <Card
          title={t("project.preparing")}
          actions={
            <button className="btn-danger" onClick={() => void api.stopProject(projectId)}>
              {t("task.stop")}
            </button>
          }
        >
          <Spinner label={t("task.running")} />
        </Card>
      )}
    </div>
  );
}

function LiveTask({ id, onOpen }: { id: string; onOpen?: (taskId: string) => void }) {
  const { t } = useTranslation();
  const [task, setTask] = useState<TaskRecord | null>(null);
  const [events, setEvents] = useState<LiveEvent[]>([]);
  const [stopping, setStopping] = useState(false);
  useEffect(() => {
    let gone = false;
    let off: (() => void) | undefined;
    api.taskGet(id).then((r) => !gone && setTask(r), () => undefined);
    void on<LiveEvent>("task-event", (ev) => {
      if (ev.task_id === id) setEvents((list) => [...list.slice(-300), ev]);
    }).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
  }, [id]);
  const title = task?.spec?.title || task?.request || "";
  return (
    <Card
      title={`${t("task.liveTitle")}${title ? ` · ${title}` : ""}`}
      actions={
        <div className="row">
          {onOpen && (
            <button className="btn-ghost btn-small" onClick={() => onOpen(id)}>
              {t("project.openTask")}
            </button>
          )}
          <button
            className="btn-danger"
            disabled={stopping}
            onClick={() => {
              setStopping(true);
              void api.taskCancel(id);
            }}
          >
            {t("task.stop")}
          </button>
        </div>
      }
    >
      <EventFeed events={events} />
      <Spinner label={t(stopping ? "project.stopping" : "task.running")} />
    </Card>
  );
}
