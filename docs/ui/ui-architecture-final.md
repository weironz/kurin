# Kurin Web UI 最终方案

> **状态：定稿 v1.2（纯 Rust Dioxus 0.7 修订；v1.1 取代两份调研稿作为实施依据）**
> **日期：2026-10-27（v1.2 修订于 2027-01）**
> **代码基线：v0.4.0（`da2d4ba`）**
>
> **v1.2 修订（纯 Rust Dioxus 0.7 迁移）**：
> 1. 前端由 `web/`（React/TS/Vite/Ant Design/pnpm）整体迁移至纯 Rust crate `crates/kurin-ui`（Dioxus 0.7），同一套页面代码同时支持 Web WASM（`--features web`）与可选原生桌面端（`--features desktop`）。
> 2. 前后端不再使用 `ts-rs` 生成 TS 绑定，直接共享 `crates/kurin-api` 的 Rust DTO。
> 3. 移除 Node.js/pnpm 依赖；`scripts/build-ui.sh` 负责 `cargo build --profile wasm-release --target wasm32-unknown-unknown`、`wasm-bindgen`、`wasm-opt -Oz --strip-debug`、8 位 SHA-256 哈希命名、根相对路径 `/assets/...` `index.html` 与 `gzip -9 -n` 预压缩，`rust-embed` 从 `crates/kurin-ui/dist/` 仅嵌入 `.gz` 文件。
> 4. `Dockerfile` 简化为纯 Rust 单构建阶段（无 Node 阶段），CI 与发布流程改为安装 `wasm-bindgen-cli` 与 `binaryen`。
>
> **v1.1 修订**（与 [`docs/architecture/`](../architecture/README.md) 同步）：
> 1. 创建集群改为**表单优先**：节点批量录入、连通性测试、addon 参数由 JSON Schema 自动生成表单；TOML 降为“高级 / 导出”（§8.1、§8.2）。
> 2. 新增**带时间戳的详细日志控制台**（§8.5），依赖核心层的事件 v2 + 远端命令流式输出（architecture/02 §3.5、§3.10）。原先“v1 不做逐行实时输出”的约束取消。
> 3. 代码结构随 workspace 拆分改为独立 crate `crates/kurin-server`（§4.1），不再是 `kurin` crate 里的 feature 模块。
> 4. §6.1～§6.5 的“M0 核心改造”已并入 architecture/02，以那边为准；§11 的里程碑由 [`06-dev-plan.md`](../architecture/06-dev-plan.md) 的阶段 P5/P6 取代。
> 5. 新增 addon 管理与包管理页面（§8.1、§10）。
> **输入：** [`ui-architecture-rfc-gemini.md`](ui-architecture-rfc-gemini.md)（下称 G 稿）、[`ui-architecture-proposachatgptl.md`](ui-architecture-proposachatgptl.md)（下称 C 稿），以及对当前仓库源码的逐项核对。
>
> 本文所有 `serve` 命令、HTTP API、Cargo feature、数据库表都是**待实现的设计**；“现状”一节中的结论均附源码位置，可直接复核。

---

## 0. 一页结论

| 问题 | 决定 |
|---|---|
| 一体还是分离？ | **单语言共享协议、交付上一体。**（v1.2）同仓库纯 Rust UI crate `crates/kurin-ui`（Dioxus 0.7），Web WASM 构建产物仅保留 `.gz` 后经 `rust-embed` 嵌入 `kurin` 二进制，`kurin serve` 一条命令起服务；同一套代码同时支持可选 `--features desktop` 原生桌面客户端。API 走 `/api/v1`，Web 端同源相对路径、桌面端可配置服务地址。 |
| 前端栈 | （v1.2）**Dioxus 0.7**（纯 Rust，Web WASM + Desktop WebView），内嵌 Ant Design 风格 `assets/app.css`，纯 Rust 递归 JSON Schema 表单（Draft 2020-12），行号同步 TOML 编辑器（UTF-8/CJK 诊断定位），基于 `MountedData` 滚动偏移的自研 10 万行虚拟滚动日志控制台。无 Node.js / pnpm / React / npm 依赖。 |
| 后端栈 | **axum**（复用现有 tokio）、**SSE** 推送进度、**rusqlite（bundled）** 单文件 SQLite、**`crates/kurin-api`** 纯 `serde` 前后端共享 DTO（v1.2 移除 `ts-rs`）。 |
| 代码放哪 | 共享协议 `crates/kurin-api` + 后端 `crates/kurin-server` + 跨端 UI `crates/kurin-ui`；`kurin` bin 通过 Cargo feature `ui` 引入 `kurin-server`（见 §4.1）。 |
| 构建影响 | 默认 `cargo build` / `cargo test` / `just check` 不需要 WASM 工具链或 WebKitGTK；`--features ui`（发布构建）只需 `wasm32-unknown-unknown` + `wasm-bindgen-cli`（及可选 `binaryen`）；桌面端 `--features desktop` 需系统 GTK 3 / WebKit2GTK 4.1 / `libxdo-dev`。 |
| 执行模型 | 进程内 tokio 后台任务 + SQLite 持久化 Operation 与事件；中断后**靠 kurin 已有的幂等任务重跑恢复**，不另建复杂核对状态机。 |
| 安全基线 | 默认只监听 `127.0.0.1`；**永远需要访问令牌**（防 CSRF / DNS rebinding）；远程访问首推 `ssh -L` 端口转发；非回环地址必须 TLS 或显式 `--allow-insecure-http`。 |
| 先做什么 | **核心改造先行（无 UI）**：见 architecture/02 与 06-dev-plan 的 P0/P1（共享操作层、RunContext、事件 v2 与流式日志、可取消、跨进程集群锁）。这些不做，UI 做不对。 |

---

## 1. 两份调研稿的取舍

两份稿方向一致（React SPA + axum + SSE + SQLite + 嵌入式单二进制），分歧在“做多少”和若干与代码不符的细节。

### 1.1 采纳

| 来源 | 内容 |
|---|---|
| G + C | React/TS/Vite SPA；axum + SSE；SQLite；`rust-embed` 嵌入；Cargo feature 隔离 UI |
| G | CodeMirror 6 而非 Monaco；静态资源**仅嵌入预压缩 gzip 版本**；同一集群变更互斥、新标签页可 attach 到正在进行的执行；ts-rs 生成类型 |
| C | Ant Design（运维表格/表单密集）；对外 DTO 与内部 `Cluster` 模型分离；Operation 持久化、与浏览器生命周期解耦；SSE 事件带序号可断线补读；“操作结果”与“观测健康”分开展示；状态采集走后台快照而非页面触发；“移除纳管”与“销毁集群”是两个不同动作；指出 `artifact.rs` 的 `OnceLock` 与 SSH 透明重试问题 |

### 1.2 否决或修正

