export type Id = number | string

export type SymbolKind =
  | 'function'
  | 'method'
  | 'closure'
  | 'struct'
  | 'enum'
  | 'trait'
  | 'type'
  | 'const'
  | 'static'
  | 'macro'
  | 'impl'
  | 'mod'

export type EdgeKind = 'direct_fn' | 'dynamic_method' | 'callback' | 'fn_ptr' | 'macro'
/** 调用边来源：ast = 解析器静态解析；llm = analyzer 推断；review = 理解评审确认（Rust EdgeSource） */
export type EdgeSource = 'ast' | 'llm' | 'review'
export type EdgeDirection = 'both' | 'callers' | 'callees'

export interface RepoStats {
  files: number
  symbols: number
  edges: number
  pending_tasks: number
}

export type RepoStatus = 'cloning' | 'ready' | 'failed'

export interface Repo {
  id: Id
  name: string
  path: string
  git_url?: string | null
  /** sha256(canonical git_url)；缺失/非法 git_url 时为 null，仓库理解不可用 */
  feature_repo_id?: string | null
  /** cloning = 后台克隆中；failed 见 error */
  status?: RepoStatus
  error?: string | null
  stats?: RepoStats
}
export interface RepoList {
  repos: Repo[]
}

/** url 模式：服务端后台 git clone + 自动索引；path 模式：注册本地已存在的 checkout
 *  （留空 git_url 将自动读取本地 checkout 的 origin） */
export type CreateRepoInput =
  | { url: string; name?: string }
  | { path: string; name?: string; git_url?: string }
/** PATCH /repos/{id}：补填/修改 Git URL；auto_detect=true 从本地 checkout 识别 origin；git_url:"" 清空 */
export interface UpdateRepoGitUrlInput {
  git_url?: string | null
  auto_detect?: boolean
}
export interface RepoGitUrlResult {
  repo: Repo
  feature_repo_id: string | null
  /** true 表示 URL 来自本地 checkout 的 origin remote */
  detected?: boolean
}
export interface IndexTriggerResult {
  ok?: boolean
  run_id?: Id | null
  already_running?: boolean
}
export interface AnalyzeResult {
  enqueued: number
}

export interface FileMeta {
  id: Id
  path: string
  lang: string
  loc: number
  mtime: string | number
  parsed_at?: string | number | null
  symbol_count: number
}
export interface FileList {
  files: FileMeta[]
}
export interface FileContent {
  file: FileMeta
  content: string
}

export interface SymbolFileRef {
  id: Id
  path: string
}
export interface Symbol {
  id: Id
  kind: SymbolKind
  name: string
  qual_path: string
  file: SymbolFileRef
  start_line: number
  end_line: number
  is_pub: boolean
}
export interface SymbolList {
  total: number
  symbols: Symbol[]
}
export interface SymbolQueryParams {
  kind?: SymbolKind
  q?: string
  file_id?: Id
  limit?: number
  offset?: number
}

export interface EdgeSymbolRef {
  id: Id
  name: string
  qual_path: string
  kind: SymbolKind
  file?: { path: string } | null
  start_line?: number
}
export interface EdgeView {
  id: Id
  kind: EdgeKind
  source: EdgeSource
  confidence: number
  callee_name: string
  /** 调用点所在行（1-based，Rust EdgeRow.line）；未知或旧服务端为 null/缺省 */
  line?: number | null
  callee?: EdgeSymbolRef | null
  caller?: EdgeSymbolRef | null
}
export interface SymbolDetail {
  symbol: Symbol
  callers: EdgeView[]
  callees: EdgeView[]
}

export interface GraphNode {
  id: Id
  name: string
  kind: string
  qual_path: string
}
export interface GraphEdge {
  id: Id
  source_id: Id
  target_id?: Id | null
  callee_name: string
  kind: EdgeKind
  source: EdgeSource
  confidence: number
}
export interface CallGraph {
  nodes: GraphNode[]
  edges: GraphEdge[]
}

export interface IndexRun {
  id: Id
  status?: string
  full?: boolean
  started_at?: string | number | null
  finished_at?: string | number | null
  files_changed?: number
  symbols?: number
  edges?: number
  duration_ms?: number | null
  error?: string | null
}

