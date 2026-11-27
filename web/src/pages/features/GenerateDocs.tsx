import { ThunderboltOutlined } from '@ant-design/icons'
import { useMutation, useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query'
import { App, Button, Progress, Space, Typography } from 'antd'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { extractErrorMessage } from '../../api/client'
import { generateDocs, getDocStatus } from '../../api/features'
import type { DocStatus } from '../../api/types'
import { useWsEvent } from '../../ws/use-ws'
import { FEATURE_HISTORY_QUERY_KEYS, FEATURE_QUERY_KEYS } from './queryKeys'

/** 实时进度帧（WS doc_progress）；没有实时帧时直接拿轮询到的 DocStatus 展示 */
type LiveProgress = Pick<DocStatus, 'done' | 'total' | 'stage' | 'doc' | 'message'>

/** 工具栏与空态可能同时挂载两个实例：同 key 保证同一结果只弹一条 */
const MESSAGE_KEY = 'doc-generate'

function progressPercent(p: LiveProgress): number {
  return p.total > 0 ? Math.min(100, Math.round((p.done / p.total) * 100)) : 0
}

function progressLabel(p: LiveProgress): string {
  return `${p.done}/${p.total} · ${p.message !== '' ? p.message : p.stage}`
}

/** 生成结束后刷新 feature 查询（与 ApproveModal 保持一致）；doc-status 另行刷新 */
async function invalidateAfterRun(queryClient: QueryClient, featureRepoId: string): Promise<void> {
  for (const key of [...FEATURE_QUERY_KEYS, ...FEATURE_HISTORY_QUERY_KEYS]) {
    void queryClient.invalidateQueries({ queryKey: [key, featureRepoId] })
  }
  await queryClient.invalidateQueries({ queryKey: ['doc-status', featureRepoId] })
}

/**
 * 「生成文档」按钮：POST 触发 → WS doc_* 事件驱动实时进度，GET status 每 5s 轮询兜底。
 * 结束后刷新 feature 查询并回调 onDone(feature)，由调用方切到新生成的草稿分支。
 */
export function GenerateDocsButton({
  featureRepoId,
  onDone,
}: {
  featureRepoId: string
  onDone?: (feature: string) => void
}): ReactNode {
  const { message } = App.useApp()
  const queryClient = useQueryClient()
  const [progress, setProgress] = useState<LiveProgress | null>(null)
  const [lastError, setLastError] = useState<string | null>(null)
  /**
   * 最近一次「任务在跑」信号（点击触发 / WS 进度帧）的时刻；
   * 只信任此后完成的轮询快照宣布结束，避免旧快照把刚置上的进度清掉
   */
  const runningSignalAtRef = useRef(0)

  const status = useQuery({
    queryKey: ['doc-status', featureRepoId],
    queryFn: () => getDocStatus(featureRepoId),
    refetchInterval: 5000,
  })
  const statusData = status.data

  useEffect(() => {
    setProgress(null)
    setLastError(null)
    runningSignalAtRef.current = 0
  }, [featureRepoId])

  // 轮询兜底：WS 断线错过 done/failed 帧时，以服务端快照为准结束本地进度
  const statusUpdatedAt = status.dataUpdatedAt
  useEffect(() => {
    if (
      progress !== null &&
      statusData !== undefined &&
      !statusData.running &&
      statusUpdatedAt >= runningSignalAtRef.current
    ) {
      setProgress(null)
    }
  }, [progress, statusData, statusUpdatedAt])

  const generate = useMutation({
    mutationFn: () => generateDocs(featureRepoId),
    onMutate: () => {
      runningSignalAtRef.current = Date.now()
    },
    onSuccess: (result) => {
      if (!result.started) message.info({ key: MESSAGE_KEY, content: '已有生成任务在运行' })
      setLastError(null)
      // 立即进入 running 态（started=false 时服务端也确实在跑），真实进度由 WS/轮询补齐
      setProgress({ done: 0, total: 0, stage: 'queued', doc: '', message: '任务已排队' })
      void queryClient.invalidateQueries({ queryKey: ['doc-status', featureRepoId] })
    },
    onError: (error) => message.error(extractErrorMessage(error)),
  })

  useWsEvent((event) => {
    if (event.type !== 'doc_progress' && event.type !== 'doc_done' && event.type !== 'doc_failed') {
      return
    }
    if (event.feature_repo_id !== featureRepoId) return
    if (event.type === 'doc_progress') {
      runningSignalAtRef.current = Date.now()
      setProgress({
        done: event.done,
        total: event.total,
        stage: event.stage,
        doc: event.doc,
        message: event.message,
      })
      return
    }
    setProgress(null)
    void invalidateAfterRun(queryClient, featureRepoId)
    if (event.type === 'doc_done') {
      setLastError(null)
      const detail = event.outcome === 'noop' ? '内容无变化' : `${event.files} 个文件已写入草稿`
      message.success({ key: MESSAGE_KEY, content: `生成完成：${detail}` })
      if (event.feature !== '') onDone?.(event.feature)
      return
    }
    setLastError(event.error)
    message.error({ key: MESSAGE_KEY, content: `生成失败：${event.error}` })
  })

  const serverRunning = statusData?.running === true
  const running = progress !== null || serverRunning
  const live = progress ?? (serverRunning && statusData !== undefined ? statusData : null)
  const errorText = running ? null : lastError

  return (
    <Space size={8}>
      <Button
        type="primary"
        icon={<ThunderboltOutlined />}
        loading={running || generate.isPending}
        disabled={running}
        onClick={() => generate.mutate()}
      >
        生成文档
      </Button>
      {live !== null && (
        <>
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            {progressLabel(live)}
          </Typography.Text>
          <Progress
            percent={progressPercent(live)}
            size="small"
            showInfo={false}
            status="active"
            style={{ width: 120, margin: 0 }}
          />
        </>
      )}
      {errorText !== null && (
        <Typography.Text
          type="danger"
          ellipsis
          title={errorText}
          style={{ fontSize: 12, display: 'inline-block', maxWidth: 320 }}
        >
          {errorText}
        </Typography.Text>
      )}
    </Space>
  )
}
