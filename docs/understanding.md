# 仓库理解（Repo Understanding）

code-grapher 把已索引仓库的代码图谱（DB + 本地 checkout 的少量事实）变成一组可评审的中文文档，镜像到 feature MR 草稿分支
`mr/<功能名>`（文件在 `docs/<功能名>/`，模型见 `docs/feature-versions.md`），**绝不 approve**——稳定态只能经人工评审合并。
本文是流程、组件与运维的总览；逐端点契约见 `docs/api.md`，opencode 控制面契约见 `docs/opencode-server.md`，
机器可读 schema 见 `docs/schemas/`（`tools.json` / `chain.json` / `ast-baseline.json` / `review-report.json` / `review-summary.json` / `index.json`）。

入口（三者共用同一套编排，单飞：同一 feature 分区同时只跑一个任务）：
- Web「生成文档」→ `POST /api/features/{repo_id}/generate`（立即返回，进度只走 WS）
- CLI：`cg-cli understand [--repo SEL] [--server URL]`（本地模式直接跑；`--server` 等价于 POST 上面的端点）
- 定时：`CG_DOC_INTERVAL_SECS>0` 时服务端对内容指纹有变化的 `ready` 仓库自动重跑

前置条件：按 `feature_repo_id` 寻址（仓库没有 `git_url` 身份时该值为 null，前端无法触发）；`status != ready` → 409，未登记的 id → 404。

## 1. 两种模式（`CG_UNDERSTANDING_MODE`）

| | `agent`（默认） | `pipeline`（回退） |
|---|---|---|
| 事实来源 | agent 经 HTTP 工具网关按需查询（§6）；评审阶段对照 Rust 从索引生成的 AST 基线（§10） | Rust 一次性构建有界 digest（`digest.rs`，上限 `digest::caps`） |
| LLM 会话 | 6 + N 个：文档 agent `cg-repo-understanding`（skill `repo-understanding`）每文档 1 个；评审 agent `cg-repo-review`（skill `repo-understanding-review`）每个被评审模块 1 个（§10） | 6 个；`CG_LLM_SESSION_KIND`（默认 `agent`）/ `CG_LLM_AGENT`（默认 `plan`） |
| 写路径 | agent 写会话暂存区 → `finalize_artifacts` 校验整棵树 → `cg-feature draft` | Rust 直接 `cg-feature draft` |
| 进度 | `ast → register → prepare → generate×6 → review×N → complete → write`，`total = 11 + N`（N = 被评审模块数，≤ `CG_REVIEW_MODULE_CAP`；N = 0 时没有 `review` / `complete` 事件） | `digest → generate×6 → write`，`total=7` |
| 模块文档 | `modules/<模块目录>/index.md` + 确定性 `chain.json`（≤50 模块，§8） | 单文件 `modules.md` + 确定性 `index.json` |
| 评审产物 | `review/<slug>.json`（每个被评审模块）+ `review/index.md` + 根 `review.json`；有证据的补全边以 source `review` 写入图谱；AST 基线与评审摘要持久化到 DB（§10） | 无 |
| 单文档失败 | 确定性占位页 + `doc_done.warnings`；单模块评审失败 → `unverified` 占位报告 + `doc_done.review_warnings` 条目（都不中断） | 确定性占位页（只记日志） |
| 额外依赖 | cg-server（或 `cg-cli` 的临时回环网关）提供工具网关；控制面上注册两个 agent（§4） | 无 |

非法取值：记 warn 并按 `agent` 运行。agent 模式拿不到网关端点（`agent mode needs the tool gateway…`）或评审令牌（`agent mode needs a review token…`）都直接失败，两项检查都在第一个进度事件之前。

## 2. agent 模式流程（`crates/cg-analyzer/src/understanding/run.rs`）

```
ast ──► register ──► prepare ──► generate ×6 ──► review ×N ──► complete ──► write ──► DocResult
(基线)  (两个 agent)  (令牌+暂存区+  (每文档 1 会话,   (每模块 1 会话,   (事实+补全边   (校验+镜像+清理)
                       chain.json)     失败→占位页)     失败→占位报告)    +评审汇总)
```

| stage | done/total | 动作 | 失败后果 |
|---|---|---|---|
| `queued` | 0/0 | `doc_jobs::claim` 认领单飞槽位；随后 `tools::endpoint` 签发生产 / 评审两枚令牌（§6） | — |
| `ast` | 0/(11+N) | `review::ast_stage`：从索引生成 AST 基线（§10），upsert `repo_ast_baselines`，并把基线中的动态边整体替换为 `repo_dynamic_facts`（source `ast`）；消息「生成 AST 基线…」 | 失败 → `doc_failed`（`build the AST baseline…`） |
| `register` | 1/(11+N) | `agent::register_all`：控制面幂等同步 `cg-repo-understanding` 与 `cg-repo-review` 及其 prompts/skills/tools（§4） | 失败 → `doc_failed`（`register the understanding agents…`） |
| `prepare` | 2/(11+N) | 解析 `feature_repo_id`（无 git_url → 失败）；清空 `<feature_root>/staging/<repo_id>/<session>/`；对 `list_modules(50)` 返回的每个模块执行 `ensure_module_chain`，链路目录 = `suggested_path` 去掉 `.md`（如 `modules/crates/cg-core`），模块文档路径 = `<链路目录>/index.md`；模块无已索引文件 → 跳过并 warn | 任务失败 → `doc_failed` |
| `generate` | 3…8/(11+N) | 按 `validate::REQUIRED_DOCS` 顺序：`overview.md`、`architecture.md`、`modules/index.md`、`symbols.md`、`call-graph.md`、`glossary.md`，各一个 LLM 会话（§5、§9） | 单文档失败 → 占位页 + warning，不中断 |
| `review` | 9…8+N/(11+N) | 对 N 个目标模块（§10）逐个开会话：进度 `doc = review/<slug>.json`，消息「评审模块 <module> …」；agent 用 `write_review_report` 写报告 | 单模块失败 → `unverified` 占位报告 + warning，不中断 |
| `complete` | 9+N/(11+N) | `review::complete`：解析暂存的 `review/*.json` → 替换 source `review` 的动态事实、插入补全边 → 写 `review/index.md` + `review.json` → 重生成被评审模块的 `chain.json` → upsert `repo_reviews`（§10）；消息「汇总评审结果并写入图谱…」 | 失败 → `doc_failed` |
| `write` | 11+N/(11+N) | `ensure_missing_indexes`（补齐缺失的目录 `index.md`）→ `finalize_artifacts`（§7 校验 + `cg-feature::ops::draft`）→ 读取暂存清单 → 删除暂存目录 | `invalid_tree` / draft 失败 → `doc_failed` |

N 在第一个进度事件之前就由 `review::targets` 确定，所以 `total` 自始至终一致；N = 0 时没有 `review` / `complete` 事件（`total` = 11），`ast` 仍然执行。
任务结束（成功或失败）由 `doc_jobs::spawn` 吊销两枚令牌；pipeline 模式从不调用网关，但同样吊销以保持存储为空。