export interface RepoStatsPayload {
  totals: { files: number; symbols: number; edges: number; functions: number }
  symbols_by_kind: Record<string, number>
  edges_by_kind: Record<string, number>
  /** GROUP BY source：只含实际存在的来源键（ast / llm / review），无边的来源缺省 */
  edges_by_source: Partial<Record<EdgeSource, number>>
  task_status: { pending: number; running: number; done: number; failed: number }
  recent_runs: IndexRun[]
}

export interface ServerConfig {
  db: { mode: 'local' | 'remote' }
  opencode: { url_set: boolean; concurrency: number; paused: boolean }
  /** 旧服务端没有该字段 */
  analyzer?: { enabled: boolean }
  /** 仓库理解的只读配置快照（CG_DOC_* / CG_LLM_MODEL / CG_UNDERSTANDING_MODE）；旧服务端没有该字段 */
  docs?: ServerDocsConfig
  version: string
}

/** GET /config → docs；绝不回显密钥 */
export interface ServerDocsConfig {
  feature_name: string
  timeout_secs: number
  interval_secs: number
  /** CG_LLM_MODEL 未设置时为 null */
  model: string | null
  /** CG_UNDERSTANDING_MODE；旧服务端可能缺省（按 pipeline 兼容行为理解） */
  mode?: DocMode
  /** agent 模式 = 自定义 agent `cg-repo-understanding`；pipeline 模式 = CG_LLM_AGENT（默认 plan）；旧服务端可能缺省 */
  agent?: string | null
}

export interface UpdateConfigResult {
  ok: boolean
  analyze_concurrency: number
  paused: boolean
}

export interface IndexProgressEvent {
  type: 'index_progress'
  repo_id: Id
  run_id: Id | null
  done: number
  total: number
  phase: string
  /** 正在解析的文件（相对路径）；准备/完成时为空串 */
  current_file: string
}
export interface IndexDoneEvent {
  type: 'index_done'
  repo_id: Id
  run_id: Id
  stats: {
    files_changed: number
    /** 解析阶段产生的符号数（去重前） */
    symbols: number
    /** 解析阶段产生的边数（去重前） */
    edges: number
    /** 图内去重后的符号总数；缺省时前端回退到 symbols */
    symbols_total?: number
    /** 图内去重后的边总数；缺省时前端回退到 edges */
    edges_total?: number
    duration_ms: number
  }
}
export interface LogEvent {
  type: 'log'
  level: string
  message: string
}
export interface CloneDoneEvent {
  type: 'clone_done'
  repo_id: Id
}
export interface RepoAddedEvent {
  type: 'repo_added'
  repo_id: Id
}
export interface CloneFailedEvent {
  type: 'clone_failed'
  repo_id: Id
  error: string
}
export interface IndexFailedEvent {
  type: 'index_failed'
  repo_id: Id
  run_id?: Id | null
  error: string
}
export interface AnalyzeEnqueuedEvent {
  type: 'analyze_enqueued'
  repo_id: Id
  count: number
}
export interface ConfigUpdatedEvent {
  type: 'config_updated'
  analyze_concurrency: number
  paused: boolean
}
export interface LaggedEvent {
  type: 'lagged'
  /** WS broadcast 丢弃的消息数 */
  n: number
}
export type WsEvent =
  | IndexProgressEvent
  | IndexDoneEvent
  | IndexFailedEvent
  | LogEvent
  | CloneDoneEvent
  | CloneFailedEvent
  | RepoAddedEvent
  | AnalyzeEnqueuedEvent
  | ConfigUpdatedEvent
  | LaggedEvent
  | DocProgressEvent
  | DocDoneEvent
  | DocFailedEvent

export function toId(value: string): Id {
  const n = Number(value)
  return Number.isFinite(n) && String(n) === value ? n : value
}

export type MrState = 'open' | 'merged'

export interface MrSummary {
  name: string
  state: MrState
  tip: string
  ahead: number
  behind: number
  author: string
  updated_at: number
  reviewer: string | null
  merge_commit: string | null
  merged_at: number | null
  changelog: string | null
}

