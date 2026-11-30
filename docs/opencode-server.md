# opencode server HTTP 契约（已实测验证：opencoder-server 0.1.1 / opencoder-agent，2026-11-27）

LLM 能力完全经 opencode server HTTP API 获得。当前宿主机运行的是 **opencoder fleet**
（控制面 `opencoder-server` + 执行节点 `opencoder-agent`，见下文「code-grapher 专用实例」）；
旧版 `opencode serve` 仍兼容，差别在步骤内注明。

## 鉴权
- 启动（旧版）：`opencode serve --port <port> [--token <token>]`；token 亦可经环境变量 `OPENCODER_SERVER_TOKEN` 传递
- 客户端侧配置：`OPENCODER_SERVER_URL`（默认 `http://127.0.0.1:34096`）+ `OPENCODER_API_KEY`（Bearer token）
- 所有请求带 `Authorization: Bearer <token>`
- 专用实例的进程/启动方式见「code-grapher 专用实例（opencoder fleet）」

## 会话流程
1. `POST /api/sessions`  body `{"title":"...", "model":"<provider/model>", "kind":"agent", "agent":"plan"}`
   - `model` **可选**：客户端由 `CG_LLM_MODEL` 注入（如 `ollama/qwen3:32b`）；未设置则不带该字段，用服务端默认模型
   - `kind`（会话 lane）来自 `CG_LLM_SESSION_KIND`：`agent`（默认，未设置即 `agent`）| `operator`。fleet 控制面在字段缺省时默认 `operator`，而 `operator` 强制按执行分配 Linux 身份，非 root 节点直接拒绝：HTTP 400 `{"error":"execution preflight: operator linux identity is enforced but the node cannot provision accounts"}`；`agent` lane 走普通会话执行器（无 operator 前导），无需任何特殊配置
   - `agent`（会话主 agent）来自 `CG_LLM_AGENT`：`plan`（默认，未设置即 `plan`，只读，mutating operations are intercepted）| `act`（带工具）；两个环境变量留空则省略对应字段
   - 仓库理解 **agent 模式**的每份文档会话由客户端把 `agent` 固定为自定义 agent `cg-repo-understanding`（`OpencodeClient::with_agent`，覆盖 `CG_LLM_AGENT`），并在发送提示词前挂载 skill `repo-understanding`；`kind`/`model` 仍取自 `CG_LLM_SESSION_KIND`/`CG_LLM_MODEL`，见「Agent 与资源（已验证契约）」
   - 仓库理解**评审阶段**的每个模块会话同样固定 `agent`，但用第二个自定义 agent `cg-repo-review`（发送提示词前挂载 skill `repo-understanding-review`），标题 `review:<module>`，**串行**执行，超时同为 `CG_DOC_TIMEOUT_SECS`；skill 挂载失败则该评审会话直接失败、不发 prompt（规则见下文 `POST /api/sessions/:id/skill`）。两个 agent 由每次生成任务的 `register` 阶段一起幂等注册（`agent::register_all`）
   - 旧版 `opencode serve` 忽略 `kind`/`agent`
   - 响应 `{"id":"agent-<ulid>","execution":{"id":..,"kind":"agent","node_id":..,"status":"running"}}`（旧版仅 `{"id"}`）
   - 503 `{"error":"no ready online node can accept this execution"}` 为瞬时错误（节点离线/尚未 ready），客户端会重试
2. `POST /api/sessions/{id}/prompt`  body `{"prompt":"<完整提示词>"}` → `{"admitted_seq":N,"driver_ensured":true,"ok":true}`
3. 轮询 `GET /api/sessions/{id}/messages`：
   - 响应 `{id, meta, harness, draining:bool, messages:[{id, role, blocks:[{kind:"text", text}], model?, created_at, ...}]}`
   - `draining:true` 表示节点仍在跑本轮（assistant 文本可能不完整）；客户端只在 `draining:false` 时接受回复（旧版缺省该字段时，仅非空文本视为完成）
   - `draining:false` 但最新 assistant 消息没有任何 text block（实测：`qwen3:32b-ctx6k` 只输出 reasoning 即 `done`）⇒ 客户端立即报错 `turn finished without a text reply`，不再等满 `CG_DOC_TIMEOUT_SECS`，调用方走该文档的 digest 兜底；缺省该字段的旧版服务仍只把非空文本当作完成；若此时还没有任何晚于提示词的 assistant 消息（实测：节点 `stream failed: chat response incomplete: length` 后即如此，该错误只在节点事件流里），客户端只能等满超时
   - 回复 = role=assistant 且 created_at > prompt 提交时间 的消息，文本 = 该消息所有 kind=text blocks 的 text 拼接