## 3. 组件职责

| 位置 | 职责 |
|---|---|
| `cg-analyzer/src/understanding/mod.rs` | `Mode` / `DocConfig`（环境变量解析，含 `CG_REVIEW_MODULE_CAP`）、`DocProgress` / `DocResult` / `ToolEndpoint`（含 `review_token`）、按模式分发 |
| `run.rs` | agent 模式编排（§2）：阶段与进度总数、回退判定、`ast` → `review` → `complete` 串联 |
| `agent.rs` + `agent/{bundle,review}.rs` | bundle（`include_str!` 自 `.opencode/`，按角色）、`AgentSpec`（生产 `cg-repo-understanding` / 评审 `cg-repo-review`）、控制面幂等注册（§4）、单文档会话（§9） |
| `tasks.rs` | 六个任务的标题 / 简报 / 可用工具 / 回退规格、任务提示词模板、`DONE` / `BLOCKED` 解析（§5；评审会话复用同一解析） |
| `baseline.rs` | AST 基线（§10）：模块 = chain 摘要 + 动态边，上限 modules 50 / flows 50 / dynamic_edges 200；schema `docs/schemas/ast-baseline.json` |
| `review/{cap,prompt,session,run,complete,persist,report}.rs` | 评审阶段（§10）：`CG_REVIEW_MODULE_CAP` 与目标模块、评审提示词、单个评审会话、`ast` / `review` 阶段编排、`complete` 阶段、图谱与 DB 写入、报告 / 汇总文档 |
| `tools/mod.rs` | `ToolError` / `ToolContext` / `dispatch`：按角色路由与拒绝（工具名先查 `TOOL_NAMES`，再查角色表）、参数读取 helper |
| `tools/manifest.rs` / `tools/token.rs` | `ToolRole` 与两份工具表、`manifest_for(role)` / `describe`；会话令牌存储 `TokenStore`（生产 / 评审两种角色）、`new_session_id` / `parse_bearer`、暂存区路径 |
| `tools/graph.rs` / `tools/artifact.rs` | 图谱查询工具；产物写入、`chain.json` / `index.md`、校验与镜像 |
| `tools/review.rs` / `tools/report.rs` | 评审工具 `read_ast_baseline` / `read_artifact` / `write_review_report`；报告路径与内容校验（schema `code-grapher/understanding/review-report/1`，`docs/schemas/review-report.json`） |
| `chain.rs` / `layout.rs` / `validate.rs` | `chain.json` 构建（`flows[].sources` 按来源 `ast` / `llm` / `review` 拆分）；模块名、建议路径、`index.md` 渲染、超长拆分；文档树校验 |
| `digest.rs` / `render.rs` / `prompts.rs` / `pipeline.rs` | pipeline 模式；`prompts::fallback` 同时是 agent 模式的占位页 |
| `cg-server/src/tools.rs` | HTTP 网关 `/api/tools`、按角色签发 / 吊销令牌、`CG_TOOLS_PUBLIC_URL`、`cg-cli` 用的临时回环网关 |
| `cg-server/src/api/artifacts.rs` | REST 读侧：`GET /api/features/{repo_id}/{ast-baseline,review,dynamic-facts}`（§10） |
| `cg-server/src/doc_jobs.rs` | 单飞、进度快照、WS 事件、定时刷新 |
| `cg-core/src/parser.rs` | AST 边的 evidence / 置信度约定（`dynamic_method` 的 `receiver:` 证据、闭包实参回调边，§10） |
| `cg-db/src/{baseline,reviews}.rs`、`migrations/0003_understanding_review.sql` | `repo_ast_baselines` / `repo_reviews` / `repo_dynamic_facts` 的 upsert / 整体替换 / 查询 |
| `cg-cli` | `understand`、`agent-register`（§12） |
| `web/src/pages/features/{ContentView.tsx,ChainSourcesSummary.tsx,chainSources.ts}` | 前端：`chain.json` 摘要与原始 JSON 并列展示（§8） |
| `.opencode/agents/{cg-repo-understanding,cg-repo-review}/*.md`、`.opencode/skills/{repo-understanding,repo-understanding-review}/**` | 注册到控制面的 agent / skill 文本（改后需重新编译） |
| `deploy/opencode/agent.json`、`scripts/register-agent.sh` | bundle 快照（两个 agent 的明文投影；`tests/agent_bundle.rs` 比对一致性）；注册脚本 |

## 4. agent / skill 注册（两个 agent，控制面幂等同步，`agent.rs` + `agent/bundle.rs`）

| agent（工具角色） | 类别 | 控制面路径 | 来源 |
|---|---|---|---|
| `cg-repo-understanding`（production） | prompts | `soul.md`（角色）、`how.md`（流程）、`output.md`（写作规范） | `.opencode/agents/cg-repo-understanding/` |
| | skills | `repo-understanding/SKILL.md`、`repo-understanding/references/{tools,layout,chain}.md` | `.opencode/skills/repo-understanding/` |
| | tools | `manifest.json`（= `manifest_for(production)`，10 个工具）、`README.md`（网关用法说明） | 代码生成；仅是文档，控制面没有可执行工具 |
| `cg-repo-review`（review） | prompts | `soul.md`、`how.md`、`output.md` | `.opencode/agents/cg-repo-review/` |
| | skills | `repo-understanding-review/SKILL.md`、`repo-understanding-review/references/{report,tools}.md` | `.opencode/skills/repo-understanding-review/` |
| | tools | `manifest.json`（= `manifest_for(review)`，8 个工具：5 个只读图谱工具 + `read_ast_baseline` / `read_artifact` / `write_review_report`）、`README.md` | 代码生成 |

每个 `manifest.json` = `manifest_for(role)`：`{schema: code-grapher/understanding/tools/1, transport: http, role, tools: [{name, description}]}`，**只列该角色能调的工具**——令牌按角色签发，评审令牌调生产工具（或反之）→ 403 `forbidden`（§6）。

每次任务开始都执行 `agent::register_all`（控制面不能删除 agent，所以靠幂等同步），对 `agent::specs()`（先生产后评审）各做一遍：
1. `GET /api/agents` 里没有该名字 → `POST /api/agents {name}`；409 视为已存在。
2. 对 `prompts` / `skills` / `tools` 各自：`GET /api/agents/{agent}/resources/{cat}` → 解 base64 → 与 bundle 按 `(path, content)` 集合比较；
   仅在有差异时 `PUT {baseline, files:[{path, content_b64, mode:384}], removed:[不再存在的路径]}`；409（baseline 过期）→ 重读重试，最多 3 次。
3. 每个 agent 返回一个 `Registration {agent, created, resources:{cat: updated|unchanged}, attempts}`（`register_all` 返回按顺序的两个）。`memory` 类别从不触碰。

