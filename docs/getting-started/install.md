# 安装 kurin

kurin 是单文件静态二进制（Linux x86_64 / aarch64），同时包含 CLI 和
Web UI。控制机只需要能运行它并通过 SSH 访问目标节点；目标节点不需要预装
kurin。

## 支持的节点

| 节点 OS | 版本 | 包管理器 |
|---|---|---|
| Ubuntu | 22.04 / 24.04 | apt |
| Debian | 12 | apt |
| Rocky Linux | 9.x | dnf |
| RHEL | 9.x | dnf |
| AlmaLinux | 9.x | dnf |
| openEuler | 24.03 LTS | dnf |
| 麒麟 | V10（高级服务器） | dnf |

架构：amd64 / arm64（混合架构集群需要在包中同时携带两种架构）。
完整矩阵与已验证组合见 [命令 × 形态矩阵](../reference/command-matrix.md)。

## 方式一：安装脚本（推荐）

```bash
curl -fsSL https://raw.githubusercontent.com/weironz/kurin/main/scripts/install.sh | bash
```

脚本从 GitHub Releases 下载 `kurin-<arch>-linux-musl.tar.gz`，校验 sha256 后
安装到 `/usr/local/bin/kurin`。

可覆盖的环境变量：

| 变量 | 默认 | 说明 |
|---|---|---|
| `KURIN_VERSION` | `latest` | 固定版本，例如 `v0.7.0` |
| `KURIN_PREFIX` | `/usr/local/bin` | 安装目录 |
| `KURIN_REPO` | `weironz/kurin` | release 所在仓库 |
| `KURIN_BASE_URL` | GitHub Releases | 自定义下载源（镜像/内网） |

验证：

```bash
kurin --version
kurin create config | head -20
```

## 升级已有二进制（自更新）

已安装 `kurin`（`>= v0.7.0`）时，可直接自更新：

```bash
# 仅检查是否有新版本
kurin self-update --check

# 更新到最新版本（若安装在 /usr/local/bin 等 root 目录，需加 sudo）
sudo kurin self-update
# 等价别名：sudo kurin update

# 固定版本或使用内网镜像
sudo kurin self-update --version v0.7.0
sudo kurin self-update --base-url https://mirror.example.com/kurin/releases
```

命令会自动校验 `.sha256` 并在目标目录原子替换当前二进制。

## 方式二：手动下载

从 [Releases](https://github.com/weironz/kurin/releases) 下载对应架构的
`kurin-<arch>-linux-musl.tar.gz` 与 `.sha256`，校验后解压：

```bash
sha256sum -c kurin-x86_64-linux-musl.tar.gz.sha256
tar -xzf kurin-x86_64-linux-musl.tar.gz
install -m755 kurin /usr/local/bin/kurin
```

## 方式三：源码构建

依赖：

- Rust（当前 stable；仓库使用 edition 2021）
- `wasm32-unknown-unknown` target 与 `wasm-bindgen-cli`（与 `Cargo.lock` 同版本，仅构建 Web UI 需要）
- `binaryen` / `wasm-opt`（可选，用于压缩 WASM 体积；CI 与 Docker 构建中必需）
- `just`（可选，仓库自带 justfile）

构建不再依赖 Node.js 或 pnpm。

```bash
git clone https://github.com/weironz/kurin
cd kurin

# 安装 WASM 构建工具（仅首次需要）
rustup target add wasm32-unknown-unknown
WBG_VER="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = "|"/, ""); print; exit}' Cargo.lock)"
cargo install --locked wasm-bindgen-cli --version "$WBG_VER"

# 构建纯 Rust Dioxus WASM UI（产物 crates/kurin-ui/dist 会被 rust-embed 编译进二进制）
just web-build
# 或：./scripts/build-ui.sh

# CLI + UI
cargo build --release -p kurin --features ui
# 产物：target/release/kurin
```

只构建 CLI（不含 `serve`）：

```bash
cargo build --release -p kurin
```

构建可选的原生桌面控制台（`kurin-ui --features desktop`）：

```bash
just desktop-build
```

构建两个架构的静态 release 包：

```bash
just release-musl
# 产物在 release-dist/
```

更多构建细节见 [开发 · 构建](../development/building.md)。

## 方式四：Docker

```bash
docker run --rm willdockerhub/kurin:latest --help
```

CLI 与 UI 的完整容器用法（挂载配置/SSH 密钥、端口、数据卷、TLS）见
[Docker 运行 CLI 与 UI](../docker/README.md)。

## 下一步

- [快速上手：单节点集群](quickstart.md)
- [启动 Web UI](ui.md)
- [配置参考](../reference/configuration.md)