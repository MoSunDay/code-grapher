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
   - 旧版 `opencode serve` 忽略 `kind`/`agent`
   - 响应 `{"id":"agent-<ulid>","execution":{"id":..,"kind":"agent","node_id":..,"status":"running"}}`（旧版仅 `{"id"}`）
   - 503 `{"error":"no ready online node can accept this execution"}` 为瞬时错误（节点离线/尚未 ready），客户端会重试
2. `POST /api/sessions/{id}/prompt`  body `{"prompt":"<完整提示词>"}` → `{"admitted_seq":N,"driver_ensured":true,"ok":true}`
3. 轮询 `GET /api/sessions/{id}/messages`：
   - 响应 `{id, meta, harness, draining:bool, messages:[{id, role, blocks:[{kind:"text", text}], model?, created_at, ...}]}`
   - `draining:true` 表示节点仍在跑本轮（assistant 文本可能不完整）；客户端只在 `draining:false` 时接受回复（旧版缺省该字段亦视为完成）
   - 回复 = role=assistant 且 created_at > prompt 提交时间 的消息，文本 = 该消息所有 kind=text blocks 的 text 拼接
4. `DELETE /api/sessions/{id}` 清理会话 → 200

## 注意
- 会话有上下文累积，分析任务应一函数（或一小批）一会话，用完即删
- 提示词会附带「不要调用任何工具」的指示（`plan` agent 仍保有只读 bash 工具）
- 401 → {"error":"unauthorized: missing or invalid token","ok":false}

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
