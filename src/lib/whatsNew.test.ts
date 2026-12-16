import { describe, expect, it } from "vitest";
import pkg from "../../package.json";
import { resources } from "../i18n";
import { newsKey } from "../components/WhatsNew";

describe("what is new", () => {
  it("every language says what this version brings", () => {
    const key = newsKey(pkg.version).split(".")[1];
    for (const [lang, r] of Object.entries(resources)) {
      const news = (r as unknown as Record<string, Record<string, string>>).whatsNew?.[key];
      expect(news, `${lang} ${key}`).toBeTruthy();
      expect(news.split("\n").length, lang).toBeGreaterThan(1);
    }
  });
});
