import { describe, expect, it } from "vitest";
import { blocks } from "./markdown";

describe("markdown blocks", () => {
  it("splits headings, lists, code, tables and paragraphs", () => {
    const b = blocks("# Plan\n\nIntro line\nsecond line\n\n1. One\n2. Two\n- a\n- b\n```\nnpm test\n```\n| A | B |\n|---|---|\n| 1 | 2 |");
    expect(b.map((x) => x.t)).toEqual(["h", "p", "ol", "ul", "code", "table"]);
    expect(b[1]).toEqual({ t: "p", text: "Intro line\nsecond line" });
    expect(b[2]).toEqual({ t: "ol", items: ["One", "Two"] });
    expect(b[4]).toEqual({ t: "code", text: "npm test" });
    expect(b[5]).toEqual({ t: "table", rows: [["A", "B"], ["1", "2"]] });
  });

  it("never loops on odd lines", () => {
    expect(blocks("   \n|\n#nospace\n**").length).toBeGreaterThan(0);
  });
});
