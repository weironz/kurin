# 构建

## 工具链

| 工具 | 用途 |
|---|---|
| Rust（stable） | 编译 workspace 及纯 Rust UI（`crates/kurin-ui`） |
| `wasm32-unknown-unknown` target | 编译 Web WASM 产物 |
| `wasm-bindgen-cli`（与 `Cargo.lock` 同版本） | 生成 WASM/JS 胶水代码 |
| `binaryen`（`wasm-opt`） | 优化并压缩 WASM 体积（CI/Docker 必需，本地可选） |
| GTK 3 / WebKit2GTK 4.1 开发库 | 仅编译可选桌面端（`--features desktop`）需要 |
| `just` | 本地命令入口（可选） |
| Docker | 构建镜像、制作 OS 包 |
| multipass | e2e 虚拟机（可选） |

构建不再依赖 Node.js、pnpm 或 `ts-rs`；前后端共享 `crates/kurin-api` DTO。

安装 WASM 工具链：

```bash
rustup target add wasm32-unknown-unknown
WBG_VER="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = "|"/, ""); print; exit}' Cargo.lock)"
cargo install --locked wasm-bindgen-cli --version "$WBG_VER"
# Debian / Ubuntu 安装 wasm-opt：
sudo apt-get install -y --no-install-recommends binaryen
```

## 前端（纯 Rust Dioxus 0.7）

```bash
./scripts/build-ui.sh
# 或：
just web-build       # 运行 ./scripts/build-ui.sh，产物仅保留 crates/kurin-ui/dist/*.gz
```

`scripts/build-ui.sh` 会以 `wasm-release` profile 编译 `kurin-ui --features web`，执行
`wasm-bindgen` 与 `wasm-opt -Oz --strip-debug`，按 SHA-256 为 JS / WASM / CSS 生成带哈希
文件名，使用根相对路径 `/assets/...` 写入 `index.html`，最后用 `gzip -9 -n` 压缩并移除未压缩
原文件。`crates/kurin-ui/dist/` 会被 `rust-embed` 嵌入 `kurin` 二进制；只构建 CLI 时不需要它。

如需本地运行可选原生桌面端：

```bash
just desktop-check   # cargo clippy -p kurin-ui --features desktop --all-targets -- -D warnings
just desktop-build   # cargo build --release -p kurin-ui --features desktop
```

Linux 编译桌面端前需安装：

```bash
sudo apt-get install -y --no-install-recommends \
  libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

## 二进制

```bash
# 开发构建（CLI + UI）
cargo build -p kurin --features ui
# 产物：target/debug/kurin

# release
cargo build --release -p kurin --features ui
# 产物：target/release/kurin

# 两个架构的 musl 静态包（release-dist/）
just release-musl
```

`--features ui` 启用 `kurin serve`；不带该 feature 时 `serve` 会提示需要
重新构建。

## 检查

```bash
just check
# = fmt-check + clippy -D warnings + clippy -p kurin --features ui + workspace tests
```

单独运行：

```bash
just fmt
just fmt-check
just clippy
just clippy-ui
just desktop-check
just test
```

`clippy-ui` 需要 `crates/kurin-ui/dist`（先运行 `just web-build` 或 `./scripts/build-ui.sh`）。

## 生成物

| 命令 | 产物 |
|---|---|
| `just schema` | `docs/schema/cluster.v1alpha2.json` |
| `just addon-schema` | `docs/schema/addon.v1alpha1.json` |
| `just docs-matrix` | `docs/reference/command-matrix.md` 的 create cluster 表 |

这些文件有漂移测试；修改对应 Rust 类型后重新生成并提交。

## 文档站

`docs/site/` 是 mdBook 脚手架（源文件仍是 `docs/`）：

```bash
cargo install mdbook --locked
cd docs/site
./sync.sh          # 把 docs/ 的 Markdown 拷进 src/
mdbook build       # 产物 book/index.html
mdbook serve       # http://localhost:3000
```

新增文档：在 `docs/` 对应分类目录放 Markdown，更新
`docs/site/src/SUMMARY.md`，再跑 `./sync.sh`。

## Docker

```bash
docker build -t willdockerhub/kurin:0.6.1 .
```

纯 Rust 多阶段构建：`rust:1-bookworm` 阶段执行 `./scripts/build-ui.sh` 与
`cargo build --release -p kurin --features ui` → `debian:bookworm-slim` 运行（无 Node 阶段）。详见
[Docker](../docker/README.md)。

## 相关

- [测试](testing.md)
- [插件集成](plugins.md)
- [架构总览](../architecture/README.md)
