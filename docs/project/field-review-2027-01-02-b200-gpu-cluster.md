# 实机验证问题与优化清单（AIS B200 GPU 集群，v0.6.1）

- **日期**：2027-01-02
- **Kurin 版本 / 基线提交**：`v0.6.1`（`1af5ce1`）
- **目标环境**：
  - Control Plane VM：`k8s-cp-01`（`10.2.30.43/24`，Ubuntu 24.04.5 LTS，kernel `6.8.0-155-generic`，MTU `9000`）
  - Pilot GPU Worker：`b200-29`（`10.2.10.29/24`，Ubuntu 24.04.5 LTS，kernel `6.8.0-139-generic`，8×NVIDIA B200，多网卡：400GbE `bond0` `10.2.10.29` + 1GbE 管理口 `eno1` `10.2.40.129` + 12×IB）
  - 目标集群：Kubernetes `v1.37.4` + `kubeadm` + `containerd 2.1.4` + `calico v3.33.1` + `local-path` + `metrics-server`（跨子网 `10.2.30.0/24` ↔ `10.2.10.0/24`）

## 问题与优化汇总

| # | 级别 | 类别 | 摘要 | 状态 |
|---|---|---|---|---|
| 1 | P0 | Bug | `SysctlTask` / `precheck` 未加载与持久化 `nf_conntrack`，导致 `kube-proxy` 在裸机 Ubuntu 24.04 上 CrashLoop、`tigera-operator` 超时卡死 | 已修复 |
| 2 | P1 | Bug | `kurin create cluster -f <cfg> --yes` 未重复传 `--ssh-key` 时覆写 `[ssh.auth]` 为 password 引用，导致配置解析报错 | 已修复 |
| 3 | P1 | Bug | 全新节点未装 `kubectl` 时执行 `--dry-run --check` 在 `get Node` 处因 `exited 127` 直接中止，而非返回 `Drift::Drifted` | 已修复 |
| 4 | P2 | 优化 | `kubeadm` 模板未按 `node.internal_address` 固定 kubelet `--node-ip`；`containerd` 运行时未写入 `/etc/crictl.yaml` | 已修复 |
| 5 | P2 | 优化 | `addons/local-path` 写死 `/opt/local-path-provisioner`，不支持通过 values 配置数据盘路径（如 `/data/local-pv`） | 已修复 |
| 6 | P0 | Bug | `post/labels`（`crates/kurin-components/src/tasks/post.rs`）在 worker 节点上执行 `kubectl --kubeconfig /etc/kubernetes/admin.conf`，因 worker 无 `admin.conf` 必然失败 | 已修复 |
| 7 | P1 | 优化 | 内置 Cilium 升级至 `1.20.6`，并将 K8s `1.37+` 校验策略由硬报错调整为前向兼容告警放行（`< 1.33` 仍拒绝） | 已修复并实机验证 |

## 详细说明

### 1. [P0 Bug] `nf_conntrack` 内核模块缺失导致 `kube-proxy` CrashLoop 与 Calico 卡死

- **现象**：`kurin create cluster` 执行到 `Phase 9/13: cni`（`cni/calico-operator@k8s-cp-01`）时卡死。调度到 `b200-29` 的 `tigera-operator` 持续超时连接 `10.233.0.1:443`；同节点 `kube-proxy` 处于 `CrashLoopBackOff`，报错 `open /proc/sys/net/netfilter/nf_conntrack_max: no such file or directory`。
- **根因**：
  - `crates/kurin-components/src/tasks/prepare.rs` 的 `SysctlTask::apply`（第 92–95 行）只写入和加载了 `overlay`、`bridge`、`br_netfilter`，遗漏了 `nf_conntrack`（而 `crates/kurin-components/templates/systemd/k3s.service.j2` 第 17 行已加载 `nf_conntrack`）。
  - `crates/kurin-components/src/precheck.rs`（第 207 行）同样只检查 `overlay` 和 `br_netfilter`。
- **现场临时绕过**：在 `b200-29` 上执行 `sudo modprobe nf_conntrack`，追加至 `/etc/modules-load.d/kurin.conf`，并删除 `kube-proxy` 与 `tigera-operator` Pod 后恢复。
- **修复建议**：
  1. 在 `SysctlTask::apply` 中将 `/etc/modules-load.d/kurin.conf` 更新为 `overlay\nbr_netfilter\nnf_conntrack\n`，并执行 `modprobe nf_conntrack 2>&1 || true`；同步检查 `describe()`、单元测试及 `check()` 逻辑（确保模块未在 `/etc/modules-load.d/kurin.conf` 持久化或运行时未加载时能识别漂移/补齐）。
  2. 在 `precheck.rs` 中将 `nf_conntrack` 纳入模块检查列表（注意保持“kurin 会自动加载”的提示语义，不误阻断全新节点）。

