# 本地镜像：宿主机 cargo build --release + npm run build 后构建
# 内网无 Docker Hub，基础镜像走 daocloud 源；apt 仅装 git（aliyun 源），其余纯 COPY
FROM docker.m.daocloud.io/library/ubuntu:22.04
# cg-feature 的 MR 文档库通过 git 子进程工作（init/commit/merge/ls-tree…），镜像必须带 git
RUN sed -i 's#http://archive.ubuntu.com/ubuntu#http://mirrors.aliyun.com/ubuntu#; s#http://security.ubuntu.com/ubuntu#http://mirrors.aliyun.com/ubuntu#' /etc/apt/sources.list \
    && apt-get update -qq \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends git \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/* /usr/share/doc/git* /usr/share/man/man1/git*
# reqwest 构建客户端需要系统 CA store（从宿主机拷入，避免 apt）
COPY certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY target/release/cg-server /usr/local/bin/cg-server
COPY web/dist /app/web/dist
ENV CG_WEB_DIST=/app/web/dist \
    CG_DB_PATH=/data2/cg-data/code-grapher.db \
    CODE_GRAPHER_DATA_DIR=/data2/cg-data/feature \
    OPENCODER_SERVER_URL=http://127.0.0.1:34096 \
    RUST_LOG=info,cg_server=debug
EXPOSE 7800
ENTRYPOINT ["/usr/local/bin/cg-server", "--port", "7800"]
