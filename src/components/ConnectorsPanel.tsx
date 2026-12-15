import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, openUrl } from "../lib/api";
import type { Connector, ConnectorScope } from "../lib/types";
import { Card, ErrorBanner, Spinner } from "../lib/ui";

/** Where the connectors of a claude.ai account are managed. */
const ACCOUNT_CONNECTORS = "https://claude.ai/settings/connectors";

/** Well-known connectors, with the address their makers publish. */
const SUGGESTIONS: { name: string; url: string }[] = [
  { name: "notion", url: "https://mcp.notion.com/mcp" },
  { name: "slack", url: "https://mcp.slack.com/mcp" },
  { name: "figma", url: "https://mcp.figma.com/mcp" },
  { name: "canva", url: "https://mcp.canva.com/mcp" },
  { name: "stripe", url: "https://mcp.stripe.com" },
  { name: "sentry", url: "https://mcp.sentry.dev/mcp" },
  { name: "hugging-face", url: "https://huggingface.co/mcp" },
  { name: "cloudflare", url: "https://mcp.cloudflare.com/mcp" },
];

const validName = (n: string) => /^[A-Za-z0-9][A-Za-z0-9_-]{0,39}$/.test(n);
const validUrl = (u: string) => /^https:\/\/[^\s/?#:]+/.test(u);

/** The person's connectors, through Claude Code's own commands: see, add, remove, sign in. */
export function ConnectorsPanel({ projectId }: { projectId: string | null }) {
  const { t } = useTranslation();
  const [list, setList] = useState<Connector[] | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [scope, setScope] = useState<ConnectorScope>(projectId ? "project" : "everywhere");
  const [done, setDone] = useState<string | null>(null);

  const [checking, setChecking] = useState(false);

  // The list Claude Code gave last time shows at once; it is checked again meanwhile.
  const load = useCallback(async () => {
    setError(null);
    setChecking(true);
    try {
      const last = await api.connectorsCached(projectId).catch(() => null);
      if (last) setList((l) => l ?? last);
      setList(await api.connectorsList(projectId));
    } catch (e) {
      setError(e);
      setList((l) => l ?? []);
    } finally {
      setChecking(false);
    }
  }, [projectId]);

  useEffect(() => {
    setList(null);
    void load();
  }, [load]);

  const act = async (key: string, f: () => Promise<void>, message: string) => {
    setBusy(key);
    setError(null);
    setDone(null);
    try {
      await f();
      setDone(message);
      await load();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
      setAsking(null);
    }
  };

  const add = () =>
    act("add", () => api.connectorAdd(projectId, name.trim(), url.trim(), scope), t("connectors.added", { name: name.trim() })).then(() => {
      setName("");
      setUrl("");
    });

  const known = (u: string) => (list ?? []).some((c) => c.target.startsWith(u));
  const nameOk = name === "" || validName(name.trim());
  const urlOk = url === "" || validUrl(url.trim());

  return (
    <div className="stack narrow">
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      {done && <p className="ok-text small">✓ {done}</p>}
      <Card
        title={t("connectors.title")}
        actions={
          <button className="btn-ghost" disabled={checking || busy !== null} onClick={() => void load()}>
            ↻ {t("connectors.refresh")}
          </button>
        }
      >
        <p className="muted small">{t("connectors.intro")}</p>
        {checking && list !== null && <p className="muted small">{t("connectors.rechecking")}</p>}
        {list === null ? (
          <Spinner label={t("connectors.checking")} />
        ) : list.length === 0 ? (
          <p className="muted">{t("connectors.empty")}</p>
        ) : (
          <ul className="connector-list">
            {list.map((c) => (
              <li key={c.name}>
                <div className="row between">
                  <div>
                    <b>{c.label}</b>{" "}
                    <span className={`small ${c.state === "connected" ? "ok-text" : "warn-text"}`}>{c.state === "connected" ? "✓ " : "! "}{t(`connectors.state.${c.state}`)}</span>
                    <div className="small muted">
                      {c.origin === "plugin" ? t("connectors.origin.plugin", { name: c.plugin ?? "" }) : t(`connectors.origin.${c.origin}`)}
                      {c.target && ` · ${c.target}`}
                    </div>
                    {c.detail && <div className="small warn-text">{c.detail}</div>}
                  </div>
                  <div className="row">
                    {(c.state === "needs_sign_in" || (c.state === "failed" && c.origin !== "plugin")) && (
                      <button
                        
                        disabled={busy !== null}
                        onClick={() => void act(`in:${c.name}`, () => api.connectorSignIn(projectId, c.name), t("connectors.signedIn", { name: c.label }))}
                      >
                        {busy === `in:${c.name}` ? t("connectors.waitingBrowser") : t("connectors.signIn")}
                      </button>
                    )}
                    {c.origin === "account" && (
                      <button className="btn-ghost" onClick={() => openUrl(ACCOUNT_CONNECTORS)}>
                        {t("connectors.manage")}
                      </button>
                    )}
                    {c.origin === "own" &&
                      (asking === c.name ? (
                        <>
                          <span className="small">{t("connectors.removeAsk", { name: c.label })}</span>
                          <button
                            className="btn-danger"
                            disabled={busy !== null}
                            onClick={() => void act(`rm:${c.name}`, () => api.connectorRemove(projectId, c.name), t("connectors.removed", { name: c.label }))}
                          >
                            {t("task.yes")}
                          </button>
                          <button className="btn-ghost" onClick={() => setAsking(null)}>
                            {t("task.no")}
                          </button>
                        </>
                      ) : (
                        <button className="btn-ghost" disabled={busy !== null} onClick={() => setAsking(c.name)}>
                          {t("connectors.remove")}
                        </button>
                      ))}
                  </div>
                </div>
              </li>
            ))}
          </ul>
        )}
      </Card>

      <Card title={t("connectors.add")}>
        <p className="muted small">{t("connectors.trust")}</p>
        <div className="chips">
          <span className="small muted">{t("connectors.suggestions")}</span>
          {SUGGESTIONS.filter((s) => !known(s.url)).map((s) => (
            <button
              key={s.name}
              className="chip-btn"
              onClick={() => {
                setName(s.name);
                setUrl(s.url);
              }}
            >
              {s.name}
            </button>
          ))}
        </div>
        <div className="grid-2">
          <label className="field">
            <span>{t("connectors.name")}</span>
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="notion" />
            {!nameOk && <span className="small warn-text">{t("connectors.badName")}</span>}
          </label>
          <label className="field">
            <span>{t("connectors.address")}</span>
            <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://mcp.notion.com/mcp" />
            {!urlOk && <span className="small warn-text">{t("connectors.badAddress")}</span>}
          </label>
        </div>
        <div className="row">
          {(["project", "everywhere", "account"] as ConnectorScope[]).map((s) => (
            <label key={s} className="toggle">
              <input type="radio" name="connector-scope" checked={scope === s} onChange={() => setScope(s)} disabled={s === "project" && !projectId} />
              <span>{t(`connectors.scope.${s}`)}</span>
            </label>
          ))}
        </div>
        <div className="row">
          <button disabled={busy !== null || !name || !url || !nameOk || !urlOk || (scope === "project" && !projectId)} onClick={() => void add()}>
            {busy === "add" ? t("connectors.adding") : t("connectors.add")}
          </button>
        </div>
      </Card>
    </div>
  );
}
