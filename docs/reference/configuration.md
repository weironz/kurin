# 配置参考（schema v1alpha1 / v1alpha2）

配置是**声明式**的：只描述"想要什么"，执行顺序由 planner 决定。TOML 为主格式，
YAML（`.yaml`/`.yml`）同构支持。未知字段直接报错（防拼写错误静默生效），
未知版本报错（当前接受 `v1alpha1` 与 `v1alpha2`，见下节）。

## 版本与迁移

当前构建同时接受两个 schema 版本。加载器按 `version` 字段分派（不看扩展名），
两者都转换为同一个内部模型 `ClusterSpec`，因此所有操作、计划与快照对两个版本
完全一致。

| 版本 | 状态 | 说明 |
|---|---|---|
| `v1alpha1` | 继续支持（长期可读，行为不变） | 本文其余章节描述的字段 |
| `v1alpha2` | 新配置的默认版本 | `kurin create config` 默认输出；见下方对照表 |

```bash
kurin config migrate -f old.toml            # 打印到 stdout
kurin config migrate -f old.toml -o new.toml
```

迁移用 `toml_edit` 做结构化重写，**保留注释、空行与键顺序**。写盘前会验证：
迁移后的文件必须能加载，且加载出的 `ClusterSpec` 与原始 v1alpha1 完全相等。
无法自动迁移的字段直接报错并给出人工步骤（例如 YAML 输入、`[storage]` 写了
`kind = "nfs"` 却缺 `server`/`path`、`[storage]` 有 server/path 却没有 kind）。

## 从命令行快速创建

完整示例见 [纯命令行快速部署](../getting-started/cli-quickstart.md)。

`kurin create cluster` 与 `kurin create config` 可以完全不带配置文件：命令行
参数先被解析成一份**结构化补丁**，合并进 v1alpha2 文档，再走与文件完全相同的
加载、默认值与校验流程（同一个 `ClusterSpec`、同一条执行路径）。因此快速创建
不存在"另一套安装逻辑"。

```bash
# 单节点，交互输入 root 密码
kurin create cluster --name demo --control-plane 192.168.10.11 --ask-pass

# 3 主 3 从 + kube-vip，密码取自环境变量
kurin create cluster --name prod \
  --control-plane 192.168.10.11-13 \
  --worker 192.168.10.21,192.168.10.22,192.168.10.23 \
  --vip 192.168.10.100 \
  --ssh-user root --ssh-password-env KURIN_SSH_PASSWORD \
  --kubernetes 1.36.6 --cni cilium --addon metrics-server --addon ingress-nginx

# 只生成配置，不安装（参数与 create cluster 完全相同）
kurin create config --name prod --control-plane 192.168.10.11-13 \
  --worker 192.168.10.21-23 --vip 192.168.10.100 > prod.kurin.toml

# 在已有文件上临时覆盖
kurin create cluster -f prod.kurin.toml --set network.pod-cidr=10.244.0.0/16 --cni calico
```

### 节点参数

| 参数 | 说明 |
|---|---|
| `--control-plane <IPS>` / `--worker <IPS>` / `--lb <IPS>` / `--registry <IPS>` | 逗号分隔的 IPv4 列表；支持末段范围 `192.168.10.11-13` 与完整范围 `192.168.10.11-192.168.10.13`；单次展开上限 512 个地址；IPv6 明确拒绝。可重复 |
| `--node <KV>` | 精确描述单个节点：`name=…,address=…,role=…[,internal-address=…][,user=…][,port=…][,password-env=…][,password-file=…][,key=…][,labels=k=v;k2=v2]`。可重复，可与上面的列表混用 |
| `--node-name <STRATEGY>` | `role-index`（默认，`cp-1`/`worker-1`/`lb-1`/`registry-1`）、`hostname`（discover 后改用节点主机名，非 DNS-1123 或重名时回退并告警）、`ip`（地址中的 `.` 换成 `-`） |

同一地址出现在两个节点上由加载期校验拒绝（`address`/`internal-address` 都参与）。

### 认证参数

| 参数 | 落盘形式 |
|---|---|
| `--ssh-user` / `--ssh-port` | `ssh.user` / `ssh.port` |
| `--ssh-key <PATH>` / `--ssh-key-passphrase-env <VAR>` | `ssh.auth.method = "private_key"`，`key-path`，`passphrase = { env = "VAR" }` |
| `--ask-pass` | 交互输入（不回显），只存在于本进程内存；落盘 `password = { env = "KURIN_SSH_PASSWORD" }` |
| `--ssh-password-env <VAR>` | `password = { env = "VAR" }` |
| `--ssh-password-file <PATH>` | `password = { file = "PATH" }`（文件权限宽于 `0600` 时告警） |
| `-p, --ssh-password <PW>` | **会打印告警**（密码进入 shell 历史与 `ps`）；落盘只写 `{ env = "KURIN_SSH_PASSWORD" }`，并提示后续操作前导出该变量 |
| `--setup-ssh-key [PUB]` | 先用密码会话把控制机公钥（默认 `~/.ssh/id_ed25519.pub`；不存在时生成 ed25519 密钥对，私钥 `0600`；只有私钥时反推 `.pub`）幂等追加到每个节点登录用户的 `~/.ssh/authorized_keys`（已存在则跳过；`~/.ssh` `0700`、文件 `0600`），验证私钥可登录后，落盘改为 `ssh.auth.method = "private_key"` + `key-path`（含每节点的密码覆盖）。仅 `create cluster`；`--dry-run` 拒绝 |

明文密码（`-p`、`--ask-pass`、`--ask-become-pass`）**永远不会写进配置文件**：
文件里只有秘密引用，值只在本进程内存中，并在 `kurin-ops::prepare` 解析一次后
注册进日志脱敏表。

