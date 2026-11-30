# code-grapher REST API 契约

前端（web/）与 CLI（--server 模式）共同消费。所有响应为 JSON。

## 通用类型
- SymbolKind: `function | method | closure | struct | enum | trait | type | const | static | macro | impl | mod`
- EdgeKind: `direct_fn | dynamic_method | callback | fn_ptr | macro`
- EdgeSource: `ast | llm | review`（`review` = 仓库理解评审阶段确认、带 evidence 的补全边，见下文 Features / 工具网关）
- AST 边的 `confidence` / `evidence`（`EdgeRow` 原样返回；细节见 `docs/understanding.md` §10）：`direct_fn` 为 `1.0` 且 evidence 为 null；`macro` 为 `1.0` + `macro invocation at line <n>`；`dynamic_method` 为 `1.0` + `receiver: <expr>`（空白折叠，整串 ≤160 字符）；实参回调为 `callback`——闭包字面量实参 `0.65` + `closure passed as call argument; calls <callee>`，裸标识符 / `&ident` 实参 `0.4` + `identifier passed as call argument`
- TaskStatus: `pending | running | done | failed`

## Repos
- `GET /api/repos` → `{repos:[Repo]}`，Repo 含 `stats:{files,symbols,edges,pending_tasks}` 与 `status`
- `POST /api/repos` 两种模式，**注册即自动触发全量索引**（索引完成自动入队 LLM 理解任务）：
  - url 模式（主路径）body `{url, name?}`：校验并归一化 url（`canonical_git_url`）→ 查重（同一 canonical url 已注册返回 409 + `{error, repo}`）→ 插入 `status:'cloning'` 行并**立即返回** → 后台 `git clone` 到 `clones_root`（`CG_REPOS_DIR` 覆盖，默认 `./repos`；克隆禁用终端交互，私有仓库凭证走服务器 git 环境）→ 成功置 `ready`、WS 推 `clone_done`、启动 watcher 并自动索引；失败置 `failed`（`error` 带原因）、WS 推 `clone_failed`。克隆目录名 `净化名-fnv1a16(url)` 防穿越/防冲突。服务重启时中断的 cloning 行置 `failed`
  - path 模式（兼容）body `{path, name?, git_url?}`：注册本地已存在 checkout，upsert 后同样自动索引。`git_url` 可选；留空时自动读取本地 checkout 的 origin remote（`git remote get-url origin`，纯本地、不联网）并归一化为 canonical 身份（识别不到则存 null）；显式填写会校验并归一化，非法 → 400 `{error:"invalid git_url: …"}`。入库的始终是归一化 URL（userinfo 凭证被剥离），与 url 模式一致
  - path 模式**不做** canonical 查重（与 url 模式/PATCH 不同）：同一仓库的多个本地 checkout 可分别登记并共享同一 feature 分区，属预期；重复登记同一路径为 upsert，`git_url` 留空且识别不到 origin 时**保留**已有身份（`COALESCE`），只有 `PATCH` 显式清空才会置 null
  - 服务启动时会自愈 Git URL 身份（幂等）：为**无 `git_url` 的 `ready` 本地仓库**自动回填 origin remote；旧行的原始拼写（如 `https://github.com/o/r.git`）归一化为 canonical，保证 `get_by_git_url` 查重看到同一身份。canonical 身份已被其他仓库占用的行跳过（避免两行共享同一 feature 分区），无法解析的旧值原样保留。无需重新登记即可获得 `feature_repo_id`
- Repo 新增 `status: cloning|ready|failed` 与 `error`（failed 时的原因）
- **failed 重试**：对 `failed` 仓库重发同一 URL = 重置为 `cloning` 并重新克隆（响应含 `retried:true`）；`cloning`/`ready` 状态仍返回 409
- **克隆超时**：`CG_CLONE_TIMEOUT` 环境变量（秒，默认 `1800`，`0` 或非法值 = 不限）；超时置 `failed`（error 带原因）并清理半克隆目录
- **单实例假设（Repos）**：多实例共享同一 DB 时，B 实例启动会把 A 实例进行中的 `cloning` 行误置 `failed`（与 Features 段"每分区单写者"声明一致，生产请保持 cg-server 单实例）
- `DELETE /api/repos/{id}` → `{ok:true}`（`cloning` 克隆中或正在索引时返回 409；不存在返回 404）。删除成功会停止该仓库的 watcher（本进程内的监听句柄一并移除）；本期仍不删除 `clones_root` 下的克隆目录
- `POST /api/repos/{id}/index` body `{full?:bool}` → `{ok:true}`（已有索引在跑时为 `{run_id:null,already_running:true}`，此处 `null` 仅表示未新建 run）；`status=cloning` 时返回 409；进度走 WS
- **索引单飞**：同一仓库同一时刻只允许一个索引任务（API 与 watcher 共享 per-repo 锁）。API 冲突时直接返回 `already_running`；watcher 事件不丢弃，排队等当前 run 结束后以 `trigger=watch` 执行，保证变更不丢、图谱不并发写
- `POST /api/repos/{id}/analyze` → `{enqueued:N}`（为全部函数入队 hidden_calls 任务）
- `GET /api/repos/{id}` → `{repo, last_run, stats, feature_repo_id}`
- `PATCH /api/repos/{id}` body `{git_url?, auto_detect?}` → `{repo, feature_repo_id, detected}`：补填/修改仓库 Git URL 身份（web 仓库切换器「Git URL」按钮）。按序判定：
  - `auto_detect:true` → 从 `repo.path` 的本地 checkout 识别 origin remote 并归一化，`detected:true`；识别不到 → 400 `{error:"未能从本地 checkout 识别 origin remote，请手动填写 Git URL"}`
  - 否则 `git_url` 非空白 → 校验并归一化后写入（`detected:false`）；非法 → 400 `{error:"invalid git_url: …"}`
  - 否则 `git_url` 为 `""` 或 `null` → 清空身份（`git_url`/`feature_repo_id` 置 null，`detected:false`）
  - 两者都没带 → 400 `{error:"body must carry 'git_url' or 'auto_detect'"}`
  - 目标 canonical URL 已被**其他**仓库使用 → 409 `{error:"该 Git URL 已被仓库 <name> 使用", repo:<占用仓库>}`，本仓库不变；仓库不存在 → 404 `{error:"repo <id> not found"}`
  - 不触发索引，不影响 `status`；成功后响应 `repo` 为更新后的行
