# code-grapher

仓库代码图谱系统：tree-sitter 静态解析 + LLM 动态补齐 + libsql/Turso 存储 + Web 可视化。

## 架构

```
crates/
  cg-core      领域模型 + tree-sitter 解析（Rust 优先；符号/调用边提取）
  cg-db        libsql/Turso 访问层（migrations 嵌入）
  cg-indexer   仓库扫描、增量索引（fnv1a + mtime）、文件监听
  cg-analyzer  LLM prompt 构造、opencode server 客户端、任务调度、仓库理解文档生成（双 agent：写文档 + 独立评审）
  cg-feature   git MR 文档存储（每 repo_id 一个独立 git 仓库：mr/<name> 分支 = 草稿，approve = 合并进 main）
  cg-server    axum REST + WebSocket 守护服务（默认 :7800）
  cg-cli       clap CLI（本地嵌入 / --server 远程两模式）
web/           Vite + React 18 + TS strict + antd5 + TanStack Query + G6
```

## 快速开始

```bash
cargo build --workspace && cargo test --workspace

# 本地模式（默认 ./code-grapher.db）
code-grapher repo add --name demo /path/to/repo
code-grapher index            # 增量索引；--full 全量重扫
code-grapher analyze --limit 20   # LLM 补齐隐藏调用（需 OPENCODER_* 环境变量）
code-grapher query symbols      # 查询图谱（files | symbols | calls）
code-grapher understand         # 生成仓库理解文档到 mr/<功能名> 草稿（见下）

# 守护服务模式（REST + WS + 自动调度 + 文件监听）
code-grapher serve --port 7800
```

### 前端访问入口

- **生产模式（推荐）**：先构建一次 `cd web && npm run build`，之后在仓库根目录
  `code-grapher serve`，浏览器直接打开 **http://localhost:7800** ——后端自动托管
  `web/dist`（SPA 路由 `/functions`、`/repos/:id` 等均可直达）。
  静态目录可用 `CG_WEB_DIST=/path/to/dist` 覆盖；目录不存在时仅提供 API。
- **开发模式**：`cd web && npm run dev` → **http://localhost:5173**（`/api`、`/ws`
  代理到 `127.0.0.1:7800`，热更新）。

## 环境变量（零硬编码凭证）

| 变量 | 说明 |
|---|---|
| `TURSO_DATABASE_URL` | `file:...` 本地库或 `libsql://...` 远程 Turso；缺省 `./code-grapher.db` |
| `TURSO_AUTH_TOKEN` | 远程库令牌 |
| `OPENCODER_SERVER_URL` | opencode server 地址（默认 `http://127.0.0.1:34096`） |
| `OPENCODER_API_KEY` | opencode server Bearer 令牌 |
| `CG_ANALYZE_CONCURRENCY` | 分析并发（1-16，默认 2） |
| `CG_ANALYZE_TIMEOUT_SECS` | 单任务 LLM 等待上限（10-3600，默认 180） |
| `CG_LLM_MODEL` | 可选；opencode server 建会话时的模型覆盖（如 `ollama/qwen3:32b-ctx6k`），随 session-create body 的 `model` 字段发送，留空用服务端默认 |
| `CG_LLM_SESSION_KIND` | 建会话的 lane（session-create body 的 `kind`）：`agent`（默认）\| `operator`（fleet 控制面默认 lane，强制 Linux 身份供给、需 root 节点，否则 400） |
| `CG_LLM_AGENT` | 会话主 agent（session-create body 的 `agent`）：`plan`（默认，只读）\| `act`（带工具） |
| `CG_DOC_FEATURE_NAME` | 仓库理解产物的 MR/分支名与 `docs/<name>/` 命名空间（默认 `仓库理解`） |
| `CG_DOC_TIMEOUT_SECS` | 单份文档 / 单个评审会话的 LLM 等待上限（60-3600，默认 900） |
| `CG_DOC_INTERVAL_SECS` | 定时重生成间隔（默认 0 = 关闭，上限 86400）；仅对 `ready` 且带 `git_url`、索引内容指纹变化的仓库生效 |
| `CG_UNDERSTANDING_MODE` | 仓库理解模式：`agent`（默认，自定义 agent + 工具网关 + 独立评审）\| `pipeline`（有界摘要 + 逐份 LLM）；非法值 → 警告并回退 `agent` |
| `CG_REVIEW_MODULE_CAP` | agent 模式每个任务最多评审的模块数（默认 10；`0` = 跳过评审阶段）；非负整数，非法值 → 警告并用 10 |
| `CG_TOOLS_PUBLIC_URL` | agent 模式：prompt 里 `TOOLS:` 行使用的工具网关地址（默认 `http://127.0.0.1:<port>`）；opencode 节点在别的网络命名空间/主机时必填（k3as：NodePort `http://127.0.0.1:30080`） |

## 仓库理解（内置文档生成 + 独立评审）

内置流水线把仓库理解产物写进 `mr/<功能名>` 草稿分支的 `docs/<功能名>/`。**只写 draft、
不 approve** —— 稳定态仍只能经人工评审合并（契约见 `docs/feature-versions.md`，端点见
`docs/api.md`）。两种模式（`CG_UNDERSTANDING_MODE`）：

