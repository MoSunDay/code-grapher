import { useMutation, useQueryClient } from '@tanstack/react-query'
import { App, Button, Form, Input, Modal, Space, Typography } from 'antd'
import { useEffect, type ReactNode } from 'react'
import type { Repo, UpdateRepoGitUrlInput } from '../api/types'
import { updateRepoGitUrl } from '../api/repos'
import { QueryErrorAlert } from '../components/QueryErrorAlert'

interface GitUrlFormValues {
  git_url?: string
}

/** 补填 / 修改所选仓库的 Git URL：决定「仓库理解」的仓库身份
 *  （repo_id = sha256(归一化 URL)）；可手动填写或从本地 checkout 自动识别 origin。 */
export function RepoGitUrlModal({
  repo,
  open,
  onClose,
}: {
  repo: Repo | null
  open: boolean
  onClose: () => void
}): ReactNode {
  const { message } = App.useApp()
  const queryClient = useQueryClient()
  const [form] = Form.useForm<GitUrlFormValues>()
  const mutation = useMutation({
    mutationFn: (input: UpdateRepoGitUrlInput) => {
      if (repo === null) throw new Error('未选择仓库')
      return updateRepoGitUrl(repo.id, input)
    },
    onSuccess: (res) => {
      message.success(
        res.detected ? `已识别 Git URL：${res.repo.git_url ?? ''}` : 'Git URL 已保存，仓库理解可用',
      )
      void queryClient.invalidateQueries({ queryKey: ['repos'] })
      close()
    },
  })

  /** 关闭并清掉上次的错误/loading 状态，避免再次打开时残留旧提示。 */
  function close(): void {
    mutation.reset()
    onClose()
  }

  useEffect(() => {
    if (open && repo !== null) form.setFieldsValue({ git_url: repo.git_url ?? '' })
  }, [form, open, repo])

  const onFinish = (values: GitUrlFormValues): void => {
    const gitUrl = values.git_url?.trim() ?? ''
    if (gitUrl === '') {
      message.warning('请输入 Git URL，或点击「自动识别 origin」')
      return
    }
    mutation.mutate({ git_url: gitUrl })
  }

  const detecting = mutation.isPending && mutation.variables?.auto_detect === true
  const saving = mutation.isPending && !detecting
  const canDetect = repo !== null && repo.path !== ''

  return (
    <Modal
      title={repo === null ? '补填 Git URL' : `补填 Git URL — ${repo.name}`}
      open={open && repo !== null}
      onCancel={close}
      footer={null}
      destroyOnHidden
    >
      <Typography.Paragraph type="secondary" style={{ marginBottom: 8 }}>
        Git URL 决定「仓库理解」的仓库身份（repo_id = sha256(归一化 URL)）。可手动填写，
        或从服务器上的本地 checkout 自动识别 origin remote。
      </Typography.Paragraph>
      <Typography.Text type="secondary" copyable style={{ fontSize: 12, wordBreak: 'break-all' }}>
        本地路径：{repo?.path ?? ''}
      </Typography.Text>
      <QueryErrorAlert error={mutation.error} context="保存 Git URL" />
      <Form form={form} layout="vertical" onFinish={onFinish} style={{ marginTop: 16 }}>
        <Form.Item name="git_url" label="Git URL">
          <Input placeholder="https://github.com/org/repo 或 git@github.com:org/repo" autoFocus />
        </Form.Item>
        <Space>
          <Button type="primary" htmlType="submit" loading={saving}>
            保存
          </Button>
          {canDetect && (
            <Button loading={detecting} onClick={() => mutation.mutate({ auto_detect: true })}>
              自动识别 origin
            </Button>
          )}
          <Button onClick={close}>取消</Button>
        </Space>
      </Form>
    </Modal>
  )
}