- Repo 响应均含计算字段 `feature_repo_id = sha256(canonical(git_url))`；`git_url` 缺失或非法时为 `null`（前端据此提示“该仓库未配置 Git URL，仓库理解不可用”并引导通过 `PATCH /api/repos/{id}` 补填 Git URL（可自动识别本地 checkout 的 origin）或改选 URL 注册的仓库）

## Features（仓库理解，MR 分支模型，git_url 身份）
`repo_id` 一律是 `sha256(canonical_git_url)`（64 位小写 hex），不是数据库自增 ID。每个 `repo_id` 在 feature-root 下是**一个独立 git 文档仓库**：`main` = 已合并稳定态，`mr/<功能名>` 分支 = 该功能的草稿（MR），`docs/<功能名>/` = 该 MR 的文件命名空间（任意 `.md`/`.json` 等文本树），`_changelog/` = 审批记录。MR 唯一 ID 即 `name`（中文可用；拒绝空格、`/`、`~^:?*[\\`、`..`、`.lock` 结尾、`_` 前缀保留名、控制字符，≤128 字节）。

- `GET /api/features/{repo_id}/mrs` → `{repo_id, mrs:[{name,state:'open'|'merged',tip,ahead,behind,author,updated_at,reviewer?,merge_commit?,merged_at?,changelog?}]}`（新到旧；分区不存在返回空列表）
- `GET /api/features/{repo_id}/tree?mr=NAME` → `{repo_id, mr, files:[{path,size,state:'draft'|'stable',render:'markdown'|'json'|'text'}]}`；`mr` 省略 = main；`draft` = 该文件相对 main 有差异；`mr` 不存在 404；分区不存在时自动初始化空存储并返回空树 200
- `GET /api/features/{repo_id}/blob?path=P&mr=NAME` → `{path,size,truncated,content,render}`；内容超 512KB 截断（`truncated:true`）；文件不存在 404；分区不存在时自动初始化空存储（同 tree）
- `PUT /api/features/{repo_id}/blob?path=P&mr=NAME` body `{content, author?, expected_tip?}` → `{repo_id,name,path,outcome:'draft'|'noop',commit,tip}`；把单个文件的编辑/新建提交到 `mr/<name>`（绝不写 main）；`path` 必须位于 `docs/<name>/`；内容相同为 noop；`expected_tip` 与分支 tip 不符 → 409；分支不存在 → 404；已合并分支同样可写：提交后分支离开 main，MR 重新变为 open
- `GET /api/features/{repo_id}/changelog` → `{repo_id, changelog:[{file,markdown}]}`（新到旧）
- `POST /api/features/{repo_id}/draft` body `{name, files:[{path,content}]}` → `{repo_id, outcome:'draft', commit} | {outcome:'noop'}`；把 `files` 镜像到 `mr/<name>` 分支并 commit（内容不变为 noop）；`path` 必须位于 `docs/<name>/` 之下；绝不 approve
- `POST /api/features/{repo_id}/generate`（内置仓库理解，无 body）→ `{repo_id, ok:true, started, running}`：**立即返回**、后台异步生成，进度只走 WS（`doc_progress` → `doc_done`/`doc_failed`）。模式由 `CG_UNDERSTANDING_MODE` 决定（`agent` 默认 / `pipeline` 回退），详见 `docs/understanding.md`：
  - `agent`（默认）：① `ast` 由当前索引生成并持久化 AST 基线（`repo_ast_baselines` 行，模块 ≤50；基线内的动态边以 `source=ast` 落 `repo_dynamic_facts`）→ ② `register` 在 opencoder 控制面幂等同步**两个**自定义 agent：`cg-repo-understanding`（skill `repo-understanding`，写文档）与 `cg-repo-review`（skill `repo-understanding-review`，评审）→ ③ `prepare` 签发仅本次任务有效的**两枚**会话令牌（production / review 角色，见下节「Repo understanding 工具网关」），建暂存区 `<feature_root>/staging/<repo_id>/<session>/docs/<feature>/`，并为 ≤50 个模块预生成确定性 `modules/<模块目录>/chain.json` → ④ `generate` 六份必需文档各跑一个 LLM 会话（`overview.md`、`architecture.md`、`modules/index.md`（连同各模块目录的 `index.md`）、`symbols.md`、`call-graph.md`、`glossary.md`），agent 只能经 `POST /api/tools/{name}` 读事实、写暂存区；会话失败/超时/`BLOCKED`/未落盘的文档改用确定性摘要占位并记入 `doc_done.warnings` → ⑤ `review` 对排名前 N 个模块各跑一个评审会话（N = `CG_REVIEW_MODULE_CAP`，默认 10，`0` = 跳过评审），评审 agent 用 `read_ast_baseline` / `read_artifact` 读基线与暂存文档，用 `write_review_report` 写 `review/<模块 slug>.json`（schema `docs/schemas/review-report.json`）；单个模块失败只写 `unverified` 占位报告 + 警告，不中断任务 → ⑥ `complete` 重新校验暂存报告、替换 `source=review` 的动态事实、把确认且带 evidence 的补全边以 `source=review` 写入图谱、生成 `review/index.md` + 根 `review.json`、upsert `repo_reviews`（失败 → `doc_failed`）→ ⑦ `write` 补齐缺失的目录 `index.md`、校验文档树（违规 → `doc_failed`）、经 `cg-feature::ops::draft` 把整棵暂存树（含 `review/`）镜像到 `mr/<功能名>`，最后删除暂存目录、吊销两枚令牌
  - `pipeline`（回退）：从代码图谱 DB + 本地 checkout 构建**有界**仓库摘要（digest）→ 逐份 LLM 一次性生成 `overview.md`/`architecture.md`/`modules.md`/`symbols.md`/`call-graph.md`/`glossary.md` → 追加确定性 `index.json`（不走 LLM）→ 镜像到 `mr/<功能名>`
  - 两种模式都**绝不 approve**（稳定态仍只能经人工评审合并）。错误码：`repo_id` 非 64 位小写 hex → 400；未登记的 feature id → 404；`status != ready`（cloning/failed）→ 409。**单飞**：同一 feature 分区同时只跑一个任务，已在跑则不新建，返回 `{started:false, running:true}`。功能名/单文档超时/模型覆盖见 `CG_DOC_FEATURE_NAME`、`CG_DOC_TIMEOUT_SECS`、`CG_LLM_MODEL`，评审模块上限见 `CG_REVIEW_MODULE_CAP`（仅 agent 模式，默认 10）；LLM 会话参数（客户端侧，默认 `agent`/`plan`）见 `CG_LLM_SESSION_KIND` / `CG_LLM_AGENT`（agent 模式的文档会话固定用自定义 agent，`CG_LLM_AGENT` 只影响 pipeline 模式与隐藏调用分析）；网关对外地址见 `CG_TOOLS_PUBLIC_URL`；`CG_DOC_INTERVAL_SECS>0` 时服务端还会对内容指纹变化的 ready 仓库自动重跑（同样发 WS 事件）
