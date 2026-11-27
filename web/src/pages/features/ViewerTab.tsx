import { BranchesOutlined, CheckCircleOutlined } from '@ant-design/icons'
import { useQuery } from '@tanstack/react-query'
import { App, Button, Empty, Select, Space, Tag, Typography } from 'antd'
import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useMemo,
  useState,
  type ReactNode,
} from 'react'
import { getTree, listMrs } from '../../api/features'
import { QueryErrorAlert } from '../../components/QueryErrorAlert'
import { ApproveModal } from './ApproveModal'
import { ContentView, type TipState } from './ContentView'
import { DocsTree } from './DocsTree'
import { GenerateDocsButton } from './GenerateDocs'
import { NewDocButton } from './NewDocButton'
import { featureKeys } from './queryKeys'

interface ViewerTabProps {
  featureRepoId: string
  mr: string | null
  onMrChange: (mr: string | null) => void
}

/** 父级命令式入口：MR 记录 tab 的「查看」经由它切分支，从而同样走未保存确认 */
export interface ViewerTabHandle {
  switchMr: (mr: string | null, done?: () => void) => void
}

/**
 * 查看 tab：左侧 MR 分支文件树（draft 橙标），右侧内容渲染/编辑；
 * 顶部 MR 上下文、新建文件与 approve 入口。
 *
 * 有未保存修改时，所有切换都先经 requestSwitch 确认：文件树、顶部 MR 下拉、文档生成结果与
 * 新建文件走组件内路径；外部入口（MR 记录 tab 的「查看」，本面板在 antd Tabs 下保持挂载）
 * 则通过 ref 暴露的 switchMr 进入同一套确认逻辑。
 */
