// Calls into the Rust backend. Outside Tauri (plain browser preview, UI tests) a mock
// backend answers instead, so every screen can be shown without Claude Code.
import type { Answer, ApiError, AppStatus, DoctorItem, ScanReport, Snapshot, LiveEvent, ClientQuote, Conversation, ConversationsView, ConvMeta, SearchHit, FreelanceProfile, LicenceView, RefreshRequest, Statement, MemoryItem, NightOptions, NightReport, NightView, PastProject, Project, ProjectView, RouteOverrides, Settings, TaskRecord, WaitWhen, WaitingView, SkillSuggestion, SkillOutcome, Spending, Connector, ConnectorScope, FoundSkill, InstalledSkill, SkillUpdate, Backup, DataSafety, TaskHelp, MemoryFact } from "./types";
import { mock } from "./mock";

export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!inTauri) return mock.invoke<T>(cmd, args ?? {});
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

export function isApiError(e: unknown): e is ApiError {
  return typeof e === "object" && e !== null && "code" in e && "message" in e;
}

export async function on<T>(event: string, handler: (payload: T) => void): Promise<() => void> {
  if (!inTauri) return mock.listen<T>(event, handler);
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(event, (e) => handler(e.payload));
}

export async function pickFolder(): Promise<string | null> {
  if (!inTauri) return mock.pickFolder();
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ directory: true, multiple: false });
  return typeof r === "string" ? r : null;
}

export async function openUrl(url: string): Promise<void> {
  if (!inTauri) {
    window.open(url, "_blank", "noopener");
    return;
  }
  const { openUrl: open } = await import("@tauri-apps/plugin-opener");
  await open(url);
}

/** Asks where to save a GIF, then writes it. Returns false when the user cancels. */
export async function saveGif(bytes: Uint8Array, name: string): Promise<boolean> {
  if (!inTauri) {
    const url = URL.createObjectURL(new Blob([bytes as BlobPart], { type: "image/gif" }));
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    return true;
  }
  const { save } = await import("@tauri-apps/plugin-dialog");
  const path = await save({ defaultPath: name, filters: [{ name: "GIF", extensions: ["gif"] }] });
  if (!path) return false;
  await call<void>("demo_save", { path, data: Array.from(bytes) });
  return true;
}

/** Asks where to save a file (null: cancelled). Outside the app: a demo path. */
export async function pickSavePath(name: string, ext: string): Promise<string | null> {
  if (!inTauri) return `C:/Users/demo/Documents/${name}`;
  const { save } = await import("@tauri-apps/plugin-dialog");
  return (await save({ defaultPath: name, filters: [{ name: ext, extensions: [ext] }] })) ?? null;
}

/** Asks for a file to open (null: cancelled). Outside the app: a demo path. */
export async function pickFile(ext: string): Promise<string | null> {
  if (!inTauri) return "C:/Users/demo/Documents/my-baguette.baguette";
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ multiple: false, directory: false, filters: [{ name: ext, extensions: [ext] }] });
  return typeof r === "string" ? r : null;
}

/** Closes and opens Baguette again (outside the app: reloads the page). */
export async function restartApp(): Promise<void> {
  if (!inTauri) {
    window.location.reload();
    return;
  }
  const { relaunch } = await import("@tauri-apps/plugin-process");
  await relaunch();
}

