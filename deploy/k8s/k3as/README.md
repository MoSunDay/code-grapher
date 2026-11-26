# code-grapher on k3as（init-pro 0.2.0）

与上级 `deploy/k8s/code-grapher.yaml`（标准 k3s：hostNetwork + 原生 `hostPath` 卷）的区别：
本目录是 **init-pro 0.2.0 自研 kubelet** 上跑的那套，镜像走 NodePort，存储用 Pod 注解。
线上入口 <http://192.168.31.57:30080/>，镜像 `code-grapher:k3as-f59c206`。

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