- `GET /api/features/{repo_id}/generate` → `{repo_id, status:{running, stage, doc, done, total, message, last_outcome, last_error, updated_at}}`：当前/最近一次任务快照；`stage` ∈ `queued|ast|register|prepare|digest|generate|review|complete|write`（`ast`/`register`/`prepare`/`review`/`complete` 仅 agent 模式，`digest` 仅 pipeline 模式；旧服务端不发 `ast`/`review`/`complete`），`doc` 为正在处理的文件（`generate` = 文档路径，`review` = `review/<slug>.json`，其余阶段为空串），`done/total`：agent 模式 `total=11+N`（ast、register、prepare 各计 1，六份文档，N 个评审会话，complete、write；N = 本次评审模块数 ≤ `CG_REVIEW_MODULE_CAP`，cap 为 0 时 `total=11`），pipeline 模式 `total=7`（六份文档 + `index.json`），`updated_at` 为毫秒时间戳；从未生成过时为默认空值（`running:false`、`done=total=0`、`stage:""`）。`repo_id` 非法 → 400
- `GET /api/features/{repo_id}/ast-baseline` → `{repo_id, baseline:{id, repo_id, index_run_id, fingerprint, baseline_json, module_count, symbol_count, edge_count, built_at}}`：最近一次仓库理解任务持久化的 AST 基线行（每仓库至多一行；`baseline_json` 是**字符串**，解析后符合 `docs/schemas/ast-baseline.json`）。首次运行前 → 404 `{error:"no ast baseline for this repo; run the understanding job first"}`
- `GET /api/features/{repo_id}/review` → `{repo_id, review:{id, repo_id, session, modules_reviewed, confirmed, incorrect, unverified, dynamic_facts, edges_added, report_json, created_at}}`：最近一次评审汇总行（`report_json` 是字符串，解析后符合 `docs/schemas/review-summary.json`；`session` 为该次生成任务的会话 id）。评审被跳过（cap=0）或首次运行前 → 404 `{error:"no review for this repo; run the understanding job first"}`
- `GET /api/features/{repo_id}/dynamic-facts?source=ast|review|agent|llm` → **裸数组** `DynamicFactRow[]`（响应体就是 JSON 数组，没有 `{facts:[…]}` 之类的包装；按 `id` 升序 = 旧→新）。行形如 `{id, repo_id, source, kind, subject, object, detail, confidence, evidence, module, created_at}`；`source=ast` 是 `ast` 阶段落库的 AST 基线动态边（可正常查到），`review` 是评审报告里的 `dynamic_facts`；`agent` / `llm` 同样被接受，但当前没有写入方、恒为 `[]`。`source` 去首尾空白、ASCII 大小写不敏感（`" AST "` → `ast`）；缺失 / 空串 → 400 `{error:"query parameter 'source' is required; expected one of: ast | review | agent | llm"}`，未知 → 400 `{error:"unknown source \"X\"; expected one of: ast | review | agent | llm"}`。仓库存在但该来源尚无事实 → **200 `[]`（不是 404）**；404 只来自 `repo_id` 合法但无仓库携带该 feature id
- 以上三个端点与 `/generate` 使用同一套 `repo_id` 校验（非 64 位小写 hex → 400 `repo_id must be 64 lowercase hex characters`；无仓库携带该 feature id → 404 `repo not found for feature id`），错误体**只有** `{error}`（无 `code`/`hint`）
- `GET /api/features/{repo_id}/{feature_name}/diff` → `{repo_id,name,diff}`（`git diff main...mr/<name>` 的 unified diff；已合并为空串）
- `GET /api/features/{repo_id}/{feature_name}/commits` → `{repo_id,name,commits:[{hash,author,timestamp,subject}]}`（旧→新；open = `main..branch`，merged = 该 merge 带入的分支侧提交）
- `POST /api/features/{repo_id}/{feature_name}/approve` body `{reviewer, note?, expected_tip?}` → `{repo_id, ok:true, merge_commit, mr_commit, changelog}`；执行 `git merge --no-ff mr/<name>` 进 main（reviewer 为 merge 作者）+ 追加 `_changelog/YYYY-MM-DD-<name>-<hash6>.md`；`expected_tip` 与分支 tip 不符或已合并返回 409；冲突时 400（提示先刷新 draft）