| 来源 | 原提议 | 处理 | 理由 |
|---|---|---|---|
| G | `crates/kurin-core` / `kurin-cli` / `kurin-server` 多 crate 结构 | **修正** | 仓库实际只有 `kurin`（lib+bin）与 `kurin-config` 两个成员，没有 `kurin-core`。若新建 `kurin-server` 依赖 `kurin` lib，而 `kurin` bin 又要依赖 `kurin-server`，形成包级循环依赖，必须先把 bin 拆成新包，牵动 release 配方、安装脚本。改为 feature 门控模块（§4.1）。 |
| G | `lto = "thin"` | **否决** | 现有 `Cargo.toml` 已是 `lto = true`（fat）+ `strip` + `codegen-units = 1`，比 thin 更省体积，保持不动。 |
| G | 在 `kurin-config` 结构体上直接 `#[derive(TS)]` | **否决** | 内部 `Cluster` 含原始配置全文 `source` 及 SSH 密码、私钥口令、registry 密码（`kurin-config/src/model.rs:38-69`、`config.rs:231`）。类型应生成在专用 DTO 上。 |
| G | React Flow 画 DAG | **否决** | 计划是**严格串行的 11 个 stage、stage 内按节点并行**（`executor.rs` 头注释、`engine.rs` `Stage`），本质是“阶段 × 节点”矩阵，表格/网格比图布局更清晰，还省一个大依赖。 |
| G | xterm.js 实时终端日志 | **改为自研日志控制台** | 需要的是“可筛选、可搜索、带时间戳的结构化日志”，不是交互终端。核心层新增 `exec_stream` 后（architecture/02 §3.5），远端输出逐行进入事件流，由 §8.5 的日志控制台展示；xterm 无法按节点、任务、级别筛选，所以不用。 |
| G | “单文件约 15–20 MB”“增量 2–3.5 MB” | **不引用** | 未经测量。v0.4.0 的 x86_64 发布 tar.gz 为 3.6 MiB；Web 版体积在 M1 实测后再定预算（§9）。 |
| C | 一体与分离**两种部署同时正式支持**，四种构建变体（CLI / server / embed-ui / web） | **收缩** | 单人/小团队项目，多一种部署形态就多一套测试矩阵与反向代理文档。v1 只发一种：带 UI 的二进制；分离部署列为触发条件明确的后续项（§12）。 |
| C | utoipa + OpenAPI + openapi-typescript | **改用 ts-rs** | 前后端同仓同 tag 发布、无第三方客户端，OpenAPI 的价值（对外契约、多语言 SDK）暂时用不上，却要给每个 handler 写注解。将来开放 API 再加 utoipa。 |
| C | SQLx | **改用 rusqlite** | 单写者场景不需要异步连接池；SQLx 的编译期 SQL 校验需要 `DATABASE_URL` 或离线数据，增加构建前置条件。 |
| C | 服务端凭据库（加密存储、credential ID 绑定、轮换、主密钥） | **推迟到 M4** | v1 的信任模型与 CLI 一致：服务跑在管理机上，读取管理机上的 TOML 与私钥文件。只做“API 不回显秘密”（§6.6）。 |
| C | `cancel_requested / reconciling / needs_attention / resolution` 状态机、人工解决流程、幂等键 | **简化** | kurin 的核心设计就是每个任务 `check_state → apply → verify` 且 `Unknown ≠ failed`（`engine.rs` `Outcome`）。中断后最可靠的恢复手段就是**重跑同一操作**——已收敛步骤毫秒级跳过。所以 v1 只需 `interrupted` 一个终态 + “重新执行”按钮（§6.4）。 |
| C | Viewer/Operator/Admin RBAC、OIDC | **推迟到 M4** | v1 单令牌；所有写操作记录来源 IP 与会话，满足基本审计。 |

---

## 2. 现状核对（直接影响 UI 设计的事实）

| # | 事实 | 位置 | 影响 |
|---|---|---|---|
| F1 | `main.rs` 里仍有业务编排：`create cluster` 的 HA 警告、`add nodes` 的“探测运行版本 → 生成动态 manifest → 刷新 join 材料”整段逻辑 | `kurin/src/main.rs:330-530` | 必须下沉到库，CLI 和 Web 才能共用 |
| F2 | 下载 zone 与 manifest 覆盖是**进程级 `OnceLock`**，只能设置一次；约 12 处任务代码直接调用 `crate::artifact::zone()` | `artifact.rs:180-200`；`tasks/cni/*.rs`、`tasks/k3s.rs`、`tasks/images.rs` 等 | 常驻服务里第一个集群的 zone 会永久“粘住”，第二个集群用错镜像源 |
| F3 | 执行器的进度出口是 `emit: &mut impl FnMut(Event)`，事件已结构化、带 `--json` | `executor.rs:72`、`engine.rs:118-155` | create / add nodes 可直接接入 SSE |
| F4 | `upgrade`、`delete node/cluster`、`certs renew` 的进度是函数内 `eprintln!("[{node}] {mark} {step}")` | `upgrade.rs:35`、`teardown.rs:123`、`certs.rs:63` | 这些操作在 Web 里看不到进度，需要统一出口 |
| F5 | `upgrade::plan` 直接打印，不返回结构 | `upgrade.rs:435-470` | 升级计划需改为返回数据 |
| F6 | `Plan` 持有 `Arc<dyn Task>`，不可序列化；`render_tree` 输出纯文本 | `plan.rs:19`、`render.rs:8` | 需要一个 `PlanView` DTO |
| F7 | `status::collect` 只经第一个控制面节点；任一步失败整体返回 `Err`；每次都对所有控制面做证书检查 | `status.rs:183-235` | 仪表盘需容忍部分失败、证书检查要降频 |
| F8 | `status --json` 的 JSON 是在 `main.rs` 里临时拼的 | `main.rs:284-300` | `StatusReport` 应直接 `Serialize` |
| F9 | 本地状态均**按集群 name** 存放：运行状态 `~/.cache/kurin/runs/<name>.json`、join 材料 `~/.cache/kurin/clusters/<name>`、kubeconfig 合并进 `~/.kube/config` 的 `cluster-<name>` 上下文 | `state.rs:121`、`tasks/bootstrap.rs:19`、`tasks/post.rs:37-50` | 服务端以 **name 作为集群唯一主键**，禁止重名、v1 不支持改名 |
| F10 | 运行状态文件已支持 `--resume`（跳过已完成任务） | `executor.rs:44-60`、`state.rs` | 直接作为“重新执行”的实现 |
| F11 | `ConfigError` 实现了 miette `Diagnostic`，带源码 span | `kurin-config/src/error.rs`、`tests/snapshots/*error*` | 校验错误可以精确映射到编辑器的行列 |
| F12 | `ClusterConfig` 可序列化回 TOML（有 roundtrip 快照测试） | `kurin-config/tests/snapshots.rs` | 向导表单可由服务端渲染出规范 TOML |
| F13 | `--json` 事件类型在 v1.0 门禁中计划冻结 | `docs/project/v1.0-gates.md` §2 | 新增的 Web 事件不能改动现有 `Event`，只能外包一层信封 |
| F14 | CI `check.yml` 仅手动触发、跑在自托管 runner；发布由 `just release-musl`（x86_64 musl-gcc + aarch64 zig）完成 | `.github/workflows/`、`justfile` | 发布机需加 Node/pnpm；需验证 SQLite C 源码在 musl/zig 下的交叉编译 |

**顺带发现的、与 UI 无关但应修的问题**（单独提 issue，不阻塞 UI）：

