import { SaveOutlined } from '@ant-design/icons'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Alert, App, Button, Input, Space, Switch, Typography } from 'antd'
import axios from 'axios'
import { useEffect, useState, type KeyboardEvent, type ReactNode } from 'react'
import { saveBlob } from '../../api/features'
import { QueryErrorAlert } from '../../components/QueryErrorAlert'
import { MarkdownView } from './MarkdownView'
import { FEATURE_QUERY_KEYS, featureKeys } from './queryKeys'

/** commit 作者名记忆在 localStorage，下次编辑自动带出 */
const AUTHOR_STORAGE_KEY = 'cg-doc-author'

function readStoredAuthor(): string {
  try {
    return localStorage.getItem(AUTHOR_STORAGE_KEY) ?? ''
  } catch {
    return ''
  }
}

function storeAuthor(author: string): void {
  try {
    localStorage.setItem(AUTHOR_STORAGE_KEY, author)
  } catch {
    /* localStorage 不可用时忽略 */
  }
}

/** Ctrl+S（Mac 上 Cmd+S） */
function isSaveShortcut(event: KeyboardEvent<HTMLTextAreaElement>): boolean {
  return (event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 's'
}

/** PUT /blob 的 409 = expected_tip 与分支当前 tip 不符（他人已提交），需与普通错误区分展示 */
function isConflict(error: unknown): boolean {
  return axios.isAxiosError(error) && error.response?.status === 409
}

/**
 * 单文件编辑器：挂在 mr 分支上（main 只读、超 512KB 截断文件只读，由 ContentView 把关）；
 * 已合并分支同样可写——提交会让分支离开 main，MR 重新变为 open（merged 时给出提示）。
 * 保存 = PUT /features/:id/blob 提交到 mr/<name>；保存后留在编辑器内。
 *
 * expected_tip 是打开编辑器那一刻的快照，只在保存成功后用服务端返回的新 tip 推进（连续保存不会撞 409）。
 * 父级每 15s 轮询 feature-mrs 并回传最新 tip，若跟随它更新，服务端的 409 守卫就会被悄悄绕过、
 * 在无提示的情况下覆盖他人的提交；因此撞 409 时明确提示，由用户选择「重新加载」或「继续编辑」。
 */
export function BlobEditor({
  featureRepoId,
  mr,
  path,
  initialContent,
  renderHint,
  expectedTip,
  merged,
  onCancel,
  onDirtyChange,
}: {
  featureRepoId: string
  mr: string
  path: string
  initialContent: string
  renderHint: string
  expectedTip?: string
  /** 已合并分支：保存会把 MR 重新打开 */
  merged?: boolean
  onCancel: () => void
  onDirtyChange: (dirty: boolean) => void
}): ReactNode {
  const { message, modal } = App.useApp()
  const queryClient = useQueryClient()
  const [value, setValue] = useState(initialContent)
  const [author, setAuthor] = useState(readStoredAuthor)
  /** expected_tip 快照：打开时取一次，只随保存成功返回的新 tip 推进（见组件注释） */
  const [tip, setTip] = useState(expectedTip)
  const [preview, setPreview] = useState(renderHint === 'markdown')

  /** 与初始内容不同即脏；保存成功后 blob 重拉、initialContent 变为已保存内容，自然回到不脏 */
  const dirty = value !== initialContent
  useEffect(() => {
    onDirtyChange(dirty)
    // 卸载（取消编辑）时必须清掉脏标记，否则父级会误以为仍有未保存修改而拦截后续切换
    return () => onDirtyChange(false)
  }, [dirty, onDirtyChange])

  const save = useMutation({
    mutationFn: () =>
      saveBlob(featureRepoId, path, mr, {
        content: value,
        author: author.trim(),
        expected_tip: tip,
      }),
    onSuccess: (result) => {
      setTip(result.tip)
      storeAuthor(author.trim())
      for (const key of FEATURE_QUERY_KEYS) {
        void queryClient.invalidateQueries({ queryKey: [key, featureRepoId] })
      }
      const commit = (result.commit ?? '').slice(0, 10)
      message.success(
        result.outcome === 'noop'
          ? '内容无变化，未提交'
          : merged
            ? `已保存，mr/${mr} 已重新打开（${commit}）`
            : `已保存到 mr/${mr}（${commit}）`,
      )
    },
  })
  const conflict = isConflict(save.error)

  /**
   * 409 后的重新加载：先重拉 blob 与 MR 列表再退出编辑态，下次进入编辑器时内容与 tip 都是最新值；
   * refetch 失败时保留编辑器并提示（throwOnError），而不是在没拿到新内容的情况下直接退出到错误态。
   */
  const confirmReload = (): void => {
    modal.confirm({
      title: '重新加载最新版本？',
      content: '服务端已有更新的版本，重新加载将丢弃当前编辑内容。',
      okText: '重新加载',
      okButtonProps: { danger: true },
      cancelText: '继续编辑',
      onOk: async () => {
        try {
          await Promise.all([
            // throwOnError 放在第二参数（RefetchOptions）：v5 默认为 false，失败会被静默吞掉
            queryClient.refetchQueries(
              { queryKey: featureKeys.blob(featureRepoId, mr, path) },
              { throwOnError: true },
            ),
            queryClient.refetchQueries(
              { queryKey: featureKeys.mrs(featureRepoId) },
              { throwOnError: true },
            ),
          ])
        } catch {
          message.error('重新加载失败，请稍后重试')
          return
        }
        onCancel()
      },
    })
  }

  const submit = (): void => {
    if (dirty && !save.isPending) save.mutate()
  }

  const cancel = (): void => {
    if (!dirty) {
      onCancel()
      return
    }
    modal.confirm({
      title: '放弃未保存的修改？',
      content: '当前编辑尚未保存，取消后修改将丢失。',
      okText: '放弃修改',
      okButtonProps: { danger: true },
      cancelText: '继续编辑',
      onOk: onCancel,
    })
  }

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (!isSaveShortcut(event)) return
    event.preventDefault()
    submit()
  }

  const showPreview = preview && renderHint === 'markdown'

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', minWidth: 0 }}>
      {conflict && (
        <Alert
          type="warning"
          showIcon
          style={{ marginBottom: 16 }}
          message="文件已被他人修改"
          description="为避免覆盖他人的提交，本次保存已取消。重新加载会丢弃当前编辑内容；如需保留，请先复制文本。"
          action={
            <Button size="small" danger onClick={confirmReload}>
              重新加载
            </Button>
          }
        />
      )}
      <QueryErrorAlert error={conflict ? null : save.error} context="保存文件" />
      <div
        style={{
          display: 'flex',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 8,
          flex: 'none',
          marginBottom: 8,
        }}
      >
        <Typography.Text type="secondary" ellipsis style={{ fontSize: 12, minWidth: 0 }}>
          {path}
        </Typography.Text>
        {merged && (
          <Typography.Text type="warning" style={{ fontSize: 12 }}>
            已合并分支：保存后将重新打开该 MR
          </Typography.Text>
        )}
        <Input
          size="small"
          style={{ width: 180 }}
          maxLength={64}
          placeholder="作者（commit author）"
          value={author}
          onChange={(event) => setAuthor(event.target.value)}
        />
        {renderHint === 'markdown' && (
          <>
            <Switch size="small" checked={preview} onChange={setPreview} />
            <Typography.Text type="secondary" style={{ fontSize: 12 }}>
              预览
            </Typography.Text>
          </>
        )}
        <Space style={{ marginLeft: 'auto' }}>
          <Button size="small" onClick={cancel}>
            取消
          </Button>
          <Button
            type="primary"
            size="small"
            icon={<SaveOutlined />}
            disabled={!dirty}
            loading={save.isPending}
            onClick={submit}
          >
            保存
          </Button>
        </Space>
      </div>
      <div style={{ flex: 1, minHeight: 0, display: 'flex', gap: 8 }}>
        <Input.TextArea
          className="blob-editor-input"
          style={{ height: '100%', resize: 'none' }}
          value={value}
          onChange={(event) => setValue(event.target.value)}
          onKeyDown={onKeyDown}
        />
        {showPreview && (
          <div className="flat-panel blob-editor-preview">
            <MarkdownView markdown={value} />
          </div>
        )}
      </div>
    </div>
  )
}