写路径（draft/approve）由 cg-feature 内部 `flock(<repo_id>/.lock)` 串行化；约定**每个分区仅一个写者**（即 cg-server 单实例）。读路径只走 git refs（`ls-tree`/`show`），无需锁、永不读到半写状态。
- 非持久化输入错误 → 400，`error` 为完整错误链 `外层: 原因`（如 `run git init: No such file or directory (os error 2)` 表示运行环境缺 `git`，见 docs/feature-versions.md）

## Repo understanding 工具网关（`/api/tools`）
仓库理解 **agent 模式**的数据通道：LLM agent（运行在 opencoder 节点上、没有仓库文件权限）只能通过这组端点读代码图谱、把文档写进本次任务的暂存区。机器可读清单：`docs/schemas/tools.json`（两角色工具的并集，含每个工具的参数 JSON Schema、所属角色与错误对象）；流程与运维见 `docs/understanding.md`。网关按**角色**分权：文档 agent（`production`）与评审 agent（`review`）各持一枚令牌，只能调用各自清单内的工具（见下表）。

- 鉴权：`Authorization: Bearer <session token>`。令牌由 cg-server 在每次生成任务开始时随机签发（64 位 hex，仅存内存），绑定 `{repo_id(feature_repo_id), feature, session, role}`；每个 agent 模式任务签发**两枚**：`production` 令牌写进文档 agent 的提示词，`review` 令牌写进评审 agent 的提示词，任务结束（成功或失败）一并吊销 ⇒ 任务跑完后、服务重启后、或打到另一台 cg-server 实例上都会 401。令牌只能调用其角色清单内的工具：production = `repo_overview`、`list_modules`、`list_symbols`、`call_chains`、`read_file`、`ensure_module_chain`、`ensure_index_md`、`write_artifact`、`split_markdown`、`finalize_artifacts`；review = 前 5 个只读工具 + `read_ast_baseline`、`read_artifact`、`write_review_report`。跨角色调用 → 403 `forbidden`（`error: tool "<name>" is not available to the <role> role`，`hint: use the session token issued for this run`）。`GET /api/tools/manifest` **公开**（无鉴权）：`tools::manifest()`（= production 角色清单，**不含** 3 个评审专用工具）+ `ok:true` + `endpoint:{method:"POST", path:"/api/tools/{name}", auth:"Authorization: Bearer <session token>"}`。网关地址写进每个任务提示词的 `TOOLS:` 行：`CG_TOOLS_PUBLIC_URL`（默认 `http://127.0.0.1:<port>`；`cg-cli understand` 本地模式为 `127.0.0.1:<临时端口>`）
- 调用：`POST /api/tools/{name}`，body 为 JSON 对象（参数）；空 body / `null` = 无参数；非对象（数组、字符串、非法 JSON）→ 400 `bad_request`。未知 `{name}` → 400 `bad_request`。字符串参数（`module`/`file`/`kind`/`q`/`symbol`/`path`/`content`…）传了非字符串 → 400 `bad_request`，必填字符串缺失/空白 → 400；数值参数 `limit`/`max_bytes` 不是无符号整数 → 忽略并取默认值（再夹到各工具上限）；布尔参数 `detail` 非布尔 → 视为 false；`write_review_report` 的 `report` 可为 JSON 对象或 JSON 字符串（或改用 `content` 传 JSON 文本），两者都缺 → 400 `report is required`；未知**顶层**参数键被忽略（`report` 对象内的未知字段 → `invalid_report`）
- 成功 → 200 + 工具各自的结果对象；失败 → 对应 HTTP 状态 + `{error, code, hint}`（`hint` 是给 agent 的下一步建议；`invalid_tree` 的 `error` 把全部违规拼成 `path: message; …`）

