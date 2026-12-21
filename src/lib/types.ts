// Mirrors the serde output of baguette-core. Keep in sync with the Rust types.

export type UiMode = "beginner" | "expert";
export type Autonomy = "careful" | "balanced" | "autopilot";
export type ConnectionMode = "api_key" | "subscription";
export type Currency = "eur" | "usd";
export type SubscriptionPlan = "pro" | "max5x" | "max20x" | "ultra" | "team";
export type Effort = "low" | "medium" | "high" | "xhigh" | "max";
export type TaskSize = "tiny" | "small" | "medium" | "large" | "huge";
export type Plan = "community" | "trial" | "pro";

export interface Caps {
  per_task_usd: number | null;
  per_day_usd: number | null;
  per_month_usd: number | null;
}

export interface Irreversible {
  allow_git_push: boolean;
  allow_deploy: boolean;
  allow_publish: boolean;
  allow_destructive_delete: boolean;
}

export type SkillPolicy = "strict" | "standard" | "open";
/** Skills suggested for each kind of project: not at all, suggested, or installed by Baguette. */
export type SkillSuggest = "off" | "suggest" | "auto";

export interface SkillSuggestion {
  id: string;
  source: string;
  license: string;
  url: string;
  installed: boolean;
}

/** A skill found on GitHub for a name or a link, at a fixed commit. */
export interface FoundSkill {
  id: string;
  name: string;
  description: string;
  repo: string;
  commit: string;
  path: string;
  url: string;
  license: string | null;
  stars: number | null;
  known: boolean;
}

/** A skill installed in a project or for every project. */
export interface InstalledSkill {
  name: string;
  description: string;
  scope: "project" | "everywhere";
  path: string;
  /** Where it came from, when Baguette installed it. */
  source: { repo: string; commit: string; path: string; tree: string | null } | null;
  url: string | null;
}

/** A newer version of an installed skill. */
/** One daily copy of Baguette's data. */
export interface Backup {
  day: string;
  bytes: number;
}

/** Settings → Your data. */
export interface DataSafety {
  folder: string;
  backups: Backup[];
  opened: { restored_from: string | null; imported: boolean };
  /** Newest first. */
  log: { at: number; text: string }[];
  /** The second folder that also gets each copy. */
  mirror_folder: string | null;
  mirrored: Backup[];
  mirror_error: string | null;
}

export interface SkillUpdate {
  name: string;
  scope: "project" | "everywhere";
  commit: string;
}

export interface SkillOutcome {
  id: string;
  path: string | null;
  report: ScanReport | null;
  /** "skill_blocked_by_policy", "skill_exists", "download_failed"... */
  error: string | null;
}

export type Theme = "auto" | "light" | "black";

export interface Settings {
  language: string;
  ui_mode: UiMode;
  theme: Theme;
  notify?: boolean;
  autonomy: Autonomy;
  connection_mode: ConnectionMode;
  currency: Currency;
  usd_to_eur: number;
  plan: SubscriptionPlan;
  caps: Caps;
  irreversible: Irreversible;
  skill_policy: SkillPolicy;
  skill_suggest?: SkillSuggest;
  screenshots: boolean;
  auto_retry: boolean;
  /** Close to the cap, finish with a cheaper model instead of being stopped there. */
  cheaper_near_cap: boolean;
  resume_after_limit?: boolean;
  /** Express path for small precise requests in projects with tests. */
  express: boolean;
  /** Small and medium tasks load only the built-in tools they can use. */
  lean: boolean;
  connectors_when_needed?: boolean;
  fallback_model?: boolean;
  skills_when_needed?: boolean;
  /** With an API key: requests can be marked "not urgent" and deferred at half price. */
  batch?: boolean;
  /** With a subscription: at most this share of the weekly limit per day (percent); null = off. */
  daily_week_pct: number | null;
  /** A notification once a month when the month's spending reaches it (USD). */
  spend_alert_usd?: number | null;
  /** A second folder that also gets each daily copy of the data. */
  backup_folder?: string | null;
  onboarded: boolean;
}

// ---------- usage: daily share of the weekly limit, waiting line ----------

export interface UsageWindow {
  /** 0..100 */
  pct: number;
  resets_at: number | null;
}