### 集群参数

| 参数 | 对应配置 |
|---|---|
| `--name <N>` | `name`（无 `-f` 时必填） |
| `--kubernetes <V>` | `kubernetes.version`（前导 `v` 可省略）；在线 create 默认 1.38.0，其他受支持版本（≥1.30）在线动态解析制品 pin；离线用 base 包 |
| `--distribution kubeadm\|k3s` | `kubernetes.distribution` |
| `--runtime containerd\|crio` | `runtime.kind` |
| `--cni calico\|flannel\|cilium\|kube-ovn\|none` | `network.cni.kind` |
| `--pod-cidr` / `--service-cidr` / `--dns-domain` | `network.*` |
| `--vip <IP>` / `--ha-mode kube-vip\|kurin-lb\|external-endpoint` | `ha.*` |
| `--zone global\|cn` | `artifacts.zone`（显式给出时总是写入，以便覆盖文件中的值） |
| `--package <URI>`（可重复） | 路径含 `/os/` 段或 `os-…` 名字的归入 `packages.os`，其余为 `packages.base`（base 最多一个） |
| `--offline <DIR\|URI>` | 含 `://` 时等价于 `--package`，否则写 `artifacts.offline-dir` |
| `--addon <NAME>[=<VERSION>]`（可重复） | `addons.<name>.enabled = true`（及 `version`） |
| `--addon-set <NAME>.<KEY>=<VAL>`（可重复） | `addons.<name>.values.<KEY>`，`KEY` 可再用 `.` 嵌套 |
| `--set <PATH>=<VAL>`（可重复） | 任意字段；`PATH` 用配置文件的 kebab-case 点分路径。`VAL` 按 TOML 字面量解析（`true`、`3`、`"x"`、`[1,2]`），解析失败则当作字符串 |

### 合并顺序

1. `-f` 文件（v1alpha1 会先按 `kurin config migrate` 的规则迁移为 v1alpha2，保留注释）；
2. 节点参数（`--control-plane`/`--worker`/`--lb`/`--registry`/`--node`）**追加**到 `[nodes]`；
3. 具名参数（`--name`、`--cni`、`--vip`…）**覆盖**文件中的同名字段；
4. `--set` 最后执行，可覆盖以上任何结果。

没有 `-f` 时从 `version = "v1alpha2"` 的空文档出发，因此 `--name` 与至少一个
控制面节点（`--control-plane` 或带 `role=control-plane` 的 `--node`）是必需的。
合并结果走完整校验；诊断的源码文本是合并后的 TOML，标题为
**“来自命令行参数”**，指向参数而不是某个文件。

### 摘要、确认与落盘

执行前先 discover（架构、OS、sudo、资源），然后打印集群摘要表（节点、地址、
角色、架构、OS、CPU、内存、认证方式、addon 列表）。未加 `--yes` 时需要交互确认；
**stdin 不是终端且没有 `--yes` 时直接报错**，不会静默继续。

| 参数 | 行为 |
|---|---|
| `--save <PATH>` | 写出等价配置；默认 `./<name>.kurin.toml` |
| `--no-save` | 不写文件 |
| `--force-save` | 文件已存在且内容不同时覆盖（默认拒绝覆盖） |

`create config` 把合并结果打印到 stdout（`--save` 时同时写文件）；`--dry-run`
不确认、不落盘，只打印摘要与计划。

## JSON Schema

`kurin config schema [--version v1alpha2]` 打印该版本的 JSON Schema（默认
`v1alpha2`，`v1alpha1` 仍可导出）。Schema 由 `kurin-config` 的配置类型直接
派生（`schemars`），字段文档注释即 `description`，`deny_unknown_fields` 即
`additionalProperties: false`，因此与加载器接受的文档形状不会漂移。

v1alpha2 的导出结果入库于 `docs/schema/cluster.v1alpha2.json`，供 Web 表单与
外部工具引用：

```bash
just schema        # 重新生成 docs/schema/cluster.v1alpha2.json
cargo test -p kurin-config --test json_schema   # 校验入库文件未漂移
```

测试同时用 `jsonschema` 校验全部样例配置：v1alpha1 样例对 v1alpha1 schema，
迁移后的 v1alpha2 文档（以及 v1alpha2 样例）对 v1alpha2 schema。

### v1alpha1 → v1alpha2 对照表

| 主题 | v1alpha1 | v1alpha2 |
|---|---|---|
| 版本 | `version = "v1alpha1"` | `version = "v1alpha2"` |
| 发行版 | `[kubernetes] distribution = "k8s" \| "k3s"` | `"kubeadm" \| "k3s"`（`"k8s"` 仍作为别名接受） |
| 容器运行时 | `[kubernetes] runtime = "containerd" \| "crio"` | `[runtime] kind = "containerd" \| "crio"` |
| 动态存储 | `[storage] kind/default/server/path` | `[addons.local-path]` / `[addons.nfs-subdir]`；`values` 中写 `default-class`、`server`、`path` |
| addon | 无 | `[addons.<name>] enabled/version/source/values/raw-values` |
| 包来源 | `[artifacts] offline-dir/zone` | `[packages] base/os/delivery/verify/trusted-keys`；`[artifacts]` 继续接受 |
| 私有仓库 | `[registry] kind = docker-registry \| zot \| harbor`（有 registry 节点时必填） | 同上，另加 `kind = "external"`（`address`、`ca-file`、`namespace`）；`role = "registry"` 节点未写 kind 时默认 `zot` |
| SSH 提权/主机密钥 | `[ssh] become/become-password/known-hosts` | 相同 |
| 加固档位 | ❌ 拒绝（报错提示先 `kurin config migrate`） | `[kubernetes] profile = "default" \| "cis"`（WP-75） |