| code | HTTP | 含义 / 处置 |
|---|---|---|
| `bad_request` | 400 | 缺少/非法参数、body 不是对象、工具名未知；`read_ast_baseline` 的 `module` 非字符串（`module must be a string`）；`read_artifact` 的路径指向目录（`"<rel>" is not a file`）；`write_review_report` 缺 `report`/`content`（`report is required`）或 `module` 无法转成文件名；按 `hint` 改参数 |
| `unauthorized` | 401 | 缺 Bearer 头，或令牌未知/已吊销（任务已结束、服务重启、打错实例） |
| `forbidden` | 403 | 路径逃出 `docs/<feature>/`、绝对路径、`.`/`..`/空组件、`dir` 不安全；`read_artifact` 路径逃出暂存区；**跨角色调用**（令牌所属角色清单外的工具，如 production 令牌调 `write_review_report`）；**production 写工具写评审命名空间**：`write_artifact` / `split_markdown` / `ensure_module_chain` / `ensure_index_md` 的目标路径归一化后首段为 `review`（裸 `review` 或 `review/…`）、`review.json`，或形如 `review.json/…`（`error: "<rel>" belongs to the review namespace; production tools may not write it`，`hint: only the review role writes review/<slug>.json (write_review_report)`） |
| `not_found` | 404 | 模块没有已索引文件；令牌对应的仓库身份已不存在（提示重跑任务）；`read_ast_baseline` 无已持久化基线（`no AST baseline is persisted for this repository…`）或 `module` 不在基线内；`read_artifact` 暂存区不存在 / 文件未暂存（`artifact "<rel>" is not staged in this session`） |
| `too_large` | 413 | 单个产物 > 256 KiB，或 `.md` > 400 行 |
| `invalid_tree` | 422 | `finalize_artifacts` 校验失败，错误码见 `docs/understanding.md` |
| `invalid_report` | **400** | `write_review_report` 的参数违反 `docs/schemas/review-report.json`（路径不是 `review/<slug>.json`、`schema`/`verdict` 不对、未知字段、`dynamic_facts[].evidence` 缺失、长度 / 范围越界、JSON 非法）。body 仍是 `{error, code:"invalid_report", hint}`；`tools::status_for` 把该 code 映射到 **400**（与 `bad_request` 同一档，不是 500 / 422）—— agent 应按 `error` 修正后重写，不要当作服务端故障 |
| `internal` | 500 | DB/文件系统错误、`read_file` 文件未索引或不可读、`list_symbols` 的 `kind` 非法、`read_ast_baseline` 的基线文档无法解析 |

