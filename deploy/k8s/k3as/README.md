# code-grapher on k3as（init-pro 0.2.0）

与上级 `deploy/k8s/code-grapher.yaml`（标准 k3s：hostNetwork + 原生 `hostPath` 卷）的区别：
本目录是 **init-pro 0.2.0 自研 kubelet** 上跑的那套，镜像走 NodePort，存储用 Pod 注解。
线上入口 <http://192.168.31.57:30080/>，镜像 `code-grapher:k3as-f59c206`（早于仓库理解的 agent 模式，
见下文「agent 模式的两个前提」）。

## 存储：为什么不是 `hostPath:` 卷

init-pro 的 kubelet 只实现了 `emptyDir` / `configMap` / `secret` / `nfs` 四种卷
（`crates/kubelet/src/objects.rs` 的 `VolumeKind`）；写进 manifest 的 `hostPath:` 条目
会被 apiserver 接受、却在解析卷时被静默丢弃 —— 容器里连挂载点都不存在，Pod 显示
Running，数据其实落回容器可写层，**重启即丢**。

支持的宿主目录绑定方式是 Pod 注解（`crates/kubelet/src/host_mounts.rs`）：

```json
"annotations": { "init-pro.io/host-mounts": "/data/cg-data=/data2/cg-data" }
```

格式 `容器路径=宿主路径[:ro|:rw]`，逗号分隔。两个硬约束：

1. **不能和 `volumeMounts` 撞容器路径** —— 撞了整个 Pod 报 `CreateContainerConfigError`，
   所以本 deployment 里没有任何 `volumes` / `volumeMounts`。
2. **宿主目录必须先存在** —— 缺失时容器创建被阻塞（不是自动建空目录），
   换节点/清盘后要先 `mkdir -p /data2/cg-data`。

## 与持久化配套的三处设置

- `spec.template.spec.nodeName: node04` —— 宿主目录只在 node04（192.168.31.159）上，
  固定节点比 `nodeSelector` 更硬，避免被调度到没有数据的节点。
- `spec.strategy.type: Recreate` —— sqlite 单写者，滚动更新会出现两个 Pod 同时开库。
- 镜像 entrypoint 仅在 `$CG_DB_PATH` 不存在或为空时才从 `/app/seed/` 播种，
  所以重建 Pod 不会覆盖既有数据（日志里不应出现 `seeding ... from /app/seed`）。

数据落盘：`/data2/cg-data/code-grapher.db`（+ `-wal`/`-shm`）与
`/data2/cg-data/feature/<repo_id>/`（每个源码仓库一个 git 文档库）。

## LLM：Pod 如何访问宿主上的 opencoder 控制面

init-pro kubelet 不支持 `hostNetwork`（Pod 在独立 netns，`10.244.0.x/24`，网关 `10.244.0.1`
就是宿主的 `cni0`），所以 Pod 里的 `127.0.0.1:18081` 什么都连不到 —— 这点和上级
`deploy/k8s/code-grapher.yaml`（标准 k3s，hostNetwork）不同。仓库理解流水线
（`POST /api/features/{id}/generate`、前端「生成文档」）在 Pod 内直接调控制面，因此：

- 宿主装一个只对 Pod 网段开放的转发器：`deploy/systemd/opencode-cg-pod.{socket,service}`
  （`systemd-socket-proxyd`，监听 `10.244.0.1:18081` → `127.0.0.1:18081`；局域网不可达，
  `FreeBind=true` 保证开机时 `cni0` 未就绪也能先起 socket）。安装：
  `cp deploy/systemd/opencode-cg-pod.{socket,service} /etc/systemd/system/ && systemctl daemon-reload && systemctl enable --now opencode-cg-pod.socket`
- Deployment 里 `OPENCODER_SERVER_URL=http://10.244.0.1:18081`，`OPENCODER_API_KEY` 经
  `secretKeyRef` 取自 Secret `opencode-creds`（键 `OPENCODER_API_KEY`，与标准 k3s manifest 同名；
  值 = 宿主 `/data2/cg-llm/token.env` 的 `OPENCODER_SERVER_TOKEN`，manifest 里不出现明文），
  `CG_LLM_MODEL=ollama/qwen3:32b-ctx6k`（见 `docs/opencode-server.md`「本地 Ollama 上下文预算」）。

Secret 只需建一次（令牌只在进程环境里流转，临时文件 0600、用完即删）：

```sh
set -a; . /root/k3as-d/token.env; . /data2/cg-llm/token.env; set +a
H="Authorization: Bearer $INIT_PRO_TOKEN"; A=http://192.168.31.57:6443
umask 077; S=$(mktemp)
python3 -c 'import base64,json,os; t=os.environ["OPENCODER_SERVER_TOKEN"]; print(json.dumps({"apiVersion":"v1","kind":"Secret","metadata":{"name":"opencode-creds","namespace":"default"},"type":"Opaque","data":{"OPENCODER_API_KEY":base64.b64encode(t.encode()).decode()}}))' > "$S"
curl -s -H "$H" -H 'Content-Type: application/json' -X POST --data-binary @"$S" $A/api/v1/namespaces/default/secrets; rm -f "$S"
# 已存在则改用 PUT .../secrets/opencode-creds（或先 DELETE 再 POST）
```

验证（在 Pod 的 netns 里带令牌探活，期望 `"ok":true`）：

