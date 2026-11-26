#!/usr/bin/env bash
# 校验 deploy/k8s/k3as 下的 manifest 没有和“已应用的那份”漂移。
#
# 用法: deploy/k8s/k3as/check-sync.sh [SNAPSHOT_DIR]
#   SNAPSHOT_DIR  放已应用快照的目录，默认 $CG_BUILD_DIR 或 /root/k3as-d/cg-build
#   导出 INIT_PRO_TOKEN 时，额外和线上实际对象比对（只校验“我方声明的键值在线上原样存在”，
#   apiserver 补的默认值不算漂移）。退出码非 0 = 有漂移。
set -uo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
SNAP=${1:-${CG_BUILD_DIR:-/root/k3as-d/cg-build}}
FILES=(code-grapher-deployment.json code-grapher-service.json code-grapher-ingress.json)
PATHS=(
  "/apis/apps/v1/namespaces/default/deployments/code-grapher"
  "/api/v1/namespaces/default/services/code-grapher"
  "/apis/networking.k8s.io/v1/namespaces/default/ingresses/code-grapher"
)
fail=0

# stdin = 线上对象 JSON，argv[1] = 本地 manifest；输出 __SAME__ 或差异列表
PY=$(cat <<'PY'
import json, sys

live = json.load(sys.stdin)
want = json.load(open(sys.argv[1]))


def walk(want, live, path=""):
    """我方声明的每个键都必须在线上原样存在；dict 递归，list 按下标比对。"""
    bad = []
    if isinstance(want, dict) and isinstance(live, dict):
        for k, v in want.items():
            if k not in live:
                bad.append(f"{path}/{k} missing")
            else:
                bad += walk(v, live[k], f"{path}/{k}")
    elif isinstance(want, list) and isinstance(live, list):
        if len(live) < len(want):
            bad.append(f"{path}: live has {len(live)} items, want {len(want)}")
        for i, (w, l) in enumerate(zip(want, live)):
            bad += walk(w, l, f"{path}[{i}]")
    elif want != live:
        bad.append(f"{path}: want {want!r} got {live!r}")
    return bad


bad = walk(want.get("spec", {}), live.get("spec", {}))
print("\n".join(bad) if bad else "__SAME__")
PY
)

echo "== snapshot: $SNAP =="
for f in "${FILES[@]}"; do
  if [ ! -f "$SNAP/$f" ]; then
    echo "SKIP  $f (no snapshot)"
  elif diff -q "$HERE/$f" "$SNAP/$f" >/dev/null; then
    echo "OK    $f"
  else
    echo "DRIFT $f != $SNAP/$f"
    diff -u "$SNAP/$f" "$HERE/$f" | head -30
    fail=1
  fi
done

if [ -n "${INIT_PRO_TOKEN:-}" ]; then
  SERVER=${INIT_PRO_SERVER:-http://192.168.31.57:6443}
  echo "== live: $SERVER =="
  for i in "${!FILES[@]}"; do
    out=$(curl -sf -m 10 -H "Authorization: Bearer $INIT_PRO_TOKEN" \
            "$SERVER${PATHS[$i]}" | python3 -c "$PY" "$HERE/${FILES[$i]}")
    if [ "$out" = "__SAME__" ]; then
      echo "OK    ${FILES[$i]} matches live spec"
    else
      echo "DRIFT ${FILES[$i]} vs live:"
      echo "$out" | sed 's/^/      /'
      fail=1
    fi
  done
fi

exit $fail
