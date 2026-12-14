// @ts-expect-error node types are not installed (test only)
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
// @ts-expect-error a build script, without types
import { bundle, FILE } from "../../scripts/cli-demo.mjs";

it("the terminal version carries the current demo code (npm run build:cli-demo)", async () => {
  const kept = readFileSync(FILE, "utf8").replace(/\r\n/g, "\n");
  expect(await bundle()).toBe(kept);
}, 30_000);
