import { FileAddOutlined } from '@ant-design/icons'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { App, Button, Form, Input, Modal, Tooltip } from 'antd'
import { useState, type ReactNode } from 'react'
import { saveBlob } from '../../api/features'
import { QueryErrorAlert } from '../../components/QueryErrorAlert'
import { FEATURE_QUERY_KEYS } from './queryKeys'

/** 新建文档的初始内容：一个标题占位，其余到编辑器里补写 */
const INITIAL_CONTENT = '# 标题\n\n'

/** 去首尾空白与斜杠 */
function stripRel(input: string): string {
  return input.trim().replace(/^\/+|\/+$/g, '')
}

/** 最后一段没有扩展名时补 .md */
function normalizeRel(input: string): string {
  const rel = stripRel(input)
  const base = rel.split('/').pop() ?? ''
  return base.includes('.') ? rel : `${rel}.md`
}

/** 客户端预检：服务端同样只接受 docs/<name>/ 下的路径，这里只拦明显的非法输入 */
function validateRel(input: string): string | null {
  const rel = stripRel(input)
  if (rel === '') return '填写文件路径'
  if (rel.split('/').some((segment) => segment === '' || segment === '.' || segment === '..'))
    return '路径不能包含空段、. 或 ..'
  return null
}

/** 目标路径：只允许落在当前 MR 自己的命名空间 docs/<mr>/ 下 */
function targetPath(mr: string, name: string): string {
  return `docs/${mr}/${normalizeRel(name)}`
}

/**
 * 「新建文件」：在当前 mr 分支的 docs/<mr>/ 下创建一个文件并提交
 * （PUT /features/:id/blob，绝不写 main）；成功后由父级选中新文件。
 *
 * PUT 是 upsert：目标路径已存在（由父级传入 existingPaths）时先确认，避免无提示地用初始模板覆盖原内容；
 * 文件树尚未加载（existingPaths 为 undefined）时同样先确认——不把「未知」当作「不存在」，避免覆盖同名文件。
 * 已合并分支同样可建：提交后分支离开 main，MR 重新变为 open（按钮 tooltip 给出说明）。
 */
export function NewDocButton({
  featureRepoId,
  mr,
  expectedTip,
  existingPaths,
  merged,
  onCreated,
}: {
  featureRepoId: string
  mr: string
  expectedTip?: string
  /** 当前分支文件树里的全部路径，用于覆盖确认；undefined = 文件树尚未加载（未知），同样先确认（避免覆盖同名文件） */
  existingPaths: readonly string[] | undefined
  /** 已合并分支：新建文件会重新打开该 MR */
  merged?: boolean
  onCreated: (path: string) => void
}): ReactNode {
  const { message, modal } = App.useApp()
  const queryClient = useQueryClient()
  const [open, setOpen] = useState(false)
  const [form] = Form.useForm<{ name: string }>()

  const create = useMutation({
    mutationFn: (values: { name: string }) =>
      saveBlob(featureRepoId, targetPath(mr, values.name), mr, {
        content: INITIAL_CONTENT,
        expected_tip: expectedTip,
      }),
    onSuccess: (result) => {
      setOpen(false)
      form.resetFields()
      for (const key of FEATURE_QUERY_KEYS) {
        void queryClient.invalidateQueries({ queryKey: [key, featureRepoId] })
      }
      message.success(`已创建 ${result.path}`)
      onCreated(result.path)
    },
  })

  const newDocButton = (
    <Button
      icon={<FileAddOutlined />}
      onClick={() => {
        create.reset()
        setOpen(true)
      }}
    >
      新建文件
    </Button>
  )

  return (
    <>
      {merged ? (
        <Tooltip title="该分支已合并，新建文件会重新打开该 MR">{newDocButton}</Tooltip>
      ) : (
        newDocButton
      )}
      <Modal
        title={`新建文件（mr/${mr}）`}
        open={open}
        okText="创建"
        confirmLoading={create.isPending}
        onOk={() => form.submit()}
        onCancel={() => {
          create.reset()
          setOpen(false)
          form.resetFields()
        }}
      >
        <QueryErrorAlert error={create.error} context="新建文件" />
        <Form
          form={form}
          layout="vertical"
          onFinish={(values) => {
            const target = targetPath(mr, values.name)
            // exists = null 表示文件树未知：与 true 一样走确认，只有明确不存在才直接创建
            const exists = existingPaths === undefined ? null : existingPaths.includes(target)
            if (exists === false) {
              create.mutate(values)
              return
            }
            modal.confirm({
              title: exists === true ? '文件已存在' : '文件树尚未加载',
              content:
                exists === true
                  ? `${target} 已存在，继续将把它的内容覆盖为初始模板（原内容丢失）。`
                  : `文件树尚未加载，无法确认 ${target} 是否已存在；继续可能把同名文件覆盖为初始模板。`,
              okText: exists === true ? '覆盖' : '仍要创建',
              okButtonProps: { danger: true },
              cancelText: '取消',
              onOk: () => create.mutate(values),
            })
          }}
        >
          <Form.Item
            name="name"
            label={`文件路径（docs/${mr}/ 下）`}
            rules={[
              { required: true, whitespace: true, message: '填写文件路径' },
              {
                validator: (_, value: string) => {
                  const error = validateRel(value)
                  return error === null ? Promise.resolve() : Promise.reject(new Error(error))
                },
              },
            ]}
          >
            <Input placeholder="guide/intro.md" autoFocus onPressEnter={() => form.submit()} />
          </Form.Item>
        </Form>
      </Modal>
    </>
  )
}
