# Web UI

`kurin serve` 在同一个二进制里启动 HTTP 服务并托管内嵌的纯 Rust Dioxus 0.7
WASM 前端（`crates/kurin-ui`）。release 二进制默认包含 UI；源码构建需要
`--features ui` 和已构建的 `crates/kurin-ui/dist`（见 [安装](install.md)）。
如需本机原生窗口运行，也可单独构建桌面壳（`just desktop-build`，即
`cargo build --release -p kurin-ui --features desktop`）。

## 启动

```bash
kurin serve
```

默认：

- 监听 `127.0.0.1:7080`（只绑定回环地址）
- 数据目录 `$XDG_DATA_HOME/kurin`，未设置时为 `~/.local/share/kurin`
- 首次启动生成 256-bit 访问令牌，写入 `<data-dir>/token`（0600），并在
  终端**只打印一次**登录链接：

```text
登录链接（仅此一次）：http://127.0.0.1:7080/#token=<token>
```

浏览器打开该链接后，前端用 URL fragment 里的 token 换取
`kurin_session` cookie，随后跳转到集群列表。token 不会出现在后续请求的
URL 或 Referer 中。

常用参数：

| 参数 | 说明 |
|---|---|
| `--listen <ADDR>` | 监听地址，默认 `127.0.0.1:7080` |
| `--data-dir <DIR>` | 数据目录（token、`kurin.db`） |
| `--public-host <HOST>` | 额外允许的 `Host` 头，可重复；也用于生成登录链接 |
| `--tls-cert <FILE>` / `--tls-key <FILE>` | PEM 证书链与私钥，启用 HTTPS |
| `--allow-insecure-http` | 允许在非回环地址上使用明文 HTTP（不推荐） |
| `--rotate-token` | 重新生成 token，使所有现有会话失效 |
| `--admin-username <USER>` | 管理员用户名（也支持 `KURIN_ADMIN_USERNAME`，默认 `admin`） |
| `--admin-password-file <FILE>` | 初始管理员密码文件（也支持 `KURIN_ADMIN_PASSWORD` / `KURIN_ADMIN_PASSWORD_HASH`） |
| `--reset-admin-password` | 启动时强制用环境变量/密码文件覆盖已持久化的 `<data-dir>/auth.json` |
| `--disable-token` | 禁用访问令牌登录，仅允许账号密码登录（需先配置密码；也支持 `KURIN_DISABLE_TOKEN=1`） |
| `--max-concurrent-ops <N>` | 全局并发操作上限，默认 2 |
| `--max-upload-parallel <N>` | 单次操作的并发载荷上传上限，默认 4 |

## 账号密码登录与在线修改密码

除一次性访问令牌外，`kurin serve` 支持**账号密码登录**（bcrypt 哈希持久化在 `<data-dir>/auth.json`，权限 `0600`）并内置登录失败防爆破限流（单 IP 5 分钟内失败 10 次触发 HTTP 429 冷却）：

- **启动时配置初始账号密码**（适合 Docker Compose `.env`）：
  ```bash
  KURIN_ADMIN_USERNAME=admin \
  KURIN_ADMIN_PASSWORD='YourStrongPassword!' \
  kurin serve --listen 0.0.0.0:7080 --allow-insecure-http --public-host 10.2.30.42:7080
  ```
  也支持直接传预生成的 bcrypt 哈希 `KURIN_ADMIN_PASSWORD_HASH` 或 `--admin-password-file <FILE>`。
- **UI 内在线设置与修改密码**：
  - 登录后点击顶部栏右上角的 **「设置密码 / 修改密码」** 即可在线初始化或修改管理员用户名与密码（至少 8 位）。
  - 修改成功后立即持久化到 `<data-dir>/auth.json` 并吊销所有其他设备上的旧会话（当前浏览器自动无缝换发新 Cookie）。
  - **重启保护**：通过 UI 修改过的密码在容器/服务重启时会被保留，不会被 `.env` 中的旧初始密码覆盖；如需忘记密码强制重置，可使用令牌登录重置，或在启动时追加 `--reset-admin-password`（或 `KURIN_RESET_ADMIN_PASSWORD=1`）。
- **令牌登录开关**：
  - 配置账号密码后，默认**账号密码为主、访问令牌保留为应急备用**（登录页自动优先展示账号密码表单，并可切换至访问令牌）。
  - 如需彻底关闭令牌登录，启动时加 `--disable-token`（或 `KURIN_DISABLE_TOKEN=1`）。

## 访问方式

### 本机

直接打开启动时打印的 `http://127.0.0.1:7080/#token=…`。

### 远程（推荐 SSH 隧道）

保持默认的回环绑定，通过 SSH 转发访问，不暴露任何端口：

```bash
ssh -L 7080:127.0.0.1:7080 user@control-host
# 然后在本地浏览器打开 http://127.0.0.1:7080/#token=…
```

