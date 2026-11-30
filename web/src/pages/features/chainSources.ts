/** chain.json 的 schema 标识（后端 `chain.rs::SCHEMA`） */
export const CHAIN_SCHEMA = 'code-grapher/understanding/chain/1'

/** 一条 flow 的来源拆分；source 保留原值，未知来源由 edgeSourceMeta 灰色兜底 */
export interface ChainFlowSource {
  source: string
  count: number
}

/** 展示所需的 flow 子集：只保留可安全渲染的字段，非法值已在解析阶段丢弃 */
export interface ChainFlowView {
  from: string
  to: string
  kind: string
  count: number | null
  sources: ReadonlyArray<ChainFlowSource>
}

/** chain.json 的展示摘要；flows 保持文档顺序（后端按 count 降序） */
export interface ChainSummaryView {
  module: string
  flows: ReadonlyArray<ChainFlowView>
  /** flows 数组中因结构非法被忽略的条数 */
  skipped: number
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

function nonEmptyString(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null
}

/** 非负整数才算有效计数；NaN、负数、字符串等一律忽略 */
function count(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

/** sources 为对象时取合法的 来源 → 非负整数 项；缺失/非法返回空数组 */
function sourceCounts(value: unknown): ChainFlowSource[] {
  if (!isRecord(value)) return []
  const out: ChainFlowSource[] = []
  for (const [rawSource, rawCount] of Object.entries(value)) {
    const n = count(rawCount)
    const source = nonEmptyString(rawSource)
    if (n === null || n === 0 || source === null) continue
    out.push({ source, count: n })
  }
  return out
}

/** 单条 flow：from/to 必须是非空字符串；count 缺失或非法时用来源计数之和兜底 */
function flowView(value: unknown): ChainFlowView | null {
  if (!isRecord(value)) return null
  const from = nonEmptyString(value.from)
  const to = nonEmptyString(value.to)
  if (from === null || to === null) return null
  const sources = sourceCounts(value.sources)
  const explicitCount = count(value.count)
  return {
    from,
    to,
    kind: nonEmptyString(value.kind) ?? '',
    count:
      explicitCount ?? (sources.length > 0 ? sources.reduce((sum, s) => sum + s.count, 0) : null),
    sources,
  }
}

/**
 * 仅当 JSON 对象的 schema 精确等于 CHAIN_SCHEMA 且 flows 为数组时返回摘要，否则返回 null。
 * 不抛异常：flow / sources 的任何字段非法都只是被跳过或降级，原始 JSON 仍由 JsonView 完整展示。
 */
export function parseChainSummary(parsed: unknown): ChainSummaryView | null {
  if (!isRecord(parsed) || parsed.schema !== CHAIN_SCHEMA || !Array.isArray(parsed.flows))
    return null
  const flows: ChainFlowView[] = []
  let skipped = 0
  for (const raw of parsed.flows) {
    const flow = flowView(raw)
    if (flow === null) skipped += 1
    else flows.push(flow)
  }
  return { module: nonEmptyString(parsed.module) ?? '', flows, skipped }
}
