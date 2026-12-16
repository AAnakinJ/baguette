import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, pickFile, pickFolder, pickSavePath, restartApp } from "../lib/api";
import type { DataSafety } from "../lib/types";
import { Card, ErrorBanner } from "../lib/ui";

const size = (b: number) => (b >= 1_048_576 ? `${(b / 1_048_576).toFixed(1)} MB` : `${Math.ceil(b / 1024)} kB`);
const when = (at: number) => {
  const d = new Date(at * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

/** Settings → Your data: daily copies, the error log, moving Baguette to another computer. */
export function DataCard({ onSettingsChanged }: { onSettingsChanged?: () => void }) {
  const { t } = useTranslation();
  const [data, setData] = useState<DataSafety | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [importing, setImporting] = useState<string | null>(null);
  const [staged, setStaged] = useState(false);
  const [showLog, setShowLog] = useState(false);

  useEffect(() => {
    api.dataSafety().then(setData, setError);
  }, []);

  async function act(name: string, f: () => Promise<string | null>) {
    setBusy(name);
    setError(null);
    setDone(null);
    try {
      setDone(await f());
      setData(await api.dataSafety());
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
    }
  }

  const backup = () =>
    act("backup", async () => {
      await api.dataBackup();
      return t("data.backedUp");
    });

  const exportAll = () =>
    act("export", async () => {
      const day = new Date().toISOString().slice(0, 10);
      const path = await pickSavePath(`baguette-${day}.baguette`, "baguette");
      if (!path) return null;
      await api.dataExport(path);
      return t("data.exported", { path });
    });

  const chooseImport = async () => {
    setDone(null);
    setError(null);
    setImporting(await pickFile("baguette"));
  };

  const confirmImport = () =>
    act("import", async () => {
      if (!importing) return null;
      try {
        await api.dataImport(importing);
      } finally {
        setImporting(null);
      }
      setStaged(true);
      return null;
    });

  const setMirror = (folder: string | null) =>
    act("mirror", async () => {
      await api.dataMirrorSet(folder);
      onSettingsChanged?.();
      return null;
    });

  const chooseMirror = async () => {
    const folder = await pickFolder();
    if (folder) await setMirror(folder);
  };

  const copyLog = async () => {
    if (!data) return;
    const text = data.log.map((l) => `${when(l.at)} ${l.text}`).join("\n");
    await navigator.clipboard.writeText(text || t("data.logEmpty"));
    setDone(t("data.copied"));
  };

  return (
    <Card title={t("data.title")}>
      <p className="muted small">{t("data.intro")}</p>
      {data?.opened.restored_from && <p className="warn-text small">{t("data.restored", { day: data.opened.restored_from })}</p>}
      {data?.opened.imported && <p className="ok-text small">✓ {t("data.imported")}</p>}
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />

      <div className="row between wrap">
        <b className="small">{t("data.backupsTitle")}</b>
        <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void backup()}>
          {t("data.backupNow")}
        </button>
      </div>
      {data && data.backups.length === 0 && <p className="muted small">{t("data.noBackup")}</p>}
      {!!data?.backups.length && (
        <ul className="plain-list small num">
          {data.backups.map((b) => (
            <li key={b.day}>
              {b.day} <span className="muted">· {size(b.bytes)}</span>
            </li>
          ))}
        </ul>
      )}
      {data && <p className="muted small">{t("data.folder", { path: data.folder })}</p>}

      <b className="small">{t("data.mirrorTitle")}</b>
      <p className="muted small">{t("data.mirrorIntro")}</p>
      {data?.mirror_folder ? (
        <>
          {data.mirror_error ? (
            <p className="warn-text small">{t("data.mirrorFailed", { path: data.mirror_folder })}</p>
          ) : (
            <p className="ok-text small">✓ {t("data.mirrorOn", { path: data.mirror_folder, count: data.mirrored.length })}</p>
          )}
          <div className="row">
            <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void chooseMirror()}>
              {t("data.mirrorChange")}
            </button>
            <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void setMirror(null)}>
              {t("data.mirrorStop")}
            </button>
          </div>
        </>
      ) : (
        <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void chooseMirror()}>
          {t("data.mirrorChoose")}
        </button>
      )}

      <div className="row between wrap">
        <b className="small">{t("data.logTitle")}</b>
        <span className="row">
          {!!data?.log.length && (
            <button className="btn-ghost btn-small" onClick={() => setShowLog((s) => !s)}>
              {showLog ? t("data.hideLog") : t("data.showLog", { count: data.log.length })}
            </button>
          )}
          {!!data?.log.length && (
            <button className="btn-ghost btn-small" onClick={() => void copyLog()}>
              {t("data.copyLog")}
            </button>
          )}
        </span>
      </div>
      {data && data.log.length === 0 && <p className="muted small">✓ {t("data.logEmpty")}</p>}
      {showLog && !!data?.log.length && (
        <pre className="data-log">
          {data.log.map((l) => `${when(l.at)}  ${l.text}`).join("\n")}
        </pre>
      )}
      {!!data?.log.length && <p className="muted small">{t("data.logHint")}</p>}

      <b className="small">{t("data.moveTitle")}</b>
      <p className="muted small">{t("data.moveIntro")}</p>
      {staged ? (
        <div className="row between wrap">
          <span className="ok-text small">✓ {t("data.importReady")}</span>
          <button className="btn btn-small" onClick={() => void restartApp()}>
            {t("data.restart")}
          </button>
        </div>
      ) : importing ? (
        <div>
          <p className="small">{t("data.importAsk", { path: importing })}</p>
          <div className="row">
            <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => setImporting(null)}>
              {t("task.no")}
            </button>
            <button className="btn btn-small" disabled={busy !== null} onClick={() => void confirmImport()}>
              {t("data.importConfirm")}
            </button>
          </div>
        </div>
      ) : (
        <div className="row">
          <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void exportAll()}>
            {busy === "export" ? t("data.exporting") : t("data.export")}
          </button>
          <button className="btn-ghost btn-small" disabled={busy !== null} onClick={() => void chooseImport()}>
            {t("data.import")}
          </button>
        </div>
      )}
      {done && <p className="ok-text small">✓ {done}</p>}
    </Card>
  );
}

/** At start: tells once that the data was put back from a copy, or that an import is in use. */
export function DataNotice() {
  const { t } = useTranslation();
  const [text, setText] = useState<{ warn: boolean; text: string } | null>(null);
  useEffect(() => {
    api
      .dataSafety()
      .then((d) => {
        if (d.opened.restored_from) setText({ warn: true, text: t("data.restored", { day: d.opened.restored_from }) });
        else if (d.opened.imported) setText({ warn: false, text: t("data.imported") });
      })
      .catch(() => undefined);
  }, [t]);
  if (!text) return null;
  return (
    <div className="update-banner" role="status">
      <span className={text.warn ? "warn-text" : "ok-text"}>{text.text}</span>
      <button className="btn-ghost btn-small" onClick={() => setText(null)}>
        {t("data.understood")}
      </button>
    </div>
  );
}