v1alpha2 示例（`kurin create config` 的输出）：

```toml
version = "v1alpha2"
name = "prod"
# 可选：设为 false 可禁止向 kube-system 写入 kurin-state ConfigMap（默认 true）
# state-record = false

[kubernetes]
version = "1.38.0"
distribution = "kubeadm"        # "kubeadm"（原 "k8s"）| "k3s"

[runtime]
kind = "containerd"             # "containerd" | "crio"

[network.cni]
kind = "calico"

[ssh]
user = "root"

[ssh.auth]
method = "password"
password = { env = "KURIN_SSH_PASSWORD" }

[nodes.cp-1]
address = "192.168.10.11"
role = "control-plane"

[addons.metrics-server]
enabled = true

[addons.local-path]             # 取代 v1alpha1 的 [storage]
enabled = true
values = { default-class = true }
```

### `[addons.<name>]`（v1alpha2）

| 字段 | 含义 |
|---|---|
| `enabled` | 是否安装；声明该表即默认 `true`，写 `false` 可关闭 |
| `version` | addon 版本；不写取内置目录/包里的默认版本 |
| `source` | 外部 addon 包（`oci://…`、`file://…`） |
| `values` | 受 addon 的 values schema 校验的参数（WP-41） |
| `raw-values` | 透传给 Helm、**不校验**的高级参数 |

values 的合并顺序为 `defaults` → addon 内置推荐值（`values.yaml.j2` 按集群
上下文渲染）→ 用户 `values` → `raw-values`，后者覆盖前者。用户 `values` 中
未在 schema 里声明的 key 会在渲染期报错，诊断指向
`addons.<name>.values.<path>` 及配置文件对应行。`values` 与 `raw-values` 里
都可以写秘密引用 `{ env = "VAR" }` / `{ file = "/path" }`：渲染时在内存中
解析一次，并注册到脱敏器，不会出现在日志、事件或错误文本里。

内置 addon 名单（版本见 `addons/<name>/addon.yaml` 与各 README）：
`metrics-server` 0.9.0、`local-path` 0.0.31、`nfs-subdir` 4.0.2、
`ingress-nginx` 1.15.1、`envoy-gateway` 1.10.1、`cert-manager` 1.21.3、
`metallb` 0.16.1、`headlamp` 0.46.0、`kube-prometheus-stack` 0.94.2。名单之外的名字必须带
`source`（外部包），否则加载期报 `unknown addon`。`addons.local-path` 与
`addons.nfs-subdir` 不能同时启用（一个集群只有一个动态存储
provisioner）。常用参数（受各 addon 的 values schema 校验）见
`addons/<name>/README.md`；`zone = "cn"` 时 values 模板自动把镜像源换成
`*.m.daocloud.io`（digest 与上游一致，`scripts/check-mirrors.sh` 持续校验）。

`kurin addon install|upgrade|remove` 会按需改写这一节（`toml_edit`，注释保留；
`--no-save` 关闭），所以“配置即真相”仍然成立：安装成功后条目变成
`enabled = true`（`remove` 置 `false`），`upgrade` 写入目录提供的 `version`。
改写只在操作成功后发生。`--set k=v` 与 `--values f.yaml` 合并进 `values`，
写入前按 addon 的 values schema 校验。

### `[packages]`（v1alpha2）

| 字段 | 含义 |
|---|---|
| `base` | base 包 URI（`oci-layout://DIR` / `file://X.tar[.zst]`）；不写用内置清单。`oci://` 需先 `kurin package pull`（WP-33） |
| `os` | 按 OS 的包 URI 列表（04 §3.4 `os` 包，`kurin package create os` 制作，目标见 `docs/reference/command-matrix.md` 的 OS 支持矩阵：ubuntu-24.04 / ubuntu-22.04 / debian-12 / rocky-9 / rhel-9 / almalinux-9 / openeuler-24.03 / kylin-10）；不写时从 base 包的 os 行按节点 facts（OS id + 版本前缀、架构）自动匹配。**离线运行必须能匹配**：任何一个节点匹配不到都在校验期报错（WP-38），错误信息列出每个候选行被拒绝的原因 |
| `delivery` | `auto`（默认；配置了 `[registry]` 时用 `registry`，否则 `preload`）\| `preload` \| `registry` \| `seed`（WP-77，仅 v1alpha2；见下文「种子仓库」） |
| `verify` | `none`（默认）\| `digest` \| `signature` |
| `trusted-keys` | cosign 公钥路径列表；`verify = "signature"` 时必填且文件必须存在（加载期校验） |

`verify = "signature"` 时包必须带有能被任一 `trusted-keys` 公钥验证的 cosign
签名（挂在包 index 上的 referrer），否则直接拒绝——未签名的包无法通过。签名
校验之上仍会全量重哈希 digest 闭包。`verify = "digest"` 行为不变（只重哈希，
不要求签名）。

#### 官方包与公钥

官方包（`ghcr.io/weironz/kurin/…`）由发布 CI 用 cosign 签名。验证公钥随每个
release 发布，获取方式：

```bash
# 方式一：从 GitHub release 附件下载
curl -fsSLO https://github.com/weironz/kurin/releases/latest/download/cosign.pub

# 方式二：用 cosign 直接导出（私钥持有者）
cosign public-key --key cosign.key > cosign.pub
```

下载后核对内容（建议把指纹记录在受信任的地方），然后在配置里固定：

```toml
[packages]
base = "oci://ghcr.io/weironz/kurin/base:v0.6.0-kubeadm"
verify = "signature"
trusted-keys = ["/etc/kurin/cosign.pub"]
```