| 工具 | 参数 | 上限 / 说明 | 返回 |
|---|---|---|---|
| _角色_ | | 下表前 10 个为 production 角色（其中 `ensure_module_chain`…`finalize_artifacts` 5 个仅 production），最后 3 个仅 review；`repo_overview`/`list_modules`/`list_symbols`/`call_chains`/`read_file` 两角色共有 | |
| `repo_overview` | — | 边数按 5000 封顶（`edge_cap`） | `{repo, file_count, loc_total, symbol_total, edge_total, edge_cap, languages:[[lang,count]] (≤8), top_files:[{path,loc,symbols}] (≤10), limits:{modules:50,symbols:100,edges:50}}` |
| `list_modules` | `limit?` | 模块 ≤50（`limit` 夹到 1..50，默认 50） | `{total, returned, truncated, modules:[{name, files, loc, symbols, suggested_path}]}`，按 `loc` 降序；`suggested_path` 为 `modules/<name>.md`，模块 >10 时为 `modules/gNN/<name>.md` |
| `list_symbols` | `module?`, `file?`, `kind?`, `q?`, `limit?` | 符号 ≤100（`limit` 夹到 1..100，默认 100；建议 20–40）；`module` 精确匹配 `list_modules` 的 name，`file` 精确匹配仓库相对路径，`kind` 为 SymbolKind（空串 = 不限） | `{total, returned, truncated, symbols:[{kind, name, qual_path, file, line, is_pub}]}`，按 `qual_path` 排序 |
| `call_chains` | `module?` 或 `symbol?`, `limit?` | 边 ≤50（`limit` 夹到 1..50）；`symbol` 匹配 `qual_path` 或 `name`，优先于 `module`；取自仓库级 ≤5000 条边列表 | `{total, returned, truncated, edges:[{from, from_file, to, kind, source}]}`，`source` ∈ `ast|llm|review`（评审确认的补全边也可见，其 `to` 为解析到的 callee）；未解析的被调用方 `to` 为原始 callee 名（当前实现 `total==returned`、`truncated` 恒为 false） |
| `read_file` | `path`, `max_bytes?` | 只读**已索引**文件的开头；默认 4 KiB，`max_bytes` 夹到 256..32768（32 KiB）；文件须在 checkout 内 | `{path, lang, loc, bytes, truncated, content}` |
| `ensure_module_chain` | `module`, `path?` | 确定性生成 `<path>/chain.json`（`path` 默认 `modules/<module>`，schema 见 `docs/schemas/chain.json`）：`entry_points` ≤10、`flows` ≤50、`external` ≤20、`layers` ≤8；同一模块字节稳定，重复调用为 NOOP；目标路径落在评审命名空间（裸 `review`、`review/…`、`review.json`、`review.json/…`）→ 403 `forbidden` | `{ok, path, stats, truncated}`；模块无已索引文件 → 404 |
| `ensure_index_md` | `dir?`, `entries?` | 仅当 `<dir>/index.md` 缺失时创建（`dir` 相对 `docs/<feature>/`，空 = 根目录；`entries` 见 `docs/schemas/index.json`，省略则按目录清单自动生成）；目标路径落在评审命名空间 → 403 `forbidden` | `{ok, created, path, objects?}` |
| `write_artifact` | `path`, `content` | 写一个 Markdown/JSON 文件到暂存区；`.md` ≤400 行、内容 ≤256 KiB；`path` 相对 `docs/<feature>/`（可带该前缀）；归一化后首段为 `review`（裸 `review` 或 `review/…`）、`review.json`，或形如 `review.json/…` → 403 `forbidden`（评审命名空间只读） | `{ok, path, lines}` |
| `split_markdown` | `path`, `content` | 按 400 行拆分（优先在 H2 → H3 → 空行处切），分片命名 `<name>-2.md`…；全部写入暂存区；`path` 落在评审命名空间 → 403 `forbidden` | `{ok, split, parts:[path…], max_lines:400}` |
| `finalize_artifacts` | — | 校验整棵暂存树（6 个必需文档、每目录 `index.md` ≤10 对象、行数、chain.json、路径安全；`review/*.json` 与根 `review.json` 不在树校验范围内），通过后把 `docs/<feature>/` 下**全部**暂存文件（含 `review/`）镜像到 `mr/<feature>` 草稿分支；**绝不 approve** | `{ok, outcome:"draft"|"noop", commit, files, feature}`；无任何文件 → 400；违规 → 422 `invalid_tree` |
| `read_ast_baseline` | `module?`, `detail?`, `limit?` | **仅 review**。读本次运行持久化的 AST 基线（`docs/schemas/ast-baseline.json`）；`module` 精确匹配模块名（空串 = 不过滤），不在基线内 → 404；`limit` 夹到 1..50（默认 50，`detail:true` 时 5）；带 `detail:true` 或指定 `module` 时返回完整模块文档，否则每模块只给摘要键 `{module, files, loc, symbols, edges, entry_points, dynamic_edge_total, truncated}` | `{ok, schema, repo, repo_id, index_run_id, fingerprint, built_at, counts:{modules,symbols,edges}, limits, stats, modules:[…], total, returned, truncated}`；无基线 → 404 |
| `read_artifact` | `path`, `max_bytes?` | **仅 review**。读暂存区里 `docs/<feature>/<path>` 的开头（评审对象：`modules/<m>/index.md`、`architecture.md` 等）；默认 16 KiB，`max_bytes` 夹到 256..262144；`path` 相对 `docs/<feature>/`（可带该前缀） | `{ok, path, bytes, size, truncated, content}`；暂存区不存在 / 文件未暂存 → 404；路径是目录 → 400 |
| `write_review_report` | `report`, `path?`（或 `content`, `path?`） | **仅 review**。校验并写 `review/<slug>.json`（schema `docs/schemas/review-report.json`；`path` 省略 = 由 `module` 推导的 `review/<slug>.json`——`/`→`-`、原有的 `-` 加倍（`crates/cg-core` → `crates-cg--core`），含其它字符 / 首字符非字母数字 / 超 64 字符 → `u` + 16 位十六进制（模块名 FNV-1a），没有模块被跳过；`module` 空白 → 400；显式 `path` 不在 `review/` 下或与推导结果不一致 → `invalid_report`）；这是 agent 侧**唯一**能写 `review/<slug>.json` 的工具（production 写工具碰评审命名空间一律 403），`review/index.md` 与根 `review.json` 只由 Rust `complete` 阶段直接写暂存区、不经网关；落盘的是校验后的类型化文档（值为 null 的可选字段省略；未知字段直接拒绝） | `{ok, path, schema, module, verdict, dynamic_facts, edges, missing}`（后四项为条数）；`report`/`content` 都缺 → 400；内容不合约 → `invalid_report`（HTTP 400） |