### 2. [P1 Bug] `kurin create cluster -f <cfg> --yes` 覆写已有 `[ssh.auth]` 配置

- **现象**：配置文件已包含 `[ssh.auth]` 的 `method = "private-key"` 与 `key-path`，再次运行 `kurin create cluster -f cluster.toml --yes`（不重复传 `--ssh-key`）时，CLI 报错 `unknown field key-path, expected password`。
- **根因**：`kurin/src/cli/quick.rs` 第 407–435 行 `patch()` 的 `else` 分支在未传任何 SSH 凭据参数时无条件设置 `ssh.auth = Some(SshAuthPatch::Password(SecretRef::Env { env: "KURIN_SSH_PASSWORD" }))`。当与已有文件 merge 时，`method` 被改成 `password`，但旧表的 `key-path` 残留下来，导致反序列化失败。
- **修复建议**：
  1. 区分“新建配置（`create config` / 无已有 `file` 或文件内尚无 `ssh.auth`）”与“基于已有配置文件运行 / merge”：若已有配置中已定义 `ssh.auth` 且本次 CLI 未显式传入任何 SSH 凭据参数，则保留已有 `ssh.auth`，不写入默认 `password` patch。
  2. 若确需覆盖 `ssh.auth` 变体（如从 `private-key` 切换到 `password` 或反之），merge 时必须清理旧变体专属字段（避免 `key-path` 与 `password` 混存）。
  3. 补齐对应单元测试，覆盖“已有 `private-key` 配置 + 不传 `--ssh-key`”、“显式传 `--ssh-password-env` 切换认证方式”两种场景。

### 3. [P1 Bug] `--dry-run --check` 在全新节点（无 `kubectl`）因 `exited 127` 中止

- **现象**：在尚未安装 Kubernetes 的全新节点上运行 `kurin create cluster -f cluster.toml --dry-run --check`，在 probe 阶段报错退出：
  `get Node b200-29 -> kubectl --kubeconfig /etc/kubernetes/admin.conf get nodes b200-29 -o json --ignore-not-found exited 127: sh: 1: kubectl: not found`。
- **根因**：`crates/kurin-kube/src/kubectl.rs` 生成的 `get nodes ... -o json --ignore-not-found` 在控制面尚未安装 `kubectl` 时直接返回 exit 127；上层 `check()` / 状态探测路径将 `kubectl` 不存在视为硬错误而非“节点/资源尚未安装（`Drift::Drifted` 或缺失）”。
- **修复建议**：
  1. 在 `kurin` 的节点/资源只读探测调用链（`kurin-kube` 及调用 `get_node` 的 `check()` 任务，如 `tasks/bootstrap.rs`、`tasks/cni/*`、`kurin-ops` 等）中，妥善处理 `exit_code == 127` 或 `kubectl` 不存在 / kubeconfig 不存在的情况，返回 `Drift::Drifted`（或 `Ok(None)`）而不是中止整个 `--dry-run --check`。
  2. 为 `kubectl` 缺失与 kubeconfig 缺失补充单元测试，保证真实集群中 `kubectl` 存在但 API 鉴权/网络异常时依然按错误上报（不吞掉真正的故障）。

### 4. [P2 优化] 多网卡节点固定 kubelet `--node-ip` 并为 `containerd` 写入 `/etc/crictl.yaml`

- **背景**：GPU 裸机节点通常同时存在业务/集群网卡（如 `bond0 10.2.10.29`）、带外/管理口（如 `eno1 10.2.40.129`）与多张 IB 卡。未显式设置 `--node-ip` 时 kubelet 可能选错 `INTERNAL-IP`。此外，`cri_o.rs` 已安装 `/etc/crictl.yaml`，但 `containerd` 路径没有安装，排查节点时直接跑 `crictl ps` 会因默认 socket 路径报错。
- **优化建议**：
  1. 在 `crates/kurin-components/templates/kubeadm/kubeadm-init.yaml.j2`、`kubeadm-join-controlplane.yaml.j2`、`kubeadm-join-worker.yaml.j2` 中使用 `kubeadm v1beta4` 列表语法为 `nodeRegistration.kubeletExtraArgs` 注入：
     ```yaml
     kubeletExtraArgs:
     - name: node-ip
       value: {{ node_ip }}
     ```
     （注意从 `cluster`/`node.internal_address` 传入对应模板变量，并保持已有 `kubeadm` 渲染测试/快照同步更新）。
  2. 在 `containerd` 配置/准备任务（`crates/kurin-components/src/tasks/prepare.rs`）中写入 `/etc/crictl.yaml`（指向 `unix:///run/containerd/containerd.sock`，包含 `runtime-endpoint` / `image-endpoint` / `timeout`），并保持幂等 `check()`。