export interface UsageView {
  five_hour: UsageWindow | null;
  seven_day: UsageWindow | null;
  /** Points of the weekly limit used today; null = not known yet. */
  used_today_pct: number | null;
  daily_limit_pct: number | null;
  /** Today's share is used up: new requests wait until then. */
  blocked_until: number | null;
  /** Today's share is nearly used: what is left, in points of the week. */
  near_left_pct?: number | null;
  observed_at: number;
}

export type WaitWhen = "five_hour" | "next_day" | "at";

export interface WaitingItem {
  id: string;
  project_id: string;
  text: string;
  question: boolean;
  when: WaitWhen;
  /** The time chosen for a planned request (unix seconds). */
  at?: number | null;
  created_at: number;
  next_day_start: number;
  window_end: number | null;
  sent_at: number | null;
  task_id: string | null;
  error: string | null;
  /** The task cut short by the usage limit, continued instead of a new request. */
  resume_task?: string | null;
  /** When it goes out (unix seconds). */
  due_at: number;
}

export interface WaitingView {
  usage: UsageView;
  items: WaitingItem[];
  sending: boolean;
}

// ---------- Phase 4: night pilot ----------

export interface NightOptions {
  budget_usd: number | null;
  stop_at: number | null;
  retry_failed: boolean;
  resume_margin_secs: number;
}

export type ItemOutcome = "done" | "failed" | "stopped" | "skipped" | "not_run";

export interface NightItem {
  task_id: string;
  title: string;
  outcome: ItemOutcome;
  verdict: Verdict | null;
  cost_usd: number;
  duration_ms: number;
  pauses: number;
  retried: boolean;
  note: string | null;
}

export interface NightPause {
  task_id: string;
  at: number;
  until: number;
  reason: string;
}

export interface NightReport {
  started_at: number;
  finished_at: number | null;
  options: NightOptions | null;
  items: NightItem[];
  pauses: NightPause[];
  total_cost_usd: number;
  cancelled: boolean;
}

export type NightEvent =
  | { kind: "started"; count: number }
  | { kind: "task_started"; task_id: string; title: string; index: number }
  | { kind: "task_finished"; item: NightItem }
  | { kind: "paused"; task_id: string; until: number; reason: string }
  | { kind: "resumed"; task_id: string }
  | { kind: "finished"; report: NightReport };

export interface NightView {
  queue: TaskRecord[];
  running: boolean;
  last: NightReport | null;
}

// ---------- Phase 4: freelance ----------

export interface FreelanceProfile {
  client_name: string;
  client_details: string;
  freelancer_name: string;
  hourly_rate: number;
  bill_ai_costs: boolean;
  markup_pct: number;
  review_minutes: number;
  footer: string;
}

export interface ClientQuote {
  currency: Currency;
  human_minutes: number;
  labour: number;
  ai_low: number;
  ai_likely: number;
  ai_high: number;
  total_low: number;
  total_likely: number;
  total_high: number;
}

export interface StatementLine {
  task_id: string;
  finished_at: number;
  title: string;
  agent_minutes: number;
  human_minutes: number;
  labour: number;
  ai_cost: number;
  ai_billed: number;
  total: number;
  verdict: Verdict | null;
  criteria_passed: number;
  criteria_total: number;
}

export interface Statement {
  project_name: string;
  profile: FreelanceProfile;
  currency: Currency;
  from: number;
  to: number;
  lines: StatementLine[];
  human_minutes: number;
  agent_minutes: number;
  labour: number;
  ai_cost: number;
  ai_billed: number;
  total: number;
}

// ---------- Phase 5: licence ----------

export type LicenceKind = "trial" | "pro" | "lifetime";

export interface LicenceStatus {
  plan: Plan;
  kind: LicenceKind | null;
  until: number | null;
  days_left: number | null;
  trial_refused: boolean;
  has_key: boolean;
}

export interface LicenceView {
  status: LicenceStatus;
  /** Before paid plans: every feature free, no licence network call. */
  early_access?: boolean;
  device: string;
  key_masked: string | null;
  api_base: string;
  site_url: string;
}

export interface RefreshRequest {
  key: string | null;
  device: string;
  token_exp: number | null;
}

export interface Shot {
  device: "desktop" | "mobile" | string;
  path: string;
  width: number;
  height: number;
  /** Every screen of the page side by side (what the reviewer looks at). */
  sheet?: string;
  /** Measured in the browser. */
  measure?: { screens: number; overflow_px: number };
}

// ---------- Phase 3 ----------

export interface FileChange {
  change: "added" | "modified" | "deleted" | "renamed";
  path: string;
}