文本经 `include_str!` 嵌入二进制：修改 `.opencode/**` 后必须重新编译 cg-server / cg-cli，并同步更新 `deploy/opencode/agent.json` 快照（两个 agent 的明文投影，schema `code-grapher/understanding/agents/1`）。
手动注册（不触发生成；在打开数据库和处理 `--server` 之前执行，有无 `--server` 行为一致）：

```sh
cargo run -p cg-cli -- agent-register          # 注册两个 agent，打印 Registration JSON 数组；需 OPENCODER_SERVER_URL / OPENCODER_API_KEY
cargo run -p cg-cli -- agent-register --print  # 离线：只打印 bundle JSON {schema: code-grapher/understanding/agents/1, agents: [{name, skill, role, prompts, skills, tools}]}
scripts/register-agent.sh [--print]            # 同上；CG_RELEASE=1 用 release 构建；缺环境变量 exit 77；注册后列出控制面 agent，缺任一 agent exit 1
```

## 5. 任务提示词与回复协议（`tasks.rs`）

每个任务一个提示词，头部六行 + 正文：

```
TASK: <overview|architecture|modules|symbols|call-graph|glossary>
PATH: <目标路径，相对 docs/<feature>/>
FEATURE: <功能名>
TOOLS: <base_url>/api/tools
TOKEN: <会话令牌>
REPO: <仓库名>

# <标题>
<2–4 句简报：文档必须覆盖什么、引用哪些事实>

## 可用事实        ← 该任务推荐的工具各一行：`name` — 说明（只有 modules 任务追加 `## 模块清单`：`- <module> → <模块文档路径>`）
## 约束            ← ≤400 行、每个 index.md ≤10 对象、结束时只回复一行
```

回复取**最后一行**以 `DONE` / `BLOCKED` 开头（大小写不敏感，后接 `:` / 空白 / 行尾）的状态行：

| 会话结果 | 记录的原因 | 处置 |
|---|---|---|
| `DONE` 且 `PATH` 已在暂存区 | — | 成功 |
| `DONE` 但 `PATH` 未落盘 | `reported DONE but <path> is not staged` | 回退 |
| `BLOCKED <原因>` | `blocked: <原因>` | 回退 |
| 没有状态行 | `reply carries no DONE/BLOCKED line` | 回退 |
| 会话创建 / 发送 / 等待超时出错 | `session error: …`（计入 `session_errors`） | 回退 |

回退 = `prompts::fallback(task.fallback, digest)`（与 pipeline 模式同源的确定性占位页，开头声明「模型未返回有效内容…」，正文为自动摘要），
由 Rust 用 `write_artifact` 写到 `PATH`，并向 `doc_done.warnings` 追加 `<path>: agent fallback (<原因>)`；digest 按需只构建一次。
六份**全部**回退且至少一个会话错误 → 任务失败（删除暂存目录）→ `doc_failed`；全部 `BLOCKED` 但无会话错误则继续 `write`（草稿里是六张占位页，评审可见）。

## 6. HTTP 工具网关与会话令牌（`cg-server/src/tools.rs`）

- 端点：`POST /api/tools/{name}`（Bearer 会话令牌）、`GET /api/tools/manifest`（公开；只列生产角色工具）。工具、参数、上限与错误码表见 `docs/api.md`「Repo understanding 工具网关」，参数 JSON Schema 见 `docs/schemas/tools.json`。
- 令牌：每个任务两枚 64 位 hex（`role = production` 给文档 agent，`role = review` 给评审 agent），只存 cg-server 内存（`TokenStore`），绑定 `{repo_id, feature, session, role}`；提示词 `TOKEN:` 行分别写入对应角色令牌（文档提示词 = 生产，评审提示词 = 评审）。调用不在本角色清单里的工具 → 403 `forbidden`（`tool "<name>" is not available to the <role> role`），任务结束两枚都吊销 ⇒ 任务跑完后、服务重启后、打到另一台 cg-server 实例都会 401。
- `session` = `<毫秒 hex>-<16 hex>`，同时是暂存目录名：`<feature_root>/staging/<feature_repo_id>/<session>/docs/<feature>/…`（`staging` 不是 64 位 hex 的 repo_id，feature API 永远读不到）。
- 网关地址写进 `TOOLS:` 行：`CG_TOOLS_PUBLIC_URL`（去首尾空白与尾部 `/`；为空取默认）否则 `http://127.0.0.1:<cfg.port>`；`cg-cli understand` 本地 agent 模式为 `http://127.0.0.1:<临时端口>`（见 §14）。
- 调用约定：body 为 JSON 对象；空 body / `null` = 无参数，非对象 → 400。成功 200 + 工具结果；失败为对应状态码 + `{error, code, hint}`。

```sh
curl -s -X POST "$CG_TOOLS/list_symbols" -H "Authorization: Bearer $CG_TOKEN" \
  -H "Content-Type: application/json" -d '{"module":"crates/cg-core","limit":40}'
```

## 7. 文档树规则与校验（`layout.rs`、`validate.rs`）

```
docs/<feature>/
├── index.md                      ← 根导航（标题「文档导航」，≤10 条）
├── overview.md  architecture.md  symbols.md  call-graph.md  glossary.md
├── review.json                  ← 机器可读评审摘要（schema code-grapher/understanding/review/1，complete 阶段生成，§10）
├── modules/
│   ├── index.md                  ← 模块目录页；模块 >10 时条目指向 gNN/ 分组目录
│   ├── crates/cg-core/index.md   ← 模块文档（模块名 = 模块名规则，含 '/'）
│   ├── crates/cg-core/chain.json ← 只能由 ensure_module_chain 生成（complete 阶段会重生成被评审模块的）
│   └── g00/<module>/index.md     ← 模块 >10 时的建议路径 modules/gNN/<name>.md
└── review/                      ← N = 0 的运行没有这个目录
    ├── index.md                  ← 模块评审总览（`# 模块评审` + 表格，Rust 渲染，§10）
    └── crates-cg--core.json      ← 模块评审报告 review/<slug>.json（slug 由模块名确定性推导：`/`→`-`、原有的 `-` 加倍，`crates/cg-core` → `crates-cg--core`；只能由 write_review_report 写入）
```

- 模块名规则（`layout::module_of`）：`crates/<b>/…` → `crates/<b>`；`web/src|public/…` → `web/<b>`；否则路径第一段。中间目录（如 `modules/crates/`）也需 `index.md`，`ensure_missing_indexes` 会兜底补齐。
- `index.md` 渲染：`# <目录名>`、`- [返回上级](../index.md)`、`本目录共 N 个对象（上限 10）。`、`- [title](href) — summary`，超出部分追加提示「还有 K 个对象未列出…」。
- 路径相对 `docs/<feature>/`（可带该前缀）；任何 `.md` ≤400 行；单个产物 ≤256 KiB；`split_markdown` 在 ≥100 行后的最后一个 H2 → H3 → 空行处切，分片命名 `<name>-2.md`、`-3.md`…
- 评审命名空间写保护（`artifact::reject_review_path`）：production 的四个写工具（`write_artifact` / `split_markdown` / `ensure_module_chain` / `ensure_index_md`）检查归一化后目标路径的**首段**，落在裸 `review`、`review/…`、`review.json` 或 `review.json/…` 之下一律 403 `forbidden`（`"<rel>" belongs to the review namespace; production tools may not write it`）。`review/<slug>.json` 只能由 review 角色的 `write_review_report` 写；`review/index.md` 与根 `review.json` 由 Rust `complete` 直接写暂存区，不经网关。模块目录内的同名子目录（`modules/review/index.md`、`modules/a/review.json`）不受影响。