```sh
nsenter -t $(pgrep -f '^/usr/local/bin/cg-server') -n \
  curl -s -H "Authorization: Bearer $OPENCODER_SERVER_TOKEN" http://10.244.0.1:18081/api/health
```

## agent 模式的两个前提（仓库理解默认走 agent + 独立评审）

`CG_UNDERSTANDING_MODE` 未设时即 `agent`：文档由自定义 agent 通过 **工具网关**
（`POST /api/tools/<name>`，cg-server 自己监听的 7800）产出，再由 `cg-repo-review`
逐模块评审。执行 curl 的是宿主上的 opencode 节点（`oc-cg`），不在 Pod netns 里，所以：

1. **镜像必须包含 agent 模式代码**（`understanding/agent/`、`review/`、`tools/` 与
   migration `0003`）。`k3as-f59c206` 没有：先按 `/root/k3as-d/cg-build/README.md`
   重建、两节点导入，再更新本目录 Deployment 的 `image` tag。两个 agent
   （`cg-repo-understanding` / `cg-repo-review`）由服务端在第一次生成时自动注册到控制面，
   也可手工 `cargo run -p cg-cli -- agent-register`。
2. **`CG_TOOLS_PUBLIC_URL` 必须指向宿主可达的网关地址**：prompt 里的 `TOOLS:` 行用它拼
   URL，默认 `http://127.0.0.1:7800` 在节点上指向宿主而非 Pod，agent 回连必然失败
   （文档全部回退模板、评审全部 `unverified`）。Deployment 里设为 NodePort
   `http://127.0.0.1:30080`（`docs/understanding.md`「部署」一节给出的宿主可达地址）；
   若本机回环上探不通 NodePort，改用 Pod IP `http://10.244.0.x:7800`（Pod 重建后 IP 会变，不推荐）。
   `CG_UNDERSTANDING_MODE=agent` 显式写在 manifest 里，便于和 `pipeline` 兜底切换。

验证（宿主上）：`curl -s -X POST http://127.0.0.1:30080/api/tools/repo_overview -H
'Authorization: Bearer bogus'` 应回 401 JSON（说明网关地址通、令牌校验生效）。

上线顺序：宿主 systemd 单元（`opencode-cg` / `opencode-cg-node` / `opencode-cg-pod.socket`）→
Secret → 重建镜像（见 `/root/k3as-d/cg-build/README.md`，新代码才带 generate 端点与前端按钮）→
按下一节发布 Deployment → 把三份 manifest 同步回 `/root/k3as-d/cg-build/`，`check-sync.sh` 才会重新变绿。

## 发布

manifest 是 `curl` 直接打 apiserver 的（没有 kubectl）：

```sh
set -a; . /root/k3as-d/token.env; set +a
H="Authorization: Bearer $INIT_PRO_TOKEN"; A=http://192.168.31.57:6443
curl -s -H "$H" -X DELETE $A/apis/apps/v1/namespaces/default/deployments/code-grapher
curl -s -H "$H" -H 'Content-Type: application/json' \
     -X POST --data-binary @deploy/k8s/k3as/code-grapher-deployment.json \
     $A/apis/apps/v1/namespaces/default/deployments
```

镜像构建 / 两节点导入 / 回滚镜像与数据快照，见 `/root/k3as-d/cg-build/README.md`。

## 落盘位置（node04）

`/data2/cg-data` 是独立 ZFS 数据集 `rpool/cg-data`（lz4，quota 50G），与系统盘
`rpool/ROOT/ubuntu_*` 隔离 —— DB 与 feature 文档库再怎么涨也不会挤占 OS 空间。

```sh
zfs set quota=100G rpool/cg-data              # 调配额
zfs list -t snapshot rpool/cg-data            # 看快照（迁移时留了 @post-migrate-20261126）
zfs snapshot rpool/cg-data@before-upgrade     # 大动作前手动来一份，秒级回滚
```

## 备份

node04 的 root crontab 每天 03:17 跑 `/root/k3as-d/bin/cg-backup.sh`：
`sqlite3 .backup`（WAL 下也一致）+ `feature/` 打包成
`/root/k3as-d/backups/cg-daily/cg-<时间戳>.tgz`，保留 7 份，日志
`/root/k3as-d/backups/cg-backup.log`。恢复：Deployment 缩到 0 → 解包 → 扩回 1。

## 防漂移

```sh
deploy/k8s/k3as/check-sync.sh                # 仓库 manifest ↔ /root/k3as-d/cg-build 快照
set -a; . /root/k3as-d/token.env; set +a
deploy/k8s/k3as/check-sync.sh                # 再加一项：↔ 线上实际对象（子集比对）
```

退出码非 0 即有漂移。线上对象只比对“我方声明的键值是否原样存在”，apiserver 补的
默认值（`revisionHistoryLimit`、`dnsPolicy` …）不算漂移。

## 镜像 entrypoint

`/root/k3as-d/cg-build/k3as-entrypoint.sh`（烧进镜像）在 `$CG_DB_PATH` 缺失时才从
`/app/seed/` 播种。2026-11-27 起加了 WARN 日志 + `.seeded-from-image` 标记，避免
“数据卷被清空后静默回到构建期索引”；**该改动要等下一次镜像构建才生效**，线上
`k3as-f59c206` 仍是旧 entrypoint。