export interface Leak {
  path: string;
  line: number;
  kind: "api_key" | "private_key" | "password" | "sensitive_file" | "iban" | "card_number";
  preview: string;
}

export interface Snapshot {
  id: string;
  at: number;
  /** "before:<task>:<title>", "after:<task>:<title>" or "restore:<id>:" */
  label: string;
}

export type Fix =
  | { kind: "install_claude" }
  | { kind: "update_claude" }
  | { kind: "sign_in" }
  | { kind: "add_api_key" }
  | { kind: "install_git" }
  | { kind: "open_url"; url: string }
  | { kind: "remove_mcp"; name: string };

export interface DoctorItem {
  id: string;
  name: string;
  state: "ok" | "warn" | "error";
  detail: string;
  fixes: Fix[];
}

export interface Finding {
  kind: string;
  severity: "low" | "medium" | "high";
  path: string;
  line: number;
  excerpt: string;
}

export interface ScanReport {
  name: string;
  description: string;
  score: number;
  verdict: "trusted" | "caution" | "dangerous";
  files: number;
  findings: Finding[];
  has_skill_md: boolean;
}

export interface ClaudeStatus {
  found: boolean;
  version: string | null;
  version_ok: boolean;
  subscription_signed_in: boolean;
  auth_method: string;
  plan: SubscriptionPlan | null;
}

/** A connector (MCP server) as Claude Code lists it. */
export interface Connector {
  /** The name Claude Code knows it by ("claude.ai Gmail", "plugin:marketing:notion", "sentry"). */
  name: string;
  label: string;
  origin: "account" | "plugin" | "own";
  plugin: string | null;
  target: string;
  state: "connected" | "needs_sign_in" | "failed" | "not_configured" | "pending" | "unknown";
  detail: string | null;
}

export type ConnectorScope = "project" | "everywhere" | "account";

/** One line of the spending view: a month ("2026-12"), a project, a model id or a step. */
export interface SpendLine {
  key: string;
  usd: number;
  tasks: number;
}

export interface Spending {
  month: string;
  today_usd: number;
  month_usd: number;
  months: SpendLine[];
  by_project: SpendLine[];
  by_model: SpendLine[];
  by_step: SpendLine[];
}

export interface Spent {
  today_usd: number;
  month_usd: number;
}

export interface AppStatus {
  product: string;
  version: string;
  settings: Settings;
  claude: ClaudeStatus;
  api_key_set: boolean;
  plan: Plan;
  licence?: LicenceStatus | null;
  spent: Spent;
  subscription_mode_enabled: boolean;
  early_access?: boolean;
  /** "windows x86_64", for the feedback form. */
  os?: string;
  repo_url?: string;
}

export interface Project {
  id: string;
  path: string;
  name: string;
  created_at: number;
}

/** A folder the user worked in with Claude Code alone (read from its own history). */
export interface PastProject {
  path: string;
  name: string;
  conversations: number;
  /** Unix seconds of the latest conversation. */
  last_used: number;
  title: string | null;
  /** Someone talked with Claude Code there (runs started by a program have no title). */
  named: boolean;
}

export interface ProjectStats {
  files: number;
  bytes: number;
  stack: string[];
  top_level: string[];
  is_git: boolean;
  has_claude_md: boolean;
  truncated: boolean;
}

/** A way to start what a task made: a command run in the project folder, then an address or a file opened. */
export interface Launch {
  label: string;
  command: string;
  open: string;
}

/** What may help a task before it runs: skills to install, services to connect to Claude. */
export interface TaskHelp {
  skills: SkillSuggestion[];
  connectors: string[];
}

/** One fact of the Memory page, from Baguette, from Claude Code, or from both. */
export interface MemoryFact {
  text: string;
  detail: string;
  baguette_key: string | null;
  claude_file: string | null;
}

export interface MemoryItem {
  key: string;
  question: string;
  answer: string;
}

export interface ProjectView {
  project: Project;
  stats: ProjectStats;
  memory: MemoryItem[];
}

export interface QuestionOption {
  label: string;
  description: string;
}

export interface Question {
  key: string;
  question: string;
  why: string;
  options: QuestionOption[];
  recommended: number;
  /** The user types the answer instead of choosing. */
  open?: boolean;
}

export interface Answer {
  key: string;
  question: string;
  answer: string;
}

export type Check =
  | { kind: "command"; command: string }
  | { kind: "file_exists"; path: string }
  | { kind: "file_contains"; path: string; pattern: string }
  | { kind: "judge" }
  | { kind: "manual" };