`validate.rs` 只检查 `.md` 的行数与文件名以 `chain.json` 结尾的 JSON；`review/*.json` 与根 `review.json` 不在树校验范围内（报告内容由 `write_review_report` 写入时校验，汇总由 Rust 生成）。
`finalize_artifacts`（以及 Rust 收尾）对整棵暂存树做校验，违规合并为一个 422 `invalid_tree`，`error` 为 `path: message; …`：

| code | 含义 | 修复 |
|---|---|---|
| `bad_path` | 不在 `docs/<feature>/` 下、绝对路径、`.`/`..`/空组件、`_changelog`/`.git`/`*.lock` 保留名、深度 >16、控制字符 | 改为普通相对路径 |
| `empty_file` | 内容为空 | 至少写一个标题和一段正文 |
| `too_many_lines` | `.md` 超过 400 行 | `split_markdown` |
| `invalid_chain` | `chain.json` 不是合法 JSON、`schema` 不等于 `code-grapher/understanding/chain/1`或缺字段 | 重新 `ensure_module_chain`，不要手改 |
| `missing_index` | 某目录没有 `index.md` | `ensure_index_md {dir}` |
| `too_many_objects` | `index.md` 中 `- [` 行（不含「返回上级」）超过 10 | 拆成子目录，每组 ≤10 |
| `missing_required` | 缺六份必需文档之一 | 补齐对应文档 |

## 8. `chain.json`（模块链路，`chain.rs`；schema `docs/schemas/chain.json`）

`ensure_module_chain {module, path?=modules/<module>}` 由 DB 确定性生成（同模块同字节），写入 `<path>/chain.json`，返回 `{ok, path, stats, truncated}`。

| 字段 | 内容 | 上限 |
|---|---|---|
| `schema` / `module` | `code-grapher/understanding/chain/1` / 模块名 | — |
| `stats` | `{files, loc, symbols, edges, entry_points, external_calls}` | — |
| `layers` | 模块下一级子目录（文件直接在模块根时 = 文件名）：`{name, files, loc, symbols}` | 8 |
| `entry_points` | 公开或名为 `main`/`new`/`default`/`run` 的 function/method：`{name, qual_path, file, line, kind}` | 10 |
| `flows` | 模块内符号发出的调用边按 `(from qual_path, to, kind)` 聚合；被调方不是本模块符号时（含同仓库其他模块与未解析边）`to` = `(external) <callee_name>`；`sources` = 按边来源（`ast` / `llm` / `review`）的边数拆分，`count` 为其和；按 `count` 降序 | 50 |
| `external` | 模块外（含未解析）被调方 `callee_name`，去重排序 | 20 |
| `truncated` | 符号数 > 入口点数，或边数 > flows 数，或 external > 20，或 layers > 8 | — |

schema：`docs/schemas/chain.json`。`complete` 阶段会用入图后的补全边（source `review`）重生成被评审模块的 `chain.json`，所以 `flows[].sources` 里会出现 `review`；模块文档目录不在暂存区时只记 warn、不中断。

**前端摘要（Feature → ContentView，`web/src/pages/features/{ContentView.tsx,ChainSourcesSummary.tsx,chainSources.ts}`）**
- `render:'json'` 的 blob 经 `JsonView` 解析后，若对象 `schema` 精确等于 `code-grapher/understanding/chain/1` 且 `flows` 是数组，就在原始 JSON **上方**挂一张紧凑的「调用链来源」摘要；其他 JSON 不出摘要，页面行为不变。
- 摘要头：模块名（有则显示）+ `N 条 flow` + 非法条数 >0 时的 `· 忽略 K 条无效 flow`；`flows` 为空显示「无有效 flow」。列表（`maxHeight: 240`，可滚动）每条有效 flow 一行：`from → to`（超长省略，`title` 为全称）、`×count`（`count` 未知时省略）、`kind`（非空才显示）、按 `flows[].sources` 的来源标签 `AST n` / `LLM n` / `Review n`（未知来源名以原值作标签、灰色兜底；0 或非整数计数丢弃；没有合法来源显示「无来源」）。
- 容错只影响摘要：`from` / `to` 不是非空字符串的 flow 被跳过并计入「忽略」；`count` 缺失或非法时用来源计数之和兜底，仍无则不显示；解析函数 `parseChainSummary` 是纯函数、**不抛异常**。下方原始 pretty JSON 始终是同一份解析结果的 `JSON.stringify(parsed, null, 2)`，一个字节都不改；JSON 解析失败仍按原有警告 + 纯文本回退。
- 解析逻辑的单测（`node:test`，不经 vitest）：`cd web && node --test src/pages/features/chainSources.test.mjs`（本机 Node 24 可直接 import `.ts`，无需先构建）。

## 9. 每文档 LLM 会话（`agent::run_document` → `OpencodeClient::complete_with_skill`）

`POST /api/sessions`（title `doc:<path>`，`kind` / `model` 取自 `CG_LLM_SESSION_KIND` / `CG_LLM_MODEL`，`agent` 固定 `cg-repo-understanding`）→
`POST /api/sessions/{id}/skill {skill:"repo-understanding"}`（失败只 warn，会话仍带 agent 系统提示）→ `POST …/prompt` → 每 800 ms 轮询 `…/messages`
直到出现新的 assistant 文本且 `draining!=true`，超时 `CG_DOC_TIMEOUT_SECS`（默认 900 s）→ `DELETE /api/sessions/{id}`。六个会话**串行**。
评审会话（§10）走同一流程（`review/session.rs`），只是 agent 固定 `cg-repo-review`、skill `repo-understanding-review`、title `review:<module>`，同样串行且共用 `CG_DOC_TIMEOUT_SECS`。

## 10. 审核阶段（`ast` → `review` → `complete`；`review/*`、`baseline.rs`、`tools/{review,report}.rs`）