命令行侧等价于 `kurin package verify <src> --key cosign.pub`；`--key` 可重复
给出多把公钥，任一把验证通过即可。

行为（WP-34）：

- `base` 与 `[artifacts] offline-dir` 互斥（同一运行只有一个载荷来
  源）；`verify = "signature"` 必须给出 `trusted-keys`。
- 选中 base 包后，`create cluster` 在 discover 之后校验覆盖性：包必
  须覆盖所选 K8s 版本、发行版、CNI 和每个节点架构（来自 facts），
  缺什么列什么。校验失败在校验期中止，不会开始安装。
- 兼容读取器：`offline-dir` / `--offline <DIR>` 指向旧 bundle 目录
  （有 `kurin-manifest.json`、无 `oci-layout`）时行为与之前完全一致；
  一个裸路径如果其实是包（layout 目录或 `.tar`/`.tar.zst`），会被识
  别为包。
- `--offline <URI>` 等价于 `--package <URI>`（`/os/` 路径归入
  `packages.os`，其余为 base）。
- 本版本只做校验与计划：从包真正分发载荷（preload/registry）由
  WP-35/36 提供，因此选中包的**变更**运行会明确报错而不是悄悄回
  联网下载；`--dry-run` 可完整走通计划。

完整字段一览（v1alpha1），按段组织：

```toml
version = "v1alpha1"          # 必填，schema 版本
name   = "prod"               # 集群名（kubeconfig context、状态文件、日志用）

# ── kubernetes ─────────────────────────────────────────────────
[kubernetes]
version       = "1.38.0"      # 目标版本（semver；缺省用编译期默认）
distribution  = "k8s"         # "k8s"（kubeadm 轨道，默认）| "k3s"

# ── network ────────────────────────────────────────────────────
[network]
pod-cidr     = "10.233.64.0/18"   # 缺省 10.233.64.0/18；k3s 用 10.42.0.0/16
service-cidr = "10.233.0.0/18"    # 缺省 10.233.0.0/18；k3s 用 10.43.0.0/16
dns-domain   = "cluster.local"    # 缺省 cluster.local

[network.cni]                    # 互斥 tagged enum；改 kind 需要重建集群
kind = "calico"                  # "calico" | "flannel" | "cilium" | "kube-ovn" | "none"
# offline bundle carries every CNI's images (calico/flannel/cilium/kube-ovn)

# ── ssh ────────────────────────────────────────────────────────
[ssh]
user = "root"                    # 缺省 root；节点级可覆盖
port = 22
become = "auto"                  # 非 root 登录的提权方式："auto" | "sudo" | "none"
become-password = "…"            # sudo 需要密码时使用（经加密通道 stdin 传入）
known-hosts = "tofu"             # 主机密钥策略："tofu"（默认）| "strict" | "accept-new"

[ssh.auth]                       # 集群默认鉴权；节点级可覆盖
method = "private_key"           # "private_key" | "password" | "none"
key-path = "/root/.ssh/id_ed25519"
passphrase = "…"                 # 私钥口令（可选）

# 等价的密码形式：
# [ssh.auth]
# method = "password"
# password = "…"

# 仅通过 kubeconfig 纳管（不保存常驻 SSH 凭据）：
# [ssh.auth]
# method = "none"

# ── ha（高可用控制面入口） ─────────────────────────────────────
[ha]
mode = "kube-vip"               # "kube-vip"（默认）| "external-endpoint" | "kurin-lb"
vip  = "192.168.10.100"         # 见下表：不同 mode 下语义不同

# ── artifacts（制品来源） ──────────────────────────────────────
[artifacts]
offline-dir = "/srv/kurin-bundle"  # 离线安装：bundle 目录（与 --offline 等价）
zone = "cn"                        # 国内镜像；KURIN_ZONE=cn 环境变量优先

# ── registry（私有镜像仓库，可选） ─────────────────────────────
# [registry]
# kind = "zot"                  # docker-registry | zot | harbor | external
#                               # v1alpha2：有 registry 节点而未写 kind 时默认 zot
#                               # v1alpha1：有 registry 节点时 kind 必填（原行为）
# port = 5000                   # harbor 默认 8443
# username = "kurin"            # harbor 只能是 admin
# password = "s3cret"
# data-dir = "/var/lib/kurin/registry"
# ── external 专用 ──
# address = "https://registry.example.com:5000"
# ca-file = "/etc/kurin/registry-ca.pem"
# namespace = "kurin"           # 默认 kurin

# ── storage（动态存储，可选） ──────────────────────────────────
# [storage]
# kind = "local-path"           # local-path | nfs（nfs 需 server+path）
# default = true                # 是否作为集群默认 StorageClass
# server = "192.168.10.5"       # 仅 nfs
# path = "/exports/k8s"         # 仅 nfs

# ── nodes ──────────────────────────────────────────────────────
[nodes.master01]                 # 键即节点名：DNS label（小写/数字/-，≤63）
address          = "192.168.10.11"   # SSH 可达地址
internal-address = "192.168.10.11"   # 集群内通信地址（缺省 = address）
role   = "control-plane"        # "control-plane" | "worker" | "lb" | "registry"
user   = "root"                 # 节点级覆盖（缺省继承 [ssh]）
port   = 22
become = "auto"                  # 节点级提权覆盖（缺省继承 [ssh]）
become-password = "…"            # 节点级 sudo 密码覆盖（缺省继承 [ssh]）
arch = "amd64"                   # 可选："amd64" | "arm64"。仅作 --dry-run 回退；
                                 # 实际运行时 discover 阶段探测的架构优先。
known-hosts = "strict"           # 节点级主机密钥策略覆盖（缺省继承 [ssh]）
labels = { "env" = "prod" }    # 生效方式见下  节点标签

[nodes.master01.auth]           # 节点级鉴权覆盖（结构同 [ssh.auth]）
method = "private_key"
key-path = "/root/.ssh/master01_key"
```

