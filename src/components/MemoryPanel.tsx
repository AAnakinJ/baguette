import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import type { MemoryFact, ProjectView } from "../lib/types";
import { Card, ErrorBanner, Spinner } from "../lib/ui";

/** What Baguette and Claude Code remember of the project, as one list: a fact both remember is
 * one line. Forgetting a line forgets it on each side that holds it. */
export function MemoryPanel({ project }: { project: ProjectView }) {
  const { t } = useTranslation();
  const projectId = project.project.id;
  const [facts, setFacts] = useState<MemoryFact[] | null>(null);
  const [confirm, setConfirm] = useState<number | null>(null);
  const [filter, setFilter] = useState("");
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    setFacts(null);
    api.memoryView(projectId).then(setFacts).catch(setError);
  }, [projectId]);

  const forget = async (f: MemoryFact) => {
    setConfirm(null);
    try {
      setFacts(await api.memoryForget(projectId, f.baguette_key, f.claude_file));
    } catch (e) {
      setError(e);
    }
  };
  const words = filter.trim().toLowerCase();
  const shown = (facts ?? []).map((f, i) => ({ f, i })).filter(({ f }) => !words || `${f.text} ${f.detail}`.toLowerCase().includes(words));

  return (
    <Card title={`${t("memory.title")} · ${project.project.name}`}>
      <ErrorBanner error={error} t={t} onClose={() => setError(null)} />
      <p className="muted small">{t("memory.intro")}</p>
      {!facts && !error && <Spinner label={t("app.loading")} />}
      {facts && facts.length === 0 && <p className="muted">{t("memory.empty")}</p>}
      {facts && facts.length > 4 && <input type="search" value={filter} placeholder={t("memory.filter")} aria-label={t("memory.filter")} onChange={(e) => setFilter(e.target.value)} />}
      <ul className="history memory-list">
        {shown.map(({ f, i }) => (
          <li key={`${f.baguette_key ?? ""}|${f.claude_file ?? ""}`}>
            <div className="link-row">
              <span className="grow">
                <span>{f.text}</span>
                {f.detail && <span className="muted small prewrap">{f.detail}</span>}
                <span className="row memory-from">
                  {f.baguette_key && f.claude_file ? (
                    <span className="tag">{t("memory.both")}</span>
                  ) : (
                    <span className="tag">{f.baguette_key ? "Baguette" : "Claude Code"}</span>
                  )}
                </span>
              </span>
              {confirm === i ? (
                <span className="row">
                  <button className="btn-ghost btn-small" onClick={() => setConfirm(null)}>
                    {t("health.cancel")}
                  </button>
                  <button className="btn-danger btn-small" onClick={() => void forget(f)}>
                    {t("memory.forgetConfirm")}
                  </button>
                </span>
              ) : (
                <button className="btn-ghost btn-small" onClick={() => setConfirm(i)}>
                  {t("memory.forget")}
                </button>
              )}
            </div>
            {confirm === i && <p className="warn-text small">{t(f.baguette_key && f.claude_file ? "memory.forgetBoth" : "memory.forgetOne")}</p>}
          </li>
        ))}
      </ul>
    </Card>
  );
}
