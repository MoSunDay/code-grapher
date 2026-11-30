import { EditOutlined, ReloadOutlined } from '@ant-design/icons'
import { Alert, Button, Empty, Spin, Tooltip, Typography } from 'antd'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useState, type ReactNode } from 'react'
import { getBlob } from '../../api/features'
import { QueryErrorAlert } from '../../components/QueryErrorAlert'
import { formatSize } from '../../lib/format'
import { BlobEditor } from './BlobEditor'
import { ChainSourcesSummary } from './ChainSourcesSummary'
import { MarkdownView } from './MarkdownView'
import { parseChainSummary } from './chainSources'
import { featureKeys } from './queryKeys'

const noop = (): void => {}

/** 编辑所需 tip 的可用性：ready 以外都禁用编辑，并按原因给出不同提示 */
export type TipState = 'ready' | 'loading' | 'failed' | 'missing'

/**
 * Right pane: render one blob as markdown / pretty JSON / plain text, or edit it
 * (BlobEditor) when on a mr branch.
 *
 * 编辑态只存在于本组件的 state：ViewerTab 以 key（分支:文件）挂载本组件，切换文件/分支时
 * 整体重挂，编辑态与未保存内容随之丢弃（切换前由 ViewerTab 的 requestSwitch 确认）。
 * main（mr === null）只读；超过 512KB 被截断的文件同样只读；已合并分支可编辑（保存会重新打开该 MR）。
 */
export function ContentView({
  featureRepoId,
  mr,
  path,
  expectedTip,
  tipState,
  merged,
  onDirtyChange,
}: {
  featureRepoId: string
  mr: string | null
  path: string | null
  expectedTip?: string
  /** 编辑所需 tip 的可用性：ready 之外编辑按钮禁用（loading / failed / missing 分别提示） */
  tipState: TipState
  /** 已合并分支：编辑提示与编辑器内的说明据此调整（不禁止编辑） */
  merged?: boolean
  onDirtyChange?: (dirty: boolean) => void
}): ReactNode {
  const [editing, setEditing] = useState(false)
  const blob = useQuery({
    queryKey: featureKeys.blob(featureRepoId, mr, path),
    queryFn: () => getBlob(featureRepoId, path ?? '', mr ?? undefined),
    enabled: path !== null,
  })
  const queryClient = useQueryClient()

  if (path === null) {
    return <Empty description="选择左侧文件查看内容" style={{ marginTop: 80 }} />
  }
  if (blob.isLoading) {
    return (
      <div style={{ padding: 48, textAlign: 'center' }}>
        <Spin />
      </div>
    )
  }

  const truncated = blob.data?.truncated === true
  // MR 列表还没带出 tip 时不能进编辑器：否则请求会省略 expected_tip，服务端的并发守卫形同虚设
  const tipMissing = mr !== null && expectedTip === undefined
  // MR 列表加载失败（而非仍在加载）：给出重试入口，而不是让用户对着禁用的编辑按钮干等
  const tipFailedNow = tipMissing && tipState === 'failed'
  // mrs 已成功返回但当前分支不在列表中（被删除 / 改名）：提示切换分支，而不是永远显示“加载中”
  const branchMissingNow = tipMissing && tipState === 'missing'
  const retryTip = (): void => {
    void queryClient.refetchQueries({ queryKey: featureKeys.mrs(featureRepoId) })
  }
  // 保存成功后的 refetch 不会让编辑器重挂：isLoading 仅首载为 true，data 在 refetch 期间保持
  if (editing && mr !== null && blob.data !== undefined && !truncated) {
    return (
      <BlobEditor
        featureRepoId={featureRepoId}
        mr={mr}
        path={path}
        initialContent={blob.data.content}
        renderHint={blob.data.render}
        expectedTip={expectedTip}
        merged={merged}
        onCancel={() => setEditing(false)}
        onDirtyChange={onDirtyChange ?? noop}
      />
    )
  }

  const editButton = (
    <Button
      size="small"
      icon={<EditOutlined />}
      disabled={mr === null || truncated || tipMissing || blob.data === undefined}
      onClick={() => setEditing(true)}
    >
      编辑
    </Button>
  )

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', minWidth: 0 }}>
      <QueryErrorAlert error={blob.error} context="读取文件内容" />
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 8, flex: 'none' }}>
        <Typography.Text type="secondary" ellipsis style={{ fontSize: 12, flex: 1, minWidth: 0 }}>
          {path} · {formatSize(blob.data?.size ?? 0)}
          {truncated ? ' · 已截断（超过 512KB）' : ''}
        </Typography.Text>
        {mr === null ? (
          <Tooltip title="main 为稳定态；切换到草稿分支后可编辑">{editButton}</Tooltip>
        ) : truncated ? (
          <Tooltip title="文件超过 512KB，暂不支持编辑">{editButton}</Tooltip>
        ) : tipFailedNow ? (
          <Tooltip title="分支信息加载失败，请重试后再编辑">{editButton}</Tooltip>
        ) : branchMissingNow ? (
          <Tooltip title="分支不存在或已被删除，请切换到其他分支">{editButton}</Tooltip>
        ) : tipMissing ? (
          <Tooltip title="分支信息加载中，稍后即可编辑">{editButton}</Tooltip>
        ) : merged ? (
          <Tooltip title="该分支已合并到 main；保存修改会重新打开该 MR（回到草稿态）">
            {editButton}
          </Tooltip>
        ) : (
          <Tooltip title="编辑并提交到当前草稿分支">{editButton}</Tooltip>
        )}
        {tipFailedNow && (
          <Button size="small" icon={<ReloadOutlined />} onClick={retryTip}>
            重试
          </Button>
        )}
      </div>
      <div style={{ flex: 1, minWidth: 0, overflow: 'auto' }}>
        {render(blob.data?.content, blob.data?.render ?? 'text')}
      </div>
    </div>
  )
}

function render(content: string | undefined, hint: string): ReactNode {
  if (content === undefined) return null
  if (hint === 'markdown') return <MarkdownView markdown={content} />
  if (hint === 'json') return <JsonView content={content} />
  return <pre style={{ margin: 0, whiteSpace: 'pre-wrap', wordBreak: 'break-all' }}>{content}</pre>
}

function JsonView({ content }: { content: string }): ReactNode {
  let parsed: unknown
  try {
    parsed = JSON.parse(content)
  } catch {
    return (
      <>
        <Alert type="warning" message="JSON 解析失败，按纯文本显示" style={{ marginBottom: 8 }} />
        <pre style={{ margin: 0, whiteSpace: 'pre-wrap' }}>{content}</pre>
      </>
    )
  }
  const chain = parseChainSummary(parsed)
  return (
    <>
      {chain !== null && <ChainSourcesSummary summary={chain} />}
      <pre style={{ margin: 0, whiteSpace: 'pre-wrap' }}>{JSON.stringify(parsed, null, 2)}</pre>
    </>
  )
}
