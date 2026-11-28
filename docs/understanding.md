# 仓库理解（Repo Understanding）

code-grapher 把已索引仓库的代码图谱（DB + 本地 checkout 的少量事实）变成一组可评审的中文文档，镜像到 feature MR 草稿分支
`mr/<功能名>`（文件在 `docs/<功能名>/`，模型见 `docs/feature-versions.md`），**绝不 approve**——稳定态只能经人工评审合并。
本文是流程、组件与运维的总览；逐端点契约见 `docs/api.md`，opencode 控制面契约见 `docs/opencode-server.md`，
机器可读 schema 见 `docs/schemas/`（`tools.json` / `chain.json` / `index.json`）。

入口（三者共用同一套编排，单飞：同一 feature 分区同时只跑一个任务）：
- Web「生成文档」→ `POST /api/features/{repo_id}/generate`（立即返回，进度只走 WS）
- CLI：`cg-cli understand [--repo SEL] [--server URL]`（本地模式直接跑；`--server` 等价于 POST 上面的端点）
- 定时：`CG_DOC_INTERVAL_SECS>0` 时服务端对内容指纹有变化的 `ready` 仓库自动重跑

前置条件：按 `feature_repo_id` 寻址（仓库没有 `git_url` 身份时该值为 null，前端无法触发）；`status != ready` → 409，未登记的 id → 404。

## 1. 两种模式（`CG_UNDERSTANDING_MODE`）

| | `agent`（默认） | `pipeline`（回退） |
|---|---|---|
| 事实来源 | agent 经 HTTP 工具网关按需查询（§6） | Rust 一次性构建有界 digest（`digest.rs`，上限 `digest::caps`） |
| LLM 会话 | 6 个；agent 固定 `cg-repo-understanding`，挂 skill `repo-understanding` | 6 个；`CG_LLM_SESSION_KIND`（默认 `agent`）/ `CG_LLM_AGENT`（默认 `plan`） |
| 写路径 | agent 写会话暂存区 → `finalize_artifacts` 校验整棵树 → `cg-feature draft` | Rust 直接 `cg-feature draft` |
| 进度 | `register → prepare → generate×6 → write`，`total=9` | `digest → generate×6 → write`，`total=7` |
| 模块文档 | `modules/<模块目录>/index.md` + 确定性 `chain.json`（≤50 模块，§8） | 单文件 `modules.md` + 确定性 `index.json` |
| 单文档失败 | 确定性占位页 + `doc_done.warnings` | 确定性占位页（只记日志） |
| 额外依赖 | cg-server（或 `cg-cli` 的临时回环网关）提供工具网关 | 无 |

非法取值：记 warn 并按 `agent` 运行。agent 模式拿不到网关端点时直接失败（`agent mode needs the tool gateway…`）。

## 2. agent 模式流程（`crates/cg-analyzer/src/understanding/run.rs`）

```
register ──► prepare ──► generate ×6 ──► write ──► DocResult
 (控制面)    (令牌+暂存区+chain.json)  (每文档 1 会话, 失败→占位)  (校验+镜像+清理)
```

| stage | done/total | 动作 | 失败后果 |
|---|---|---|---|
| `queued` | 0/0 | `doc_jobs::claim` 认领单飞槽位；随后 `tools::endpoint` 签发令牌（§6） | — |
| `register` | 0/9 | `agent::register`：控制面幂等同步 agent + prompts/skills/tools（§4） | 任务失败 → `doc_failed` |
| `prepare` | 1/9 | 解析 `feature_repo_id`（无 git_url → 失败）；清空 `<feature_root>/staging/<repo_id>/<session>/`；对 `list_modules(50)` 返回的每个模块执行 `ensure_module_chain`，链路目录 = `suggested_path` 去掉 `.md`（如 `modules/crates/cg-core`），模块文档路径 = `<链路目录>/index.md`；模块无已索引文件 → 跳过并 warn | 任务失败 → `doc_failed` |
| `generate` | 2…7/9 | 按 `validate::REQUIRED_DOCS` 顺序：`overview.md`、`architecture.md`、`modules/index.md`、`symbols.md`、`call-graph.md`、`glossary.md`，各一个 LLM 会话（§5、§9） | 单文档失败 → 占位页 + warning，不中断 |
| `write` | 9/9 | `ensure_missing_indexes`（补齐缺失的目录 `index.md`）→ `finalize_artifacts`（§7 校验 + `cg-feature::ops::draft`）→ 读取暂存清单 → 删除暂存目录 | `invalid_tree` / draft 失败 → `doc_failed` |

任务结束（成功或失败）由 `doc_jobs::spawn` 吊销令牌；pipeline 模式从不调用网关，但同样吊销以保持存储为空。

## 3. 组件职责

