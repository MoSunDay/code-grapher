import { isValidElement, lazy, Suspense, type ReactNode } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

/** 按需加载：mermaid 体积大（~3MB），仅在文档里真的出现 mermaid 代码块时才拉取 */
const MermaidBlock = lazy(() =>
  import('./MermaidBlock').then((module) => ({ default: module.MermaidBlock })),
)

/** 递归提取 ReactNode 中的纯文本（字符串/数字/数组/有效元素），其余节点视为空串。 */
function textOf(node: ReactNode): string {
  if (node === null || node === undefined) return ''
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(textOf).join('')
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children)
  return ''
}

/** 若 <pre> 的唯一子元素是 `language-mermaid` 代码块则返回其源码，否则返回 null（按普通代码块渲染）。 */
function mermaidFromPre(children: ReactNode): string | null {
  if (!isValidElement<{ className?: unknown; children?: ReactNode }>(children)) return null
  const { className, children: inner } = children.props
  if (typeof className !== 'string') return null
  if (!className.split(/\s+/).includes('language-mermaid')) return null
  return textOf(inner).replace(/\n$/, '')
}

/** GitHub-flavored markdown rendering for feature docs (dark UI); mermaid 代码块渲染为图。 */
export function MarkdownView({ markdown }: { markdown: string }): ReactNode {
  return (
    <div className="markdown-view">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          pre: ({ children }) => {
            const code = mermaidFromPre(children)
            if (code === null) return <pre>{children}</pre>
            return (
              <Suspense
                fallback={
                  <div className="mermaid-block mermaid-pending">
                    <div className="mermaid-pending-text">Mermaid 渲染中…</div>
                    <pre>{code}</pre>
                  </div>
                }
              >
                <MermaidBlock code={code} />
              </Suspense>
            )
          },
        }}
      >
        {markdown}
      </ReactMarkdown>
    </div>
  )
}