- `upgrade.rs:394-403`：drain 命令以 `; true` 结尾，exit code 恒为 0，因此 `drain_ok` 恒为真，drain 失败不会阻断升级。
- `ssh.rs:354-370`：连接断开后会透明重试一次 `exec`，注释认为“传输层幂等”，但命令可能已在远端执行完、只是丢了返回。建议只读探测可重试，变更命令改为返回 `Outcome::Unknown` 交给引擎重新探测。

---

## 3. 总体架构

```text
                      浏览器（SPA，同源）
                          │  HTTPS/HTTP  /api/v1/*  + SSE
┌─────────────────────────┼──────────────────────────────────────────┐
│ kurin 二进制（--features ui）                                       │
│                         ▼                                          │
│  ┌───────────────── server/ (feature = "ui") ──────────────────┐   │
│  │ axum Router ── auth(token→cookie) ── 静态资源(rust-embed .gz) │   │
│  │     │                                                       │   │
│  │ OpRunner（tokio 任务，全局并发上限）   Collector（定时采集）  │   │
│  │     │            │ 事件 seq 持久化 → broadcast → SSE          │   │
│  │ Store（rusqlite，WAL，单写线程）                              │   │
│  └─────┼──────────────────────────────────────────────────────┘   │
│        ▼                                                          │
│  ops/（新：CLI 与 Web 共用的应用服务）                               │
│   create_cluster · add_nodes · delete_node · delete_cluster        │
│   upgrade · certs_check/renew · status · precheck · plan · artifact│
│        │  RunContext{zone, manifest, offline, cancel, sink, lock}  │
│        ▼                                                          │
│  现有核心：plan · executor · tasks · ssh · teardown · upgrade …     │
└────────┼───────────────────────────────────────────────────────────┘
         ▼ SSH
    目标节点（多个集群）

  CLI：main.rs → ops/ → 核心（终端渲染的 ProgressSink），与 Web 共享同一把集群锁
```

### 3.1 运行形态

```bash
kurin serve                               # 127.0.0.1:7080，数据目录 ~/.local/share/kurin
kurin serve --listen 0.0.0.0:7080 \
            --tls-cert c.pem --tls-key k.pem
kurin serve --data-dir /var/lib/kurin
```

- 首次启动生成访问令牌写入 `<data>/token`（0600），并在终端打印一次 `http://127.0.0.1:7080/#token=…` 登录链接。
- 推荐的远程用法：`ssh -L 7080:127.0.0.1:7080 mgmt-host`，服务本身不暴露到网络。
- 可选附带一个 systemd unit 样例（`docs/` 中给出，不由 kurin 自动安装）。

---

## 4. 代码组织与构建

### 4.1 crate 布局（v1.1 修订）

workspace 拆分（architecture/02 §3.1，ADR-01）之后，bin 是独立的 `kurin` 包，`kurin-server` 只依赖 `kurin-ops` 等库 crate，不再有 v1.0 中担心的包循环，因此 server 改为独立 crate：

```text
crates/
  kurin-api/        # 纯 serde 共享 DTO 与事件/计划类型（WASM 安全，无 OS 依赖）
  kurin-ops/        # CLI 与 Web 共用的操作层（原 §6.1 的 ops/）
  kurin-server/     # axum 路由、auth、store、runner、collector、sse、assets
  kurin-ui/         # Dioxus 0.7 跨端 UI（--features web / --features desktop，default = []）
    assets/app.css  # 内嵌样式表（include_str!）
    src/i18n/       # 596 键中英文词典与运行时切换
    src/platform/   # wasm (fetch/EventSource) 与 native (reqwest/tokio SSE) 适配
    src/wizard/     # 9 步创建向导与 Draft 2020-12 递归 Schema 表单
    src/operation/  # 进度网格、资源表、10 万行虚拟滚动日志控制台
    src/pages/      # 各路由页面
kurin/              # bin：clap；feature "ui" 打开时依赖 kurin-server 并多出 `serve` 子命令
```

### 4.2 Cargo feature

```toml
# kurin/Cargo.toml（bin 包，示意）
[features]
default = []
ui = ["dep:kurin-server", "kurin-server/embed-ui"]
```

- `cargo build` / `cargo test --workspace`：无需 WASM 工具链或 WebKitGTK（`kurin-ui` 默认 `default = []`）。
- `cargo build -p kurin --features ui`：`kurin-server` 的 `build.rs` 检查 `crates/kurin-ui/dist/index.html.gz` 是否存在，缺失时报清晰错误（“先运行 `just web-build`”），而不是让 `rust-embed` 报晦涩的错。
- `just check` 包含 `cargo clippy -p kurin --features ui -- -D warnings`（需先 `just web-build`）。
- `cargo build --release -p kurin-ui --features desktop`：可选原生桌面端目标。

### 4.3 just 配方（v1.2 更新）

| 配方 | 作用 |
|---|---|
| `web-build` | 运行 `./scripts/build-ui.sh`（`wasm-release` + `wasm-bindgen` + `wasm-opt` + hash + `gzip -9 -n`），产物写入 `crates/kurin-ui/dist/`（仅 `.gz`） |
| `desktop-check` | `cargo clippy -p kurin-ui --features desktop --all-targets -- -D warnings` |
| `desktop-build` | `cargo build --release -p kurin-ui --features desktop` |
| `release-musl` | 先执行 `just web-build`，再为 `x86_64` 与 `aarch64` musl 目标构建带 `--features ui` 的静态单二进制 |

发布产物保持四个文件（两架构 tar.gz + sha256），**只是里面的二进制多了 `serve`**。不额外发布“纯 CLI”变体；需要的人可以 `cargo build --release` 自行构建。

---

## 5. 技术栈与理由

### 5.1 前端（v1.2 纯 Rust 方案）

| 选择 | 理由 | 被替代方案 |
|---|---|---|
| **Dioxus 0.7**（`--features web` / `--features desktop`） | 纯 Rust 组件与响应式信号（`use_signal`/`use_effect`），Web 端渲染真实浏览器 DOM，同时预留原生 WebView 桌面端 target | v1.0/v1.1 的 React + TS + Vite（已于 v1.2 移除） |
| **内嵌 CSS 设计系统**（`assets/app.css`） | 通过 `include_str!` 注入，Web 与 Desktop 样式完全一致、零 CDN、零外部 CSS 工具链 | Ant Design 5 / Tailwind |
| **自研 `platform` 适配层** | WASM 走 `fetch` + `EventSource`；Desktop 走 `reqwest`（`cookie_store`）+ 流式 SSE + 可配置服务地址 | TanStack Query |
| **Dioxus Router** | 类型安全路由（`/clusters/new` 先于 `/clusters/:name`），非 `/api` 与非 `/assets` 路径回退 `index.html.gz` | React Router |
| **纯 Rust TOML 编辑器**（`components/toml_editor.rs`） | 同步行号栏 + 等宽文本域 + 500ms 防抖服务端校验 + UTF-8/CJK 字节偏移诊断映射 | CodeMirror 6 |
| **纯 Rust 递归 Schema 表单**（`wizard/schema_form.rs`） | 支持 `$ref` / `$defs` 及内置 addon 全部 `values.schema.json` 类型 | `@rjsf/antd` |
| **虚拟滚动日志控制台**（`operation/log_console.rs`） | 基于 `MountedData` 滚动偏移，仅渲染可视区行数，10 万行压测 `0.02s–0.03s` | `@tanstack/react-virtual` |
| 系统字体栈，不打包字体 | 控制体积，离线可用 | — |