4. `DELETE /api/sessions/{id}` 清理会话 → 200

## 注意
- 会话有上下文累积，分析任务应一函数（或一小批）一会话，用完即删
- 提示词会附带「不要调用任何工具」的指示（`plan` agent 仍保有只读 bash 工具）
- 401 → {"error":"unauthorized: missing or invalid token","ok":false}
- 自定义 agent（code-grapher 的 `cg-repo-understanding` 与 `cg-repo-review`）及其 prompts/skills/tools 资源、会话挂载 skill 的契约见下文「Agent 与资源（已验证契约）」

## Agent 与资源（已验证契约）

opencoder-server 0.1.1 的控制面把 agent 当作「元数据 + 四类资源文件」。code-grapher 用它注册**两个**自定义 agent：
`cg-repo-understanding`（production 角色，写文档，skill `repo-understanding`）与 `cg-repo-review`（review 角色，评审模块，skill `repo-understanding-review`）
（`crates/cg-analyzer/src/understanding/agent.rs` + `agent/{bundle,review}.rs`：`specs()` = production → review；`register_all` 按序对每个 spec 执行
`register_spec`（建 agent → 逐类别 GET/比对/PUT），返回每个 agent 的 `Registration{agent, created, resources, attempts}`；生成任务的 `register` 阶段与
`cg agent-register` 都走它。总览见 `docs/understanding.md`）。所有请求同样带 Bearer。

### Agent 对象
- `GET /api/agents` → `{agents:[{name, builtin, current:{memory, prompt, skills, tools}, description, harness, primary, references, updated_at}], ok}`
- `POST /api/agents` body `{name}` → 201（已存在 → 409，调用方视为「已在」）
- `GET /api/agents/:name` → 405（该路径只允许 PUT/DELETE，读取请用列表或资源接口）
- `PUT /api/agents/:name` 接受 `current`、`harness`、`harness_profile`、`references`；未知键被静默忽略（例如传 `tool_filter` 不会生效）
- 删除 agent 受 `catalog_in_use` 阻塞，且 prompts 不允许清空 ⇒ **已配置的 agent 实际上不可删除** ⇒ 注册必须幂等：
  先 GET 当前资源，只在文件（路径+内容）与本地 bundle 不同时才 PUT；code-grapher 每次生成任务开始时都执行这一同步

### 资源类别（memory | prompts | skills | tools）
- 类别只允许 `memory | prompts | skills | tools`，其它 → 400 `unknown resource category`
- `GET /api/agents/:name/resources/:cat` → `{ok, agent, category, baseline:{resource, version, revision}, versions, files:[{path, content_b64, mode}], read_only, builtin_prompt, tool_filter}`
- `PUT /api/agents/:name/resources/:cat` body `{baseline, files:[{path, content_b64, mode}], removed:[paths]}`
  - `baseline` 必须原样回传最近一次 GET 得到的 `baseline` 对象；过期 → 409 `resource changed; reload before saving`（重新 GET 再 PUT）
  - `content_b64` 必须是**带填充**的标准 base64（`Zg==` 这类 `=` 不能省，控制面拒绝未填充的载荷；code-grapher 自带 `b64.rs` 实现）
  - `mode` 为数字权限位：普通文件 384（`0o600`），可执行 493（`0o755`）；`removed` 列出要删除的路径
