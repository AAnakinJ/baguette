import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import type { ConversationSummary, Project } from "../lib/types";
import { shortDay } from "../lib/format";
import { ConvMenu } from "./Conversations";
import { ProjectMenu } from "./ProjectMenu";

/** Conversations shown under an open project; the rest are behind "See all". */
const SHOWN = 6;
const OPEN_KEY = "baguette.sidebar.open";

function savedOpen(): Set<string> {
  try {
    return new Set(JSON.parse(localStorage.getItem(OPEN_KEY) ?? "[]") as string[]);
  } catch {
    return new Set();
  }
}

/** The projects, each with its latest conversations underneath, as in Claude Code. */
export function ProjectTree({
  projects,
  currentId,
  openConvId,
  reload,
  onChanged,
  onDeleted,
  onError,
  onOpenProject,
  onOpenThread,
  onOpenConversation,
  onSeeAll,
  working,
}: {
  /** Projects where something is under way now. */
  working?: string[];
  projects: Project[];
  currentId: string | null;
  openConvId: string | null;
  /** Changes when conversations may have changed (a task ran, a project opened). */
  reload: number;
  /** A conversation was renamed, pinned or hidden. */
  onChanged: () => void;
  /** Taken out of Baguette (its folder in the recycle bin maybe). */
  onDeleted: (left: Project[], id: string) => void;
  onError: (e: unknown) => void;
  onOpenProject: (p: Project) => void;
  /** Every conversation of the project as one thread. */
  onOpenThread: (p: Project) => void;
  onOpenConversation: (p: Project, c: ConversationSummary) => void;
  onSeeAll: (p: Project) => void;
}) {
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState<Set<string>>(savedOpen);
  const [convs, setConvs] = useState<Record<string, ConversationSummary[] | "error">>({});

  // A project unfolds when it is opened; it can be folded again afterwards.
  useEffect(() => {
    if (currentId) setOpen((o) => (o.has(currentId) ? o : new Set(o).add(currentId)));
  }, [currentId]);

  useEffect(() => {
    localStorage.setItem(OPEN_KEY, JSON.stringify([...open]));
  }, [open]);

  useEffect(() => {
    let stale = false;
    for (const id of open) {
      if (!projects.some((p) => p.id === id)) continue;
      api
        .conversationsList(id)
        .then((v) => !stale && setConvs((c) => ({ ...c, [id]: v.items })))
        .catch(() => !stale && setConvs((c) => ({ ...c, [id]: "error" })));
    }
    return () => {
      stale = true;
    };
  }, [open, projects, reload]);

  const toggle = (id: string) =>
    setOpen((o) => {
      const n = new Set(o);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });

  return (
    <ul className="project-tree">
      {projects.map((p) => {
        const unfolded = open.has(p.id);
        const all = convs[p.id];
        // Hidden ones stay out of the sidebar ("See all" can show them again).
        const list = Array.isArray(all) ? all.filter((c) => !c.hidden) : all;
        return (
          <li key={p.id}>
            <div className={`pt-row${currentId === p.id ? " active" : ""}`}>
              <button className="pt-toggle" aria-expanded={unfolded} aria-label={p.name} onClick={() => toggle(p.id)}>
                {unfolded ? "▾" : "▸"}
              </button>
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
            {unfolded && (
              <ul className="pt-convs">
                {list === undefined && <li className="pt-note">…</li>}
                {list === "error" && <li className="pt-note">{t("conversations.unreadable")}</li>}
                {Array.isArray(list) && list.length === 0 && <li className="pt-note">{t("conversations.none")}</li>}
                {Array.isArray(list) && list.length > 0 && (
                  <li>
                    <button className="pt-all pt-thread" onClick={() => onOpenThread(p)}>
                      💬 {t("thread.sidebar")}
                    </button>
                  </li>
                )}
                {Array.isArray(list) &&
                  list.slice(0, SHOWN).map((c) => (
                    <li key={c.id} className="pt-item">
                      <button className={`pt-conv${openConvId === c.id ? " active" : ""}`} onClick={() => onOpenConversation(p, c)} title={c.subtitle ? `${c.title}\n${c.subtitle}` : c.title}>
                        <span className="pt-title">
                          {c.pinned && <span aria-label={t("conversations.pinned")}>📌 </span>}
                          {c.title}
                        </span>
                        <span className="pt-sub">
                          {shortDay(c.updated_at, i18n.language)}
                          {c.subtitle ? ` · ${c.subtitle}` : ""}
                        </span>
                      </button>
                      <ConvMenu c={c} onChanged={onChanged} small />
                    </li>
                  ))}
                {Array.isArray(list) && Array.isArray(all) && (list.length > SHOWN || all.length > list.length) && (
                  <li>
                    <button className="pt-all" onClick={() => onSeeAll(p)}>
                      {t("conversations.seeAll", { count: all.length })}
                    </button>
                  </li>
                )}
              </ul>
            )}
          </li>
        );
      })}
    </ul>
  );
}
