import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import type { Project } from "../lib/types";

/** "⋯" next to a project: take it out of Baguette (its files stay), or put its folder in the
 * recycle bin too (asked again first; it can be put back from the recycle bin). */
export function ProjectMenu({ project, onDeleted, onError }: { project: Project; onDeleted: (left: Project[], id: string) => void; onError: (e: unknown) => void }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [sure, setSure] = useState(false);
  const [busy, setBusy] = useState(false);
  // Placed over the page: the sidebar would cut it.
  const [at, setAt] = useState<{ top: number; left: number } | null>(null);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) {
        setOpen(false);
        setSure(false);
      }
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);

  const remove = async (folder: boolean) => {
    setBusy(true);
    try {
      const left = await api.deleteProject(project.id, folder);
      setOpen(false);
      setSure(false);
      onDeleted(left, project.id);
    } catch (e) {
      onError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="conv-menu small" ref={box}>
      <button
        className="btn-ghost btn-small conv-menu-btn"
        aria-label={t("project.menu", { name: project.name })}
        aria-expanded={open}
        title={t("project.menu", { name: project.name })}
        onClick={(e) => {
          e.stopPropagation();
          const r = e.currentTarget.getBoundingClientRect();
          setAt({ top: r.bottom + 2, left: Math.max(8, Math.min(r.left, window.innerWidth - 290)) });
          setSure(false);
          setOpen((o) => !o);
        }}
      >
        ⋯
      </button>
      {open && (
        <div className="conv-menu-pop project-menu-pop" role="menu" style={at ? { position: "fixed", top: at.top, left: at.left, insetInlineEnd: "auto" } : undefined}>
          {sure ? (
            <div className="project-delete-sure">
              <p className="small">{t("project.deleteFilesSure", { path: project.path })}</p>
              <button role="menuitem" className="danger-item" disabled={busy} onClick={() => void remove(true)}>
                🗑 {t("project.deleteFilesYes")}
              </button>
              <button role="menuitem" disabled={busy} onClick={() => setSure(false)}>
                {t("project.deleteCancel")}
              </button>
            </div>
          ) : (
            <>
              <button role="menuitem" disabled={busy} title={t("project.hideHint")} onClick={() => void remove(false)}>
                ✕ {t("project.deleteFromList")}
              </button>
              <button role="menuitem" className="danger-item" disabled={busy} onClick={() => setSure(true)}>
                🗑 {t("project.deleteFiles")}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
