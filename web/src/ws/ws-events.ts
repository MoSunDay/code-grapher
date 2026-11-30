import type { DocOutcome, DocStage, Id, WsEvent } from '../api/types'

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null

function asId(v: unknown): Id | null {
  return typeof v === 'number' || typeof v === 'string' ? v : null
}

function asNum(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null
}

function asStr(v: unknown, fallback = ''): string {
  return typeof v === 'string' ? v : fallback
}

/** 后端 Option<String> 字段：非字符串一律视为 null */
function asStrOrNull(v: unknown): string | null {
  return typeof v === 'string' ? v : null
}

/** 字符串数组字段（doc_done.warnings / review_warnings）：非数组视为 []，非字符串元素丢弃 */
function asStrArray(v: unknown): string[] {
  if (!Array.isArray(v)) return []
  return v.filter((x): x is string => typeof x === 'string')
}

/** 与 api/types.ts DocStage 逐项同步；新增 stage 时两处一起改 */
function isDocStage(v: unknown): v is DocStage {
  return (
    v === 'queued' ||
    v === 'register' ||
    v === 'prepare' ||
    v === 'digest' ||
    v === 'generate' ||
    v === 'write' ||
    v === 'ast' ||
    v === 'review' ||
    v === 'complete'
  )
}

/** stage 非事件必需字段：未知/缺失时退回 queued，进度 done/total/message 仍可用 */
function asDocStage(v: unknown): DocStage {
  return isDocStage(v) ? v : 'queued'
}

function asDocOutcome(v: unknown): DocOutcome | null {
  return v === 'draft' || v === 'noop' ? v : null
}

export function wsEventsUrl(): string {
  const proto = window.location.protocol === 'https:' ? 'wss' : 'ws'
  return `${proto}://${window.location.host}/ws/events`
}

export function parseWsEvent(raw: unknown): WsEvent | null {
  if (!isRecord(raw)) return null
  switch (raw.type) {
    case 'index_progress': {
      const repoId = asId(raw.repo_id)
      const runId = asId(raw.run_id)
      const done = asNum(raw.done)
      const total = asNum(raw.total)
      if (repoId === null || done === null || total === null) return null
      return {
        type: 'index_progress',
        repo_id: repoId,
        run_id: runId,
        done,
        total,
        phase: asStr(raw.phase),
        current_file: asStr(raw.current_file),
      }
    }
    case 'index_done': {
      const repoId = asId(raw.repo_id)
      const runId = asId(raw.run_id)
      const stats = isRecord(raw.stats) ? raw.stats : null
      if (repoId === null || runId === null || stats === null) return null
      const symbols = asNum(stats.symbols) ?? 0
      const edges = asNum(stats.edges) ?? 0
      return {
        type: 'index_done',
        repo_id: repoId,
        run_id: runId,
        stats: {
          files_changed: asNum(stats.files_changed) ?? 0,
          symbols,
          edges,
          symbols_total: asNum(stats.symbols_total) ?? symbols,
          edges_total: asNum(stats.edges_total) ?? edges,
          duration_ms: asNum(stats.duration_ms) ?? 0,
        },
      }
    }
    case 'repo_added': {
      const repoId = asId(raw.repo_id)
      if (repoId === null) return null
      return { type: 'repo_added', repo_id: repoId }
    }
    case 'analyze_enqueued': {
      const repoId = asId(raw.repo_id)
      const count = asNum(raw.count)
      if (repoId === null || count === null) return null
      return { type: 'analyze_enqueued', repo_id: repoId, count }
    }
    case 'config_updated': {
      const analyzeConcurrency = asNum(raw.analyze_concurrency)
      if (analyzeConcurrency === null || typeof raw.paused !== 'boolean') return null
      return {
        type: 'config_updated',
        analyze_concurrency: analyzeConcurrency,
        paused: raw.paused,
      }
    }
    case 'lagged': {
      const n = asNum(raw.n)
      if (n === null) return null
      return { type: 'lagged', n }
    }
    case 'log': {
      const message = asStr(raw.message)
      if (message === '') return null
      return { type: 'log', level: asStr(raw.level, 'info'), message }
    }
    case 'clone_done': {
      const repoId = asId(raw.repo_id)
      if (repoId === null) return null
      return { type: 'clone_done', repo_id: repoId }
    }
    case 'clone_failed': {
      const repoId = asId(raw.repo_id)
      const error = asStr(raw.error)
      if (repoId === null || error === '') return null
      return { type: 'clone_failed', repo_id: repoId, error }
    }
    case 'index_failed': {
      const repoId = asId(raw.repo_id)
      const runId = asId(raw.run_id)
      const error = asStr(raw.error)
      if (repoId === null || error === '') return null
      return { type: 'index_failed', repo_id: repoId, run_id: runId, error }
    }
    case 'doc_progress': {
      const repoId = asId(raw.repo_id)
      const featureRepoId = asStr(raw.feature_repo_id)
      const done = asNum(raw.done)
      const total = asNum(raw.total)
      if (repoId === null || featureRepoId === '' || done === null || total === null) return null
      return {
        type: 'doc_progress',
        repo_id: repoId,
        feature_repo_id: featureRepoId,
        stage: asDocStage(raw.stage),
        doc: asStr(raw.doc),
        done,
        total,
        message: asStr(raw.message),
      }
    }
    case 'doc_done': {
      const repoId = asId(raw.repo_id)
      const featureRepoId = asStr(raw.feature_repo_id)
      const outcome = asDocOutcome(raw.outcome)
      const files = asNum(raw.files)
      if (repoId === null || featureRepoId === '' || outcome === null || files === null) {
        return null
      }
      return {
        type: 'doc_done',
        repo_id: repoId,
        feature_repo_id: featureRepoId,
        feature: asStr(raw.feature),
        outcome,
        files,
        commit: asStrOrNull(raw.commit),
        model: asStrOrNull(raw.model),
        duration_ms: asNum(raw.duration_ms) ?? 0,
        // 旧服务端不发 mode：pipeline 模式是唯一曾存在的模式，按其理解
        mode: raw.mode === 'agent' ? 'agent' : 'pipeline',
        agent: asStrOrNull(raw.agent),
        warnings: asStrArray(raw.warnings),
        // 旧服务端不发评审字段：等价于没有评审（0 个模块 / 无警告）
        reviewed: asNum(raw.reviewed) ?? 0,
        review_warnings: asStrArray(raw.review_warnings),
      }
    }
    case 'doc_failed': {
      const repoId = asId(raw.repo_id)
      const featureRepoId = asStr(raw.feature_repo_id)
      const error = asStr(raw.error)
      if (repoId === null || featureRepoId === '' || error === '') return null
      return { type: 'doc_failed', repo_id: repoId, feature_repo_id: featureRepoId, error }
    }
    default:
      return null
  }
}