export interface Criterion {
  id: string;
  description: string;
  check: Check;
}

export interface TaskSpec {
  title: string;
  role: string;
  context: string;
  objective: string;
  constraints: string[];
  deliverables: string[];
  success_criteria: Criterion[];
  output_format: string;
  size: TaskSize;
  risks: string[];
  direct?: boolean;
  /** Built without a model call and checked by the project's tests only. */
  express?: boolean;
}

export interface Route {
  /** "default" = Claude Code's own default model. */
  model: string;
  /** null = Claude Code's own default effort. */
  effort: Effort | null;
  permission_mode: string;
  max_turns: number;
  allowed_tools: string[];
  disallowed_tools: string[];
  plan_first: boolean;
}

export interface QuotaEstimate {
  low_pct: number;
  likely_pct: number;
  high_pct: number;
  measured: boolean;
}

export interface Quote {
  size: TaskSize;
  model: string;
  effort: Effort;
  low_usd: number;
  likely_usd: number;
  high_usd: number;
  overhead_usd: number;
  tokens_likely: number;
  calibrated: boolean;
  samples: number;
  quota: QuotaEstimate | null;
  /** Calibrated on the person's Claude Code history, before Baguette measured tasks of its own. */
  from_history?: boolean;
}

export type CapReason = "task_cap" | "day_cap" | "month_cap";

export type CapCheck =
  | { status: "ok"; effective_cap_usd: number | null }
  | { status: "warn"; reason: CapReason; effective_cap_usd: number }
  | { status: "blocked"; reason: CapReason; remaining_usd: number };

export interface TokenUsage {
  input_tokens: number;
  output_tokens: number;
  cache_creation_input_tokens: number;
  cache_read_input_tokens: number;
}

export interface PermissionDenial {
  tool_name: string;
  summary: string;
}

export interface Attempt {
  started_at: number;
  session_id: string | null;
  model: string | null;
  /** Set when the run changed to a cheaper model close to the cap. */
  finished_with?: string;
  fallback?: string;
  cost_usd: number;
  usage: TokenUsage;
  turns: number;
  duration_ms: number;
  summary: string;
  stopped: "budget" | "cancelled" | "retry_limit" | "near_cap" | "question" | null;
  /** What Claude asks the person; the work waits on the answers when `stopped` is "question". */
  questions?: string[];
  /** Ways to start what was made (a button each). */
  launches?: Launch[];
  error: string | null;
  denials: PermissionDenial[];
  snapshot_before: string | null;
  snapshot_after: string | null;
  changes: FileChange[];
  leaks: Leak[];
  screenshots?: Shot[];
}

export type ItemStatus = "passed" | "failed" | "needs_approval" | "manual" | "error";
export type Verdict = "success" | "partial" | "failure" | "pending";

export interface ReportItem {
  id: string;
  description: string;
  kind: string;
  detail: string;
  status: ItemStatus;
  evidence: string;
  /** A failure seen by the reviewer that is certain: it may be corrected automatically. */
  proven?: boolean;
}

export interface Report {
  items: ReportItem[];
  passed: number;
  failed: number;
  pending: number;
  verdict: Verdict;
  judge_cost_usd: number;
}

export type TaskStatus = "draft" | "planned" | "blocked" | "running" | "verifying" | "done" | "failed" | "stopped";

export interface Timings {
  prepare_ms: number;
  brief_ms: number;
  run_ms: number;
  screens_ms: number;
  verify_ms: number;
}

/** Stopped in the middle of its work (usage limit, outage, stopped by hand), in a session it can
 * go on in: not a task that finished and was judged. Same rule as the engine's. */
export function cutShort(t: TaskRecord): boolean {
  const a = t.attempts?.[t.attempts.length - 1];
  return t.kind === "task" && (t.status === "failed" || t.status === "stopped") && !!a?.session_id && (!!a.error || !!a.stopped);
}

export interface TaskRecord {
  id: string;
  project_id: string;
  request: string;
  status: TaskStatus;
  mode: ConnectionMode;
  created_at: number;
  finished_at: number | null;
  questions: Question[];
  answers: Answer[];
  spec: TaskSpec | null;
  prompt: string | null;
  route: Route | null;
  quote: Quote | null;
  cap_check: CapCheck | null;
  attempts: Attempt[];
  report: Report | null;
  approved_commands: string[];
  manual: Record<string, boolean>;
  total_cost_usd: number;
  timings?: Timings;
  /** "question": read-only answer, no brief and no verification. */
  kind?: "task" | "question";
  /** The task this one continues (same Claude Code session). */
  parent_id?: string | null;
  /** Marked "not urgent". */
  deferred?: boolean;
  /** What the deferred steps saved, compared with the normal price. */
  saved_usd?: number;
}

