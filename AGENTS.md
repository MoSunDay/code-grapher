# AGENTS.md — code-grapher 仓库须知

仓库代码图谱系统：Rust 后端（axum + tree-sitter + libsql/Turso）+ React/antd 前端 + LLM（opencode server）动态调用补齐。

## 常用命令
- 构建：`cargo build --workspace`
- 测试：`cargo test --workspace`
- 单测某 crate：`cargo test -p cg-core`
- 前端：`cd web && npm run dev / build / lint`
- 本地服务：`cargo run -p cg-cli -- serve --port 7800`（默认本地 libsql 文件 `./code-grapher.db`）

## 布局
- `crates/cg-core`：领域模型 + tree-sitter 解析（语言注册表，Rust 优先）
- `crates/cg-db`：libsql/Turso 访问层，migrations 在根 `migrations/`（由 cg-db include_str 嵌入）
- `crates/cg-indexer`：仓库扫描、增量索引（fnv1a hash + mtime）、文件监听
- `crates/cg-analyzer`：LLM prompt 构造、opencode server 客户端、任务调度（信号量 worker 池）；`understanding/` 仓库理解流水线（agent 模式：`.opencode/` 下的自定义 agent + 技能 bundle（`include_str!` 嵌入，改文案后 `cargo run -q -p cg-cli -- agent-register --print > deploy/opencode/agent.json`）、工具网关 `understanding/tools/`、确定性 `chain.json`、AST 基线 `baseline.rs`、独立评审 `review/`；pipeline 兜底模式见 `docs/understanding.md`）
- `crates/cg-server`：axum REST + WS 守护服务；`tools.rs` = agent 工具网关（`POST /api/tools/<name>`，会话 Bearer 令牌按 production/review 角色隔离；`CG_TOOLS_PUBLIC_URL` 决定 prompt 里回连地址）
- `crates/cg-cli`：clap CLI（本地嵌入 / --server 远程两模式）
- `crates/cg-feature`：git MR 文档存储（每 repo_id 一个独立 git 仓库：`mr/<name>` 分支=草稿、approve=`merge --no-ff` 进 main、文件在 `docs/<name>/`；契约见 `docs/feature-versions.md`）
- `web/`：Vite + React + TS strict + antd5 + TanStack Query + G6

## 硬性规范
- 每文件 ≤400 行（新增）/ ≤800 行（迭代中），超限按职责拆分
- 纯函数式：禁 class/OOP；状态经参数与返回值传递
- 凭证只走环境变量：`TURSO_DATABASE_URL`、`TURSO_AUTH_TOKEN`、`OPENCODER_SERVER_URL`、`OPENCODER_API_KEY`；代码零硬编码
- 仓库理解 agent 的提示词/技能在 `.opencode/{agents,skills}/`，部署副本 `deploy/opencode/agent.json` 必须与代码生成结果字节一致（`tests/agent_bundle.rs` 守卫）
- opencode server 契约见 `docs/opencode-server.md`；REST API 契约见 `docs/api.md`
- 解析器测试用 `crates/cg-core/tests/fixtures/` 快照；analyzer 测试用 mock server