### 5.2 后端

| 选择 | 理由 |
|---|---|
| **axum + tower-http** | 与现有 tokio 运行时同源；原生 SSE；`tower-http` 提供压缩头、超时、追踪 |
| **SSE**（不是 WebSocket） | 进度是单向推送；SSE 自带 `Last-Event-ID` 重连语义；不需要交互式终端 |
| **rusqlite（`bundled`）+ WAL** | 单写者、关系查询（按集群/状态筛选操作）、单文件易备份。用一个专用写线程，读用独立连接 |
| **`crates/kurin-api`** | 纯 `serde`/`serde_json` 共享 crate，前后端编译期直连同一套 Rust DTO 与事件类型，替代原 `ts-rs` 代码生成 |
| **axum-server + rustls** | 仅在 `--tls-*` 时启用；russh 已引入 ring/aws-lc 系密码库，增量有限 |
| **toml_edit** | 服务端对 TOML 做“添加节点”等结构化修改时保留用户注释和格式（`toml` 0.8 已间接依赖它） |

### 5.3 为什么最终选用纯 Rust Dioxus 0.7（v1.2 修订说明）

- v1.0/v1.1 曾因组件生态与 WASM 体积顾虑选用 React + Ant Design，并在当时放弃了 HTMX 与 Rust/WASM。
- 实际落地后，全量功能迁至 Dioxus 0.7 的 `.gz` 产物总计仅 `832 KiB`，最终 `x86_64-unknown-linux-musl` `tar.gz` 甚至比 React 版缩小了 `287 KiB`（`-1.8%`），同时彻底移除了 Node.js / pnpm / `ts-rs` 与跨语言 DTO 漂移风险，并额外获得了可选 `dioxus-desktop` 本地桌面客户端目标。

---

## 6. 后端设计

> **v1.1 说明**：§6.1～§6.5 描述的核心改造已并入 [architecture/02](../architecture/02-core-architecture.md)（共享操作层 → `crates/kurin-ops`，`ProgressSink`/`StepEvent` → 事件 v2，upgrade/teardown/certs 改为任务计划）。下面保留原文作为背景，**接口以 architecture/02 为准**。

### 6.1 M0：共享服务层 `ops/`

每个 CLI 子命令对应一个 `ops` 函数，签名统一为：

```rust
pub async fn create_cluster(ctx: &RunContext, cluster: &Cluster, opts: CreateOpts) -> Result<()>;
pub async fn add_nodes(ctx: &RunContext, cluster: &Cluster) -> Result<()>;      // 含 F1 的动态 manifest 逻辑
pub async fn delete_node(ctx: &RunContext, cluster: &Cluster, node: &str) -> Result<()>;
pub async fn delete_cluster(ctx: &RunContext, cluster: &Cluster) -> Result<()>;
pub async fn upgrade(ctx: &RunContext, cluster: &Cluster, target: &Version, batch: usize) -> Result<()>;
pub async fn upgrade_plan(cluster: &Cluster, target: &Version, pool: &Arc<dyn SessionPool>) -> Result<UpgradePlan>; // F5
pub fn plan_view(plan: &Plan) -> PlanView;                                       // F6
pub async fn status(cluster: &Cluster, pool: &Arc<dyn SessionPool>, opts: StatusOpts) -> Result<StatusReport>; // F7/F8
```

`main.rs` 变成：解析参数 → 构造 `RunContext`（终端 sink）→ 调 `ops::*`。**CLI 的 stdout/stderr 输出必须逐字节不变**，用 insta 快照测试锁定（沿用 `kurin-config/tests/snapshots.rs` 的做法，配合现有 MockSession）。

### 6.2 `RunContext`：取代进程级全局状态

```rust
pub struct RunContext {
    pub zone: Zone,                                   // 取代 artifact::ZONE OnceLock
    pub manifest_override: Option<Arc<ArtifactManifest>>, // 取代 MANIFEST_OVERRIDE
    pub cancel: CancellationToken,
    pub sink: Arc<dyn ProgressSink>,
}
```

- `Plan::build_with_pool` 接收 `&RunContext`，构造任务时把 `Arc<RunContext>`（或其中的 zone/manifest）交给任务；约 12 处 `crate::artifact::zone()` 调用改为读任务自身字段。
- 不能用 `tokio::task_local!`：执行器通过 `JoinSet::spawn` 派生任务，task-local 不会传播。
- 验收：同一进程内用两个不同 zone 的 `RunContext` 构建两份计划，断言渲染出的镜像地址不同。

### 6.3 统一进度出口 `ProgressSink`

```rust
pub trait ProgressSink: Send + Sync {
    fn task(&self, ev: Event);          // 现有执行器事件，原样不动（F13）
    fn step(&self, ev: StepEvent);      // 新：upgrade/teardown/certs 的 "[node] ✓ step: detail"
    fn note(&self, level: Level, msg: String); // 警告类输出，如 "even control-plane count"
}
pub struct StepEvent { pub node: String, pub step: String, pub ok: bool, pub detail: String }
```

- CLI 实现：`task` 按现在的 `skip/done/ok/FAIL` 格式或 `--json` 行输出；`step` 输出与现有 `report()` 完全相同的字符串。
- 服务端实现：写入事件表并广播。
- 执行器内部的 `emit` 回调签名不改，由 `ops` 层把 `sink.task` 适配进去。

### 6.4 取消与中断

- **取消**：`CancellationToken` 在执行器**每个 stage 开始前**、teardown/upgrade **每个节点开始前**检查；正在执行的远端命令永远等它结束。UI 文案明确“将在当前阶段结束后停止，已做的变更不会回滚”。
- **服务重启**：启动时把所有 `running/queued` 操作标记为 `interrupted`。集群锁是 `flock`，进程死亡即释放。
- **恢复**：操作详情页对 `failed / cancelled / interrupted` 提供“重新执行”，创建一个 `retry_of` 指向原操作的新操作：
  - create / add nodes：以 `resume = true` 运行（F10），每个任务仍先 `check_state`，已收敛的直接跳过；
  - upgrade：已在目标版本的节点本就会被跳过（`upgrade.rs:381-391`）；
  - delete：teardown 各步骤本就按“尽力清理”编写（drain 等命令以 `; true` 结尾），可重复执行。
- 这就是 kurin “幂等 + Unknown ≠ failed” 设计带来的红利，不需要 C 稿中的人工核对/解锁流程。

### 6.5 互斥：跨进程集群锁

- `ops::lock::ClusterLock`：对 `~/.cache/kurin/runs/<name>.lock` 加独占 `flock`（`std::fs::File::try_lock`，Rust ≥ 1.89；否则用 `fs4`）。
- **CLI 的所有变更命令和服务端操作都获取同一把锁**——这样同一管理机上 CLI 与 Web 不会同时改同一集群。拿不到锁时 CLI 报错退出、API 返回 409 并附正在运行的操作 ID。
- 数据库层再加一道：`operations` 表上对 `(cluster) WHERE state IN ('queued','running')` 建部分唯一索引。
- 只读操作（status、precheck、plan、certs check）不加锁，走全局读信号量（默认 4）。
- 不同集群的变更并发上限默认 2（`--max-concurrent-ops`）。
- 跨管理机的竞争不在 v1 解决，文档写明“一个集群只由一台管理机管理”。

