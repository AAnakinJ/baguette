// Puts src/lib/demoPage.ts and what it uses in one file that the terminal version carries:
// crates/baguette-cli/assets/demo.js. Run it after a change in src/lib/demo.ts (a test checks).
import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { build } from "vite";

const root = fileURLToPath(new URL("..", import.meta.url));
export const FILE = `${root}crates/baguette-cli/assets/demo.js`;

export async function bundle() {
  const out = await build({
    configFile: false,
    root,
    logLevel: "error",
    publicDir: false,
    build: { write: false, target: "es2022", lib: { entry: `${root}src/lib/demoPage.ts`, formats: ["iife"], name: "baguetteDemo" } },
  });
  const code = out[0].output[0].code.trim() + "\n";
  if (/<\/script/i.test(code)) throw new Error("the script would close its own tag");
  return code;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  writeFileSync(FILE, await bundle());
  console.log(`written: ${FILE}`);
}
