import { Tag, Typography } from 'antd'
import { useId, type CSSProperties, type ReactNode } from 'react'
import { edgeSourceMeta, type EdgeSourceMeta } from '../../theme'
import type { ChainFlowView, ChainSummaryView } from './chainSources'

/** 仅供读屏的文本：视觉上隐藏，但保留在无障碍树中 */
const srOnly: CSSProperties = {
  position: 'absolute',
  width: 1,
  height: 1,
  padding: 0,
  margin: -1,
  overflow: 'hidden',
  clip: 'rect(0 0 0 0)',
  whiteSpace: 'nowrap',
  border: 0,
}

const ellipsis: CSSProperties = {
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
}

const FALLBACK_META: EdgeSourceMeta = { label: '', tagColor: 'default', line: '#8c8c8c' }

/**
 * edgeSourceMeta 对未知来源已有中性灰兜底；这里再防原型链键（constructor/__proto__）查到
 * 非 meta 对象的情况，保证任何来源字符串都能得到可渲染的 label/tagColor。
 */
function sourceMeta(source: string): EdgeSourceMeta {
  const meta = edgeSourceMeta(source)
  const valid =
    typeof meta.label === 'string' && meta.label.length > 0 && typeof meta.tagColor === 'string'
  return valid ? meta : { ...FALLBACK_META, label: source }
}

function FlowRow({ flow }: { flow: ChainFlowView }): ReactNode {
  return (
    <li style={{ padding: '4px 0', borderBottom: '1px solid #21262d' }}>
      <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: '3px 8px' }}>
        <span
          style={{ display: 'flex', alignItems: 'center', gap: 4, flex: '1 1 280px', minWidth: 0 }}
        >
          <span style={srOnly}>{`${flow.from} 到 ${flow.to}`}</span>
          <span aria-hidden="true" style={{ display: 'contents' }}>
            <span style={{ ...ellipsis, flex: '1 1 45%' }} title={flow.from}>
              {flow.from}
            </span>
            <span style={{ flex: 'none', color: '#8b949e' }}>→</span>
            <span style={{ ...ellipsis, flex: '1 1 45%' }} title={flow.to}>
              {flow.to}
            </span>
          </span>
        </span>
        {flow.count !== null && (
          <Tag style={{ marginInlineEnd: 0, flex: 'none' }}>
            <span style={srOnly}>{`共 ${flow.count} 条边`}</span>
            <span aria-hidden="true">{`×${flow.count}`}</span>
          </Tag>
        )}
        {flow.kind !== '' && <Tag style={{ marginInlineEnd: 0, flex: 'none' }}>{flow.kind}</Tag>}
        <span style={{ display: 'flex', flexWrap: 'wrap', gap: 4, flex: '2 1 200px', minWidth: 0 }}>
          {flow.sources.length === 0 ? (
            <Tag style={{ marginInlineEnd: 0 }}>无来源</Tag>
          ) : (
            flow.sources.map((entry) => {
              const meta = sourceMeta(entry.source)
              return (
                <Tag
                  key={entry.source}
                  color={meta.tagColor}
                  title={`${meta.label}：${entry.count} 条边`}
                  style={{ marginInlineEnd: 0 }}
                >
                  {`${meta.label} ${entry.count}`}
                </Tag>
              )
            })
          )}
        </span>
      </div>
    </li>
  )
}

/**
 * chain.json 的紧凑摘要：每条有效 flow 一行「from → to」+ 边数 + 按来源（AST/LLM/Review）拆分的计数。
 * 仅在 schema 匹配且 flows 为数组时由 JsonView 挂载；原始 pretty JSON 仍完整展示在下方。
 */
export function ChainSourcesSummary({ summary }: { summary: ChainSummaryView }): ReactNode {
  const titleId = useId()
  return (
    <section
      aria-labelledby={titleId}
      style={{
        margin: '0 0 8px',
        padding: '8px 12px',
        background: '#161b22',
        border: '1px solid #30363d',
        borderRadius: 6,
      }}
    >
      <div
        style={{
          display: 'flex',
          alignItems: 'baseline',
          justifyContent: 'space-between',
          flexWrap: 'wrap',
          gap: '2px 8px',
        }}
      >
        <span id={titleId} style={{ fontSize: 12, fontWeight: 600, color: '#e6edf3' }}>
          调用链来源
        </span>
        <Typography.Text type="secondary" style={{ fontSize: 12 }}>
          {summary.module ? `${summary.module} · ` : ''}
          {`${summary.flows.length} 条 flow`}
          {summary.skipped > 0 ? ` · 忽略 ${summary.skipped} 条无效 flow` : ''}
        </Typography.Text>
      </div>
      {summary.flows.length === 0 ? (
        <Typography.Text type="secondary" style={{ fontSize: 12 }}>
          无有效 flow
        </Typography.Text>
      ) : (
        <div
          role="region"
          aria-label="调用链 flow 列表"
          tabIndex={0}
          style={{ maxHeight: 240, overflow: 'auto', marginTop: 4 }}
        >
          <ul style={{ listStyle: 'none', margin: 0, padding: 0 }}>
            {summary.flows.map((flow, index) => (
              <FlowRow key={`${flow.from}→${flow.to}#${index}`} flow={flow} />
            ))}
          </ul>
        </div>
      )}
    </section>
  )
}