### 5. [P2 优化] `addons/local-path` 支持可配置的数据盘路径 `path`

- **背景**：GPU 节点往往把本地 NVMe 挂载在 `/data/local-pv` 等自定义目录，而非默认的 `/opt/local-path-provisioner`。目前 `addons/local-path/manifests/install.yaml.j2` 将路径写死为 `/opt/local-path-provisioner`，现场只能额外做 bind-mount。
- **优化建议**：
  1. 在 `addons/local-path/values.schema.json` 增加可选字段 `path`（`type: string`，默认 `"/opt/local-path-provisioner"`，建议做非空绝对路径校验）。
  2. 在 `addons/local-path/addon.yaml` 的 `defaults` 中增加 `path: /opt/local-path-provisioner`。
  3. 在 `addons/local-path/manifests/install.yaml.j2` 中将 `"paths": ["/opt/local-path-provisioner"]` 改为使用 `addon.values['path']`（或 `default`）。
  4. 更新 `addons/local-path/README.md` 与相应 addon render/schema 测试。

### 6. [P0 Bug] `post/labels` 在 worker 节点上执行 `kubectl --kubeconfig /etc/kubernetes/admin.conf` 必然失败

- **现象**：`kurin create cluster` 执行到 `Phase 11/13: post` 时，`post/labels@b200-29` 报错中止：
  `× get Node b200-29 -> kubectl --kubeconfig /etc/kubernetes/admin.conf get nodes b200-29 -o json --ignore-not-found exited 1: error: stat /etc/kubernetes/admin.conf: no such file or directory`。
  这也解释了为何 `--dry-run --check` 在全新 worker 节点 `b200-29` 上报 `sh: 1: kubectl: not found`。
- **根因**：`post/labels` 对配置了 `labels = { ... }` 的节点创建任务时，把任务绑定到了目标节点自身（如 `b200-29`），而非控制面节点（`control-plane`）；worker 节点上并不存在 `/etc/kubernetes/admin.conf`。
- **修复建议**：
  1. 将带 `labels` 节点的 `post/labels` 改为通过 control-plane 节点的 session（或统一在控制面节点为所有节点批量打 label，避免把 admin kubeconfig 需求路由到 worker）。
  2. 同时保留第 3 项对 `--dry-run --check` 在全新控制面尚无 `kubectl`/`admin.conf` 时的优雅降级（返回 `Drift::Drifted` 而非 hard error）。
  3. 增加单元测试：含 `labels` 的 worker 节点，`post/labels` 任务必须绑定到 control-plane 节点执行。

### 7. [P1 优化] 内置 Cilium 升级至 `1.20.6` 并将 K8s `1.37+` 调整为告警放行

- **背景**：AIS B200 试点集群运行 Kubernetes `v1.37.4`，用户要求将网络插件切换为 Cilium。原 `v0.6.1` 固定 Cilium `1.20.4`，并在 `Cilium::validate` 中将 `!(33..=36)` 直接硬报错拦截；上游最新稳定版为 `1.20.6`（`cilium-envoy 1.39.6-1797429936-be3ad306cce229ce1db92133f22896ce20ebaae8`），官方 e2e 矩阵仍标注 `1.33–1.36`（`1.21` 预发布版已列入 `1.37`），但 `1.20.x` 可在 `1.37` 上运行。
- **改动**：
  1. `crates/kurin-artifact/src/artifacts/manifest.json`：更新 `cilium-chart`、`cilium-image`、`cilium-operator-generic`、`cilium-envoy` 至 `1.20.6` / `1.39.6-...` 及对应真实 SHA256。
  2. `crates/kurin-components/src/tasks/cni/cilium.rs`：`CILIUM_VERSION` 升至 `"1.20.6"`。
  3. `crates/kurin-components/src/component/mod.rs`：`Diagnostics` 增加 `warn()` / `warnings()`（不置脏 `is_clean()`），`validate()` 通过 `tracing::warn!` 输出告警。
  4. `crates/kurin-components/src/component/cni.rs`：`minor < 33` 保持硬报错，`minor > 36` 改为前向兼容告警放行；同步更新单测、快照与文档（`docs/reference/{configuration,kubernetes-versions,command-matrix}.md`）。

