import { ReloadOutlined } from '@ant-design/icons'
import { Button, Empty, Space, Tabs, Typography } from 'antd'
import { useRef, useState, type ReactNode } from 'react'
import { RepoGitUrlModal } from '../../layout/RepoGitUrlModal'
import { useRepo, useSelectedRepo } from '../../repo/use-repo'
import { MrTab } from './MrTab'
import { ViewerTab, type ViewerTabHandle } from './ViewerTab'

/** 仓库理解页：查看（文件树 + 内容）与 MR 记录两个 tab。 */
export default function FeatureReviewPage(): ReactNode {
  const [tab, setTab] = useState('viewer')
  const [mr, setMr] = useState<string | null>(null)
  const [gitUrlOpen, setGitUrlOpen] = useState(false)
  const viewerRef = useRef<ViewerTabHandle>(null)
  const { loading } = useRepo()
  const repo = useSelectedRepo()
  const featureRepoId = repo?.feature_repo_id ?? null

  if (repo === null) {
    return (
      <Empty
        description={loading ? '正在加载仓库列表…' : '请先在顶部选择一个仓库'}
        style={{ marginTop: 80 }}
      />
    )
  }
  if (featureRepoId === null || featureRepoId === '') {
    return (
      <>
        <Empty
          description="该仓库未配置 Git URL，仓库理解不可用。补填 Git URL（或从本地 checkout 自动识别）后即可使用"
          style={{ marginTop: 80 }}
        >
          <Button type="primary" onClick={() => setGitUrlOpen(true)}>
            补填 Git URL
          </Button>
        </Empty>
        <RepoGitUrlModal repo={repo} open={gitUrlOpen} onClose={() => setGitUrlOpen(false)} />
      </>
    )
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="page-head" style={{ flex: 'none' }}>
        <Typography.Title level={4} style={{ margin: 0 }}>
          仓库理解
        </Typography.Title>
        <Typography.Text type="secondary" copyable style={{ fontSize: 12 }}>
          repo_id {featureRepoId.slice(0, 16)}…
        </Typography.Text>
        <Space>
          <Button
            icon={<ReloadOutlined />}
            onClick={() => window.location.reload()}
            title="刷新页面"
          />
        </Space>
      </div>
      <Tabs
        activeKey={tab}
        onChange={setTab}
        style={{ flex: 1, minHeight: 0 }}
        items={[
          {
            key: 'viewer',
            label: '查看',
            children: (
              <ViewerTab ref={viewerRef} featureRepoId={featureRepoId} mr={mr} onMrChange={setMr} />
            ),
          },
          {
            key: 'mrs',
            label: 'MR 记录',
            children: (
              <MrTab
                featureRepoId={featureRepoId}
                onOpenViewer={(name) => {
                  // 「查看」面板在 antd Tabs 下不销毁、一直保持挂载：必须先经它的未保存确认再切分支
                  const open = (): void => setTab('viewer')
                  const viewer = viewerRef.current
                  if (viewer === null) {
                    setMr(name)
                    open()
                    return
                  }
                  viewer.switchMr(name, open)
                }}
              />
            ),
          },
        ]}
      />
    </div>
  )
}