### 6.6 集群与配置存储

- **集群唯一键 = `name`**（F9），API 中路径即 `/clusters/{name}`，拒绝重名。
- 配置以**不可变修订**存入 SQLite；当前修订同时导出到 `<data>/clusters/<name>/cluster.toml`（0600），方便用户随时用 CLI 操作同一集群。该文件是导出镜像，说明中写明“直接编辑会被下次保存覆盖，请用导入”。
- 保存时携带 `base_rev`，不匹配返回 409（防多标签页互相覆盖）。
- **秘密字段**（`ssh.auth.password`、`passphrase`、`registry.password`，含节点级覆盖）：
  - 存储：v1 明文存于 0600 的数据库 / 文件，**与 CLI 读取的 `cluster.toml` 同等信任级别**，文档明示；
  - 读取：`GET config` 返回的 TOML 中这些值替换为哨兵 `"<kurin:secret>"`；
  - 写回：提交的 TOML 中出现哨兵时，服务端用 toml_edit 从上一修订取回原值，因此“读出来改一改再存回去”不会丢密码；
  - 事件、错误、日志输出前统一过一遍已知秘密值的替换。
- `key-path`、`offline-dir` 都是**服务端所在机器的路径**。表单上标明“管理机路径”，校验接口检查文件存在且可读；v1 不支持上传私钥。

### 6.7 数据库表（v1）

```sql
CREATE TABLE clusters (
  name        TEXT PRIMARY KEY,
  lifecycle   TEXT NOT NULL,          -- draft | provisioning | active | deleting | deleted | archived
  current_rev INTEGER NOT NULL,
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);
CREATE TABLE config_revisions (
  cluster TEXT NOT NULL REFERENCES clusters(name),
  rev     INTEGER NOT NULL,
  toml    TEXT NOT NULL,
  sha256  TEXT NOT NULL,
  created_at TEXT NOT NULL,
  note    TEXT,
  PRIMARY KEY (cluster, rev)
);
CREATE TABLE operations (
  id          TEXT PRIMARY KEY,       -- ULID
  cluster     TEXT REFERENCES clusters(name),   -- artifact 构建等可为空
  kind        TEXT NOT NULL,          -- create | add-nodes | delete-node | delete-cluster | upgrade | certs-renew | precheck | artifact
  state       TEXT NOT NULL,          -- queued | running | succeeded | failed | cancelled | interrupted
  config_rev  INTEGER,
  params      TEXT NOT NULL,          -- JSON：目标版本、节点名、batch…
  retry_of    TEXT REFERENCES operations(id),
  actor       TEXT NOT NULL,          -- 会话 ID + 来源 IP
  error       TEXT,
  created_at TEXT NOT NULL, started_at TEXT, finished_at TEXT
);
CREATE UNIQUE INDEX one_active_op ON operations(cluster) WHERE state IN ('queued','running');
CREATE TABLE op_events (
  op_id   TEXT NOT NULL REFERENCES operations(id),
  seq     INTEGER NOT NULL,
  ts      TEXT NOT NULL,
  kind    TEXT NOT NULL,              -- task | step | note | state
  payload TEXT NOT NULL,              -- 已脱敏 JSON；task 类即现有 --json 事件原文
  PRIMARY KEY (op_id, seq)
);
CREATE TABLE snapshots (
  cluster       TEXT PRIMARY KEY REFERENCES clusters(name),
  attempted_at  TEXT NOT NULL,
  observed_at   TEXT,                 -- 最近一次成功采集
  report        TEXT,                 -- 最近一次成功的 StatusReport JSON
  error         TEXT,                 -- 最近一次失败原因（成功时清空）
  certs_at      TEXT, cert_min_days INTEGER
);
```

迁移用 `PRAGMA user_version` 递增脚本，不引入迁移框架。

**v1.1 修订：日志行单独存文件。** 引入远端命令流式输出后，一次 create 可能产生数万行日志（kubeadm init、镜像导入、helm）。因此：
- `op_events` 只存结构化事件（任务、阶段、资源状态、告警、状态变更），一次操作通常在数千条以内；
- `Log` 类事件写入核心层已有的 JSONL 日志文件 `<data>/logs/<cluster>/<op-id>.jsonl`（与 CLI 使用同一格式，architecture/02 §3.10），`operations` 表增加 `log_path`、`log_lines` 两列；
- 两者共用同一个 `seq` 序列，SSE 补读时按 `seq` 归并，客户端看到的是一条完整时间线。

### 6.8 事件与 SSE

```json
{"seq": 42, "ts": "2026-10-27T04:00:00Z", "kind": "task",
 "payload": {"type": "task-done", "id": "prepare/sysctl@worker01", "node": "worker01", "stage": "prepare", "ms": 812}}
```

- 写入流程：执行器 → `mpsc` → 单写线程**先落库、再广播**（`tokio::sync::broadcast`，容量 1024）。
- `GET /api/v1/operations/{id}/events`：先订阅广播，再按 `Last-Event-ID`（或 `?after=`）从库里补读，按 `seq` 去重后推送——无漏、无重。
- 广播落后（`Lagged`）时断开该订阅，客户端自动重连并从库补读；执行永远不等浏览器。
- 15 秒心跳注释行；操作进入终态后发送 `state` 事件并关闭流。
- 浏览器原生 `EventSource` 会自动带同源 cookie，认证无需在 URL 中放令牌。

### 6.9 多集群状态采集（Collector）

- 对 `lifecycle = active` 的集群，每 60 秒（加 ±10% 抖动）采集一次核心状态，单次超时 30 秒，全局并发 4。
- `status` 拆成两部分（F7）：核心（nodes / pods / etcd）每轮采；证书最早到期天数每 6 小时采一次。
- 采集失败**不覆盖** `report`，只更新 `error` 与 `attempted_at`；UI 据此显示“不可达 / 数据已过期（>180s）”，绝不把旧数据显示成当前健康。
- 首个控制面不可达时，依次尝试其余控制面（对 `status::collect` 的小改动），全部失败才判为不可达。
- “刷新”按钮只是把该集群插到下一轮队首，并做 10 秒去重，多个标签页不会放大 SSH 扫描。
- 操作运行期间暂停该集群采集，结束后立即补采一次。

### 6.10 认证与 Web 安全

- 令牌换会话：前端从 URL hash 取令牌 → `POST /api/v1/session` → `HttpOnly; SameSite=Strict` cookie，随即清掉地址栏 hash。
- 所有 `/api/v1/*`（除 `/session`、`/healthz`）都校验会话——**即使监听在 127.0.0.1 也如此**，防止任意网页对本机端口发起 CSRF。
- 校验 `Host` 头属于允许列表（默认 `127.0.0.1:<port>`、`localhost:<port>` 及 `--public-host`），防 DNS rebinding。
- 变更请求要求 `Content-Type: application/json`（跨站表单无法伪造）。
- 监听非回环地址时，必须提供 `--tls-cert/--tls-key`，或显式 `--allow-insecure-http`（启动时打印警告）。
- 破坏性操作（delete node / delete cluster）要求请求体中带 `confirm: "<集群名>"`，服务端比对。
- `kurin serve --rotate-token` 轮换令牌并使所有会话失效。

