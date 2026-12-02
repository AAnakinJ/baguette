import { describe, expect, it } from "vitest";
import { errorDetail } from "./ui";

describe("detail of an error", () => {
  it("is shown when Claude Code failed, and only then", () => {
    const message = "Claude Code run failed: [error_during_execution, 3 turns, exit code Some(1)]";
    expect(errorDetail({ code: "claude_failed", message })).toBe(message);
    expect(errorDetail({ code: "bad_structured_output", message: " x " })).toBe("x");
    expect(errorDetail({ code: "not_signed_in", message })).toBe("");
    expect(errorDetail(new Error("boom"))).toBe("");
    expect(errorDetail(null)).toBe("");
  });
});