**目标模块与上限（`review/cap.rs`、`review::targets`）**
- N = `list_modules` 确定性排序（LOC 降序、名字升序，最多 50 个）中前 `CG_REVIEW_MODULE_CAP` 个模块；报告路径 = `review/<slug>.json`（slug 由 `tools::slug::slug_of` 从模块名确定性、单射地推导：`/` 换成 `-`、原有的 `-` 加倍——`crates/cg-core` → `crates-cg--core`，`crates/cg/core` → `crates-cg-core`；含其它字符 / 首字符非字母数字 / 超过 64 字符时为 `u` + 16 位十六进制（模块名的 FNV-1a）。slug 恒匹配 `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`，没有任何模块会被跳过）。被评审的文档 = `<chain_dir>/index.md` + `<chain_dir>/chain.json`（§8 的链路目录）。
- `CG_REVIEW_MODULE_CAP`：非负十进制整数（首尾空白允许）；未设置或非法 → 10（非法记 warn）；`0` = 跳过评审（没有 `review` / `complete` 事件，不写 `review/`，`ast` 仍然执行）。
- 每次运行都整体替换上一轮结果：`repo_ast_baselines`（每 repo 一行）、`repo_dynamic_facts` 中 source `ast` / `review` 的行、`repo_reviews`（每 repo 一行）。

**AST 基线（`ast` 阶段，`baseline.rs`；schema `docs/schemas/ast-baseline.json`）**
- `baseline::build` 从索引（files / symbols / call_edges）确定性生成 `AstBaseline`：`{schema: code-grapher/understanding/ast-baseline/1, repo, repo_id, fingerprint, stats{files, loc, modules, modules_total, symbols, edges, dynamic_edges}, limits{modules: 50, flows: 50, dynamic_edges: 200, fact_rows: 5000}, modules[], truncated}`（键顺序不作约定：存储文档按结构体字段顺序，工具响应按字母序）。
- `modules[]` 每项 = 该模块的 chain 摘要（`files, loc, symbols, edges, entry_points`（仅计数）`, external_calls, layers, flows, external, truncated`）+ `dynamic_edge_total` + `dynamic_edges[]`。动态边 = kind ≠ `direct_fn` **或** source ≠ `ast` 的边（所以 `llm` / `review` 来源的 `direct_fn` 也算），按 `(from, to, kind, source, line)` 排序，最多 200 条；每项 `{from, from_file, to, callee_name, kind, source, confidence, line}`，`to` 对模块外 / 未解析被调方为 `(external) <callee_name>`，`from_file` / `line` 未知时为 null（键始终存在）。
- 持久化：`repo_ast_baselines`（`index_run_id` = 最新索引 run 或 0，`module_count` / `symbol_count` / `edge_count` 取自 `stats`，`baseline_json` 即上面的文档）；基线中的每条动态边成为一条 `repo_dynamic_facts`（source `ast`，`subject` = `from`，`object` = `to`，`detail` = `callee_name=<n>; source=<s>`，`evidence` = `<from_file>:<line>` / `<from_file>` / null，`module` = 模块名）。
- `fingerprint` = `<files>:<symbols>:<mtime>:<edges>:<max_edge_id>`：前三是索引内容指纹（`files::fingerprint`，定时重生成也用它），再追加边数与最新边 id，LLM / 评审写入的边也能让基线失效；用来判断基线是否落后于索引。

**AST 边的 evidence 与置信度约定（`cg-core/src/parser.rs`；快照 `crates/cg-core/tests/{parse_callbacks,parse_closure_edges}.rs` + `fixtures/callbacks.rs`）**
- `dynamic_method` 边带 `evidence = "receiver: <expr>"`（`value.max(1).min(2)` 链式调用每条边各取自己的接收者文本，`value.transform::<i32>()` 这种泛型方法形态同样带）：接收者文本的空白串折叠为单空格，整串（含 `receiver: ` 前缀）上限 160 字符，超出截断并以 `...` 结尾；接收者文本为空则不带 evidence。`direct_fn` 边仍不带 evidence。
- 闭包实参回调：调用点把闭包**直接**当实参（`|| ..`、`&|| ..`、`&mut || ..`、`(|| ..)` 及其嵌套包装）时，闭包体内**静态具名**的直接调用额外产生「外层函数 → 被调方」的 `callback` 边：`source=ast`、`confidence=0.65`、`evidence = "closure passed as call argument; calls <callee>"`、`line` 指向闭包内该调用点。嵌套闭包同样扫描；每个调用点最多 8 个去重被调方（先序，跨该调用点的全部闭包实参计）；`(caller, callee)` 在文件内去重，所以同一函数多处调用同一被调方只留一条边。外层调用本身是方法调用（`service.with_callback(|| helper())`）时规则相同。
- 不产生这类边：方法调用与宏调用（目标无法从调用点解析，闭包符号上仍留 `dynamic_method` 边）、闭包内嵌套 item（`fn` / `impl` 等）的函数体（只有 item 自身被调用才执行）。闭包实参以外的形态走原规则：裸标识符 / `&ident` 实参仍是 `callback` 边 `confidence=0.4`、`evidence="identifier passed as call argument"`；`run(helper())` 这类调用表达式实参只有其 `direct_fn` 边。
- 既有行为不变：闭包符号自身的 `direct_fn` / `dynamic_method` 边照常产生，不受上面的 8 个上限约束。
- 这些 evidence 随 `call_edges.evidence` 入库，经 `GET /api/symbols/{id}` 的 `EdgeView` 可见；新产生的 `callback` 边同样进入 `chain.json` 的 `flows`（§8）与 AST 基线的动态边（本节），但基线 / 动态事实**不复制** evidence（那里仍是 `<from_file>:<line>`）。

**评审会话（`review` 阶段，`review/{run,prompt,session}.rs`）**

每个目标模块一个 `cg-repo-review` 会话（title `review:<module>`，串行，§9 的轮询 / 超时 / 删除流程）。提示词头部多一行 `MODULE:`，`TOKEN` 是评审令牌：

```
TASK: review
PATH: review/<slug>.json
FEATURE: <功能名>
TOOLS: <base_url>/api/tools
TOKEN: <评审令牌>
REPO: <仓库名>
MODULE: <模块名>

# 评审模块 <模块名>
<简报：核对模块文档与 chain.json 所述调用关系是否与源码一致，给出 confirmed / incorrect / unverified；记录 AST 看不出的动态事实与有源码证据的补全边；无法核验的写入 missing>

## 待评审文档        ← - <chain_dir>/index.md、- <chain_dir>/chain.json
## 基线摘要          ← 该模块基线的有界内联视图（统计行 + layers + flows + external + 动态边），即 read_ast_baseline {module} 的内容
## 约束              ← 只调用自己的 manifest.json 列出的工具；报告只写 PATH；事实 / 边都要 path:line 证据；结束只回复一行 DONE <path> / BLOCKED <原因>
```

回复协议同 §5（最后一行 `DONE` / `BLOCKED`）。单个模块的失败**从不**让任务失败，而是写一份占位报告并记一条 warning：

| 会话结果 | warning（`DocResult.review_warnings`，也进 WS `doc_done.review_warnings`） | 处置 |
|---|---|---|
| `DONE` 且 `PATH` 是合法报告 | — | 成功 |
| `DONE` 但 `PATH` 未落盘 | `<report>: reported DONE but <report> is not staged` | 占位报告 |
| `DONE` 但文件不是合法报告（JSON / schema / 字段错误） | `<report>: reported DONE but <report> is not a valid report: …` | 占位报告 |
| `BLOCKED <原因>` | `<report>: blocked: <原因>` | 占位报告 |
| 没有状态行 | `<report>: reply carries no DONE/BLOCKED line` | 占位报告 |
| 会话创建 / 发送 / 等待超时出错 | `<report>: session error: …` | 占位报告 |

