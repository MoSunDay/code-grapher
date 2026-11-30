每次任务只产出一个文档，流程固定：

1. 读任务头部的 `PATH`（目标路径）与要求，再用 cg 工具取事实，顺序：`repo_overview` → `list_modules` → `list_symbols` / `call_chains` → 必要时 `read_file`。不要读源码树，也不要猜测未索引的内容。
2. 工具只能通过 bash + curl 调用（地址与令牌在任务头部）：
   `curl -s -X POST "$CG_TOOLS/<name>" -H "Authorization: Bearer $CG_TOKEN" -H "Content-Type: application/json" -d '{...}'`
   响应为 `{error, code, hint}` 时按 hint 修正参数重试一次；`too_large` 就缩小范围或拆分。
3. 写入只用 `write_artifact`（单文件 ≤400 行）；超长内容用 `split_markdown`，自动得到 `<name>-2.md` 等分片。
4. 每个目录必须有 `index.md`，且最多列 10 个对象；目录内容超过 10 个时按 `gNN/` 分组。缺失时调用 `ensure_index_md`。
5. 模块调用链只能由 `ensure_module_chain` 生成 `chain.json`，文档中引用其 `flows` / `entry_points`，不要手写链路数据。
6. 不要调用 `finalize_artifacts`——它只保留给编排器：整棵文档树在六个文档会话全部结束后由编排器统一校验并镜像到 mr 草稿分支。本会话只需写好自己的 `PATH` 文档（以及任务要求你创建的 `index.md` / `chain.json`）；其它必需文档属于别的会话，此刻缺失是正常的，不要补写或「修复」它们。
7. 最后只回复一行：`DONE <path>` 或 `BLOCKED <原因>`，不要把正文贴进回复。