- `prompts`：文件必须恰好是 `soul.md`、`how.md`、`output.md`；全部为空 → 400 `Prompt requires at least one non-empty section`
- `skills`：`<pkg>/SKILL.md`（可附 `references/` 等文件）；会话用 `POST /api/sessions/:id/skill {skill:"<pkg>"}` 按包名挂载
- `tools`：只是一个带「可执行位」（mode `0o111`）开关的普通文件存储，文件**不会**变成可调用工具。code-grapher 仅在此放
  `manifest.json` + `README.md` 作为网关参考文档；**`manifest.json` 按角色裁剪**（`tools::manifest_for(role)`，schema `code-grapher/understanding/tools/1`）：
  `cg-repo-understanding` 得到 production 的 10 个工具，`cg-repo-review` 得到 review 的 8 个工具（`repo_overview`/`list_modules`/`list_symbols`/`call_chains`/`read_file`
  + `read_ast_baseline`/`read_artifact`/`write_review_report`），`README.md` 说明「只有清单内的工具接受本 agent 的会话令牌」。真正的工具走 HTTP 网关（`POST <cg-server>/api/tools/<name>`，见 `docs/api.md`）

### tool_filter（工具过滤）
- 内建 `plan` agent 的 `tool_filter` 为 `{Allow:[bash, task, question]}`
- 自定义 agent 固定获得内建工具 `bash, edit, ls, read, search, task, view_image`；**没有**为自定义 agent 设置 `tool_filter` 的 API
  （已验证：`PUT /api/agents/:name` 忽略它；`/api/config` → route not found；`POST /api/skills` / `POST /api/todo/tools` → 405）
- 配置域 `mcp.json / cli.json / skills.json / schedules.json` 以文件形式存在于节点 workdir（**未验证**）
  ⇒ 因此 code-grapher 的 agent 通过 bash + curl 调用 HTTP 工具网关访问代码图谱，而不是原生工具

### 会话与 skill
- `POST /api/sessions` body `{title, agent:"<自定义 agent>", kind:"agent", model?}` → `{id:"agent-<ulid>", execution}`
- `POST /api/sessions/:id/skill` body `{skill}` → `{ok:true, skill}`
  - 刚创建的会话可能短暂的对该路由不可见（冷节点上 `create_session` 后 <0.5 s 挂载曾实测 404 `session not found`，数分钟后同一 id 正常）⇒ 客户端 `OpencodeClient::attach_skill` 只对 404 重试：最多 `SKILL_ATTACH_ATTEMPTS`=5 次、间隔 `SKILL_ATTACH_BACKOFF`=400 ms；其它状态码立即失败；重试耗尽或非 404 时整个会话失败、不发 prompt（agent / 评审会话没有 skill bundle 就没有可用指令，调用方走该文档的兜底），会话照常删除
- `GET /api/sessions/:id/subagents` → `{tasks:[]}`
- `DELETE /api/sessions/:id` 正常清理会话
- 两个 agent 的本地镜像（Rust `include_str!` 嵌入，注册时上传）：`.opencode/agents/<agent>/{soul,how,output}.md` + `.opencode/skills/<skill>/SKILL.md` + `references/*.md`
  （production：`tools.md`/`layout.md`/`chain.md`；review：`report.md`/`tools.md`）；`tools` 类别为运行时生成的 `manifest.json` + `README.md`
- 离线查看 / 手动注册：`cg agent-register --print`（= `scripts/register-agent.sh --print`）输出 `{schema:"code-grapher/understanding/agents/1", agents:[{name, skill, role, prompts, skills, tools}]}`
  （`deploy/opencode/agent.json` 即其快照）；不带 `--print` 时真实注册两枚 agent 并打印 `Registration` JSON 数组。脚本版缺 `OPENCODER_SERVER_URL` / `OPENCODER_API_KEY` → exit 77；
  注册后 `GET /api/agents` 列表里缺任一 agent → exit 1（有 curl + jq 时才校验，否则跳过）。健康态下列表应同时含 `cg-repo-understanding` 与 `cg-repo-review`