| 位置 | 职责 |
|---|---|
| `cg-analyzer/src/understanding/mod.rs` | `Mode` / `DocConfig`（环境变量解析）、`DocProgress` / `DocResult` / `ToolEndpoint`、按模式分发 |
| `run.rs` | agent 模式编排（§2）、回退判定 |
| `agent.rs` | bundle（`include_str!` 自 `.opencode/`）、控制面幂等注册（§4）、单文档会话（§9） |
| `tasks.rs` | 六个任务的标题 / 简报 / 可用工具 / 回退规格、任务提示词模板、`DONE` / `BLOCKED` 解析（§5） |
| `tools/mod.rs` | 令牌存储、请求路由、`manifest()`、暂存区路径 |
| `tools/graph.rs` / `tools/artifact.rs` | 图谱查询工具；产物写入、`chain.json` / `index.md`、校验与镜像 |
| `chain.rs` / `layout.rs` / `validate.rs` | `chain.json` 构建；模块名、建议路径、`index.md` 渲染、超长拆分；文档树校验 |
| `digest.rs` / `render.rs` / `prompts.rs` / `pipeline.rs` | pipeline 模式；`prompts::fallback` 同时是 agent 模式的占位页 |
| `cg-server/src/tools.rs` | HTTP 网关 `/api/tools`、令牌签发 / 吊销、`CG_TOOLS_PUBLIC_URL`、`cg-cli` 用的临时回环网关 |
| `cg-server/src/doc_jobs.rs` | 单飞、进度快照、WS 事件、定时刷新 |
| `cg-cli` | `understand`、`agent-register`（§11） |
| `.opencode/agents/cg-repo-understanding/*.md`、`.opencode/skills/repo-understanding/**` | 注册到控制面的 agent / skill 文本（改后需重新编译） |
| `deploy/opencode/agent.json`、`scripts/register-agent.sh` | bundle 快照（`tests/agent_bundle.rs` 比对一致性）；注册脚本 |

## 4. agent / skill 注册（控制面幂等同步，`agent.rs`）

| 类别 | 控制面路径 | 来源 |
|---|---|---|
| prompts | `soul.md`（角色）、`how.md`（流程）、`output.md`（写作规范） | `.opencode/agents/cg-repo-understanding/` |
| skills | `repo-understanding/SKILL.md`、`repo-understanding/references/{tools,layout,chain}.md` | `.opencode/skills/repo-understanding/` |
| tools | `manifest.json`（= `tools::manifest()`）、`README.md`（网关用法说明） | 代码生成；仅是文档，控制面没有可执行工具 |

每次任务开始都执行 `agent::register`（控制面不能删除 agent，所以靠幂等同步）：
1. `GET /api/agents` 里没有 `cg-repo-understanding` → `POST /api/agents {name}`；409 视为已存在。
2. 对 `prompts` / `skills` / `tools` 各自：`GET /api/agents/{agent}/resources/{cat}` → 解 base64 → 与 bundle 按 `(path, content)` 集合比较；
   仅在有差异时 `PUT {baseline, files:[{path, content_b64, mode:384}], removed:[不再存在的路径]}`；409（baseline 过期）→ 重读重试，最多 3 次。
3. 返回 `Registration {agent, created, resources:{cat: updated|unchanged}, attempts}`。`memory` 类别从不触碰。

文本经 `include_str!` 嵌入二进制：修改 `.opencode/**` 后必须重新编译 cg-server / cg-cli，并同步更新 `deploy/opencode/agent.json` 快照。
手动注册（不触发生成；在打开数据库和处理 `--server` 之前执行，有无 `--server` 行为一致）：

```sh
cargo run -p cg-cli -- agent-register          # 注册并打印 Registration JSON；需 OPENCODER_SERVER_URL / OPENCODER_API_KEY
cargo run -p cg-cli -- agent-register --print  # 离线：只打印 bundle JSON（schema code-grapher/understanding/agent/1）
scripts/register-agent.sh [--print]            # 同上；CG_RELEASE=1 用 release 构建；缺环境变量 exit 77；注册后列出控制面 agent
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

- 端点：`POST /api/tools/{name}`（Bearer 会话令牌）、`GET /api/tools/manifest`（公开）。工具、参数、上限与错误码表见 `docs/api.md`「Repo understanding 工具网关」，参数 JSON Schema 见 `docs/schemas/tools.json`。
- 令牌：64 位 hex，只存 cg-server 内存（`TokenStore`），绑定 `{repo_id, feature, session}`；任务结束即吊销 ⇒ 任务跑完后、服务重启后、打到另一台 cg-server 实例都会 401。
- `session` = `<毫秒 hex>-<16 hex>`，同时是暂存目录名：`<feature_root>/staging/<feature_repo_id>/<session>/docs/<feature>/…`（`staging` 不是 64 位 hex 的 repo_id，feature API 永远读不到）。
- 网关地址写进 `TOOLS:` 行：`CG_TOOLS_PUBLIC_URL`（去首尾空白与尾部 `/`；为空取默认）否则 `http://127.0.0.1:<cfg.port>`；`cg-cli understand` 本地 agent 模式为 `http://127.0.0.1:<临时端口>`（见 §13）。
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
└── modules/
    ├── index.md                  ← 模块目录页；模块 >10 时条目指向 gNN/ 分组目录
    ├── crates/cg-core/index.md   ← 模块文档（模块名 = 模块名规则，含 '/'）
    ├── crates/cg-core/chain.json ← 只能由 ensure_module_chain 生成
    └── g00/<module>/index.md     ← 模块 >10 时的建议路径 modules/gNN/<name>.md