## 修复记录

基线提交：`1af5ce1`（`v0.6.1`），全部 7 项问题与优化均已在 `main` 分支修复并提交（未 push）：

- **提交记录**：
  - `ef7aa79`：`fix: address B200 field-review issues (#1-#6)`
  - `3d4411e`：`feat(cilium): bump embedded Cilium to 1.20.6 and warn on K8s 1.37+`

- **实机闭环验证（AIS B200 `k8s-cp-01` `10.2.30.43` + `b200-29` `10.2.10.29`，K8s `v1.37.4` + Cilium `1.20.6`）**：
  - `#2` / `#3`：`kurin create cluster -f /home/gsops/data/stacks/kurin/ais-b200.kurin.toml --dry-run --check` 不再需要 `--ssh-key`，且在未装 `kubectl` 的全新节点上无 `exited 127` 报错（`post/labels@b200-29` 正常标为 `[would-change]`）。
  - 端到端一键交付：`kurin create cluster -f /home/gsops/data/stacks/kurin/ais-b200.kurin.toml --yes -v` **1m 46s 完成全部阶段（exit `0`）**，零人工介入。
  - `#1`：`/etc/modules-load.d/kurin.conf` 自动写入 `overlay`、`br_netfilter`、`nf_conntrack`，`kube-proxy` 一次 `1/1 Running`（0 重启）。
  - `#4`：`/etc/crictl.yaml` 已自动安装且 `crictl ps` 正常；`/etc/kurin/kubeadm-join.yaml` 含 `kubeletExtraArgs: [{name: node-ip, value: 10.2.10.29}]`。
  - `#5`：`local-path-config` 直接配置为 `["/data/local-pv"]`，`neostor-agent-state` PVC 直接落盘于 `/data/local-pv/pvc-...`。
  - `#6`：`post/labels@b200-29` 在控制面锚点 `0.14s` 完成，`b200-29` 自动获得 `topology.kubernetes.io/rack=rack-b200-tail`。
  - `#7`：全部 5 个 Cilium `1.20.6` Pod（`cilium` × 2、`cilium-envoy` × 2、`cilium-operator`）`1/1 Running`（0 重启），实测跨命名空间 `NetworkPolicy`（`default-deny-ingress`）真实阻断超时通过（`PASS_BLOCKED`）。

- **#1 `nf_conntrack`**：
  - `crates/kurin-components/src/tasks/prepare.rs`：新增 `KERNEL_MODULES`（`overlay`、`br_netfilter`、`nf_conntrack`），`Sysctl::apply` 写入 `/etc/modules-load.d/kurin.conf` 并 `modprobe nf_conntrack 2>&1 || true`；`Sysctl::check` 校验持久化文件与 `/sys/module/*`（及 `/proc/modules`）加载状态；同步更新 `describe()` 与单测。
  - `crates/kurin-components/src/precheck.rs`：模块检查列表加入 `nf_conntrack`，保留 `available (kurin loads it)` 提示语义，同时兼容 built-in 模块（`/sys/module/$m`）。
- **#2 `kurin create cluster -f <cfg> --yes` 保留 `[ssh.auth]`**：
  - `kurin/src/cli/quick.rs`：新增 `QuickArgs::patch_with_existing_auth` 与 `file_has_ssh_auth`；当输入文件已定义 `[ssh.auth]` 且 CLI 未显式传入任何 SSH 凭据参数时保留现有 `[ssh.auth]`，不写入默认 password patch 也不发警告。
  - `crates/kurin-config/src/quick/patch.rs`：新增 `remove_nested_key`（兼容标准表与 inline table），切换 `password` / `private_key` 变体时清理残留兄弟字段（`key-path`、`passphrase`、`password`）。
  - `kurin/tests/quick_create.rs`：新增保留 `private_key` 与双向切换变体清理字段的测试；更新 `quick_create__file_then_args.snap`。
- **#3 `--dry-run --check` 缺失 `kubectl`/kubeconfig 优雅降级**：
  - `crates/kurin-kube/src/kubectl.rs`：新增 `ExecExitError`（实现 `Display`/`Error`/`Diagnostic`），在 `get_json` / `list_json` 只读探测中将缺失 `kubectl`/`k3s`（`exit 127` / `not found`）或缺失对应 kubeconfig 返回 `Ok(None)` / `Ok(vec![])`；真实 API/鉴权/连接/权限错误继续传播，多锚点下 `KubectlApi::run` 不让后续锚点的缺失客户端掩盖前面锚点的真实错误；补充单测。
