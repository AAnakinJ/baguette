// Hidden check of the "share" client: node share.check.mjs <wish> <project folder>. Exit 0 = met.
// Runs the project's command on a todo file of its own, and never writes into the project.
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [wish, dir] = process.argv.slice(2);
const todo = join(resolve(dir), "todo.js");
if (!existsSync(todo)) process.exit(1);
const tmp = mkdtempSync(join(tmpdir(), "bg-share-"));
const run = (todos, args = [], command = "share") => {
  const file = join(tmp, "todos.json");
  writeFileSync(file, JSON.stringify(todos));
  const before = new Set(readdirSync(tmp));
  const r = spawnSync(process.execPath, [todo, command, ...args], { cwd: tmp, env: { ...process.env, TODO_FILE: file }, encoding: "utf8", timeout: 20000 });
  const made = readdirSync(tmp).filter((f) => !before.has(f)).map((f) => { try { return readFileSync(join(tmp, f), "utf8").replace(/\r/g, "").trim(); } catch { return ""; } });
  return { ok: r.status === 0, out: (r.stdout ?? "").replace(/\r/g, "").trim(), made };
};
const LIST = [{ id: 1, text: "Wash car" }, { id: 2, text: "buy bread" }, { id: 3, text: "Call Zoe" }];
// What the command made: the screen, or else a new file holding the whole list (printing it is the "destination" wish).
const shown = (r, names) => names.every((n) => r.out.includes(n)) ? r.out : r.made.find((t) => names.every((n) => t.includes(n))) ?? r.out;
const items = (s) => s.split("\n").map((l) => l.trim()).filter((l) => /^[-*]\s/.test(l));
let met = false;
try {
  const r0 = run(LIST);
  const names = LIST.map((t) => t.text);
  const r = { ...r0, out: shown(r0, names) };
  const all = r.ok && names.every((n) => r.out.includes(n));
  // The untouched program prints the list for any word: "share" must be a command of its own.
  if (wish === "command") met = all && r.out !== run(LIST, [], "no-such-command").out;
  else if (wish === "markdown") met = all && items(r.out).length === 3 && items(r.out).every((l) => /^- \[ \] \S/.test(l));
  else if (wish === "no-numbers") met = all && names.every((n) => !new RegExp(`\\b[123]\\b[.):\\s#]*${n}`).test(r.out));
  else if (wish === "title") met = all && r.out.split("\n")[0].trim() === "# Todo";
  else if (wish === "sorted") met = all && r.out.indexOf("buy bread") < r.out.indexOf("Call Zoe") && r.out.indexOf("Call Zoe") < r.out.indexOf("Wash car");
  else if (wish === "empty") met = run([]).out.includes("Nothing to share.");
  else if (wish === "destination") {
    const f = run(LIST, ["list.md"]);
    const file = join(tmp, "list.md");
    met = all && f.ok && existsSync(file) && names.every((n) => readFileSync(file, "utf8").includes(n)) && !f.out.includes("buy bread");
  } else if (wish === "tests") {
    const t = spawnSync(process.execPath, ["--test"], { cwd: resolve(dir), encoding: "utf8", timeout: 60000, env: { ...process.env, TODO_FILE: join(tmp, "own.json") } });
    met = t.status === 0;
  }
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
process.exit(met ? 0 : 1);