```

- 模块名规则（`layout::module_of`）：`crates/<b>/…` → `crates/<b>`；`web/src|public/…` → `web/<b>`；否则路径第一段。中间目录（如 `modules/crates/`）也需 `index.md`，`ensure_missing_indexes` 会兜底补齐。
- `index.md` 渲染：`# <目录名>`、`- [返回上级](../index.md)`、`本目录共 N 个对象（上限 10）。`、`- [title](href) — summary`，超出部分追加提示「还有 K 个对象未列出…」。
- 路径相对 `docs/<feature>/`（可带该前缀）；任何 `.md` ≤400 行；单个产物 ≤256 KiB；`split_markdown` 在 ≥100 行后的最后一个 H2 → H3 → 空行处切，分片命名 `<name>-2.md`、`-3.md`…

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
| `flows` | 模块内符号发出的调用边按 `(from qual_path, to, kind)` 聚合；被调方不是本模块符号时（含同仓库其他模块与未解析边）`to` = `(external) <callee_name>`；按 `count` 降序 | 50 |
| `external` | 模块外（含未解析）被调方 `callee_name`，去重排序 | 20 |
| `truncated` | 符号数 > 入口点数，或边数 > flows 数，或 external > 20，或 layers > 8 | — |

## 9. 每文档 LLM 会话（`agent::run_document` → `OpencodeClient::complete_with_skill`）

`POST /api/sessions`（title `doc:<path>`，`kind` / `model` 取自 `CG_LLM_SESSION_KIND` / `CG_LLM_MODEL`，`agent` 固定 `cg-repo-understanding`）→
`POST /api/sessions/{id}/skill {skill:"repo-understanding"}`（失败只 warn，会话仍带 agent 系统提示）→ `POST …/prompt` → 每 800 ms 轮询 `…/messages`
直到出现新的 assistant 文本且 `draining!=true`，超时 `CG_DOC_TIMEOUT_SECS`（默认 900 s）→ `DELETE /api/sessions/{id}`。六个会话**串行**。

## 10. 进度与结果

- `DocProgress`：`{stage, doc, done, total, message}`，原样进 WS `doc_progress` 与 `GET /api/features/{repo_id}/generate` 的 `status`；`message` 可直接展示。
- `DocResult`（CLI `understand` 的 stdout JSON；服务端只把其中一部分放进 `doc_done`）：
  `feature`、`outcome`（`draft|noop`）、`commit`（noop 为 null）、`files`（agent 模式 = 镜像的暂存文件数，含 `index.md` / `chain.json`；pipeline = 7）、`model`、`duration_ms`、
  `generated`（agent 模式 = 全部 `docs/<feature>/…` 路径；pipeline = 六个文档相对路径）、`mode`、`agent`（pipeline 为 null）、`warnings`。
- WS：`doc_progress` → `doc_done`（含 `mode` / `agent` / `warnings`）| `doc_failed`；旧服务端不发 `register` / `prepare`。

## 11. CLI

| 命令 | 行为 |
|---|---|
| `cg-cli understand [--repo SEL]` | 本地：进度到 stderr `[done/total] stage message`，stdout 为 `DocResult` JSON；pipeline 直接跑，agent 模式在 `127.0.0.1:<临时端口>` 起只含 `/api/tools` 的回环网关，结束后吊销令牌并关闭 |
| `cg-cli understand --server URL` | 解析仓库后 `POST /api/features/{feature}/generate`，打印 `{repo_id, ok, started, running}` |
| `cg-cli agent-register [--print]` | 见 §4 |

## 12. 环境变量（凭证只走环境变量，代码零硬编码）