### 局限（设计据此取舍）
- 经 `/skill` 把 skill 注入会话上下文只在 HTTP 层得到确认（`ok:true`），模型是否据此改变行为未经端到端验证 ⇒ code-grapher 的任务提示词会重复关键规则（`how.md` + 每任务「约束」段）
- agent 以 `oc-cg` 身份在 `/data2/cg-llm` 运行，**没有仓库文件权限** ⇒ 所有仓库事实都经网关获取（`repo_overview` / `list_*` / `read_file` 等；评审 agent 同理，经 `read_ast_baseline` / `read_artifact` 读基线与暂存文档、经 `write_review_report` 写报告）
- 尚无原生 MCP 工具桥：manifest 标注 `transport: http`，工具调用即 HTTP 请求

## code-grapher 专用实例（opencoder fleet）

以用户 `oc-cg`（`HOME=/data2/cg-llm`）运行两个进程，令牌经 `EnvironmentFile=/data2/cg-llm/token.env`（定义 `OPENCODER_SERVER_TOKEN`）注入，`${OPENCODER_SERVER_TOKEN}` 由 systemd 展开：

1. 控制面 `opencoder-server`（HTTP API `:18081`，自身不跑 LLM）：
   `/usr/local/bin/opencoder-server --host 127.0.0.1 --port 18081 --workdir /data2/cg-llm --data-dir /data2/cg-llm/.local/share/opencoder-cg-server --web false --token ${OPENCODER_SERVER_TOKEN}`
2. 执行节点 `opencoder-agent`（连控制面、跑本地引擎；模型/供应商读 `/data2/cg-llm/.opencoder/config.json`：ollama `qwen3:32b` @ `http://127.0.0.1:11434/v1`；上下文预算与派生模型 `qwen3:32b-ctx6k` 见下文「本地 Ollama 上下文预算」）：
   `/usr/local/bin/opencoder-agent --remote http://127.0.0.1:18081 --token ${OPENCODER_SERVER_TOKEN} --name cg-llm --workdir /data2/cg-llm run`
   - 节点若早于控制面就绪，journal 首行 `Connection refused` 无害，会自行重连
   - `opencode daemon --server` 已不再内嵌 web API（"daemon --server has moved to the dedicated server binary"）

`--data-dir` **必填**：缺省时控制面会选用旧二进制创建的按 workdir 分目录的 `server-v2` 存储（`/data2/cg-llm/.local/share/opencoder/<hash>/server-v2`）并拒绝启动：`Ontology schema requires --maintenance before starting a candidate; normal startup cannot change shared storage`（且该二进制并无 `--maintenance` 参数）。全新的 `--data-dir` 会干净初始化空存储，旧数据原样保留。

systemd 单元：`deploy/systemd/opencode-cg.service`（控制面）+ `deploy/systemd/opencode-cg-node.service`（节点，经 `Wants=`/`Requires=`/`PartOf=` 随控制面启停）+ `deploy/systemd/opencode-cg-pod.{socket,service}`（仅 k3as Pod 需要：Pod 网段 `10.244.0.1:18081` → 宿主 `127.0.0.1:18081` 的 `systemd-socket-proxyd` 转发，见 `deploy/k8s/k3as/README.md`），安装：

```sh
cp deploy/systemd/opencode-cg*.service deploy/systemd/opencode-cg-pod.socket /etc/systemd/system/ && systemctl daemon-reload && systemctl enable --now opencode-cg opencode-cg-node opencode-cg-pod.socket
```

- 宿主机原先安装的 `/etc/systemd/system/opencode-cg.service` 跑的是 `opencode server`（二进制不存在 → crash loop），用上述文件覆盖即可
- 交互 shell 里直接 `nohup` 可能被回收；临时运行用 `systemd-run` 瞬态单元（已实测；`${...}` 加引号避免被 shell 展开）：

```sh
systemd-run --unit=oc-cg-server --uid=oc-cg --gid=oc-cg -p EnvironmentFile=/data2/cg-llm/token.env -p Environment=HOME=/data2/cg-llm -p WorkingDirectory=/data2/cg-llm -p Restart=on-failure -p RestartSec=3 /usr/local/bin/opencoder-server --host 127.0.0.1 --port 18081 --workdir /data2/cg-llm --data-dir /data2/cg-llm/.local/share/opencoder-cg-server --web false --token '${OPENCODER_SERVER_TOKEN}'
# 节点同理：--unit=oc-cg-node，命令换成上面 opencoder-agent 那条；停止：systemctl stop oc-cg-server oc-cg-node
```