如果 token 已丢失，在控制机上重新生成并复制新链接：

```bash
kurin serve --rotate-token
```

### 直接暴露端口

非回环监听必须显式选择 TLS 或明文 HTTP：

```bash
# 明文（仅限受信任的内网/防火墙后；token 和 cookie 会以明文传输）
kurin serve --listen 0.0.0.0:7080 --allow-insecure-http \
  --public-host kurin.example.com:7080

# TLS
kurin serve --listen 0.0.0.0:7080 \
  --tls-cert /etc/kurin/tls/fullchain.pem \
  --tls-key  /etc/kurin/tls/privkey.pem \
  --public-host kurin.example.com
```

`--public-host` 同时参与 `Host` 头白名单和登录链接的 authority。反向代理
（Nginx/Traefik）转发时，把外部域名写进 `--public-host`，并保持
`X-Forwarded-*` 头；TLS 可以在代理层终止，kurin 侧继续监听回环。

### `forbidden-host`

浏览器访问 `http://192.168.73.11:7080` 却返回：

```json
{"code":"forbidden-host","message":"Host 头不在允许列表：192.168.73.11:7080"}
```

说明服务启动时没有把这个地址加入白名单。加 `--public-host` 重启即可：

```bash
kurin serve --listen 0.0.0.0:7080 --allow-insecure-http \
  --public-host 192.168.73.11:7080
```

Docker 同理，把 `--public-host 192.168.73.11:7080` 加到 `serve` 参数里。
用 SSH 隧道访问时不需要它（Host 是 `127.0.0.1`/`localhost`）。

### Docker

```bash
docker run -d --name kurin \
  -p 127.0.0.1:7080:7080 \
  -v kurin-data:/data \
  willdockerhub/kurin:latest \
  serve --listen 0.0.0.0:7080 --allow-insecure-http
docker logs kurin   # 复制一次性登录链接
```

完整说明（TLS、卷、反向代理、CLI 模式）见
[Docker 运行 CLI 与 UI](../docker/README.md)。

## 界面功能

| 页面 | 功能 |
|---|---|
| 集群列表 `/` | 集群生命周期、接入方式、实时 K8s 版本、漂移标记、健康摘要、**纳管已有集群（Kubeconfig）** |
| 新建集群 `/clusters/new` | 9 步向导：名称/发行版/节点/网络/CNI/HA/SSH/addon/确认 |
| 集群详情 `/clusters/:name` | 漂移横幅与一键同步、节点、配置（含 Kubeconfig 管理）、资源、证书、危险区（加/删节点、销毁） |
| 操作 `/operations`、`/operations/:id` | 阶段×节点网格、实时日志、筛选/搜索/跟随/下载、取消与重试 |
| Addon `/clusters/:name/addons` | 安装/升级/卸载、values 编辑、危险操作确认 |
| 包 `/packages` | 导入/校验/推送/制作 base 包、升级预览与执行、证书续期、TOML 编辑 |
| 关于 `/about` | 版本与构建信息 |

操作在服务端执行：关闭浏览器不会中断安装，重新打开后从断点继续显示日志。
服务重启后，进行中的操作标记为 `interrupted`，可在界面上重试（`retry_of`）。

## 纳管已有集群（最小权限 Kubeconfig 模式）

如果集群已经存在（无论是通过 `kurin` CLI、`kubeadm` 还是 `k3s` 部署），无需
重新运行 `create`，也不必把节点的 root SSH 密码或私钥长期交给常驻的 Web UI。
点击集群列表页右上角（或空态页）的 **「纳管已有集群」**，粘贴一份 Kubernetes
`kubeconfig` 即可立即接入并开始每 60 秒的健康巡检。

### 两级权限模型

| 权限级别 | 适用场景 | 所需凭据 | 安全性 |
|---|---|---|---|
| **日常纳管与观测** | 导入已有集群、节点/Pod/etcd 健康巡检、配置漂移检测、Addon 发现 | 仅需一份 `kubeconfig`（推荐只读 ServiceAccount） | 无宿主机 SSH 权限，可做到 K8s 严格只读 |
| **宿主机 OS 级变更** | 扩容节点、K8s 版本滚动升级、删节点/销毁集群、节点证书续签 | **单次临时 SSH 凭据**（弹窗填写） | 仅存在于内存，**不落盘、不写入 SQLite**，执行完毕即销毁（临时 PEM 私钥 `0600` 自动删除） |

默认情况下，通过 `kubeconfig` 纳管的集群会自动写入 `state-record = false`
和 `[ssh.auth] method = "none"`，做到**零集群内自定义 ConfigMap 写入**。如需后续
变更操作继续写入 `kube-system/kurin-state`，可在弹窗中勾选对应选项。