---

## 7. API（v1）

所有路径同源、前缀 `/api/v1`，JSON 字段 snake_case。长任务一律 `202 + operation`。

| 方法与路径 | 用途 | 里程碑 |
|---|---|---|
| `POST /session` / `DELETE /session` | 登录 / 登出 | M1 |
| `GET /meta` | kurin 版本、组件版本表（`create config --print-versions`）、能力表 | M1 |
| `GET /clusters` | 列表 + 最近快照 + 当前活动操作 | M1 |
| `POST /clusters` | 登记：TOML 文本或向导 DTO；只保存，不安装 | M1 |
| `GET /clusters/{name}` | 详情（配置摘要、节点期望 vs 观测、快照） | M1 |
| `GET /clusters/{name}/config` | 当前修订 TOML（秘密已替换为哨兵）+ rev | M1 |
| `PUT /clusters/{name}/config` | 保存新修订，带 `base_rev` | M1 |
| `GET /clusters/{name}/config/revisions[/{rev}]` | 修订历史 / 某版内容 | M3 |
| `POST /configs/validate` | 校验，返回诊断 `{message, help, labels:[{offset,len,text}]}` | M1 |
| `POST /configs/render` | 向导 DTO → 规范 TOML | M2 |
| `POST /clusters/{name}/plan` | 生成 `PlanView`；`?check=true` 时做在线漂移探测（作为只读操作执行） | M1 |
| `POST /clusters/{name}/refresh` | 请求立即采集 | M1 |
| `POST /clusters/{name}/certs/check` | 证书报告 | M1 |
| `POST /clusters/{name}/operations` | 提交操作：`{kind, params, confirm?}` → 202 | M1（precheck）/ M2 / M3 |
| `POST /clusters/{name}/archive` | 移除纳管（不触碰远端）；有活动操作时 409 | M2 |
| `GET /operations?cluster=&state=&kind=` | 操作列表，分页 | M2 |
| `GET /operations/{id}` | 操作快照（状态 + 按阶段/节点聚合的进度） | M1 |
| `GET /operations/{id}/events` | SSE，支持 `Last-Event-ID` | M1 |
| `POST /operations/{id}/cancel` | 请求取消 | M2 |
| `POST /operations/{id}/retry` | 重新执行（新操作，`retry_of`） | M2 |
| `POST /nodes/probe` | （v1.1）向导“连通性测试”：对给定地址与认证执行 discover，返回 facts 或错误；不保存任何东西 | M2 |
| `POST /nodes/parse` | （v1.1）批量录入解析（IP 范围 / 多行文本 → 节点列表），与 CLI 快速参数共用解析器 | M2 |
| `GET /addons/catalog` | （v1.1）可用 addon 列表 + 兼容性 + values JSON Schema | M2 |
| `GET /clusters/{name}/addons` | （v1.1）已装 addon（读 kurin-state） | M2 |
| `GET /schema/cluster` | （v1.1）集群配置 JSON Schema（schemars 导出），表单帮助文本来源 | M2 |
| `GET /operations/{id}/logs?after=&limit=&node=&level=&q=` | （v1.1）日志分页查询与筛选；`/logs.download?format=log\|jsonl` 下载 | M2 |
| `GET /packages`、`POST /packages/import`、`POST /packages/{id}/verify`、`POST /packages/{id}/push` | （v1.1）包管理 | M3 |
| `GET /healthz` | 存活 | M1 |

`PlanView`：

```json
{"stages": [{"stage": "prepare", "tasks": [
  {"id": "prepare/sysctl@worker01", "node": "worker01", "describe": "...", "drift": "would-change: net.ipv4.ip_forward=0"}]}]}
```

错误码：400 语法、401 未登录、404、409（rev 冲突 / 集群已有活动操作 / 锁被 CLI 占用 / 重名）、422（校验失败，附诊断）、503（正在关闭）。

---

## 8. 前端设计

### 8.1 页面

| 页面 | 内容 |
|---|---|
| **集群总览** `/` | 表格：名称、发行版（kubeadm/k3s）、K8s 版本、节点 Ready x/y、健康徽标（健康 / 异常 / 不可达 / 过期）、证书最早到期、最近观测时间、当前操作（可点进）。15 秒轮询快照。 |
| **新建集群** `/clusters/new` | **表单向导是主入口**（详见 §8.2）；“导入 TOML”和“从模板开始”是次入口。 |
| **集群详情** `/clusters/:name` | Tab：概览（节点表、未运行 Pod、etcd、证书）· 节点（配置期望与观测合并展示；“添加节点”“删除节点”入口）· 配置（纯 Rust 行号同步 TOML 编辑器 + 行内诊断 + 保存）· 证书 · 操作历史 · 危险区（销毁集群、移除纳管，两者分开、文案说明差异）。 |
| **操作详情** `/operations/:id` | 上半部分：状态、耗时、**阶段 × 节点进度网格**（任务 key `<phase>/<kind>@<node>` 直接聚合，格子颜色：待执行/执行中/跳过/完成/已核对/告警/失败，点击格子过滤下方日志）；addon 阶段显示资源就绪表（来自 `Resource` 事件）。下半部分：**日志控制台**（§8.5）。按钮：取消 / 重新执行 / 下载日志。断线自动续读。 |
| **Addon** `/clusters/:name/addons` | 已装 addon（版本、状态、values 摘要）；目录卡片（分类、兼容性标签、不兼容时置灰并说明原因）；安装/升级对话框中的参数表单由 values-schema 自动生成；卸载需要确认。 |
| **包** `/packages` | 管理机本地缓存与已登记的包源：kind、版本、架构、大小、签名状态、SBOM 下载；导入（URI 或服务端路径）、校验、推送到仓库、制作 base 包（后台操作）。 |
| **操作列表** `/operations` | 按集群、类型、状态筛选。 |
| **关于** `/about` | kurin 版本、组件版本表、能力表、数据目录。 |

### 8.2 表单优先的创建向导（v1.1 重写）

目标：**不懂 TOML 也能建集群**。TOML 只是向导的产物，可以查看、导出，但不是必经步骤。

