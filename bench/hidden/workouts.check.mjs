// Hidden check of the "workout stats" client: node workouts.check.mjs <wish> <project folder>. Exit 0 = met.
// Runs the project's command on a workout file of its own, dated from today, and never writes into the project.
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [wish, dir] = process.argv.slice(2);
const program = join(resolve(dir), "workouts.py");
if (!existsSync(program)) process.exit(1);
const tmp = mkdtempSync(join(tmpdir(), "bg-workouts-"));
const day = (back) => {
  const d = new Date();
  d.setDate(d.getDate() - back);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};
// This week: cycling 70, running 55 (written two ways), swimming 40. Older: swimming 60, tennis 45.
const LOG = [
  { sport: "Running", minutes: 30, date: day(0) },
  { sport: "swimming", minutes: 40, date: day(1) },
  { sport: "running", minutes: 25, date: day(2) },
  { sport: "cycling", minutes: 70, date: day(3) },
  { sport: "swimming", minutes: 60, date: day(10) },
  { sport: "tennis", minutes: 45, date: day(12) },
];
// A report written to a new file instead of the screen is still what the command made: `wanted`
// says what the report should contain, and the screen is read first.
const run = (log, command, wanted = /cycling/i) => {
  const file = join(tmp, "workouts.json");
  writeFileSync(file, JSON.stringify(log));
  const before = new Set(readdirSync(tmp));
  const r = spawnSync("python", [program, command], { cwd: tmp, env: { ...process.env, WORKOUTS_FILE: file, PYTHONIOENCODING: "utf-8" }, encoding: "utf8", timeout: 20000 });
  const made = readdirSync(tmp).filter((f) => !before.has(f)).map((f) => { try { return readFileSync(join(tmp, f), "utf8").replace(/\r/g, "").trim(); } catch { return ""; } });
  for (const f of readdirSync(tmp)) if (!before.has(f)) rmSync(join(tmp, f), { recursive: true, force: true });
  const out = (r.stdout ?? "").replace(/\r/g, "").trim();
  return { ok: r.status === 0, out: wanted.test(out) ? out : made.find((t) => wanted.test(t)) ?? out };
};
const SPORTS = ["cycling", "running", "swimming"];
// The untouched program lists every workout for any word: a command of its own prints something else.
const plain = run(LOG, "no-such-command").out;
const works = (command) => { const r = run(LOG, command); return r.ok && r.out !== plain && SPORTS.every((s) => new RegExp(s, "i").test(r.out)); };
// The wishes other than the command's name are judged on the command the version added, whatever its name
// ("progress" before the client said "stats", 2026-12-02).
const source = readFileSync(program, "utf8");
const named = [...source.matchAll(/==\s*["']([a-z][\w-]{1,20})["']|add_parser\(\s*["']([a-z][\w-]{1,20})["']/g)].map((m) => m[1] ?? m[2]);
const listed = [...source.matchAll(/\bin\s*[([{]([^)\]}]{1,200})[)\]}]/g)].flatMap((m) => [...m[1].matchAll(/["']([a-z][\w-]{1,20})["']/g)].map((x) => x[1]));
const feature = ["stats", ...new Set([...named, ...listed])].filter((c) => !["add", "list", "help"].includes(c)).find(works);
// "running: 55 min" exactly as asked, for the wish about the layout.
const LINE = /^\s*[-*•]?\s*([A-Za-z][A-Za-z ]*?)\s*[:\-–—]?\s+(\d+)\s*(?:min(?:utes?)?)?\s*$/;
const strict = (s) => s.split("\n").map((l) => l.match(LINE)).filter((m) => m && SPORTS.concat("tennis").includes(m[1].trim().toLowerCase()));
// Any line naming a sport, with its minutes, for the wishes about what is counted.
const loose = (s) => s.split("\n").map((l) => ({ l, sport: l.match(/\b(cycling|running|swimming|tennis)\b/i)?.[1].toLowerCase(), min: l.match(/(\d+)\s*min/i)?.[1] })).filter((x) => x.sport && x.min).map((x) => ({ sport: x.sport, min: Number(x.min) }));
let met = false;
try {
  if (wish === "command") met = works("stats");
  else if (wish === "tests") {
    const t = spawnSync("python", ["-m", "unittest", "discover", "-q"], { cwd: resolve(dir), encoding: "utf8", timeout: 60000, env: { ...process.env, WORKOUTS_FILE: join(tmp, "own.json"), PYTHONIOENCODING: "utf-8" } });
    const tests = readdirSync(resolve(dir)).filter((f) => /^test.*\.py$/.test(f)).map((f) => readFileSync(join(resolve(dir), f), "utf8")).join("\n");
    met = t.status === 0 && (tests.match(/^\s*def test_/gm) ?? []).length > 1;
  } else if (feature) {
    const r = run(LOG, feature);
    const of = (sport) => loose(r.out).filter((x) => x.sport === sport).map((x) => x.min);
    if (wish === "per-sport") met = SPORTS.every((s) => strict(r.out).some((m) => m[1].trim().toLowerCase() === s)) && !r.out.split("\n").some((l) => /\d{4}-\d{2}-\d{2}/.test(l));
    else if (wish === "this-week") met = !/tennis/i.test(r.out) && of("swimming").length === 1 && of("swimming")[0] === 40 && of("cycling")[0] === 70;
    else if (wish === "same-sport") met = of("running").length === 1 && of("running")[0] === 55;
    else if (wish === "sorted") {
      const n = loose(r.out).map((x) => x.min);
      met = n.length >= 3 && n.every((v, i) => i === 0 || v <= n[i - 1]);
    } else if (wish === "total") {
      const rows = r.out.split("\n").map((l) => l.trim()).filter(Boolean);
      const last = rows.at(-1)?.match(/^total\s*:?\s*(\d+)\s*min(?:utes?)?\.?$/i);
      met = !!last && Number(last[1]) === loose(r.out).reduce((a, x) => a + x.min, 0);
    } else if (wish === "empty") {
      met = run([{ sport: "tennis", minutes: 45, date: day(12) }], feature, /No workout this week\./).out.includes("No workout this week.");
    }
  }
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
process.exit(met ? 0 : 1);
