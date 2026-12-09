// Drives the REAL desktop app (Tauri dev build) through the WebView2 debug port and calls its
// Rust commands from inside the window, like the interface does. No Claude tokens are spent.
// It writes settings, projects and profiles, so it only accepts the app started with its own
// identifier (src-tauri/tauri.e2e.conf.json), whose data folder is separate from the real one.
//   1. $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9229"; npm run tauri dev -- --config src-tauri/tauri.e2e.conf.json
//   2. node scripts/e2e-app.mjs [screenshot.png]
import { existsSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const PORT = Number(process.env.CDP_PORT ?? 9229);
const shotPath = process.argv[2];

async function target() {
  for (let i = 0; i < 360; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
      const page = list.find((t) => t.type === "page" && /localhost:5173|tauri\.localhost/.test(t.url));
      if (page) return page;
    } catch {
      /* app not started yet */
    }
    await new Promise((r) => setTimeout(r, 1000));
  }
  throw new Error("the app window did not appear");
}

const page = await target();
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((ok, ko) => ((ws.onopen = ok), (ws.onerror = ko)));
let seq = 0;
const pending = new Map();
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
  }
};
const cdp = (method, params = {}) =>
  new Promise((resolve) => {
    const id = ++seq;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
async function js(expression) {
  const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) return { error: r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails.text };
  return r.result?.result?.value;
}
const invoke = (cmd, args = {}) => js(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)}).then(v => ({ ok: v }), e => ({ err: e }))`);

// Wait for the interface to be ready.
for (let i = 0; i < 60 && !(await js("document.readyState === 'complete' && !!window.__TAURI_INTERNALS__")); i++) await new Promise((r) => setTimeout(r, 500));

// Safety first: never write into the data of the app people really use.
const identifier = (await invoke("plugin:app|identifier")).ok;
if (identifier !== "dev.baguette.desktop.e2e") {
  console.error(`refused: this is "${identifier ?? "an unknown app"}", not the test app. Start it with --config src-tauri/tauri.e2e.conf.json`);
  process.exit(2);
}

const results = [];
const check = (name, ok, detail = "") => results.push({ name, ok: !!ok, detail });

const status = (await invoke("app_status")).ok;
check("app_status", status?.product === "Baguette", `plan=${status?.plan} early=${status?.early_access} claude=${status?.claude?.version}`);
check("early access: every feature on", status?.early_access === true && status?.plan === "pro");

const lic = (await invoke("licence_get")).ok;
check("licence_get (no network in early access)", lic?.early_access === true && lic?.status?.plan === "pro");

const settings = { ...status.settings, onboarded: true, language: "en" };
const saved = await invoke("save_settings", { settings });
check("save_settings", saved.ok?.onboarded === true, saved.err ? JSON.stringify(saved.err) : "");

const dir = mkdtempSync(join(tmpdir(), "baguette-e2e-"));
writeFileSync(join(dir, "index.html"), "<!doctype html><title>Test</title><h1>Hello</h1>");
const project = await invoke("open_project", { path: dir });
check("open_project", project.ok?.project?.name?.startsWith("baguette-e2e-"), project.err ? JSON.stringify(project.err) : `stats=${JSON.stringify(project.ok?.stats ?? {}).slice(0, 80)}`);
const pid = project.ok?.project?.id;

// Folders from Claude Code's own history: a list, without the folders Baguette already has.
const past = await invoke("claude_code_projects");
const pastOk = Array.isArray(past.ok) && past.ok.every((p) => p.path && p.name && p.conversations > 0) && !past.ok.some((p) => p.path.toLowerCase() === dir.toLowerCase());
check("claude_code_projects", pastOk, past.err ? JSON.stringify(past.err) : `${past.ok?.length} folders, ${past.ok?.filter((p) => p.named).length} named`);

const doctor = await invoke("doctor_run");
check("doctor_run", Array.isArray(doctor.ok) && doctor.ok.some((i) => i.id === "claude"), doctor.ok?.map((i) => `${i.id}:${i.state}`).join(" "));

const night = await invoke("night_get");
check("night_get", Array.isArray(night.ok?.queue), night.err ? JSON.stringify(night.err) : "");

const fl = await invoke("freelance_save", { projectId: pid, profile: { client_name: "Client test", client_details: "", freelancer_name: "", hourly_rate: 50, bill_ai_costs: false, markup_pct: 0, review_minutes: 15, footer: "" } });
check("freelance_save (Pro free in early access)", fl.ok?.client_name === "Client test", fl.err ? JSON.stringify(fl.err) : "");

const tasks = await invoke("task_list", { projectId: pid });
check("task_list", Array.isArray(tasks.ok), tasks.err ? JSON.stringify(tasks.err) : "");

const tl = await invoke("timeline_list", { projectId: pid });
check("timeline_list", Array.isArray(tl.ok), tl.err ? JSON.stringify(tl.err) : "");

const scan = await invoke("skill_scan", { path: dir });
check("skill_scan", typeof scan.ok?.score === "number", scan.err ? JSON.stringify(scan.err) : `score=${scan.ok?.score}`);

// The updater answers (with an error while no release exists) instead of crashing the app.
const upd = await js("window.__TAURI_INTERNALS__.invoke('plugin:updater|check', {}).then(v => ({ ok: v }), e => ({ err: String(e) }))");
check("updater plugin answers", upd && (upd.ok !== undefined || typeof upd.err === "string"), upd?.err ? upd.err.slice(0, 90) : upd?.ok ? `update ${upd.ok.version ?? ""} available` : "up to date");

// Question mode and "continue this task" are wired (refused before any Claude call, so free).
const ask = await invoke("task_ask", { projectId: pid, question: "   " });
check("task_ask refuses an empty question", ask.err?.code === "invalid", JSON.stringify(ask.err ?? ask.ok).slice(0, 90));
const fu = await invoke("task_follow_up", { taskId: "no-such-task", request: "add a footer" });
check("task_follow_up refuses an unknown task", fu.err?.code === "not_found", JSON.stringify(fu.err ?? fu.ok).slice(0, 90));

// Express path: prepared by the app alone, so a precise request costs nothing until it runs.
check("status gives what the feedback form needs", (status?.os ?? "").split(" ").length === 2 && (status?.repo_url ?? "").startsWith("https://github.com/"), `${status?.os} ${status?.repo_url}`);
const dir2 = mkdtempSync(join(tmpdir(), "baguette-e2e-"));
writeFileSync(join(dir2, "package.json"), '{"type":"module","scripts":{"test":"node --test"}}');
const sub = await invoke("save_settings", { settings: { ...settings, connection_mode: "subscription" } });
const proj2 = await invoke("open_project", { path: dir2 });
const ex = await invoke("task_start", { projectId: proj2.ok?.project?.id, request: "Add an exported function done(todos, id), with tests." });
check("express path in the real app, without any model call", ex.ok?.spec?.express === true && ex.ok?.status === "planned" && ex.ok?.total_cost_usd === 0, ex.err ? JSON.stringify(ex.err) : `status=${ex.ok?.status} saved=${!!sub.ok}`);
const full = await invoke("task_prepare_full", { taskId: "no-such-task" });
check("task_prepare_full refuses an unknown task", full.err?.code === "not_found", JSON.stringify(full.err ?? full.ok).slice(0, 90));

// The first quote, before Baguette has measured tasks of its own, is set on what Claude Code's
// own history cost (read at start, in the background: it may take some seconds).
let histQuote = ex.ok?.quote;
for (let i = 0; i < 20 && histQuote && !histQuote.from_history; i++) {
  await new Promise((r) => setTimeout(r, 1000));
  const again = await invoke("task_start", { projectId: proj2.ok?.project?.id, request: "Add an exported function done(todos, id), with tests." });
  histQuote = again.ok?.quote;
}
check("first quote set on Claude Code's history", histQuote?.from_history === true && histQuote?.calibrated === true, `from_history=${histQuote?.from_history} samples=${histQuote?.samples} likely=$${histQuote?.likely_usd?.toFixed?.(3)}`);

// Suggested skills: the web test project gets the web ones. Installing downloads them from their
// pinned commit on GitHub (E2E_NETWORK=0 skips it), has the antivirus read them, then installs.
const sugg = await invoke("skills_suggested", { projectId: pid });
const ids = (sugg.ok ?? []).map((s) => s.id);
check("skills_suggested for a web project", ids.includes("frontend-design") && ids.includes("webapp-testing") && sugg.ok.every((s) => !s.installed), sugg.err ? JSON.stringify(sugg.err) : ids.join(" "));
if (process.env.E2E_NETWORK !== "0") {
  const inst = await invoke("skills_install_suggested", { projectId: pid, ids: ["frontend-design"] });
  const o = inst.ok?.[0];
  check("skills_install_suggested downloads, scans and installs", !!o && !o.error && existsSync(join(dir, ".claude", "skills", "frontend-design", "SKILL.md")), inst.err ? JSON.stringify(inst.err) : `error=${o?.error} score=${o?.report?.score}`);
  const after = await invoke("skills_suggested", { projectId: pid });
  check("an installed skill shows as installed", after.ok?.find((s) => s.id === "frontend-design")?.installed === true);
}

// The waiting line: a request put aside gets a time to go out, and can be taken back.
const wAdd = await invoke("waiting_add", { projectId: proj2.ok?.project?.id, text: "Add a README.", question: false, when: "next_day" });
const wItem = wAdd.ok?.items?.find((r) => r.text === "Add a README.");
check("waiting_add", !!wItem && typeof wItem.due_at === "number" && wItem.due_at * 1000 > Date.now(), wAdd.err ? JSON.stringify(wAdd.err) : `due in ${wItem ? Math.round((wItem.due_at * 1000 - Date.now()) / 3600000) : "?"} h`);
const wDel = wItem ? await invoke("waiting_remove", { id: wItem.id }) : { err: "nothing to remove" };
check("waiting_remove", Array.isArray(wDel.ok?.items) && !wDel.ok.items.some((r) => r.id === wItem?.id), wDel.err ? JSON.stringify(wDel.err) : "");

// Desktop notifications: the plugin answers and the system has a permission state for the app.
const perm = await js("window.__TAURI_INTERNALS__.invoke('plugin:notification|is_permission_granted').then(v => ({ ok: v }), e => ({ err: String(e) }))");
check("notification plugin answers", perm && perm.err === undefined, perm?.err ?? `granted=${perm?.ok}`);
if (process.env.E2E_NOTIFY === "1") {
  const sent = await js("window.__TAURI_INTERNALS__.invoke('plugin:notification|notify', { options: { title: 'Baguette', body: 'Test notification (e2e)' } }).then(() => ({ ok: true }), e => ({ err: String(e) }))");
  check("notification sent", sent?.ok === true, sent?.err ?? "look at the corner of the screen");
}

// The test projects leave the list once checked: gone from it, nothing deleted.
const hid = await invoke("hide_project", { projectId: pid });
if (proj2.ok) await invoke("hide_project", { projectId: proj2.ok.project.id });
check("hide_project", Array.isArray(hid.ok) && !hid.ok.some((p) => p.id === pid) && existsSync(join(dir, "index.html")), hid.err ? JSON.stringify(hid.err) : "");

// Reload so the interface shows the saved settings, then a screenshot of the real window.
await js("location.reload()");
// The first screen waits for Claude Code to answer: up to some seconds on a busy computer.
let text = "";
for (let i = 0; i < 40 && !/New task|Projects|Early access|Choose a project folder|Claude Code ready/i.test(text); i++) {
  await new Promise((r) => setTimeout(r, 500));
  text = (await js("document.body ? document.body.innerText.slice(0, 400) : ''")) ?? "";
}
check("interface renders in English", /New task|Projects|Early access|Choose a project folder|Claude Code ready/i.test(text), (text ?? "").replace(/\s+/g, " ").slice(0, 120));
if (shotPath) {
  const shot = await cdp("Page.captureScreenshot", { format: "png" });
  if (shot.result?.data) writeFileSync(shotPath, Buffer.from(shot.result.data, "base64"));
}

// Give the app back its own settings (language included).
if (status?.settings) {
  const back = await invoke("save_settings", { settings: status.settings });
  check("settings restored", !back.err, back.err ? JSON.stringify(back.err) : "");
  await js("location.reload()");
}

for (const r of results) console.log(`${r.ok ? "OK " : "NO "} ${r.name}${r.detail ? `  — ${r.detail}` : ""}`);
console.log(`\n${results.filter((r) => r.ok).length}/${results.length} checks passed`);
ws.close();
process.exit(results.every((r) => r.ok) ? 0 : 1);