## 各段语义与校验规则

### `kubernetes.distribution`

| 值 | 行为 |
|---|---|
| `k8s`（默认） | kubeadm 轨道：binary-first 分发 kubeadm/kubelet/kubectl/containerd，`kubeadm init/join` 引导 |
| `k3s` | 单二进制 k3s；HA 走内嵌 etcd（`cluster-init`）。**限制**：cni 仅 `flannel`/`none`；HA 仅 kube-vip 模式；离线暂不支持（校验直接拒绝） |

### `kubernetes.profile`（加固档位，v1alpha2，WP-75）

| 值 | 行为 |
|---|---|
| `default`（缺省） | 历史行为，渲染输出与加入该字段前**逐字节一致**（快照测试锁定） |
| `cis` | CIS Benchmark 加固（仅 kubeadm 轨道生效） |

`profile = "cis"` 渲染并收敛：

- **apiserver**（kubeadm ClusterConfiguration extraArgs）：`--audit-log-path=/var/log/kubernetes/audit.log`、`--audit-policy-file=/etc/kubernetes/audit-policy.yaml`、`--profiling=false`、`--enable-admission-plugins=NodeRestriction,PodSecurity`、`--authorization-mode=Node,RBAC`、CIS TLS 套件集；审计策略经 extraVolume 从 `/etc/kubernetes/audit-policy.yaml` 只读挂载，日志目录 `/var/log/kubernetes`。
- **审计策略**：模板 `kubeadm/audit-policy.yaml.j2` 渲染的 CIS 最小策略（omitStages `RequestReceived`、secrets/serviceaccounts 记 Metadata、exec/attach 记 RequestResponse），由 init/join 任务以 0600 写入。
- **kubelet**（KubeletConfiguration）：`protectKernelDefaults: true`、`anonymous.enabled: false`、`authorization.mode: Webhook`、`readOnlyPort: 0`、`streamingConnectionIdleTimeout: 5m`、`eventRecordQPS: 0`、CIS `tlsCipherSuites`、`rotateCertificates: true`。加入节点从 kubeadm-config ConfigMap 继承同一份。
- **PSA**：`post` 阶段把 `default` 命名空间标记 `pod-security.kubernetes.io/enforce|audit|warn=restricted`（`kube-system` 不标记）。
- **文件权限**：`admin.conf`、`kubelet.conf`、`controller-manager.conf`、`scheduler.conf`、`/var/lib/kubelet/config.yaml` 及审计策略统一 0600。

验收：`just cis-check`（`scripts/cis-check.sh`）在 tier1 上运行 kube-bench 并把 JSON 报告归档到
`docs/cis/<UTC 时间戳>/`。kube-bench 不随 kurin 分发，属**人工**门禁（WP-75）。

### `network.cni`（互斥）

| kind | 实现 | 校验 |
|---|---|---|
| `calico` | tigera-operator manifest + Installation CR（pinned sha256） | — |
| `flannel` | 上游 kube-flannel.yml，pod-cidr 自动 patch | — |
| `cilium` | 固定 Helm chart 1.20.6（`helm upgrade --install`），k8sServiceHost 自动注入；旧 cilium-cli 安装可 `--take-ownership` 接管 | 仅 k8s 发行版；要求 Kubernetes ≥ 1.33（官方矩阵 **1.33–1.36**，**1.37+** 告警放行） |
| `none` | 什么都不装（自带 CNI 的运维方） | — |

zone=cn 时全部镜像引用自动改写为国内 mirror（calico CR registry、flannel manifest、
cilium `--set image.repository`、kube-vip image）。

### `[ha]` 三模式

| mode | vip 语义 | kurin 做什么 | 校验 |
|---|---|---|---|
| `kube-vip`（默认） | kube-vip 静态 pod 持有的 VIP | init 前写静态 pod manifest 到每个 CP | vip 不得与节点地址冲突；单 CP 设 vip 报错 |
| `external-endpoint` | **你的 LB 的地址** | 不安装任何 LB 组件；仅校验 | ≥2 CP + 必须给 vip |
| `kurin-lb` | keepalived VRRP VIP | 在 `role = "lb"` 节点装 haproxy+keepalived（apt/dnf），haproxy :6443 → 全部 CP | ≥2 CP + ≥1 个 lb 节点 + vip；lb role 在其它模式下报错 |

注：`kube-vip` 模式下多 CP 无 vip 也允许（stacked 控制面，首 master 是 API 单点，
join 时 CLI 显式警告）。

### `[artifacts]`

- `offline-dir`：目录必须存在（`kurin artifact --out` 产出）。离线时全部制品
  （含控制面镜像、CNI manifest）从 bundle 读取，零网络请求。该字段
  接受旧 bundle 目录布局（兼容读取器，WP-34），与 `[packages] base`
  互斥。
- `zone = "cn"`：`KURIN_ZONE=cn` 环境变量优先于本字段。

### `[registry]`（私有镜像仓库）

四种实现（详见 `docs/reference/registry-contracts.md`）。前三种装在 `role = "registry"`
的节点上；`external` 使用已有仓库，kurin 不安装任何东西：

| kind | 实现 | 说明 |
|---|---|---|
| `docker-registry` | CNCF distribution v3 | 单二进制 + systemd，最简 |
| `zot` | project-zot | OCI 原生，开 `docker2s2` 兼容 ctr 推送；**v1alpha2 默认** |
| `harbor` | Harbor v2 离线安装器 | 唯一实现自带 UI；仅单 registry 节点；username 必须 admin |
| `external` | 运维自管仓库（v1alpha2） | 需要 `address`；可选 `ca-file`、`namespace`（默认 `kurin`） |