| 变量 | 范围 | 默认 | 说明 |
|---|---|---|---|
| `CG_UNDERSTANDING_MODE` | server + CLI | `agent` | `agent` / `pipeline`；非法 → warn + `agent` |
| `CG_DOC_FEATURE_NAME` | server + CLI | `仓库理解` | MR 名兼 `docs/<名>/` 命名空间，须满足 MR 名规则 |
| `CG_DOC_TIMEOUT_SECS` | server + CLI | `900` | 单文档会话超时，夹到 60..3600 |
| `CG_DOC_INTERVAL_SECS` | server | 关闭 | 定时刷新周期（秒），上限 86400；仅 `ready` 且有 `git_url` 的仓库，按索引内容指纹变化触发 |
| `CG_TOOLS_PUBLIC_URL` | server | `http://127.0.0.1:<port>` | 写入 `TOOLS:` 行的网关基地址（§13） |
| `CODE_GRAPHER_DATA_DIR` | server + CLI | `$XDG_DATA_HOME/code-grapher` | feature root；暂存区在其 `staging/` 下 |
| `OPENCODER_SERVER_URL` / `OPENCODER_API_KEY` | server + CLI | — | 控制面地址与 Bearer；`agent-register` 只需这两个 |
| `CG_LLM_MODEL` | server + CLI | 无 | 文档会话模型覆盖（两种模式都生效） |
| `CG_LLM_SESSION_KIND` / `CG_LLM_AGENT` | server + CLI | `agent` / `plan` | `kind` 两种模式都生效；`agent` 名在 agent 模式被固定覆盖，`CG_LLM_AGENT` 只影响 pipeline 模式与隐藏调用分析 |

## 13. 运维手册

**首次部署 / 升级**
1. 重新编译（`.opencode/**` 是 `include_str!`），部署 cg-server。
2. `scripts/register-agent.sh` 注册（或等第一次生成时自动注册）；`curl -s $OPENCODER_SERVER_URL/api/agents -H "Authorization: Bearer …"` 应含 `cg-repo-understanding`。
3. `curl -s http://<cg-server>/api/tools/manifest` 应返回 10 个工具与 `endpoint`。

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
| `doc_failed: register the repo-understanding agent…` | 控制面不可达 / 401 / 资源类别持续 409 | 核对 `OPENCODER_SERVER_URL` / `OPENCODER_API_KEY`；手工 `agent-register` 看完整错误 |
| 工具调用 401 `unauthorized` | 未带令牌、令牌已吊销、打到另一台 cg-server | 确认 agent 用的 `TOOLS:` 地址就是签发令牌的实例；任务结束后令牌失效属正常 |
| 403 `forbidden` | 路径带 `docs/<其他功能>/` 前缀、`..`、绝对路径 | 路径相对 `docs/<feature>/` |
| 404 `not_found`（repo not found for this session） | 仓库 git_url 身份在任务期间被改 | 重跑任务 |
| 422 `invalid_tree` | 缺必需文档 / 目录 `index.md`、>400 行、>10 对象、`chain.json` 不合法 | 按 `error` 的 `path: message` 列表对照 §7 修 |
| 500 `internal` | DB / 文件系统错误；`read_file` 路径未索引；`list_symbols` 的 `kind` 非法 | 以 `list_modules` / `list_symbols` 返回值为准改参数 |
| `doc_done` 带多条 `agent fallback (session error…)` | 模型超时、节点不在线 | 增大 `CG_DOC_TIMEOUT_SECS`，检查 opencode 节点，重跑 |
| `<feature_root>/staging/` 有残留 | 进程被杀（正常结束会删） | 确认无任务运行后手工删除 |

## 14. 已知限制与「bundle 文本 vs 实现」差异

- skill `references/chain.md` 与 `call-graph` 任务简报把 `flows` 写成 `{entry, steps, depth}`、`stats` 写成 `{files, symbols, edges}`、layers 按嵌套深度；实现（§8）是 `flows:{from,to,kind,count}`、六字段 `stats`、layers = 模块下一级子目录。以 `docs/schemas/chain.json` 为准。
- `references/layout.md` 示例写扁平目录 `crates__cg-core`；实现为 `modules/crates/cg-core/`，模块 >10 时落在 `modules/gNN/<name>/`。
- `how.md` 要求每份文档写完就 `finalize_artifacts`，但它校验整棵树：前几份文档阶段必然 `invalid_tree`（`missing_required`），且会把半成品先镜像到 `mr/<feature>`（Rust 收尾再 finalize 覆盖）。属已知噪音，不影响最终结果。
- `call_chains` 先截断再计数：`total == returned`、`truncated` 恒为 false；`repo_overview.edge_total` 以 5000 封顶（`edge_cap`）。
- `chain.json.truncated` 在模块符号数 > 入口点数时几乎恒为 true，参考价值有限。
- `list_symbols` 非法 `kind`、`read_file` 未索引路径返回 500 `internal` 而非 400 / 404。
- 令牌只存内存：cg-server 多实例或重启即失效；六个会话串行，最坏 6 × `CG_DOC_TIMEOUT_SECS`。
- 控制面注册只会新增 / 覆盖 bundle 内文件并移除同类别内多余文件；`memory` 不受控，agent 的长期记忆需人工清理。