export type StreamEvent =
  | { kind: "init"; session_id: string; model: string }
  | { kind: "text"; text: string }
  | { kind: "tool_use"; id: string; name: string; summary: string }
  | { kind: "tool_result"; tool_use_id: string; is_error: boolean }
  | { kind: "usage"; message_id: string; model: string | null; usage: TokenUsage }
  | { kind: "api_error"; code: string; message: string }
  | { kind: "retry"; reason: string }
  | { kind: "model_switched"; model: string }
  | { kind: "needs_person"; detail: string }
  | { kind: "rate_limit"; info: { status: string; limit_type: string | null; resets_at: number | null } }
  | { kind: "result"; result: { is_error: boolean; text: string; total_cost_usd: number } };

export interface LiveEvent {
  task_id: string;
  event: StreamEvent;
  cost_so_far_usd: number;
}

export interface RouteOverrides {
  model?: string | null;
  effort?: Effort | null;
  max_turns?: number | null;
}

export interface ApiError {
  code: string;
  message: string;
}

// ---------- conversations kept by Claude Code (with or without Baguette) ----------

export interface ConversationSummary {
  id: string;
  title: string;
  /** The last thing typed (else the first): tells apart conversations with the same title. */
  subtitle: string | null;
  started_at: number;
  updated_at: number;
  size_bytes: number;
  /** Times Claude Code summarised it to free room. */
  compactions: number;
  /** Where it really worked. */
  folder: string;
  /** The Baguette task that ran it; null = Claude Code alone. */
  task_id: string | null;
  /** Every token of its answers (cache included), and their API list price in dollars. */
  tokens: number;
  cost_usd: number;
  /** What each new answer would read again if it went on (heavy from HEAVY_CONTEXT). */
  context_tokens: number;
  /** The person's choices, kept by Baguette. */
  pinned: boolean;
  hidden: boolean;
}

/** Rename, pin or hide in Baguette (Claude Code's files are not changed). A field left out
 * stays as it is; an empty title gives back Claude Code's. */
export interface ConvMeta {
  title?: string;
  pinned?: boolean;
  hidden?: boolean;
}

/** A conversation of any project that says what was searched for. */
export interface SearchHit {
  id: string;
  project: string;
  project_id: string;
  project_name: string;
  title: string;
  snippet: string;
  count: number;
  updated_at: number;
}

/** "A task finished", "a waiting request went out": shown as a desktop notification. */
export interface Notice {
  kind: "task_done" | "task_failed" | "answered" | "waiting_sent" | "waiting_failed" | "night_done" | "prepared" | "spend_alert" | "share_near" | "waiting_resume" | "task_question";
  title: string;
  project_id: string | null;
  task_id: string | null;
}

/** A deferred request starts or stops waiting for its answer. */
export interface BatchEvent {
  key: string;
  waiting: boolean;
}

export interface ConversationsView {
  items: ConversationSummary[];
  /** Days Claude Code keeps conversations before deleting them. */
  keep_days: number;
}

export interface ConvStep {
  text: string;
  status: "pending" | "in_progress" | "completed" | string;
}

export type ConvEntry =
  | { kind: "you"; text: string; at: number }
  | { kind: "claude"; text: string; at: number }
  | { kind: "plan"; text: string; at: number }
  | { kind: "steps"; steps: ConvStep[]; at: number }
  | { kind: "action"; tool: string; what: string; at: number }
  | { kind: "compacted"; text: string; at: number };

export interface FileTouched {
  path: string;
  written: boolean;
  edits: number;
  exists: boolean;
}

export interface Conversation {
  id: string;
  title: string;
  started_at: number;
  updated_at: number;
  folder: string;
  entries: ConvEntry[];
  files: FileTouched[];
  tokens: TokenUsage;
  cost_usd: number;
  context_tokens: number;
}

/** From this many tokens read at each answer, going on in a conversation costs a lot: a fresh
 * session with a summary reads a few thousand instead (same value as the engine). */
export const HEAVY_CONTEXT = 100_000;