- 默认值：v1alpha2 中声明了 `role = "registry"` 节点但没写 `kind` 时按 `zot`
  处理；显式写出的 kind 优先。v1alpha1 保持原行为——有 registry 节点时
  `kind` 必填，不会悄悄变成 zot。
- 校验：存在 `role = "registry"` 节点 ⇔ 必须有 `[registry]`（`external` 不需要
  registry 节点）；`harbor` 仅支持单个 registry 节点；username/password 必须成对；
  `external` 必须有 `address`，`namespace` 只能是斜杠分隔的小写路径段，
  `ca-file` 必须存在且只能与 `external` 一起使用
- TLS：kurin 生成一次自签 CA，给每个 registry 节点签发证书（SAN 含节点 IP）；
  `external` 用 `ca-file` 指定的 PEM（不写则用系统信任库）
- 认证：docker-registry/zot 用 htpasswd（bcrypt）；harbor 用 admin 密码；
  external 用配置的 username/password
- 分发（`delivery = "auto"` 时配置了 `[registry]` 即走 registry）：控制机用
  `registry/push@controller` 把包内镜像和文件推一次到
  `<reg>/mirror/<上游主机>/<路径>:<tag>` 与
  `<reg>/kurin/files/<名称>:<版本>-<架构>`（external 再加 `<namespace>/` 前缀），
  只推仓库缺失的 blob；节点用 `curl` 按 digest 下载文件并校验，镜像由运行时
  mirror 透明改写
- 镜像源：containerd 写 `certs.d/<上游>/hosts.toml`（`override_path`），CRI-O 写
  `registries.conf.d/50-kurin.conf`，k3s 写 `registries.yaml`；上游主机集合来自
  包内镜像引用。`harbor` 因 project/repo 命名形状不做上游 mirror，控制面镜像走
  `imageRepository`（推到 `library` 项目）
- 离线：zot / docker-registry / harbor 的安装包都进 `kurin artifact` bundle

#### 种子仓库（`delivery = "seed"`，WP-77）

控制机内置一个**只读** OCI registry，直接读本地包/blob 缓存，通过 SSH
远程端口转发（`ssh -R`）暴露到每个节点的 `127.0.0.1:<port>`；运行时
mirror 指向该节点本地端点，镜像以**拉取**语义到达节点。适用于"没有
registry 节点、但想用 pull 语义"的场景，例如引导集群内 registry addon。

```toml
[packages]
base = "file:///media/usb/kurin-base-v1.38.0.tar.zst"
delivery = "seed"
```

要求（都在加载期校验）：

- 仅 v1alpha2（v1alpha1 没有 `[packages]` 节点，直接拒绝）；
- **不能**同时配置 `[registry]`（任何 kind）或 `role = "registry"` 节点——
  种子仓库在控制机上，取代而不是补充 registry 层；
- 必须有离线载荷来源：`packages.base` 或 `artifacts.offline-dir`。

行为：

- `registry/seed-serve@controller`（registry 阶段，先于 images）从当前运行的
  载荷集合解析全部镜像（清单条目 + 启用 addon 的 `spec.images`），按
  §5.2 的 `mirror/<上游主机>/<路径>` 布局登记到 `127.0.0.1:0` 的只读服务；
- `registry/seed-mirror@node` 对每个节点开远程转发并写运行时 mirror
  （containerd `hosts.toml`、CRI-O `registries.conf.d`、k3s `registries.yaml`，
  均为 `http://127.0.0.1:<port>` 回环语义：containerd 显式 `http://` host、
  CRI-O `insecure = true`）；
- `images/import` 变为 no-op：镜像由运行时经 mirror 拉取；二进制载荷仍走
  SSH 流式上传（preload 路径，无需 registry）；
- 操作结束即拆除：`kurin-ops` 在每次操作收尾停掉种子仓库，SSH 转发随
  会话池一起消失——**它不能作为集群长期的镜像来源**。

安全边界：服务只绑 `127.0.0.1`、无认证、只读（`POST/PUT/DELETE` 与
`blobs/uploads/` 一律 405）。节点只能经自己的 SSH 连接看到它，节点之间
互不可见；控制机之外的机器完全不可达。

### `[storage]`（动态存储，仅 v1alpha1）

> v1alpha2 移除了 `[storage]`：同一配置写成 `[addons.local-path]` 或
> `[addons.nfs-subdir]`（`values = { default-class, server, path }`）。
> `kurin config migrate` 自动完成映射；加载 v1alpha1 时 `[storage]` 也会被
> 转换为对应的 addon 条目，所以两个版本得到同一个 `ClusterSpec`。

| kind | StorageClass | 说明 |
|---|---|---|
| `local-path` | `kurin-local-path` | rancher local-path-provisioner（hostPath） |
| `nfs` | `kurin-nfs` | sig-storage nfs-subdir-external-provisioner |

- `default = true` 加 `storageclass.kubernetes.io/is-default-class` 注解
- `nfs` 必须提供 `server` + `path`（用户自备 NFS 服务器）
- 离线：local-path 的两个镜像（provisioner + busybox helper）入 bundle

### 秘密引用（`SecretRef`）

所有秘密字段（`ssh.auth.password`、`ssh.auth.passphrase`、`ssh.become-password`、
节点级覆盖，以及 `registry.password`）都接受三种写法：

