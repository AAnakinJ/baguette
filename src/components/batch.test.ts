import { describe, expect, it } from "vitest";
import { canDefer } from "./Batch";
import settings from "./SettingsPanel.tsx?raw";
import freelance from "./FreelancePanel.tsx?raw";
import night from "./NightPanel.tsx?raw";

describe("deferred requests", () => {
  it("are offered only when switched on, with an API key", () => {
    expect(canDefer({ batch: true, connection_mode: "api_key" })).toBe(true);
    expect(canDefer({ batch: true, connection_mode: "subscription" })).toBe(false);
    expect(canDefer({ batch: false, connection_mode: "api_key" })).toBe(false);
    expect(canDefer({ connection_mode: "api_key" })).toBe(false);
  });
});

describe("explanations", () => {
  /** A control added later must come with its arrow too. */
  it("every toggle of these pages sits in an Explained block", () => {
    for (const [name, source] of Object.entries({ settings, freelance, night })) {
      const outside = source.replace(/<Explained[\s\S]*?<\/Explained>/g, "");
      expect(outside.match(/type="checkbox"/g), name).toBeNull();
    }
  });
});