| 步骤 | 内容 | 交互细节 |
|---|---|---|
| 1. 模板 | 单节点体验 / 3 主 HA（kube-vip）/ 3 主 + LB 节点（kurin-lb）/ k3s 边缘 / 空白 | 选模板会预填后续步骤，随时可改 |
| 2. 基本信息 | 名称、发行版（kubeadm/k3s）、K8s 版本（下拉，来自 `/meta` 的版本表与已导入包）、运行时、区域（global/cn） | 不兼容的选项置灰并附原因（§8.3） |
| 3. 节点 | 可编辑表格：名称（可自动）、地址、内网地址、角色、SSH 覆盖、标签 | **批量录入**：粘贴多行 `IP 角色`，或输入 `192.168.10.11-13` 范围后选择角色，与 CLI 快速参数使用同一套解析（architecture/05）；**连通性测试**按钮逐节点执行 discover，回填架构、OS、CPU、内存、磁盘、sudo 状态，异常行标红 |
| 4. 认证 | 全局 SSH 用户、端口、认证方式（密码/私钥路径）、become；节点级覆盖在第 3 步 | 密码只提交到服务端内存/0600 存储，界面不回显（§6.6）；可勾选“用密码登录后改为密钥” |
| 5. 网络与高可用 | Pod/Service CIDR（默认值 + 冲突即时校验）、CNI 卡片选择（每种附简介与离线支持标记）、HA 模式与 VIP | VIP 落在节点地址或 CIDR 内时即时报错（复用服务端校验） |
| 6. 组件 | 私有仓库（无 / 节点上安装 zot·docker-registry·harbor / 外部）；addon 勾选（metrics-server、ingress、cert-manager、存储…），每个 addon 展开后是由 values-schema 生成的参数表单 | addon 依赖自动勾选并提示 |
| 7. 离线 | 选择已导入的包，或填写包 URI；自动检查该包是否覆盖所选版本、CNI、addon 与节点架构 | 缺什么列什么 |
| 8. 检查 | 服务端完整校验 + precheck（逐节点结果表）+ 计划预览（阶段 × 任务） | 有失败项时“创建”按钮不可用；告警项需要勾选“我已知晓” |
| 9. 确认 | 摘要表（与 CLI 快速创建的摘要同源）、TOML 预览（只读，可下载） | 提交后跳转到操作详情页 |

规则：

1. 向导状态是一个 DTO；每一步都调用 `POST /configs/render` 由 Rust 生成规范 TOML，再调用 `POST /configs/validate` 拿诊断，前端不复刻校验逻辑。
2. 想手改 TOML 时，在第 9 步点击“高级：编辑 TOML”，从此以 TOML 为准，不再回填表单（避免双向同步丢失注释）。
3. 集群创建后，详情页的“配置”Tab 默认显示**只读表单视图**，常用变更（加节点、启停 addon、改 addon 参数）走结构化动作，服务端用 toml_edit 生成新修订；TOML 编辑器作为“高级”入口保留。
4. 表单字段的帮助文本来自 JSON Schema 的 `description`（由 `kurin-config` 的文档注释通过 schemars 导出），保证与 `docs/reference/configuration.md` 一致。

### 8.3 能力约束来自后端

`GET /meta` 返回能力表（由 Rust 中与校验相邻的常量生成），例如：k3s 只支持 `flannel | none`；kube-ovn 离线不可用；k3s × kurin-lb 暂不支持；K8s ≥ 1.30。前端只用它**禁用选项并解释原因**，不在 TS 中复刻校验逻辑，最终结论仍以 validate 接口为准。

### 8.4 其他约定

- 文案集中在一个字典模块（`crates/kurin-ui/src/i18n/`），完整支持 `zh-CN` / `en`（596 键编译与单测强制对齐），运行时即时切换并持久化。
- 不使用任何 CDN；所有资源与 `app.css` 均打包/内嵌。
- TOML 编辑器为纯 Rust 轻量实现，无需按路由懒加载外部 JS 编辑器。

### 8.5 日志控制台（v1.1 新增）

数据来源：事件 v2（architecture/02 §3.10），每条都带毫秒级 UTC 时间戳和 `seq`。