```toml
[ssh.auth]
method = "password"
# 1) 字面值（v1alpha1 兼容写法）
password = "literal-value"

# 2) 环境变量：prepare 阶段读取
# password = { env = "KURIN_SSH_PASSWORD" }

# 3) 文件：prepare 阶段读取，去掉一个结尾换行
# password = { file = "/run/secrets/kurin-ssh" }
```

- 解析时机：`kurin-ops::prepare` 在构建 SSH 连接池之前**只解析一次**，把结果
  放进 `ResolvedSecrets`；SSH 与 registry 任务只使用解析后的 `SecretString`。
- 脱敏：解析出的每个值都注册进本次运行的脱敏表，日志、事件、错误文本与
  `kurin-state` 的 `spec.toml` 都不含秘密值。`Debug` 对字面值输出 `"******"`，
  对 env/file 只输出引用本身；序列化保留引用形式，绝不写入解析后的值。
- 诊断：缺失的环境变量或文件会在报错中点名字段与来源，例如
  `nodes.master01.ssh.auth.password: secret reference { env = "X" }: environment variable X is not set`。
- 文件权限宽于 `0600`（group/other 有任何权限）时在 stderr 告警，但仍使用该值。
- `--dry-run`（不带 `--check`）不读取任何 env/file 秘密；`--check` 与所有会建立
  SSH 会话的操作都会解析。

### `[ssh.auth]` / 节点级 `[nodes.<n>.auth]`（含不同密码示例）

password 与 private_key 互斥（同一对 `[ssh.auth]` 不可能同时写两个）。鉴权解析
顺序：**节点 auth > 集群 `[ssh.auth]`**；两者都没有 → 报错
"`no ssh auth and no default [ssh] auth`"。

**每个节点一个不同密码**（不配全局 `[ssh.auth]`）：

```toml
version = "v1alpha1"
name = "pw-demo"

[ssh]
user = "root"
# 故意不写 [ssh.auth]

[nodes.master01]
address = "192.168.10.11"
role = "control-plane"

[nodes.master01.auth]
method = "password"
password = "M@ster01-pass"

[nodes.worker01]
address = "192.168.10.21"
role = "worker"

[nodes.worker01.auth]
method = "password"
password = "W0rker01-pass!"

[nodes.worker02]
address = "192.168.10.22"
role = "worker"

[nodes.worker02.auth]
method = "password"
password = "An0ther-different"
```

**全局默认密码 + 个别节点覆盖 + 混用密钥：**

```toml
[ssh]
user = "ubuntu"

[ssh.auth]                 # 大多数节点的默认
method = "password"
password = "common-pass"

[nodes.master01]
address = "192.168.10.11"
role = "control-plane"    # 继承 common-pass

[nodes.worker01]
address = "192.168.10.21"
role = "worker"           # 继承 common-pass

[nodes.worker02]
address = "192.168.10.22"
role = "worker"           # 覆盖

[nodes.worker02.auth]
method = "password"
password = "special-pass"

[nodes.worker03]
address = "192.168.10.23"
role = "worker"           # 鉴权方式可混用

[nodes.worker03.auth]
method = "private_key"
key-path = "/home/ubuntu/.ssh/id_ed25519"
```

两种写法都实测 `--dry-run` 解析与规划通过（2026-10-26）。

### `[ssh] become` / 节点级 `become`（非 root 用户提权）

kurin 的特权命令（写 `/etc`、`kubeadm init`、`systemctl` 等）默认按登录用户执行；
非 root 登录时按 become 策略包装成 `sudo`。解析顺序：**节点级 `become` >
集群 `[ssh] become` > `auto`**（`become-password` 同理）。

| 值 | 行为 |
|---|---|
| `auto`（默认） | 登录用户是 `root` 时原样执行；非 root 时包成 `sudo -n -- sh -c '<脚本>'` |
| `sudo` | 与 `auto` 相同（root 永不 sudo） |
| `none` | 从不提权；非 root 用户在 precheck 阶段失败（`ssh user is not root and become is disabled`） |

- `become-password`：sudo 需要密码时，命令改为 `sudo -S -p '' -- sh -c '<脚本>'`，
  密码经 SSH 加密通道的 stdin 传入，**不进命令行**，也不会出现在日志、事件与
  错误文本里（R8）。`become = "none"` 时配置 `become-password` 是配置错误，
  解析阶段直接拒绝。
- 文件写入（`write_file`）：先以登录用户身份写入 `/tmp/kurin-<随机>`，再
  `install -D -m <mode>` 到目标路径（需要提权时经 sudo），临时文件随后删除；
  所以 mode/属主在 root 与非 root 登录下行为一致。
- precheck 的 `sudo` 检查项基于 become 判定：root => ok；非 root + `none` =>
  fail；非 root + `auto`/`sudo` 时探测 `sudo -n true`，可用 => ok
  （"passwordless sudo"），否则配置了 `become-password` => ok（"sudo with
  configured password"），否则 fail 并给出可操作提示。
- `become-password` 同样支持 `{ env = "…" }` / `{ file = "…" }` 秘密引用（见上节）。

示例（大多数节点用免密 sudo 的 `ubuntu`，个别节点覆盖）：

```toml
[ssh]
user = "ubuntu"
become = "auto"               # 缺省即 auto，写出来仅为示意

[nodes.master01]
address = "192.168.10.11"
role = "control-plane"
# 继承 [ssh]：ubuntu + auto（该用户已配置免密 sudo）

[nodes.worker01]
address = "192.168.10.21"
role = "worker"
become = "sudo"                # 节点级覆盖
become-password = "s3cret"     # 该节点的 sudo 需要密码
```

### `[ssh] known-hosts` / 节点级 `known-hosts`（主机密钥策略）

