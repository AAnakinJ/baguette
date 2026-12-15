import { beforeEach, describe, expect, it, vi } from "vitest";

const store = new Map<string, string>();
vi.stubGlobal("localStorage", {
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => void store.set(k, v),
});
vi.stubGlobal("window", { dispatchEvent: () => true, addEventListener: () => undefined, removeEventListener: () => undefined });
const asked = vi.fn(async (_p: string | null) => [{ name: "notes", scope: "everywhere", commit: "abc" }]);
vi.mock("./api", () => ({ api: { skillsUpdates: (p: string | null) => asked(p) } }));

const { dailyCheck, savedUpdates, saveUpdates, DAY_MS } = await import("./skillUpdates");

describe("skill updates are checked once a day", () => {
  beforeEach(() => {
    store.clear();
    asked.mockClear();
  });

  it("asks GitHub at most once a day per project", async () => {
    const now = Date.now();
    expect(savedUpdates("p1")).toBeNull();
    expect(await dailyCheck("p1", now)).toHaveLength(1);
    expect(await dailyCheck("p1", now + DAY_MS / 2)).toHaveLength(1);
    expect(asked).toHaveBeenCalledTimes(1);
    await dailyCheck("p2", now);
    expect(asked).toHaveBeenCalledTimes(2);
    await dailyCheck("p1", now + DAY_MS + 1000);
    expect(asked).toHaveBeenCalledTimes(3);
  });

  it("an update done by hand lowers the count without starting the day again", async () => {
    await dailyCheck(null);
    const at = JSON.parse(store.get("skills.updates:none")!).at;
    saveUpdates(null, [], false);
    expect(savedUpdates(null)).toEqual([]);
    expect(JSON.parse(store.get("skills.updates:none")!).at).toBe(at);
  });
});