- **评审命名空间写保护**（`artifact::reject_review_path`）：production 角色的四个写工具（`write_artifact`、`split_markdown`、`ensure_module_chain`、`ensure_index_md`）对归一化后的目标路径（可选 `docs/<feature>/` 前缀已剥离）只看**首段**：等于 `review`（裸 `review` 或 `review/…`）、等于 `review.json`，或以 `review.json/` 开头（`review.json/…`）时一律 403 `forbidden`（`error: "<rel>" belongs to the review namespace; production tools may not write it`，`hint: only the review role writes review/<slug>.json (write_review_report)`）。因此 `review/<slug>.json` 只能由 review 角色的 `write_review_report` 写入；`review/index.md` 与根 `review.json` 只能由 Rust `complete` 阶段直接写暂存区（不经网关，也不受该守卫影响）。模块目录内的同名子目录（如 `modules/review/index.md`、`modules/a/review.json`）首段不是 `review`，不受影响。
- 暂存区：`<feature_root>/staging/<repo_id>/<session>/docs/<feature>/…`（`session` 为 `<毫秒 hex>-<16 hex>`，每次任务唯一）；任务开始时清空该 session 目录，正常结束后整目录删除；评审报告写在 `docs/<feature>/review/<slug>.json`（`complete` 阶段会用同一校验器重新解析每个 `review/*.json`，不再合约的文件被忽略并记警告）；`staging/` 不是 64 位 hex 的 repo_id，feature API 永远不会读到它
- 写入只影响 `docs/<feature>/`，并且只有在 `finalize_artifacts` 成功后才会出现在 `mr/<feature>` 草稿分支； Rust 编排层在所有文档会话结束后还会再补齐缺失的 `index.md` 并 finalize 一次（agent 未 finalize 或补写了占位文档时由此落盘）

## Files
- `GET /api/repos/{id}/files` → `{files:[{id,path,lang,loc,mtime,parsed_at,symbol_count}]}`
- `GET /api/repos/{id}/file?path=<rel>` → `{file:{...}, content:"..."}`

## Symbols
- `GET /api/repos/{id}/symbols?kind=&q=&file_id=&limit=50&offset=0` → `{total, symbols:[{id,kind,name,qual_path,file:{id,path},start_line,end_line,is_pub}]}`
- `GET /api/symbols/{id}` → `{symbol, callers:[EdgeView], callees:[EdgeView]}`，EdgeView = `call_edges` 行（`EdgeRow`）原样序列化 + 对端符号：`{id, repo_id, caller_id, callee_id, callee_name, kind, source, confidence, evidence, task_id, line, callee?:{id,name,qual_path,kind,file:{path},start_line}, caller?:{...}}`（`callers[]` 每项带 `caller`、`callees[]` 每项带 `callee`，未解析边的对端为 null；`source` ∈ `ast|llm|review`，`review` 边的 `evidence` 形如 `<证据> (<from>)`、`line`/`task_id` 为 null）

## Graph
- `GET /api/symbols/{id}/graph?depth=2&direction=both` → `{nodes:[{id,name,kind,qual_path}], edges:[{id,source_id,target_id?,callee_name,kind,source,confidence}]}`（target 为空表示未解析边，前端画虚线）

## Tasks
- 无对外查询/管理端点：仓库理解任务（hidden_calls）由索引完成自动入队、调度器后台执行；LLM 隐藏调用边（source=llm，带 evidence/confidence）直接落库并入图谱

## Stats（Dashboard）
- `GET /api/repos/{id}/stats` → `{totals:{files,symbols,edges,functions}, symbols_by_kind:{...}, edges_by_kind:{...}, edges_by_source:{ast,llm,review}, task_status:{pending,running,done,failed}, recent_runs:[IndexRun]}`
- `edges_by_source` 只含图中实际存在的来源键（`ast` / `llm` / `review`），`review` 键在评审阶段写入补全边后才会出现
- `totals` 是当前图谱**去重后**的计数（直接来自 files/symbols/call_edges 表，`review` 补全边计入）；Dashboard 顶部统计卡展示此口径
- `recent_runs` 为最近 10 次索引（新到旧）：`symbols`/`edges` 是该次**解析阶段计数**（各文件解析结果累加、落库去重前），`files_changed` 为本次变更文件数；Recent Runs 表格展示此口径，不要与 `totals` 卡混淆

## Config（Settings 页）
- `GET /api/config` → `{db:{mode:"local"|"remote"}, opencode:{url_set:bool, concurrency:N, paused:bool}, analyzer:{enabled}, docs:{feature_name, timeout_secs, interval_secs, model}, version}`（绝不回显密钥）；`docs` 来自 `CG_DOC_FEATURE_NAME`/`CG_DOC_TIMEOUT_SECS`/`CG_DOC_INTERVAL_SECS`/`CG_LLM_MODEL`（只读快照，无对应 PUT 字段，`model` 未设置时为 null）。**注意**：服务端 `docs` 只有这 4 个键 —— 不含 `mode` / `agent` / `review_cap`（模式 `CG_UNDERSTANDING_MODE` 与评审上限 `CG_REVIEW_MODULE_CAP` 只存在于服务端环境，前端无法从配置得知；此前文档声称的 `docs.mode`/`docs.agent` 从未由服务端发出）。前端 `ServerDocsConfig` 把 `mode?`/`agent?` 声明为可选兼容字段，当前服务端不会填；`analyzer` 与 `docs` 为后加字段，旧服务端不带，前端按可选处理
- `PUT /api/config` body `{analyze_concurrency:0..16}` → `{ok:true,analyze_concurrency,paused}`（运行时调整，0=暂停消费 pending 任务；running 任务自然跑完）

