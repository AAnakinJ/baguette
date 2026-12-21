import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import type { Project } from "../lib/types";
import { ProjectMenu } from "./ProjectMenu";

/** The projects, one row each: a project is one discussion thread, opened by a click. */
export function ProjectTree({
  projects,
  currentId,
  onDeleted,
  onError,
  onOpenProject,
  working,
}: {
  /** Projects where something is under way now. */
  working?: string[];
  projects: Project[];
  currentId: string | null;
  /** Taken out of Baguette (its folder in the recycle bin maybe). */
  onDeleted: (left: Project[], id: string) => void;
  onError: (e: unknown) => void;
  onOpenProject: (p: Project) => void;
}) {
  const { t } = useTranslation();
  return (
    <ul className="project-tree">
      {projects.map((p) => (
        <li key={p.id}>
          <div className={`pt-row${currentId === p.id ? " active" : ""}`}>
            <button className="pt-name" onClick={() => onOpenProject(p)} title={p.path}>
              {p.name}
              {working?.includes(p.id) && <span className="working-dot" role="status" title={t("project.working")} aria-label={t("project.working")} />}
            </button>
            {working?.includes(p.id) && (
              <button className="pt-stop" title={t("project.stop")} aria-label={t("project.stop")} onClick={() => void api.stopProject(p.id).catch(onError)}>
                ■
              </button>
            )}
            <ProjectMenu project={p} onDeleted={onDeleted} onError={onError} />
          </div>
        </li>
      ))}
    </ul>
  );
}
