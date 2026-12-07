import { describe, expect, it } from "vitest";
import { mergeSaved } from "./SettingsPanel";
import type { Settings } from "../lib/types";

describe("mergeSaved", () => {
  const before = { connection_mode: "api_key", ui_mode: "beginner", caps: { per_task_usd: 2, per_day_usd: null, per_month_usd: null } } as unknown as Settings;

  it("keeps a cap typed but not saved when the connection is changed and saved elsewhere", () => {
    const draft = { ...before, caps: { ...before.caps, per_task_usd: 5 } };
    const now = { ...before, connection_mode: "subscription" } as Settings;
    const merged = mergeSaved(draft, before, now);
    expect(merged.caps.per_task_usd).toBe(5);
    expect(merged.connection_mode).toBe("subscription");
  });

  it("takes a field saved elsewhere even if the draft had another value", () => {
    const draft = { ...before, ui_mode: "beginner" } as Settings;
    const now = { ...before, ui_mode: "expert" } as Settings;
    expect(mergeSaved(draft, before, now).ui_mode).toBe("expert");
  });
});
