import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import { date } from "../lib/format";
import type { PastProject, Project } from "../lib/types";
import { Card } from "../lib/ui";
import { ProjectMenu } from "./ProjectMenu";

/** How many folders from Claude Code are shown before "Show all". */
const SHOWN = 5;

export function ProjectPicker({
  projects,
  onPick,
  onNew,
  onOpen,
  onDeleted,
  onError,
  working,
}: {
  /** Projects where something is under way now. */
  working?: string[];
  projects: Project[];
  onPick: () => void;
  onNew: () => void;
  onOpen: (path: string) => void;
  onDeleted: (left: Project[], id: string) => void;
  onError: (e: unknown) => void;
}) {
  const { t, i18n } = useTranslation();
  const [past, setPast] = useState<PastProject[] | null>(null);
  const [all, setAll] = useState(false);
  const [unnamed, setUnnamed] = useState(false);

  // Folders the user worked in with Claude Code alone, read again when Baguette's own list
  // changes (a project taken out of it can show up here). Silent if it cannot be read.
  useEffect(() => {
    let stale = false;
    api
      .claudeCodeProjects()
      .then((list) => !stale && setPast(list))
      .catch(() => !stale && setPast([]));
    return () => {
      stale = true;
    };
  }, [projects]);

  const named = (past ?? []).filter((p) => p.named);
  // Without any named conversation (older Claude Code versions), every folder is shown.
  const offered = unnamed || named.length === 0 ? (past ?? []) : named;
  const hidden = (past?.length ?? 0) - offered.length;
  const shown = all ? offered : offered.slice(0, SHOWN);

  return (
    <div className="narrow stack">
      <Card title={t("project.pickTitle")}>
        <p className="muted">{t("project.pickText")}</p>
        <div className="row">
          <button className="btn" onClick={onNew}>
            {t("nav.newProject")}
          </button>
          <button className="btn-ghost" onClick={onPick}>
            {t("project.pick")}
          </button>
        </div>
        <p className="muted small">{t("project.newHint")}</p>
      </Card>
      {offered.length > 0 && (
        <Card title={t("project.claudeTitle")}>
          <p className="muted">{t("project.claudeText")}</p>
          <ul className="plain-list">
            {shown.map((p) => (
              <li key={p.path}>
                <button className="link-row" onClick={() => onOpen(p.path)} title={p.path}>
                  <span className="grow">
                    <strong>{p.name}</strong>
                    {p.title && <span>{p.title}</span>}
                    <span className="muted small">{t("project.claudeMeta", { count: p.conversations, date: date(p.last_used, i18n.language) })}</span>
                    <span className="muted mono small">{p.path}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
          <div className="row">
            {!all && offered.length > SHOWN && (
              <button className="btn-ghost" onClick={() => setAll(true)}>
                {t("project.showAll", { count: offered.length })}
              </button>
            )}
            {!unnamed && hidden > 0 && (
              <button
                className="btn-ghost"
                onClick={() => {
                  setUnnamed(true);
                  setAll(true);
                }}
              >
                {t("project.showUnnamed", { count: hidden })}
              </button>
            )}
          </div>
        </Card>
      )}
      {projects.length > 0 && (
        <Card title={t("project.recent")}>
          <ul className="plain-list">
            {projects.map((p) => (
              <li key={p.id} className="row between recent-row">
                <button className="link-row" onClick={() => onOpen(p.path)}>
                  <strong>
                    {p.name}
                    {working?.includes(p.id) && <span className="working-dot" title={t("project.working")} aria-label={t("project.working")} />}
                  </strong>
                  <span className="muted mono">{p.path}</span>
                </button>
                <ProjectMenu project={p} onDeleted={onDeleted} onError={onError} />
              </li>
            ))}
          </ul>
          <p className="muted small">{t("project.hideHint")}</p>
        </Card>
      )}
    </div>
  );
}