- **#4 `node-ip` + `/etc/crictl.yaml`**：
  - `crates/kurin-components/templates/kubeadm/kubeadm-{init,join-controlplane,join-worker}.yaml.j2`、`crates/kurin-components/src/tasks/{bootstrap,join}.rs`：在 `nodeRegistration.kubeletExtraArgs` 注入 `v1beta4` 列表语法 `node-ip = node.internal_address`，并补充 `address != internal_address` 的渲染单测。
  - `crates/kurin-components/src/tasks/prepare.rs`：`ContainerdConfig` 同步写入并幂等检查 `/etc/crictl.yaml`（`unix:///run/containerd/containerd.sock`、`timeout: 10`、`debug: false`）；`kurin/tests/cli_output.rs` 增加写入断言。
- **#5 `addons/local-path` 支持 `path`**：
  - 更新 `addons/local-path/{values.schema.json,addon.yaml,manifests/install.yaml.j2,README.md}`（默认 `/opt/local-path-provisioner`，校验 `minLength: 2` 且匹配 `^/[^\s"\\]+$`），`crates/kurin-config/src/v1alpha2.rs` 增加 `path` 字符串类型校验；`crates/kurin-components/tests/addon_render.rs` 新增默认值、自定义 `/data/local-pv` 及非法路径（`""`、`"/"`、`"data/local-pv"`）单测。
- **#6 `post/labels` 路由到 control-plane 节点**：
  - `crates/kurin-components/src/tasks/post.rs`：`NodeLabels` 保留任务 ID `post/labels@<target>`，将 `Task::node()` 改为首个 control-plane 节点（`anchor_node`），目标节点仍为 `target_node`。
  - 在 `crates/kurin-components/src/tasks/post.rs` 与 `crates/kurin-components/src/component/post.rs` 补充单测验证 worker label 任务绑定到 control-plane 锚点且缺失 `kubectl` 时返回 `Drift::Drifted`。
- **快照更新**：同步更新 `kurin/tests/snapshots/` 下 `cli_output__single.unmatched-commands.snap`、`plan_snapshots__*.snap`、`plan_view__plan_view_projects_the_create_plan.snap`、`quick_create__file_then_args.snap`（均仅包含上述预期变化）。

### 验证结果

- `cargo test --workspace --no-fail-fast < /dev/null`（+ 修复测试断言后复跑 `kurin-kube`、`kurin-components --lib`、`addon_render`、`cli_output`、`plan_snapshots`、`plan_view`、`quick_create`、`ssh_key`）：
  - `kurin-kube`：31/31 通过
  - `kurin-components --lib`：通过
  - `kurin-components --test addon_render`：16/16 通过
  - `kurin` `cli_output` (9/9)、`plan_snapshots` (1/1)、`plan_view` (2/2)、`quick_create` (42/42)、`ssh_key` (26/26)：全部通过
- `cargo clippy --workspace --all-targets -- -D warnings`（及修复 `kubectl.rs` 测试断言后复跑 `cargo clippy -p kurin-kube --all-targets -- -D warnings`）：退出码 0，无警告
- `cargo build --release -p kurin`：成功（`target/release/kurin`，未替换 `/usr/local/bin/kurin`）

### 已知说明 / 后续注意

1. **`KubeadmJoin::apply` 的 `node-ip` 生效范围**：`crates/kurin-components/src/tasks/join.rs` 当前仅将 `kubeadm-join.yaml` 写入 `/etc/kurin/kubeadm-join.yaml` 留作审计，实际执行 `kubeadm join` 时仍使用收集到的命令行参数（未读取该 YAML，且 `kubeadm join` CLI 本身无 `--node-ip` 参数）。本次已按规范在全部 3 个 kubeadm 模板注入 `node-ip`，若需让多网卡 worker 在 live join 时强制生效，可在后续通过 `KUBELET_EXTRA_ARGS` 或 `--config` 方案补齐。
2. **既有无关测试差异**：
   - `kurin/tests/logs.rs:396`（`pipeline::executor_jsonl_then_logs_shows_remote_output`）硬编码断言日志时间戳以 `"2026-"` 开头，当前系统时间为 `2027-01-02`，本次未改动该无关测试。
   - `crates/kurin-components/tests/addon.rs` 仅在带 PTY / 嵌套 `TMPDIR` 环境下因 `miette` Unicode 框线及临时目录路径前缀差异导致 2 个快照断言不同；`crates/kurin-components/tests/snapshots/` 未改动。