export const ViewerTab = forwardRef<ViewerTabHandle, ViewerTabProps>(function ViewerTab(
  { featureRepoId, mr, onMrChange },
  ref,
): ReactNode {
  const [selectedFile, setSelectedFile] = useState<string | null>(null)
  const [approveOpen, setApproveOpen] = useState(false)
  /** 当前文件是否有未保存修改（由 ContentView 内的 BlobEditor 上报） */
  const [dirty, setDirty] = useState(false)
  const { modal } = App.useApp()

  /** 切换文件/分支会以 key 重挂 ContentView（编辑态随之丢弃），这里同步清掉脏标记 */
  useEffect(() => {
    setDirty(false)
  }, [selectedFile, mr])

  const mrs = useQuery({
    queryKey: featureKeys.mrs(featureRepoId),
    queryFn: () => listMrs(featureRepoId),
    refetchInterval: 15_000,
  })
  const tree = useQuery({
    queryKey: featureKeys.tree(featureRepoId, mr),
    queryFn: () => getTree(featureRepoId, mr ?? undefined),
  })
  /** 文件树路径列表：树未加载时为 undefined，NewDocButton 会把“未知”当作需确认 */
  const existingPaths = useMemo(() => tree.data?.files.map((f) => f.path), [tree.data])

  const current = mrs.data?.mrs.find((item) => item.name === mr) ?? null
  const file = tree.data?.files.find((f) => f.path === selectedFile) ?? null
  /** 已合并分支仍可编辑/新建：提交后分支离开 main，MR 回到 open（提示文案据此调整） */
  const merged = current?.state === 'merged'
  /** 编辑所需 tip 的可用性：mrs 已返回但当前分支不在列表中 → missing（被删除 / 改名） */
  const tipState: TipState =
    mr === null || current !== null
      ? 'ready'
      : mrs.isError
        ? 'failed'
        : mrs.data === undefined
          ? 'loading'
          : 'missing'

  /** 有未保存修改时先让用户确认，再执行切换（分支 / 文件 / 生成结果）；否则直接执行 */
  const requestSwitch = (apply: () => void): void => {
    if (!dirty) {
      apply()
      return
    }
    modal.confirm({
      title: '放弃未保存的修改？',
      content: '当前文件有未保存的修改，切换后将丢失。',
      okText: '放弃修改',
      okButtonProps: { danger: true },
      cancelText: '继续编辑',
      onOk: apply,
    })
  }

  /** 切换 MR 分支：文件选择随分支重置（旧路径在新分支可能不存在）；done 在切换真正执行后回调 */
  const switchMr = (next: string | null, done?: () => void): void => {
    requestSwitch(() => {
      setSelectedFile(null)
      onMrChange(next)
      done?.()
    })
  }

  // 不传 deps：每次渲染都刷新句柄，保证 ref 上拿到的 switchMr 闭包里 dirty / 回调都是最新值
  useImperativeHandle(ref, () => ({ switchMr }))

  /** 文档生成完成后切到新草稿分支 */
  const openGenerated = (feature: string): void => {
    switchMr(feature)
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 12, height: '100%' }}>
      <Space wrap style={{ flex: 'none' }}>
        <Select<'' | string>
          style={{ minWidth: 320 }}
          value={mr ?? ''}
          onChange={(value) => switchMr(value === '' ? null : value)}
          options={[
            { value: '', label: 'main（稳定态）' },
            ...(mrs.data?.mrs ?? []).map((item) => ({
              value: item.name,
              label: `mr/${item.name}（${item.state === 'open' ? '草稿' : '已合并'}）`,
            })),
          ]}
          popupMatchSelectWidth={false}
        />
        {current !== null && (
          <>
            <Tag icon={<BranchesOutlined />} color={current.state === 'open' ? 'orange' : 'green'}>
              {current.state === 'open' ? 'open' : 'merged'} · ahead {current.ahead} / behind{' '}
              {current.behind}
            </Tag>
            {current.state === 'open' && (
              <Button type="primary" danger onClick={() => setApproveOpen(true)}>
                Approve（合入 main）
              </Button>
            )}
            {current.reviewer !== null && (
              <Typography.Text type="secondary">reviewer：{current.reviewer}</Typography.Text>
            )}
          </>
        )}
        {mr !== null && (
          <NewDocButton
            featureRepoId={featureRepoId}
            mr={mr}
            expectedTip={current?.tip}
            merged={merged}
            existingPaths={existingPaths}
            onCreated={(path) => requestSwitch(() => setSelectedFile(path))}
          />
        )}
        <GenerateDocsButton featureRepoId={featureRepoId} onDone={openGenerated} />
      </Space>

      <QueryErrorAlert error={mrs.error} context="加载分支列表" />
      <QueryErrorAlert error={tree.error} context="加载文件树" />
      {tree.data !== undefined && tree.data.files.length === 0 && (
        <Empty description="该分支还没有文件" style={{ marginTop: 60 }}>
          <GenerateDocsButton featureRepoId={featureRepoId} onDone={openGenerated} />
        </Empty>
      )}
      {tree.data !== undefined && tree.data.files.length > 0 && (
        <div style={{ flex: 1, minHeight: 0, display: 'flex', gap: 12 }}>
          <div
            className="flat-panel"
            style={{ width: 340, flex: 'none', overflow: 'auto', padding: '8px 4px' }}
          >
            <DocsTree
              files={tree.data.files}
              selected={selectedFile}
              onSelect={(path) => {
                // 重选当前文件不算切换（否则会弹出无意义的放弃确认）
                if (path !== selectedFile) requestSwitch(() => setSelectedFile(path))
              }}
            />
            {file?.state === 'draft' && (
              <Typography.Text type="warning" style={{ fontSize: 12, padding: '0 8px' }}>
                橙色文件为该 MR 相对 main 的改动
              </Typography.Text>
            )}
          </div>
          <div className="flat-panel" style={{ flex: 1, minWidth: 0, overflow: 'hidden' }}>
            {/* key = 分支:文件 —— 切换时整体重挂，ContentView 内的编辑态与未保存内容随之重置 */}
            <ContentView
              key={`${mr ?? 'main'}:${selectedFile ?? ''}`}
              featureRepoId={featureRepoId}
              mr={mr}
              path={selectedFile}
              expectedTip={current?.tip}
              tipState={tipState}
              merged={merged}
              onDirtyChange={setDirty}
            />
          </div>
        </div>
      )}

      <ApproveModal
        featureRepoId={featureRepoId}
        name={mr}
        expectedTip={current?.tip}
        open={approveOpen}
        onClose={() => setApproveOpen(false)}
      />
      {tree.data?.mr === null && tree.data?.files.length !== 0 && (
        <Typography.Text type="secondary" style={{ fontSize: 12 }}>
          <CheckCircleOutlined /> 正在浏览 main（已合并的稳定态）
        </Typography.Text>
      )}
    </div>
  )
})
