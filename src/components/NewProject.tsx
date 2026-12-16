import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, pickFolder } from "../lib/api";
import { Card } from "../lib/ui";

/** A new empty project: its name, and the folder it is made in (the last one chosen, or
 * Documents\Baguette), which the person can change. */
export function NewProject({ onCreate, onClose }: { onCreate: (name: string, folder: string) => Promise<void>; onClose: () => void }) {
  const { t } = useTranslation();
  const [name, setName] = useState(t("project.newName"));
  const [folder, setFolder] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    api.newProjectsFolder().then(setFolder, () => undefined);
  }, []);
  const change = async () => {
    const f = await pickFolder();
    if (f) setFolder(f);
  };
  const create = async () => {
    setBusy(true);
    try {
      await onCreate(name.trim() || t("project.newName"), folder);
    } finally {
      setBusy(false);
    }
  };
  const sep = folder.includes("\\") ? "\\" : "/";
  return (
    <Card title={t("nav.newProject")}>
      <div className="stack new-project">
        <label className="field">
          <span>{t("project.newNameLabel")}</span>
          <input
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !busy) void create();
              if (e.key === "Escape") onClose();
            }}
          />
        </label>
        <div className="field">
          <span>{t("project.newWhere")}</span>
          <div className="row">
            <code className="new-project-path">{folder}</code>
            <button className="btn-ghost btn-small" onClick={change}>
              {t("project.newChange")}
            </button>
          </div>
        </div>
        <p className="muted small">{t("project.newWillBe", { path: `${folder}${folder.endsWith(sep) ? "" : sep}${name.trim() || t("project.newName")}` })}</p>
        <div className="row">
          <button className="btn" disabled={busy || !folder} onClick={create}>
            {t("project.newCreate")}
          </button>
          <button className="btn-ghost" disabled={busy} onClick={onClose}>
            {t("project.deleteCancel")}
          </button>
        </div>
      </div>
    </Card>
  );
}