主机密钥记录在 `$XDG_CACHE_HOME/kurin/known_hosts`（缺省
`~/.cache/kurin/known_hosts`）。解析顺序：**节点级 `known-hosts` >
集群 `[ssh] known-hosts` > `tofu`**。

| 值 | 未记录的主机 | 已记录但密钥不匹配 |
|---|---|---|
| `tofu`（默认） | 学习并记录（首次使用即信任） | **拒绝** |
| `accept-new` | 学习并记录，不提示 | **拒绝** |
| `strict` | **拒绝**，错误信息给出 known_hosts 路径与修复方式 | **拒绝** |

- 三者对“已记录密钥不匹配”一律拒绝：这要么是节点重装（从 known_hosts 删除
  旧条目），要么是中间人。错误文本会指出主机、端口与 known_hosts 路径。
- `strict` 适合生产：先手动把节点公钥写入 known_hosts（`ssh-keyscan -p <port>
  <host> >> ~/.cache/kurin/known_hosts`），再运行 kurin。
- 主机密钥不匹配不会被重试（重试无法自愈），连接直接失败。

### 节点名

### `labels`（节点标签）

配置里每节点 `labels` 是对该节点打上的 k8s metadata 标签。**不依赖 kubeadm
的 `nodeRegistration.labels`**（kubeadm v1beta4 接受该字段但不应用，已在
1.33 实测），kurin 改为 `post/labels` 任务经 kubectl API 汇总式打
（`kubectl label --overwrite`），所以：

- 每次 `create cluster` 都会把 config 的 labels 收敛到集群（改的、删的同步）；
- 幂等：一致时跳过；
- 只影响 config 声明的节点（`role = "lb"` 排除）。

### `arch`（节点架构）与混合架构集群

`nodes.<n>.arch` 可选（`"amd64"` | `"arm64"`，其它值在加载期报错），语义：

- **真实运行**（`create cluster` / `add nodes` / `upgrade`）先跑 discover
  阶段：对每个节点执行一段只读脚本（`uname -m`、`/etc/os-release`、
  cgroup、CPU/内存/磁盘、sudo 能力等），制品按**探测到的**架构逐节点选择。
  该配置字段被探测值覆盖。任一节点探测失败则整体失败，错误信息列出全部
  失败节点。
- **`--dry-run`（不带 `--check`）保持零网络**：不 SSH，用
  `nodes.<n>.arch`；未配置的节点回退控制机架构，并在 stderr 打印
  `warn: arch not probed for <节点列表>` 提示。`--dry-run --check` 会真连
  节点探测。在线 create 非 embedded 版本需要解析动态 manifest，纯
  `--dry-run` 会要求改用 `--dry-run --check`（或使用 base 包）。
- 混合架构集群（如 x86 控制面 + arm64 worker）自动被支持：每个节点拿
  自己架构的 kubeadm/kubelet/kubectl/containerd/CNI 插件与镜像。离线包
  需要覆盖所有涉及的架构：`kurin artifact --arch amd64,arm64 ...`。

### 节点名

DNS label 规则强制（小写字母/数字/`-`，不以 `-` 开头结尾，≤63）：kubeadm/k8s
对大写或下划线主机名的安装失败是经典坑，kurin 在解析层就拒绝。节点名会
成为 k8s 的 NodeName（`nodeRegistration.name` / k3s `node-name`）。

## 常见组合示例

### 最小单节点

```toml
version = "v1alpha1"
name = "dev"
[ssh.auth]
method = "password"
password = "rootpass"
[nodes.n1]
address = "10.0.0.11"
role = "control-plane"
```

### 3 控制面 + 2 worker + kube-vip HA（calico）

```toml
version = "v1alpha1"
name = "prod"
[ha]
vip = "192.168.10.100"
[ssh.auth]
method = "private_key"
key-path = "/root/.ssh/id_ed25519"
[nodes.master01]
address = "192.168.10.11"
role = "control-plane"
[nodes.master02]
address = "192.168.10.12"
role = "control-plane"
[nodes.master03]
address = "192.168.10.13"
role = "control-plane"
[nodes.worker01]
address = "192.168.10.21"
role = "worker"
[nodes.worker02]
address = "192.168.10.22"
role = "worker"
```

### 离线 + 国内出口受限

```toml
[artifacts]
offline-dir = "/srv/kurin-bundle"
```

（离线优先：offline-dir 存在时 zone 无关——没有任何下载。）

## CLI 与配置的关系

| 场景 | 用法 |
|---|---|
| 预览（不联网） | `kurin create cluster -f cluster.toml --dry-run` |
| 预览（探测漂移） | `kurin create cluster -f cluster.toml --dry-run --check` |
| 安装 | `kurin create cluster -f cluster.toml` |
| 离线 flag 覆盖 | `kurin create cluster -f cluster.toml --offline /srv/bundle` |
| 镜像 zone 覆盖 | `KURIN_ZONE=cn kurin …` |
| 增删节点 | `kurin add nodes -f …` / `kurin delete node <name> -f …` |
| 升级到任意版本 | `kurin upgrade -f … --with-kubernetes v1.38.0`（跨 minor 一次一级） |
| 销毁 | `kurin delete cluster -f …` |

事件流（`--json`）逐行 JSONL：`task-start/skip/done/failed/reconciled`、
`stage-done`、`cluster-ready`——e2e 与自动化消费的稳定接口。

运行状态：`--resume` 从 `$XDG_STATE_HOME/kurin/runs/<cluster>.bb.json`
（回退 `~/.local/state/...`，权限 0600）恢复已完成任务与跨任务数据
（kubeadm join 材料、k3s node token）。这些秘密不再写入
`~/.cache/kurin/clusters/<cluster>`；旧目录会在下一次 `delete cluster`
时清理。