export const api = {
  status: () => call<AppStatus>("app_status"),
  saveSettings: (settings: Settings) => call<Settings>("save_settings", { settings }),
  setApiKey: (key: string) => call<void>("set_api_key", { key }),
  clearApiKey: () => call<void>("clear_api_key"),
  startLogin: () => call<void>("start_login"),
  openProject: (path: string) => call<ProjectView>("open_project", { path }),
  newProject: (name: string, folder?: string) => call<ProjectView>("new_project", { name, folder: folder || null }),
  newProjectsFolder: () => call<string>("new_projects_folder"),
  listProjects: () => call<Project[]>("list_projects"),
  claudeCodeProjects: () => call<PastProject[]>("claude_code_projects"),
  hideProject: (projectId: string) => call<Project[]>("hide_project", { projectId }),
  deleteProject: (projectId: string, folder: boolean) => call<Project[]>("delete_project", { projectId, folder }),
  forgetMemory: (projectId: string, key: string) => call<MemoryItem[]>("forget_memory", { projectId, key }),
  taskStart: (projectId: string, request: string, deferred = false) => call<TaskRecord>("task_start", { projectId, request, deferred }),
  taskPlan: (taskId: string, answers: Answer[]) => call<TaskRecord>("task_plan", { taskId, answers }),
  taskOverride: (taskId: string, overrides: RouteOverrides) => call<TaskRecord>("task_override", { taskId, overrides }),
  taskEditPrompt: (taskId: string, prompt: string) => call<TaskRecord>("task_edit_prompt", { taskId, prompt }),
  taskGet: (taskId: string) => call<TaskRecord>("task_get", { taskId }),
  taskList: (projectId: string | null) => call<TaskRecord[]>("task_list", { projectId }),
  spending: () => call<Spending>("spending"),
  connectorsList: (projectId: string | null) => call<Connector[]>("connectors_list", { projectId }),
  connectorsCached: (projectId: string | null) => call<Connector[] | null>("connectors_cached", { projectId }),
  connectorAdd: (projectId: string | null, name: string, url: string, scope: ConnectorScope) => call<void>("connector_add", { projectId, name, url, scope }),
  connectorRemove: (projectId: string | null, name: string) => call<void>("connector_remove", { projectId, name }),
  connectorSignIn: (projectId: string | null, name: string) => call<void>("connector_sign_in", { projectId, name }),
  taskRun: (taskId: string) => call<TaskRecord>("task_run", { taskId }),
  taskRetry: (taskId: string) => call<TaskRecord>("task_retry", { taskId }),
  taskVerify: (taskId: string) => call<TaskRecord>("task_verify", { taskId }),
  taskAsk: (projectId: string, question: string, deferred = false) => call<TaskRecord>("task_ask", { projectId, question, deferred }),
  taskFollowUp: (taskId: string, request: string) => call<TaskRecord>("task_follow_up", { taskId, request }),
  taskPrepareFull: (taskId: string) => call<TaskRecord>("task_prepare_full", { taskId }),
  taskCancel: (key: string) => call<boolean>("task_cancel", { key }),
  batchHurry: (key: string) => call<boolean>("batch_hurry", { key }),
  taskApproveCommand: (taskId: string, command: string) => call<TaskRecord>("task_approve_command", { taskId, command }),
  taskSetManual: (taskId: string, criterionId: string, passed: boolean) =>
    call<TaskRecord>("task_set_manual", { taskId, criterionId, passed }),
  // Daily share of the weekly limit and waiting line
  waitingGet: () => call<WaitingView>("waiting_get"),
  conversationsList: (projectId: string) => call<ConversationsView>("conversations_list", { projectId }),
  conversationGet: (projectId: string, id: string) => call<Conversation>("conversation_get", { projectId, id }),
  conversationFile: (projectId: string, id: string, path: string, reveal: boolean) => call<string | null>("conversation_file", { projectId, id, path, reveal }),
  conversationsSearch: (query: string) => call<SearchHit[]>("conversations_search", { query }),
  conversationMetaSet: (id: string, change: ConvMeta) => call<void>("conversation_meta_set", { id, change }),
  taskResume: (taskId: string) => call<TaskRecord>("task_resume", { taskId }),
  taskAnswer: (taskId: string, answer: string) => call<TaskRecord>("task_answer", { taskId, answer }),
  taskLaunch: (taskId: string, index: number) => call<void>("task_launch", { taskId, index }),
  taskSuggestions: (taskId: string) => call<TaskHelp>("task_suggestions", { taskId }),
  memoryView: (projectId: string) => call<MemoryFact[]>("memory_view", { projectId }),
  memoryForget: (projectId: string, baguetteKey: string | null, claudeFile: string | null) => call<MemoryFact[]>("memory_forget", { projectId, baguetteKey, claudeFile }),
  taskRunning: (taskId: string) => call<boolean>("task_running", { taskId }),
  runningProjects: () => call<string[]>("running_projects"),
  runningTasks: (projectId: string) => call<string[]>("running_tasks", { projectId }),
  stopProject: (projectId: string) => call<number>("stop_project", { projectId }),
  conversationContinue: (projectId: string, id: string, request: string) => call<TaskRecord>("conversation_continue", { projectId, id, request }),
  conversationRestart: (projectId: string, id: string, request: string) => call<TaskRecord>("conversation_restart", { projectId, id, request }),
  claudeKeepDaysSet: (days: number) => call<number>("claude_keep_days_set", { days }),
  waitingAdd: (projectId: string, text: string, question: boolean, when: WaitWhen, at?: number) => call<WaitingView>("waiting_add", { projectId, text, question, when, at: at ?? null }),
  waitingRemove: (id: string) => call<WaitingView>("waiting_remove", { id }),
  dailyShareAnyway: () => call<WaitingView>("daily_share_anyway"),
  waitingSendNow: (id: string) => call<WaitingView>("waiting_send_now", { id }),
  // Phase 3
  doctor: () => call<DoctorItem[]>("doctor_run"),
  setupRun: (tool: "claude_code" | "git", update: boolean) => call<boolean>("setup_run", { tool, update }),
  mcpRemove: (name: string) => call<boolean>("mcp_remove", { name }),
  timelineList: (projectId: string) => call<Snapshot[]>("timeline_list", { projectId }),
  timelineRestore: (projectId: string, snapshotId: string) => call<string>("timeline_restore", { projectId, snapshotId }),
  skillScan: (path: string) => call<ScanReport>("skill_scan", { path }),
  skillFind: (query: string) => call<FoundSkill[]>("skill_find", { query }),
  skillInstallFound: (projectId: string | null, found: FoundSkill) => call<SkillOutcome>("skill_install_found", { projectId, found }),
  skillInstall: (path: string, projectId: string | null) => call<string>("skill_install", { path, projectId }),
  dataSafety: () => call<DataSafety>("data_safety"),
  whatsNew: () => call<boolean>("whats_new", { who: "window" }),
  dataBackup: () => call<Backup[]>("data_backup"),
  dataMirrorSet: (folder: string | null) => call<DataSafety>("data_mirror_set", { folder }),
  dataExport: (path: string) => call<void>("data_export", { path }),
  dataImport: (path: string) => call<void>("data_import", { path }),
  skillsInstalled: (projectId: string | null) => call<InstalledSkill[]>("skills_installed", { projectId }),
  skillRemove: (projectId: string | null, scope: string, name: string) => call<void>("skill_remove", { projectId, scope, name }),
  skillsUpdates: (projectId: string | null) => call<SkillUpdate[]>("skills_updates", { projectId }),
  skillUpdate: (projectId: string | null, scope: string, name: string) => call<SkillOutcome>("skill_update", { projectId, scope, name }),
  skillsSuggested: (projectId: string) => call<SkillSuggestion[]>("skills_suggested", { projectId }),
  skillsInstallSuggested: (projectId: string, ids: string[]) => call<SkillOutcome[]>("skills_install_suggested", { projectId, ids }),
  // Phase 4
  taskScreenshot: (path: string) => call<string>("task_screenshot", { path }),
  nightGet: () => call<NightView>("night_get"),
  nightEnqueue: (taskId: string) => call<NightView>("night_enqueue", { taskId }),
  nightDequeue: (taskId: string) => call<NightView>("night_dequeue", { taskId }),
  nightMove: (taskId: string, delta: number) => call<NightView>("night_move", { taskId, delta }),
  nightStart: (options: NightOptions) => call<NightReport>("night_start", { options }),
  nightStop: () => call<boolean>("task_cancel", { key: "night" }),
  freelanceGet: (projectId: string) => call<FreelanceProfile | null>("freelance_get", { projectId }),
  freelanceSave: (projectId: string, profile: FreelanceProfile) => call<FreelanceProfile>("freelance_save", { projectId, profile }),
  freelanceQuote: (taskId: string) => call<ClientQuote | null>("freelance_quote", { taskId }),
  freelanceSetMinutes: (taskId: string, minutes: number) => call<void>("freelance_set_minutes", { taskId, minutes }),
  freelanceStatement: (projectId: string, from: number, to: number) => call<Statement>("freelance_statement", { projectId, from, to }),
  // Phase 5
  licenceGet: () => call<LicenceView>("licence_get"),
  licenceInstall: (token: string, key: string | null) => call<LicenceView>("licence_install", { token, key }),
  licenceRefreshRequest: () => call<RefreshRequest>("licence_refresh_request"),
  licenceTrialRefused: () => call<LicenceView>("licence_trial_refused"),
  licenceForget: (keepKey: boolean) => call<LicenceView>("licence_forget", { keepKey }),
  flagsApply: (token: string) => call<boolean>("flags_apply", { token }),
};

export type { LiveEvent };

/** Colours of the page and of the window's title bar: "auto" follows the system. */
export function applyTheme(theme: "auto" | "light" | "black"): void {
  document.documentElement.dataset.theme = theme;
  if (!inTauri) return;
  void import("@tauri-apps/api/window")
    .then(({ getCurrentWindow }) => getCurrentWindow().setTheme(theme === "auto" ? null : theme === "light" ? "light" : "dark"))
    .catch(() => undefined);
}

/** A desktop notification (asks the system's permission the first time). In the browser preview,
 * nothing. */
export async function notifyDesktop(title: string, body: string): Promise<void> {
  if (!inTauri) return;
  try {
    const n = await import("@tauri-apps/plugin-notification");
    let granted = await n.isPermissionGranted();
    if (!granted) granted = (await n.requestPermission()) === "granted";
    if (granted) n.sendNotification({ title, body });
  } catch {
    // No notification service: the app still shows everything inside the window.
  }
}