```text
┌ 筛选：[节点 ▾] [阶段 ▾] [任务 ▾] [级别: info ▾] [仅错误/告警]  搜索: [________]  [跟随 ●] [相对时间] [下载 ▾] ┐
│ 10:21:03.412  INFO  cp-1     prepare/containerd-config   wrote /etc/containerd/config.toml (sha 3f2a…)     │
│ 10:21:03.977  INFO  cp-2     prepare/containerd-config   unchanged                                          │
│ ▸ 10:21:05.120  ──  cp-1     bootstrap/kubeadm-init      started                                  (1m42s)   │
│   10:21:05.388  OUT cp-1     │ [init] Using Kubernetes version: v1.33.1                                     │
│   10:21:06.002  OUT cp-1     │ [preflight] Running pre-flight checks                                        │
│   …                                                                                                         │
│ 10:22:47.501  DONE  cp-1     bootstrap/kubeadm-init      done in 1m42.381s                                  │
│ 10:23:10.004  RES   —        addons/ingress-nginx        Deployment ingress-nginx-controller 1/2 ready      │
│ 10:23:41.733  FAIL  worker-2 join/kubeadm-join           exit 1: [ERROR FileAvailable--etc-kubernetes-…]   │
└─────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

| 能力 | 说明 |
|---|---|
| 时间戳 | 默认本地时区的绝对时间（精确到毫秒），可切换为“相对操作开始”（`+01:42.381`）；悬停显示 UTC 原值 |
| 分组 | 每个任务的远端输出（`OUT`/`ERR` 行）折叠在任务行下，任务行显示耗时；失败的任务自动展开 |
| 筛选 | 节点、阶段、任务、级别（debug/info/warn/error）、流（kurin/stdout/stderr）；点击上方进度网格的格子即按“节点 + 任务”筛选 |
| 搜索 | 全文搜索并高亮，支持上一个/下一个；“跳到第一个错误” |
| 跟随 | 默认跟随最新输出；用户向上滚动时自动暂停，出现“回到最新”按钮 |
| 颜色 | 级别配色；远端输出中的 ANSI 颜色码在服务端去除并转换为样式片段（不在前端解析转义序列） |
| 规模 | 自研虚拟滚动（基于 `MountedData` 滚动偏移），十万行级别不卡；历史按 `seq` 分页加载 |
| 下载 | 当前筛选结果或完整日志，格式为 `.log`（人读，带时间戳）或 `.jsonl`（机读，与 `kurin logs --json` 一致） |
| 脱敏 | 服务端在事件入库前已替换秘密值；前端不做二次处理 |
| 资源跟踪 | `RES` 行来自就绪跟踪器；卡住时自动附带的 Pod 事件与容器日志尾部以子行展示 |

CLI 同样可以使用这些能力：`kurin logs --op <id> [--follow] [--node cp-1] [--level debug]`，以及执行时的 `--timestamps -v`。

---

## 9. 体积与资源

- 静态资源只嵌入 `.gz` 版本，响应带 `Content-Encoding: gzip`，运行时零压缩开销；不同时嵌入原文件/Brotli 副本。
- 预期增量来源：axum/hyper/tower、bundled SQLite、rustls 服务端、前端 gz 资源。**M1 结束时实测**两架构 release 二进制大小，写入本文档并设为 CI 告警阈值（建议增长不超过实测值 +10%）。
- 发布配方打印 `crates/kurin-ui/dist` 总量与二进制大小，便于追踪。

**v1.2 纯 Rust Dioxus 0.7 实测（2027-01-02，x86_64）**：

| 产物 | 大小 |
|---|---|
| `crates/kurin-ui/dist`（仅 `.gz`，11 个文件，含 7 个 snippets） | 832 KiB（主 `.wasm.gz` 730 KiB、`.js.gz` 13 KiB、`.css.gz` 5.5 KiB） |
| x86_64-unknown-linux-musl `kurin`（`--features ui`，`static-pie`） | 35,209,984 B（33.6 MiB；`tar.gz` **15,549,602 B**，较 v0.6.1 React 版减少 287 KB / -1.8%） |
| `kurin-ui` 桌面端（`--features desktop` release） | 10,472,736 B（10.0 MiB） |

> 注：Debian/Ubuntu 自带 `wasm-opt 108` 暂不支持 Rust 1.101 的 `misc 17` 指令，`scripts/build-ui.sh` 会自动回退保留 `wasm-release` 产物；升级 `binaryen >= 119` 后体积可进一步下降。

**历史基线 — WP-55 React 版实测（2026-10-28，`just release-musl`，`--features ui`）**：

| 产物 | 大小 |
|---|---|
| `web/dist`（仅 `.gz`，14 个文件） | 404 KiB |
| x86_64-unknown-linux-musl `kurin` | 34,312,544 B（32.7 MiB） |
| aarch64-unknown-linux-musl `kurin` | 27,591,912 B（26.3 MiB） |

同分支不带 `--features ui` 的 x86_64 musl 二进制为 27,720,880 B（26.4 MiB）；`serve`/axum/SQLite/rustls 与嵌入前端合计增量 6,591,664 B（+6.3 MiB，+23.8%）。CI 告警阈值按 x86_64 实测值 +10% 设为 37.7 MiB。
- 运行内存：广播通道有界、事件分页读取、前端事件列表虚拟滚动。

---

## 10. CLI 覆盖矩阵

| CLI | UI 形态 | 执行方式 | 里程碑 |
|---|---|---|---|
| `create config` | 向导 / 示例模板 / 导入 | `configs/render`、`clusters` | M1（导入）/ M2（向导） |
| `create config --print-versions` | 关于页、向导版本选择 | `meta` | M1 |
| `create cluster --dry-run [--check]` | 计划页（阶段 × 任务表，漂移标注） | `plan` | M1 |
| `precheck` | 逐节点检查结果表 | 只读操作 | M1 |
| `status` | 总览 + 详情概览 | Collector 快照 | M1 |
| `certs check` | 详情证书 Tab | 只读 | M1 |
| `create cluster [--resume]` | 向导最后一步 / 详情“安装” | 操作 `create` | M2 |
| `add nodes` | 详情“添加节点” | 操作 `add-nodes` | M2 |
| `delete node` | 节点行“删除” + 确认 | 操作 `delete-node` | M2 |
| `delete cluster` | 危险区“销毁集群” + 输入集群名确认 | 操作 `delete-cluster` | M2 |
| `upgrade [--dry-run] --with-kubernetes --batch` | 升级对话框：目标版本、批大小、计划预览 | 操作 `upgrade` | M3 |
| `certs renew [--force]` | 证书 Tab “续期” | 操作 `certs-renew` | M3 |
| `artifact --out --arch --with-kubernetes` / `package create\|inspect\|verify\|push` | 包页面：导入、校验、推送，在管理机上制作包 | 操作 `package`（无集群） | M3 |
| `addon list\|install\|upgrade\|remove` | Addon 页面，schema 表单 | 操作 `addon-*` | M2（安装/卸载）/ M3（升级） |
| `logs` | 操作详情页日志控制台 | SSE + 分页 | M2 |
| `create cluster --control-plane … --worker …`（快速参数） | 向导第 3 步批量录入（同一解析器） | `configs/render` | M2 |
| （新）移除纳管 / 重新执行 / 取消 / 历史 | 详情、操作页 | 服务端能力 | M2 |

M1 + M2 即满足“创建、销毁、多集群状态展示”的核心需求。

---

## 11. 实施里程碑与验收

> **v1.1：本节由 [`docs/architecture/06-dev-plan.md`](../architecture/06-dev-plan.md) 取代。** 对应关系：原 M0 → P0+P1；原 M1 → P5（后端只读）+ P6（前端只读页面）；原 M2 → P5/P6 的生命周期部分（含表单向导与日志控制台）；原 M3 → P6 末段 + P7。验收标准已逐条迁移到相应工作包。

---

## 12. 明确不做与后续触发条件

**v1 不做**：通用 K8s 资源管理（Deployment/Service 编辑等）、监控指标与告警、浏览器内交互式 SSH 终端、多用户 RBAC/SSO、服务端凭据库、私钥上传、前后端分离部署、多实例服务、远程 CLI 模式、纳管非 kurin 创建的集群（`kurin import --from-cluster` 只针对带 `kurin-state` 记录的集群）。

| 能力 | 触发条件 |
|---|---|
| 前后端分离部署（Nginx + server-only） | 有企业网关/门户集成需求，或 UI 迭代频率显著高于后端 |
| OpenAPI（utoipa） | 出现第三方 API 调用方 |
| RBAC / OIDC | 多人共用一个服务实例 |
| 服务端凭据库 | 需要在不落盘私钥文件的前提下管理集群，或多人共享时需隔离凭据 |
| 远程 CLI 模式（CLI 把操作提交给 server） | 多台管理机协作管理同一批集群 |
| PostgreSQL / 外部队列 | 多实例服务或测得 SQLite 写入瓶颈 |

---

## 13. 决策记录

| # | 决策 | 结论 |
|---|---|---|
| D1 | 前端工程 | （v1.2）同仓 `crates/kurin-ui`（纯 Rust），独立 feature 控制 `web` / `desktop` |
| D2 | 交付 | Web 端嵌入单二进制 `kurin serve`；同时预留可选 `dioxus-desktop` 原生桌面端 |
| D3 | 前端栈 | （v1.2）Dioxus 0.7 + 内嵌 CSS + 自研 `platform`（fetch/EventSource & reqwest/SSE）+ 纯 Rust TOML 编辑器/Schema 表单/虚拟滚动日志控制台 |
| D4 | 后端栈 | （v1.2）axum + SSE + rusqlite（WAL）+ `crates/kurin-api` 共享 DTO + toml_edit；TLS 用 rustls（可选） |
| D5 | 代码结构 | （v1.2）`crates/kurin-api` + `crates/kurin-ops` + `crates/kurin-server` + `crates/kurin-ui`，由 bin 的 feature `ui` 引入 `kurin-server` |
| D6 | 默认构建 | 不含 UI、无需 Node；发布构建含 UI |
| D7 | 集群身份 | 集群 `name` 唯一，v1 不支持改名 |
| D8 | 恢复语义 | 中断 → `interrupted` → 幂等重跑；不做回滚、不做人工核对流程 |
| D9 | 互斥 | 跨进程 flock（CLI 与 Web 共用）+ 数据库部分唯一索引 |
| D10 | 秘密 | 存储与 CLI 同信任级（0600）；API/事件不回显；哨兵回写 |
| D11 | 安全 | 始终需要令牌；回环默认；非回环需 TLS 或显式放行 |
| D12 | 事件兼容 | 现有 `--json` 事件不改，Web 事件外包信封 |
| D13 | 首个可用版本 | （v1.1）06-dev-plan 的 P0～P6 中标为“首版必需”的工作包 |
| D14 | 创建方式 | （v1.1）表单向导为主，TOML 为高级/导出；addon 参数表单由 JSON Schema 生成 |
| D15 | 日志 | （v1.1）带毫秒时间戳的结构化日志控制台，远端输出逐行可见，日志行存 JSONL 文件、结构化事件存 SQLite |