占位报告（`report::placeholder`）：`verdict: unverified`、`summary` = 「评审会话未完成，模块文档尚未核验」、`missing[0]` = 原因（截到 512 字节）、`dynamic_facts` / `edges` 为空。占位报告本身写不进暂存区时 warning 变为 `<report>: <原因>; placeholder not written: …`。模块不在基线里时仍会评审，只是提示词里基线摘要为空（日志 warn）。

**报告契约（`tools/report.rs`；schema `docs/schemas/review-report.json`，`code-grapher/understanding/review-report/1`）**

| 字段 | 规则 |
|---|---|
| `schema` | 固定 `code-grapher/understanding/review-report/1` |
| `module` / `verdict` | 非空文本；`verdict` ∈ `confirmed` / `incorrect` / `unverified` |
| `summary` / `detail` | 可选、可为空，≤2048 **字节**（UTF-8，按 `str::len` 计，不是字符数） |
| `dynamic_facts[]` | ≤200 条：`{kind: dynamic_method|callback|fn_ptr|macro, subject, object, confidence, evidence, line?, detail?}`；`evidence` 必填；文本字段非空白且 ≤512 字节（`detail` ≤2048） |
| `edges[]` | ≤200 条：`{from: <caller qual_path>, to: <callee name>, kind: <EdgeKind>, confidence, evidence?, line?, detail?}`；`evidence` 在校验层可省，但 `complete` 只把 `evidence` 非空的边写入图谱（§10「汇总与写入」） |
| `missing[]` | ≤100 个非空文本，每个 ≤512 字节 |
| 通用 | `confidence` 必填，0.0..=1.0；`line` 可选但须为 ≥1 的整数；未知键一律拒绝；顶层 `path` 参数可省——此时由 `module` 按 slug 规则推导 `review/<slug>.json`（规则见本节「目标模块与上限」；显式给出的 `path` 必须与推导结果一致，否则 `invalid_report`）；只有 `module` 为空白时推导不出 → 400 |

`write_review_report {path: review/<slug>.json, report: <对象或 JSON 字符串>}`（或 `{path, content: <JSON 文本>}`）→ `{ok, path, schema, module, verdict, dynamic_facts, edges, missing}`（后四项为条数）。`report` / `content` 都缺 → 400 `bad_request`（`report is required`）；路径不在 `review/` 下或内容不合约 → 400 `invalid_report`。

**汇总与写入（`complete` 阶段，`review/{complete,persist,report}.rs`）**
1. 解析暂存区 `docs/<feature>/review/*.json`（占位报告也是合法报告），不合法的记 `<rel>: ignored, <e>` 并排除出汇总；没有任何报告时直接结束。
2. 报告里的 `dynamic_facts` 整体替换 `repo_dynamic_facts`（source `review`；`detail` / `evidence` / `module` 取自报告字段）。
3. 补全边：`edges[]` 中 `evidence` 非空白 **且** `from` 精确等于某个 function / method / closure 的 `qual_path` 才入图，其余记 `<report>: N completion edge(s) not added (X without evidence, Y with an unknown caller)`；符号索引最多取 5000 行，用满时记 `symbol index truncated at 5000 rows; completion edges of other callers were skipped`。
   入图方式：`call_edges` 按 `(caller_id, callee_name, kind, source = review)` upsert，`evidence` 存为 `<evidence> (<from>)`，`line` 为 null；被调方仅在 `name` 或 `qual_path` 唯一匹配一个 function / method / closure 时绑定 `callee_id`。AST 行不受影响；之后 `/api/symbols/{id}`、`call_chains` 与重生成的 `chain.json` 里都会出现 source `review` 的边。
4. 写 `review/index.md`（`# 模块评审`、一行汇总句、`| 模块 | 报告 | 结论 | 动态事实 | 补全边 | 缺失 |` 表）和根 `review.json`（schema `docs/schemas/review-summary.json`，`code-grapher/understanding/review/1`：`{schema, modules: [{module, report, verdict, dynamic_facts, edges, summary?, missing}], counts: {modules, confirmed, incorrect, unverified, dynamic_facts, edges}}`，`modules` 按 `(module, report)` 排序）。
5. 重生成被评审模块的 `chain.json`（目录不在暂存区 → 只记 warn）。
6. upsert `repo_reviews`：`session` = `module=<opencode 会话 id>` 对按模块名排序后逗号连接（没有任何评审会话时退回网关 session）、`modules_reviewed` / `confirmed` / `incorrect` / `unverified` / `dynamic_facts` 取自摘要计数、`edges_added` = 写入的边行数、`report_json` = `review.json` 内容。

`complete` 阶段的 DB / 文件错误会让任务以 `doc_failed` 结束。

**REST 读侧（`cg-server/src/api/artifacts.rs`，路径里的 `{repo_id}` 是 `feature_repo_id`，与 §1 的前置条件一致）**
- `GET /api/features/{repo_id}/ast-baseline` → `{repo_id, baseline: {id, repo_id, index_run_id, fingerprint, baseline_json, module_count, symbol_count, edge_count, built_at}}`，`baseline_json` 是**字符串**（解析后即 `docs/schemas/ast-baseline.json`）；首次 agent 运行前 404 `no ast baseline for this repo; run the understanding job first`。
- `GET /api/features/{repo_id}/review` → `{repo_id, review: {id, repo_id, session, modules_reviewed, confirmed, incorrect, unverified, dynamic_facts, edges_added, report_json, created_at}}`，`report_json` 是字符串（= `review.json`）；没有被评审过的运行时 404 `no review for this repo; …`。
- `GET /api/features/{repo_id}/dynamic-facts?source=ast|review|agent|llm` → **裸数组** `DynamicFactRow[]`（响应体即数组，无 `{facts:[…]}` 包装；`{id, repo_id, source, kind, subject, object, detail, confidence, evidence, module, created_at}`，按 `id` 升序 = 旧→新）；`source` 必填、去首尾空白且大小写不敏感，缺失 / 未知 → 400（错误串列出全部四个来源）。`source=ast` 即 §10 `ast` 阶段落库的基线动态边（可查到），`review` 为评审事实；`agent` / `llm` 目前没有写入方，返回 `[]`。仓库不存在 → 404，来源为空 → 200 `[]`（不是 404）。

## 11. 进度与结果