### 生成最小权限只读 Kubeconfig（示例）

以下 RBAC 清单仅授予 `kurin serve` 所需的只读权限（`secrets` 权限为可选项，
用于从 Helm Release Secret 发现已装 Addon；不授予时自动降级跳过）：

```yaml
apiVersion: v1
kind: ServiceAccount
metadata:
  name: kurin-viewer
  namespace: kube-system
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: kurin-viewer
rules:
  - apiGroups: [""]
    resources: ["nodes", "pods"]
    verbs: ["get", "list"]
  - apiGroups: ["apps"]
    resources: ["daemonsets"]
    verbs: ["get", "list"]
  - apiGroups: [""]
    resources: ["configmaps"]
    resourceNames: ["kubeadm-config", "kurin-state"]
    verbs: ["get"]
  # 可选：若希望自动发现 Helm 已装 Addon，保留以下规则；不需要可删除
  - apiGroups: [""]
    resources: ["secrets"]
    verbs: ["list"]
  - nonResourceURLs: ["/version", "/healthz", "/healthz/etcd", "/readyz"]
    verbs: ["get"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: kurin-viewer
subjects:
  - kind: ServiceAccount
    name: kurin-viewer
    namespace: kube-system
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: kurin-viewer
```

应用后生成对应的 kubeconfig（按需调整 Token 有效期）：

```bash
kubectl apply -f kurin-viewer-rbac.yaml
TOKEN="$(kubectl -n kube-system create token kurin-viewer --duration=8760h)"
SERVER="$(kubectl config view --minify -o jsonpath='{.clusters[0].cluster.server}')"
CA="$(kubectl config view --raw --minify -o jsonpath='{.clusters[0].cluster.certificate-authority-data}')"

cat > kurin-viewer.kubeconfig <<EOF
apiVersion: v1
kind: Config
clusters:
- name: my-cluster
  cluster:
    server: ${SERVER}
    certificate-authority-data: ${CA}
contexts:
- name: kurin-viewer@my-cluster
  context:
    cluster: my-cluster
    user: kurin-viewer
current-context: kurin-viewer@my-cluster
users:
- name: kurin-viewer
  user:
    token: ${TOKEN}
EOF
```

将其粘贴进 UI 的 **「纳管已有集群」** 弹窗即可。后续如需更换或清除已保存的
kubeconfig，可在集群详情页 **配置** 标签页点击 **「配置 / 更换 Kubeconfig」**
（保存前会自动校验 `/version` 连通性）。

## 配置漂移检测与一键同步

`kurin` 不再盲信静态 `kube-system/kurin-state` 记录，而是以 **Kubernetes 原生 API
实时状态** 为唯一事实源：

- **自动检测带外变更**：即使有人绕过 UI（例如直接用宿主机 CLI、`kubeadm upgrade`、
  `kubectl delete node` 或 `helm uninstall`）修改了集群，后台巡检也会自动发现：
  - **版本漂移**：配置记录的 Kubernetes 版本 ≠ API Server `/version` 实测版本（列表页主显实测版本并附「漂移」标签）；
  - **未纳管节点**：集群中已存在但本地配置未记录的节点（节点列表直接展示其 `InternalIP`）；
  - **缺失节点**：本地配置已声明的 `control-plane`/`worker` 节点在集群中已不存在（`lb` 与 `registry` 节点不会误报）。
- **一键同步回配置**：在集群详情页顶部的黄色漂移横幅点击 **「同步集群现状到配置」**，
  服务端会调用 `toml_edit` 生成新配置修订（完整保留注释、SSH 凭据、Addon、Registry
  配置与 `lb`/`registry` 节点），与当前真实集群重新对齐。

## 数据与状态

| 路径 | 内容 |
|---|---|
| `<data-dir>/token` | 访问令牌（0600） |
| `<data-dir>/kurin.db` | 集群/操作/会话数据库 |
| `~/.cache/kurin/` | 制品与镜像缓存（与 CLI 共用） |
| `~/.local/state/kurin/runs/` | `--resume` 运行状态（0600） |
| `~/.cache/kurin/clusters/<name>/` | 集群 kubeconfig 等状态 |

`--data-dir` 决定前两项；容器里默认 `XDG_DATA_HOME=/data`，挂载一个卷即可
持久化。

## 安全基线

- 默认只监听回环地址；非回环必须显式 TLS 或 `--allow-insecure-http`。
- `Host` 头白名单，防 DNS rebinding。
- 变更类请求只接受 `application/json`（防 CSRF 表单）。
- 会话 cookie `SameSite=Strict`；`--rotate-token` 立即注销所有会话。
- 令牌只打印一次；丢失后用 `--rotate-token` 重新生成，不要从日志里找旧值。

更完整的设计见 [UI 架构](../ui/ui-architecture-final.md) §6.10。