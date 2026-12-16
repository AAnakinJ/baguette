import { useTranslation } from "react-i18next";

/** The text key of a version's news ("whatsNew.v0_1_29"). */
export const newsKey = (version: string) => `whatsNew.v${version.replace(/\./g, "_")}`;

/** Once after an update: what this version brings, in the person's language. */
export function WhatsNew({ version, onClose }: { version: string; onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const key = newsKey(version);
  if (!i18n.exists(key)) return null;
  const lines = t(key).split("\n").filter((l) => l.trim());
  return (
    <div className="update-banner whats-new" role="status">
      <div>
        <b>{t("whatsNew.title", { version })}</b>
        <ul>
          {lines.map((l) => (
            <li key={l}>{l}</li>
          ))}
        </ul>
      </div>
      <button className="btn btn-small" onClick={onClose}>
        {t("whatsNew.close")}
      </button>
    </div>
  );
}