- `DocProgress`：`{stage, doc, done, total, message}`，原样进 WS `doc_progress` 与 `GET /api/features/{repo_id}/generate` 的 `status`；`message` 可直接展示。
- `DocResult`（CLI `understand` 的 stdout JSON；除 `generated` 外的字段原样进 WS `doc_done`）：
  `feature`、`outcome`（`draft|noop`）、`commit`（noop 为 null）、`files`（agent 模式 = 镜像的暂存文件数，含 `index.md` / `chain.json` / `review/*`；pipeline = 7）、`model`、`duration_ms`、
  `generated`（agent 模式 = 全部 `docs/<feature>/…` 路径；pipeline = 六个文档相对路径）、`mode`、`agent`（pipeline 为 null）、`warnings`（文档阶段的 `agent fallback` 条目）、
  `reviewed`（有报告的模块数，占位报告也计入；pipeline 或 cap 0 → 0）、`review_warnings`（评审阶段的问题：`review/<slug>.json: …` 与未入图的补全边；**独立于** `warnings`）。
- 阶段 `ast` / `register` / `prepare` / `complete` / `write` 的 `doc` 为空串，`generate` 为文档路径，`review` 为 `review/<slug>.json`。
- WS：`doc_progress` → `doc_done`（`{repo_id, feature_repo_id, feature, outcome, files, commit, model, duration_ms, mode, agent, warnings, reviewed, review_warnings}`）| `doc_failed`。
  `reviewed`（number；pipeline 或 cap 0 → 0）与 `review_warnings`（string[]；pipeline → `[]`，永不 null）是后加的**纯新增**字段：旧服务端不发这两个键，客户端应把缺失当作 0 / `[]`；它们与 `warnings` 互不重复。`generated` 仍只在 CLI `DocResult` 里，WS 不发；旧服务端也不发 `ast` / `register` / `prepare` 这三个阶段事件。

## 12. CLI

| 命令 | 行为 |
|---|---|
| `cg-cli understand [--repo SEL]` | 本地：进度到 stderr `[done/total] stage message`，stdout 为 `DocResult` JSON；pipeline 直接跑，agent 模式在 `127.0.0.1:<临时端口>` 起只含 `/api/tools` 的回环网关，结束后吊销两枚令牌并关闭；stdout 的 `DocResult` 含 `reviewed` / `review_warnings` |
| `cg-cli understand --server URL` | 解析仓库后 `POST /api/features/{feature}/generate`，打印 `{repo_id, ok, started, running}` |
| `cg-cli agent-register [--print]` | 见 §4（注册两个 agent） |

## 13. 环境变量（凭证只走环境变量，代码零硬编码）

| 变量 | 范围 | 默认 | 说明 |
|---|---|---|---|
| `CG_UNDERSTANDING_MODE` | server + CLI | `agent` | `agent` / `pipeline`；非法 → warn + `agent` |
| `CG_DOC_FEATURE_NAME` | server + CLI | `仓库理解` | MR 名兼 `docs/<名>/` 命名空间，须满足 MR 名规则 |
| `CG_DOC_TIMEOUT_SECS` | server + CLI | `900` | 单文档会话超时，夹到 60..3600 |
| `CG_DOC_INTERVAL_SECS` | server | 关闭 | 定时刷新周期（秒），上限 86400；仅 `ready` 且有 `git_url` 的仓库，按索引内容指纹变化触发 |
| `CG_REVIEW_MODULE_CAP` | server + CLI | `10` | agent 模式每个任务最多评审的模块数（§10）：非负十进制整数；`0` 跳过评审；非法 → warn + 10 |
| `CG_TOOLS_PUBLIC_URL` | server | `http://127.0.0.1:<port>` | 写入 `TOOLS:` 行的网关基地址（§14） |
| `CODE_GRAPHER_DATA_DIR` | server + CLI | `$XDG_DATA_HOME/code-grapher` | feature root；暂存区在其 `staging/` 下 |
| `OPENCODER_SERVER_URL` / `OPENCODER_API_KEY` | server + CLI | — | 控制面地址与 Bearer；`agent-register` 只需这两个 |
| `CG_LLM_MODEL` | server + CLI | 无 | 文档会话模型覆盖（两种模式都生效） |
| `CG_LLM_SESSION_KIND` / `CG_LLM_AGENT` | server + CLI | `agent` / `plan` | `kind` 两种模式都生效；`agent` 名在 agent 模式被固定覆盖，`CG_LLM_AGENT` 只影响 pipeline 模式与隐藏调用分析 |

## 14. 运维手册

**首次部署 / 升级**
1. 重新编译（`.opencode/**` 是 `include_str!`），部署 cg-server；DB 迁移会新增 `repo_ast_baselines` / `repo_reviews` / `repo_dynamic_facts`（`migrations/0003_understanding_review.sql`）。
2. `scripts/register-agent.sh` 注册（或等第一次生成时自动注册）；`curl -s $OPENCODER_SERVER_URL/api/agents -H "Authorization: Bearer …"` 应同时含 `cg-repo-understanding` **和** `cg-repo-review`（脚本在缺任一时 exit 1）。
3. `curl -s http://<cg-server>/api/tools/manifest` 应返回生产角色的 10 个工具与 `endpoint`；评审角色的 8 个工具在控制面 `cg-repo-review` 的 `tools/manifest.json` 里（不在公开端点）。
4. 按需设置 `CG_REVIEW_MODULE_CAP`（默认 10；每多一个模块多一个串行评审会话，最坏 (6 + N) × `CG_DOC_TIMEOUT_SECS`）。

**网络拓扑（`TOOLS:` 地址是否可达）**
- 同机（`deploy/systemd/opencode-cg{,-node}.service` 与 cg-server 都在宿主）：agent 节点在宿主执行 curl，默认 `http://127.0.0.1:7800` 即可。
- k3as（`deploy/k8s/k3as/`）：cg-server 在 Pod netns（`10.244.0.x`，NodePort 30080 → 7800），而执行 curl 的 opencode 节点（agent 所在）以 `oc-cg` 跑在宿主 ⇒ 默认的 `http://127.0.0.1:7800` 在节点上指向宿主而非 Pod。必须给 Pod 设 `CG_TOOLS_PUBLIC_URL` 为宿主可达地址：NodePort `http://127.0.0.1:30080`，或 Pod IP `http://10.244.0.x:7800`。
- 标准 k3s `hostNetwork`（`deploy/k8s/code-grapher.yaml`）：默认值即可。
- `cg-cli understand` 本地 agent 模式：`TOOLS:` 行强制为临时网关的 `127.0.0.1:<随机端口>`（忽略 `CG_TOOLS_PUBLIC_URL`）⇒ 仅当 opencode 节点与 CLI 同机时可用；否则用 `--server` 或切 `pipeline`。

**模型与上下文预算**：agent 会话 = 系统提示（soul + how + output）+ skill + 任务提示 + 工具输出，本地小模型建议 `CG_LLM_MODEL=ollama/qwen3:32b-ctx6k`
（见 `docs/opencode-server.md`「本地 Ollama 上下文预算」）；`list_symbols` 的 `limit` 建议 20–40。

**故障排查**

