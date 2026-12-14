import { describe, expect, it } from "vitest";
import { settingName } from "./lib/ui";
import en from "./locales/en.json";
import es from "./locales/es.json";
import pt from "./locales/pt.json";
import fr from "./locales/fr.json";
import de from "./locales/de.json";
import ja from "./locales/ja.json";
import ko from "./locales/ko.json";
import hi from "./locales/hi.json";
import ar from "./locales/ar.json";
import id from "./locales/id.json";

type Tree = { [k: string]: string | Tree };

function flatten(tree: Tree, prefix = ""): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(tree)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (typeof v === "string") out[key] = v;
    else Object.assign(out, flatten(v, key));
  }
  return out;
}

const placeholders = (s: string) => [...s.matchAll(/\{\{(\w+)\}\}/g)].map((m) => m[1]).sort();

const reference = flatten(en as Tree);
const locales: Record<string, Tree> = { es, pt, fr, de, ja, ko, hi, ar, id };

describe("translations", () => {
  it("has the 10 interface languages", () => {
    expect(Object.keys(locales).length + 1).toBe(10);
  });

  for (const [code, tree] of Object.entries(locales)) {
    const flat = flatten(tree);
    it(`${code}: same keys as English`, () => {
      expect(Object.keys(flat).sort()).toEqual(Object.keys(reference).sort());
    });
    it(`${code}: same {{placeholders}} as English`, () => {
      for (const [k, v] of Object.entries(reference)) {
        expect(placeholders(flat[k] ?? ""), `${code}:${k}`).toEqual(placeholders(v));
      }
    });
    it(`${code}: nothing left empty`, () => {
      for (const [k, v] of Object.entries(flat)) expect(v.trim().length, `${code}:${k}`).toBeGreaterThan(0);
    });
  }
});

describe("technical names of Expert mode", () => {
  const pro = Object.keys(reference).filter((k) => k.startsWith("pro."));

  it("belong to settings that exist, and differ from the plain name", () => {
    expect(pro.length).toBeGreaterThan(15);
    for (const k of pro) {
      expect(reference[k.slice(4)], k).toBeTruthy();
      expect(reference[k], k).not.toBe(reference[k.slice(4)]);
    }
  });

  it("replace the plain name in Expert mode only, and only when there is one", () => {
    const t = ((k: string, o?: { defaultValue?: string }) => reference[k] ?? o?.defaultValue ?? k) as never;
    expect(settingName(t, false, "settings.autonomy")).toBe("Autonomy");
    expect(settingName(t, true, "settings.autonomy")).toContain("--permission-mode");
    expect(settingName(t, true, "settings.language")).toBe(reference["settings.language"]);
  });
});