## WebSocket
- `GET /ws/events`：JSON 文本帧
  - `{type:"repo_added", repo_id}`
  - `{type:"clone_done", repo_id}` / `{type:"clone_failed", repo_id, error}`
  - `{type:"index_progress", repo_id, run_id, done, total, phase, current_file}`：`run_id` 为本次 index run 的真实 id（`index_runs.id`）；服务端新版本始终非 null，仅旧版服务端可能为 null（前端保留兼容）。`total` 是本次**待解析的变更文件数**（不是全仓库扫描数）；解析开始前先发一帧 `done=0,total=0`（前端显示“准备中”），末帧满足 `done==total`；`current_file` 为正在解析的文件（完成时为空串）。前端只接受与当前 active run 一致的进度帧（并记住最近结束的 run，丢弃其迟到帧），其他 run 的进度直接忽略；`run_id` 为 null 的旧版帧仍然接受
  - `{type:"index_done", repo_id, run_id, stats:{files_changed,symbols,edges,symbols_total,edges_total,duration_ms}}`：`symbols`/`edges` 是本次**解析阶段计数**（落库去重前）；`symbols_total`/`edges_total` 是完成时图谱内**去重后的当前总数**（旧服务端缺省时前端回退为 symbols/edges；前端文案区分“本次解析”与“图内共”）；watch 触发的 run 同样携带这些字段
  - `{type:"index_failed", repo_id, run_id, error}`：索引任务失败，`error` 为格式化错误链；`run_id` 为失败的那次 run，若失败发生在创建 run 之前（如 watcher 初始化失败）则为 null；本次不会再发 `index_done`，前端应停止进度并提示可重试（再次 `POST /api/repos/{id}/index`）；失败前已写入的解析结果不回滚
  - `{type:"doc_progress", repo_id, feature_repo_id, stage, doc, done, total, message}`：仓库理解进度；`repo_id` 是数据库自增 ID，`feature_repo_id` 是 `sha256(canonical git_url)`（即 `/api/features/*` 的寻址 ID）；`stage` ∈ `queued|ast|register|prepare|digest|generate|review|complete|write`（agent 模式：`ast`(done 0) → `register`(1) → `prepare`(2) → 六份文档各一帧 `generate`(3..8) → 每个评审模块一帧 `review`(9..8+N，`doc = review/<slug>.json`) → `complete`(9+N) → `write`(11+N)；pipeline 模式：`digest` → `generate`… → `write`；旧服务端不会发 `ast`/`register`/`prepare`/`review`/`complete`），`done/total` 为进度（agent 模式 `total=11+N`，N = 评审模块数，cap 为 0 时 11；pipeline 模式 `total=7` 含 `index.json`），`message` 为可直接展示的中文说明
  - `{type:"doc_done", repo_id, feature_repo_id, feature, outcome, files, commit, model, duration_ms, mode, agent, warnings, reviewed, review_warnings}`：一次生成结束；`outcome` ∈ `draft|noop`（noop = 内容未变、`commit` 为 null）；`files` 为写入文件数（含 `index.json`）；`model` 未覆盖时为 null；`mode` ∈ `agent|pipeline`；`agent` 为 agent 模式的自定义 agent 名（pipeline 模式为 null）；`warnings` 为非致命问题列表（如 `overview.md: agent fallback (blocked: 缺 token)` 表示该文档已被确定性占位摘要替换），无则为 `[]`。`files` 在 agent 模式为镜像的全部暂存文件数（含各目录 `index.md`、`chain.json`、`review/` 与 `review.json`），pipeline 模式含 `index.json`。评审阶段的结果也在此帧里：`reviewed`（number，有报告的模块数，占位报告也计入；pipeline 模式或 `CG_REVIEW_MODULE_CAP=0` 时为 0）与 `review_warnings`（string[]，如 `review/<slug>.json: session error: …`、未入图的补全边；与 `warnings` **互不重复**，无则为 `[]`；pipeline 模式恒为 `[]`，两个字段都不会是 null）。这两个键是**纯新增**字段：旧服务端不发（旧客户端忽略即可），新客户端对缺失键应按 0 / `[]` 处理（`web/src/ws/ws-events.ts` 即如此）；原有键的名称与含义不变。逐模块的 `verdict` / `missing` 仍只在 `GET /api/features/{repo_id}/review`。手动触发与 `CG_DOC_INTERVAL_SECS` 定时触发都会发
  - `{type:"doc_failed", repo_id, feature_repo_id, error}`：生成失败（agent 模式：缺少评审令牌、agent/skill 注册失败、全部文档会话出错、评审汇总 `complete` 失败、文档树校验 `invalid_tree`、写 draft 失败；pipeline 模式：摘要构建/LLM/写 draft 任一环节），`error` 为格式化错误链；本次不会再发 `doc_done`，可用 `POST /api/features/{repo_id}/generate` 重试
  - `{type:"config_updated", analyze_concurrency, paused}`：`PUT /api/config` 成功后广播；`paused` 等价于 `analyze_concurrency==0`（暂停消费 pending 任务，running 任务自然跑完）
  - `{type:"analyze_enqueued", repo_id, count}`
  - `{type:"lagged", n}`：WS broadcast 通道积压，`n` 为被丢弃的消息条数（慢消费者）；前端据此提示日志可能不完整
  - `{type:"log", level, message}`

## 补充端点

- `GET /api/health` → `{status:"ok", version}`（探活；不带认证语义）