export interface MrList {
  repo_id: string
  mrs: MrSummary[]
}

export type FileBadge = 'draft' | 'stable'
export type RenderHint = 'markdown' | 'json' | 'text'

export interface TreeFile {
  path: string
  size: number
  state: FileBadge
  render: RenderHint
}

export interface FeatureTree {
  repo_id: string
  mr: string | null
  files: TreeFile[]
}

export interface BlobContent {
  path: string
  size: number
  truncated: boolean
  content: string
  render: RenderHint
}

export interface FeatureEditResult {
  repo_id: string
  name: string
  path: string
  outcome: 'draft' | 'noop'
  commit: string | null
  tip: string
}

export interface MrCommit {
  hash: string
  author: string
  timestamp: number
  subject: string
}

export interface MrCommits {
  repo_id: string
  name: string
  commits: MrCommit[]
}

export interface FeatureDiff {
  repo_id: string
  name: string
  diff: string
}

export interface FeatureDraftResult {
  repo_id: string
  outcome: 'draft' | 'noop'
  commit?: string
}

export interface FeatureApproveResult {
  repo_id: string
  ok: boolean
  merge_commit: string
  mr_commit: string
  changelog: string
}

export interface ChangelogEntry {
  file: string
  markdown: string
}

export interface ChangelogList {
  repo_id: string
  changelog: ChangelogEntry[]
}

/** GET /features/{id}/generate → { repo_id, status }；仓库理解文档生成任务快照 */
export interface DocStatus {
  running: boolean
  stage: string
  doc: string
  done: number
  total: number
  message: string
  last_outcome: string | null
  last_error: string | null
  updated_at: number | null
}

/** POST /features/{id}/generate；started=false 表示已有任务在运行（此时 running=true） */
export interface DocGenerateResult {
  repo_id: string
  ok: boolean
  started: boolean
  running: boolean
}

/**
 * doc_progress.stage；register/prepare 仅 agent 模式，digest 仅 pipeline 模式；
 * ast（基线已构建并持久化）/ review（评审 agent 运行中）/ complete（报告已持久化、动态边已应用）
 * 为 agent 模式 write 之后的评审阶段；未知值在解析时退回 queued。
 * 成员列表须与 ws-events.ts 的 isDocStage 逐项同步。
 */
export type DocStage =
  | 'queued'
  | 'register'
  | 'prepare'
  | 'digest'
  | 'generate'
  | 'write'
  | 'ast'
  | 'review'
  | 'complete'
export type DocOutcome = 'draft' | 'noop'
/** 仓库理解模式（CG_UNDERSTANDING_MODE）；旧服务端的 doc_done 不带该字段，解析时按 pipeline 处理 */
export type DocMode = 'agent' | 'pipeline'

export interface DocProgressEvent {
  type: 'doc_progress'
  repo_id: Id
  feature_repo_id: string
  stage: DocStage
  doc: string
  done: number
  total: number
  message: string
}

export interface DocDoneEvent {
  type: 'doc_done'
  repo_id: Id
  feature_repo_id: string
  feature: string
  outcome: DocOutcome
  /** 写入文件数：agent 模式含各目录 index.md 与 chain.json，pipeline 模式含 index.json */
  files: number
  commit: string | null
  model: string | null
  duration_ms: number
  mode: DocMode
  /** agent 模式为自定义 agent 名（cg-repo-understanding），pipeline 模式为 null */
  agent: string | null
  /** 非致命问题，如 `overview.md: agent fallback (blocked: …)` 表示该文档已被确定性占位摘要替换；无则为 [] */
  warnings: string[]
  /**
   * agent 模式评审过的模块数（`unverified` 占位报告也计入）；pipeline 模式或
   * `CG_REVIEW_MODULE_CAP=0` 时为 0。旧服务端的 doc_done 不带该字段，解析时按 0 处理。
   */
  reviewed: number
  /**
   * 评审阶段的非致命问题（`review/<slug>.json: …`、未入图的补全边），与 warnings 分列不重复；
   * 无则为 []
   */
  review_warnings: string[]
}

export interface DocFailedEvent {
  type: 'doc_failed'
  repo_id: Id
  feature_repo_id: string
  error: string
}