| 症状 | 原因 | 处置 |
|---|---|---|
| `doc_failed: register the understanding agents…` | 控制面不可达 / 401 / 资源类别持续 409（任一 agent） | 核对 `OPENCODER_SERVER_URL` / `OPENCODER_API_KEY`；手工 `agent-register` 看完整错误 |
| `doc_failed: agent mode needs a review token…` | 直接触发 `run::generate` 而没有经 `tools::endpoint` 签发评审令牌（只出现在自定义调用方） | 通过 `POST /api/features/{repo_id}/generate` 或 `cg-cli understand` 运行 |
| `doc_failed: build the AST baseline…` / `…replace the AST baseline facts…` | 索引库不可读或迁移未执行（`repo_ast_baselines` 缺表） | 跑一次 `cg-cli index`，确认迁移 0003 已应用 |
| 工具调用 401 `unauthorized` | 未带令牌、令牌已吊销、打到另一台 cg-server | 确认 agent 用的 `TOOLS:` 地址就是签发令牌的实例；任务结束后令牌失效属正常 |
| 403 `forbidden` | 路径带 `docs/<其他功能>/` 前缀、`..`、绝对路径；或用错角色令牌（`tool "…" is not available to the … role`）；或 production 写工具（`write_artifact` / `split_markdown` / `ensure_module_chain` / `ensure_index_md`）把目标写到评审命名空间（裸 `review`、`review/…`、`review.json`、`review.json/…`，`"<rel>" belongs to the review namespace…`） | 路径相对 `docs/<feature>/`；评审 agent 只能用提示词里的评审 `TOKEN` 调自己 `manifest.json` 里的工具，不要换令牌；报告只能由 review 角色的 `write_review_report` 写 `review/<slug>.json`，`review/index.md` / `review.json` 由 Rust `complete` 生成 |
| 404 `not_found`（repo not found for this session） | 仓库 git_url 身份在任务期间被改 | 重跑任务 |
| 422 `invalid_tree` | 缺必需文档 / 目录 `index.md`、>400 行、>10 对象、`chain.json` 不合法 | 按 `error` 的 `path: message` 列表对照 §7 修 |
| 400 `invalid_report` | `write_review_report` 的报告不合约（路径 / 字段 / 长度 / JSON） | 按 `error` + `hint` 修报告后重写 |
| 500 `internal` | DB / 文件系统错误；`read_file` 路径未索引；`list_symbols` 的 `kind` 非法 | 以 `list_modules` / `list_symbols` 返回值为准改参数 |
| `doc_done` 带多条 `agent fallback (session error…)` | 模型超时、节点不在线 | 增大 `CG_DOC_TIMEOUT_SECS`，检查 opencode 节点，重跑 |
| `review.json` 里多个模块 `unverified` 且 `missing[0]` 以 `session error` / `blocked:` 开头（或 `review_warnings` 里 `review/<slug>.json: …`） | 评审会话失败：评审 agent 未注册 / 节点离线 / 模型超时 / 回复没有 `DONE` 行 | `curl $OPENCODER_SERVER_URL/api/agents` 应含 `cg-repo-review`；看服务端日志 `review replaced by an unverified placeholder`；增大 `CG_DOC_TIMEOUT_SECS` 后重跑 |
| `review_warnings` / 日志出现 `completion edge(s) not added` | 报告里的边缺 `evidence` 或 `from` 不是索引里的 function / method / closure `qual_path` | 属提示词约束未被执行；补全边不入图，报告本身仍有效 |
| 工具返回 404 `no AST baseline is persisted…` | 仓库还没跑过 agent 模式（或迁移前的旧基线被清） | 跑一次生成任务；`GET /api/features/{repo_id}/ast-baseline` 应 200 |
| `<feature_root>/staging/` 有残留 | 进程被杀（正常结束会删） | 确认无任务运行后手工删除 |

## 15. 已知限制与「bundle 文本 vs 实现」差异

- `references/layout.md` 示例写扁平目录 `crates__cg-core`；实现为 `modules/crates/cg-core/`，模块 >10 时落在 `modules/gNN/<name>/`。
- 文档会话不再调用 `finalize_artifacts`（`how.md` 第 6 步明示它仅保留给编排器）：它校验整棵树，单文档会话里必然 `invalid_tree`（`missing_required`）；编排器在六个会话结束后补齐 `index.md` 并 finalize 一次。
- `call_chains` 先截断再计数：`total == returned`、`truncated` 恒为 false；`repo_overview.edge_total` 以 5000 封顶（`edge_cap`）。
- `chain.json.truncated` 在模块符号数 > 入口点数时几乎恒为 true，参考价值有限。
- `list_symbols` 非法 `kind`、`read_file` 未索引路径返回 500 `internal` 而非 400 / 404。
- 令牌只存内存：cg-server 多实例或重启即失效；6 + N 个会话全部串行，最坏 (6 + N) × `CG_DOC_TIMEOUT_SECS`。
- 控制面注册只会新增 / 覆盖 bundle 内文件并移除同类别内多余文件；`memory` 不受控，agent 的长期记忆需人工清理。
- `write_review_report` 的 `invalid_report`（路径 / 内容不合约）经 `tools::status_for` 映射到 **400**（与 `bad_request` 同档），body 仍是 `{error, code:"invalid_report", hint}`；skill `repo-understanding-review/references/tools.md` 的错误表仍把它的 HTTP 状态写成「–」（没给状态码），以本文为准。
- production skill `references/tools.md` 的 `forbidden` 说明只写「路径逃出 `docs/<feature>/` 或不安全组件」，没提评审命名空间；实现里 production 写工具写 `review/…` / `review.json` / `review.json/…` 同样 403（§7）。
- 报告长度上限（512 / 2048）按 UTF-8 **字节**计，skill `references/report.md` 只说「字符」；`confidence` 代码是闭区间 0..=1，report.md 写 `0..1`。
- `review_warnings` 与 `reviewed` 现在同时出现在 CLI `DocResult` 与 WS `doc_done`（纯新增字段；pipeline 恒为 0 / `[]`），前端可直接展示评审结果；逐模块 `verdict` / `missing` 仍只有 `GET /api/features/{repo_id}/review` 有。`GET /api/config` 的 `docs` 段依旧没有 `mode` / `review_cap`，前端无法从配置得知评审上限。
- 补全边入图时 `line` 一律为 null（`persist::new_edge`），`/api/symbols/{id}` 的 `line` 对 `review` 边没有意义；`evidence` 里带 `<path>:<line> (<from>)`。
- `GET /api/features/{repo_id}/dynamic-facts?source=ast|review|agent|llm` 四个来源都可查询：`ast`（AST 基线动态边）与 `review`（评审事实）有写入方；`agent` / `llm` 被接受但当前没有写入方，恒为 `[]`（来源为空是 200 `[]`，不是 404）。
- 所有带 `limit` / `max_bytes` 参数的工具对非整数值静默忽略（取默认值）而不是 400；`read_artifact.max_bytes` 下限被夹到 256，≤256 字节的文件永远不会 `truncated`。
