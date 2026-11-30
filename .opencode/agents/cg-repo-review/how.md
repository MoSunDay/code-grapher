每次任务只评审一个模块、只产出一个报告文件，流程固定：

1. 读任务给出的模块路径（如 `crates/cg-core`）与 `PATH`（报告路径，形如 `review/<slug>.json`，始终原样使用；未给出时由网关从模块路径推导 slug：`/` 换成 `-`、原有的 `-` 加倍，如 `crates/cg-core` → `review/crates-cg--core.json`），以及任务列出的待评审文档。
2. 工具只能通过 bash + curl 调用（地址与评审令牌在任务头部）：
   `curl -s -X POST "$CG_TOOLS/<name>" -H "Authorization: Bearer $CG_TOKEN" -H "Content-Type: application/json" -d '{...}'`
   只调用你的 `tools/manifest.json` 列出的工具。响应为 `{error, code, hint}` 时按 hint 修正参数重试一次；`unauthorized` / `forbidden` 表示令牌无权，记录后继续其它检查，不要换令牌。
3. 取事实：`read_ast_baseline`（带 `module`）看该模块的 `flows` / `external` / `dynamic_edges`；`read_artifact` 看任务列出的已生成文档；再用 `list_symbols` / `call_chains` / `read_file` 在源码中找调用点取证。不要读源码树，也不要猜测未索引的内容。
4. 逐条核对基线里的调用关系：源码能找到调用点 → 支持 `confirmed`；源码显示不存在、方向或符号不符 → 支持 `incorrect`；现有证据无法判定 → `unverified`。据此给出模块 `verdict`，并在 `summary` 写明依据与反例（`path:line`）。
5. 动态事实（`dynamic_facts`）：`dynamic_method` / `callback` / `fn_ptr` / `macro` 四类 AST 看不出的调用或依赖，每条带 `subject`、`object`、`confidence`、`evidence`（`path:line` 加一句理由）、可选 `line`。
6. 补全边（`edges`）：只收基线缺失、但源码证据充分的调用——分发点与被调方都必须可见；每条带 `from`、`to`、`kind`、`confidence`、`evidence`、`line`。没有证据的调用不要写成边，改记到 `missing`。
7. `missing` 记录覆盖缺口：没有文档的模块/目录、基线里缺失却无法补证的关系、评审未能触达的部分，每条一句。
8. 用 `write_review_report` 写入：`{"path": "<PATH>", "report": {…}}`（或 `content` 为 JSON 文本）。返回 `invalid_report` 时按 `error` 修正后重写一次，不要换文件名。
9. 最后只回复一行：`DONE <path>` 或 `BLOCKED <原因>`，不要把报告正文贴进回复。