- **agent**（默认）：`ast → register → prepare → generate×6 → review×N → complete → write`。
  先由当前索引生成 **AST 基线**（模块 / 符号 / 动态边快照，持久化到 DB），再在 opencode
  控制面幂等注册两个自定义 agent：`cg-repo-understanding`（skill `repo-understanding`）经
  HTTP 工具网关（`/api/tools`，仅本次任务有效的会话令牌）读图谱、写出 `overview.md` /
  `architecture.md` / `modules/index.md` / `symbols.md` / `call-graph.md` / `glossary.md` 与
  各模块 `chain.json`；随后 `cg-repo-review`（skill `repo-understanding-review`，独立令牌；
  可读图谱 / AST 基线 / 暂存文档，只能写 `review/`）对照 AST 基线逐个评审排名前
  `CG_REVIEW_MODULE_CAP`（默认 10）个模块，写出 `review/<模块 slug>.json`（结论
  `confirmed` / `incorrect` / `unverified`，带 evidence 的动态事实与补全边）。`complete`
  阶段汇总为 `review.json` + `review/index.md`，把确认且带 evidence 的补全边以
  `source=review` 写入图谱，并持久化基线与评审摘要（`GET /api/features/{repo_id}/ast-baseline`
  / `review` / `dynamic-facts`）。单份文档 / 单个模块的会话失败只降级为占位内容 + 警告，不中断任务。
- **pipeline**（回退）：从代码图谱 DB + 本地 checkout 提炼**有界摘要**，逐份让 LLM 写出
  `overview.md` / `architecture.md` / `modules.md` / `symbols.md` / `call-graph.md` /
  `glossary.md`，附一份确定性 `index.json`（不走 LLM）。

流程、提示词、失败处置与运维见 `docs/understanding.md`。

- 触发：仓库页点「生成文档」或 `POST /api/features/{repo_id}/generate`（异步，
  进度走 WS `doc_progress` → `doc_done` / `doc_failed`，状态可查
  `GET /api/features/{repo_id}/generate`）
- 查看：Web「仓库理解 → 查看」可直接编辑文档并提交到草稿分支（编辑/新建文件，Ctrl+S 保存）；markdown 中的 `mermaid` 代码块（graph TD、sequenceDiagram 等常见图）会渲染成图
- CLI：`code-grapher understand --repo <id|path|name>`；加 `--server http://host:7800`
  则转发到守护服务的同一端点（本地模式直接读写本地库 + feature root）
- 定时：设 `CG_DOC_INTERVAL_SECS=3600` 后，内容指纹变化的仓库会被自动重跑
- LLM 复用现有 opencode server（`OPENCODER_SERVER_URL` + `OPENCODER_API_KEY`）。本机
  部署用 ollama 的 `qwen3:32b`，专用实例见 `deploy/systemd/opencode-cg.service`
  （`OPENCODER_SERVER_URL=http://127.0.0.1:18081`；令牌来自 `/data2/cg-llm/token.env`
  的 `OPENCODER_SERVER_TOKEN`，同一值填 `OPENCODER_API_KEY`）
- 本机实际使用派生模型 `qwen3:32b-ctx6k`（`CG_LLM_MODEL=ollama/qwen3:32b-ctx6k`）：Ollama 默认
  `num_ctx 4096` 会从头部截断超长提示词。上下文预算（`max_tokens` / `PROMPT_TOKEN_BUDGET`）、实测
  吞吐与提示词大小核对命令见 `docs/opencode-server.md`「本地 Ollama 上下文预算」

## 调用边模型

- AST 边（`source=ast`）：`direct_fn / dynamic_method / callback / macro`；名字唯一可解析的自动绑定 `callee_id`
  - evidence / 置信度：`dynamic_method` 带 `receiver: <expr>`（≤160 字符）；`callback` 分两档——闭包字面量实参 `0.65` + `closure passed as call argument; calls <callee>`，
    裸标识符实参 `0.4` + `identifier passed as call argument`（约定见 `docs/understanding.md` §10）
- `fn_ptr` 不计入 AST 边，由 LLM 补齐（`source=llm`）
- LLM 边（`source=llm`）：隐藏调用与 `fn_ptr`；通过唯一名校验直接绑定落库（带 evidence 与置信度），无前端任务/人审界面
- 评审边（`source=review`）：仓库理解评审阶段由评审 agent 断言、带 evidence 且调用方可唯一解析的补全边
  （`dynamic_method / callback / fn_ptr / macro`），`complete` 阶段写入；evidence 形如 `<证据> (<from>)`。AST 基线里的动态边
  以 `source=ast` 存为动态事实（`GET /api/features/{repo_id}/dynamic-facts?source=ast`），不新增边

## 契约文档

- REST API：`docs/api.md`；WebSocket 事件与前端页面一一对应
- opencode server：`docs/opencode-server.md`（含两个自定义 agent 的注册契约）
- 仓库理解流程 / AST 基线 / 独立评审：`docs/understanding.md`；MR 分支模型：`docs/feature-versions.md`
- JSON schema（`docs/schemas/`）：`chain.json`（模块链路）、`ast-baseline.json`（AST 基线）、`review-report.json` /
  `review-summary.json`（评审报告 / 汇总）、`tools.json`（工具网关清单，含参数与错误对象）、`index.json`（目录索引）

## 测试

`cargo test --workspace`：解析快照、db roundtrip、索引/增量、mock opencode 端到端。
前端：`cd web && npm run lint && npm run build`。