健康检查（同样带 Bearer）：
- `GET /api/health` → `{"ok":true,"role":"control",...}`
- `GET /api/nodes` → `{"nodes":[{id,name,online,status,snapshot:{ready:true,...},kinds:[... "operator","agent", ...]}]}`；没有 online+ready 节点时建会话返回上面的 503
- 端到端探针：首次约 42 s 才得到一词回复（模型冷加载），之后宿主机 GPU 约 25 tok/s

## 本地 Ollama 上下文预算

Ollama 默认以 `num_ctx 4096` 加载 `qwen3:32b`。提示词（agent 系统提示 + 用户消息 + 预留输出）超过 `num_ctx` 时会被**从头部截断**：
agent 系统提示与写作规则最先消失，症状为中/英/日混杂、`[PAD…]` 乱码、文档标题错乱、臆造文件名。本机因此使用只覆盖上下文长度、
与原模型共享权重 blob 的派生模型（`ollama create qwen3:32b-ctx6k -f Modelfile` 创建，`ollama rm qwen3:32b-ctx6k` 删除，不占额外磁盘）：

```sh
# Modelfile
FROM qwen3:32b
PARAMETER num_ctx 6144
```

- 核对生效的上下文：`ollama show qwen3:32b-ctx6k`（看 `num_ctx` / context length）
- 查看当前加载的模型：`curl -s 127.0.0.1:11434/api/ps`

参考宿主机（RTX 2080 Ti 22.5 GB，qwen3:32b 权重 18.8 GiB，`OLLAMA_FLASH_ATTENTION=0`）实测生成吞吐：

| num_ctx | tok/s | GPU |
|---|---|---|
| 4096 | 25 | 100% GPU |
| 5120 | 19 | 100% GPU |
| 6144 | 12 | 95% GPU |
| 8192 | 6 | partially CPU |
| 12288 / 16384 | 4 | partially CPU |

6144 即据此选定的折中点；更大的上下文需要下文的宿主机级优化。

Token 预算（必须装进 `num_ctx 6144`，实际约用 5860）：
- opencoder `max_tokens` 2560：即 Ollama `num_predict`，**含**模型的 `<think>` 推理
- `plan` agent 系统提示 ≈ 900 tokens
- cg-analyzer 提示词：大小由 `PROMPT_TOKEN_BUDGET`（估算 2400 tokens）封顶，定义在 `crates/cg-analyzer/src/understanding/prompts.rs`；摘要渲染器 `render.rs` 按优先级裁剪各节以留在预算内
- 若上调 `num_ctx`，先调 `max_tokens`、再调 `PROMPT_TOKEN_BUDGET`（仅此顺序），并保持 system + prompt + max_tokens < num_ctx 且留有余量

模型选择：`CG_LLM_MODEL=ollama/qwen3:32b-ctx6k`（格式 `provider/model`，opencode server 要求）、`CG_LLM_SESSION_KIND=agent`（默认）、
`CG_LLM_AGENT=plan`（默认，只读规划 agent）；节点配置 `model`（节点用户的 `.opencoder/config.json`）必须指向同一模型 id。

核对真实提示词大小（只读访问 DB；可加 `CG_BUDGET_DUMP=<dir>` 把完整提示词落盘检查）：

```sh
CG_BUDGET_DB=/path/code-grapher.db CG_BUDGET_REPO=1 cargo test -p cg-analyzer --test understanding_budget -- --ignored --nocapture
```

可选的宿主机级优化（运维决策，影响共享的 Ollama 服务；6144 并不需要）：`systemctl edit ollama` 在 systemd 单元环境中设
`OLLAMA_FLASH_ATTENTION=1` 与 `OLLAMA_KV_CACHE_TYPE=q8_0`，重启 Ollama，使更大的上下文完整留在 GPU。
