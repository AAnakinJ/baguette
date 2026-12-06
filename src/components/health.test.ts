import { describe, expect, it } from "vitest";
import { gitNotice } from "./HealthPanel";

describe("notice before Git is installed", () => {
  it("fits the system", () => {
    expect(gitNotice("Win32")).toBe("setup.gitLicense");
    expect(gitNotice("MacIntel")).toBe("setup.macTools");
    expect(gitNotice("Linux x86_64")).toBe("setup.adminPrompt");
  });
});
