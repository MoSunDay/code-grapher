import { useEffect, useState, type ReactNode } from 'react'
import mermaid from 'mermaid'

let initialized = false

/** 惰性初始化 mermaid（进程内仅执行一次）；strict 安全级别禁止图内脚本/点击跳转。 */
function ensureInitialized(): void {
  if (initialized) return
  initialized = true
  mermaid.initialize({
    startOnLoad: false,
    theme: 'dark',
    securityLevel: 'strict',
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, 'PingFang SC', monospace",
  })
}

let queue: Promise<void> = Promise.resolve()

/** 串行化渲染队列：mermaid 维护全局配置与临时 DOM，并发 render 会互相竞争。 */
function enqueue(task: () => Promise<void>): void {
  // 前一任务无论成败都执行下一个；catch 保证 queue 始终处于已兑现状态
  queue = queue.then(task, task).catch(() => {})
}

let seq = 0

/** 单个 mermaid 代码块：防抖后经串行队列渲染为 SVG，失败时回退展示源码。 */
export function MermaidBlock({ code }: { code: string }): ReactNode {
  const [id] = useState(() => `mmd-${++seq}`)
  const [svg, setSvg] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    setSvg(null)
    setError(null)
    const timer = window.setTimeout(() => {
      ensureInitialized()
      enqueue(async () => {
        // 防抖期间已卸载只能清掉定时器，清不掉已入队的任务：这里兜底跳过，不再渲染已移除的块
        if (cancelled) return
        try {
          const result = await mermaid.render(id, code.trim())
          if (!cancelled) {
            setSvg(result.svg)
            setError(null)
          }
        } catch (e) {
          // 渲染失败时清理 mermaid 可能残留的临时容器（id 为 `d<id>`）
          document.getElementById(`d${id}`)?.remove()
          if (!cancelled) setError(e instanceof Error ? e.message : String(e))
        }
      })
    }, 250)
    return () => {
      cancelled = true
      window.clearTimeout(timer)
    }
  }, [code, id])

  if (svg !== null && error === null) {
    return <div className="mermaid-block" dangerouslySetInnerHTML={{ __html: svg }} />
  }
  if (error !== null) {
    return (
      <div className="mermaid-error">
        <div>Mermaid 渲染失败</div>
        <pre>{code}</pre>
        <div className="mermaid-error-detail">{error}</div>
      </div>
    )
  }
  return (
    <div className="mermaid-block mermaid-pending">
      <div className="mermaid-pending-text">Mermaid 渲染中…</div>
      <pre>{code}</pre>
    </div>
  )
}
