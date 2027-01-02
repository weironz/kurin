# envoy-gateway

CNCF [Envoy Gateway](https://gateway.envoyproxy.io/)：基于 Kubernetes
Gateway API 与 Envoy 的云原生流量网关，同时支持 HTTP/HTTPS、gRPC、TCP/TLS
路由与扩展策略（限流、认证、安全策略等）。

- 版本 / version: **1.10.1**（OCI chart `oci://docker.io/envoyproxy/gateway-helm:v1.10.1`）
- 安装 / install: `kurin addon install envoy-gateway -f cluster.toml`
- 命名空间 / namespace: `envoy-gateway-system`
- 镜像 / images:
  - `docker.io/envoyproxy/gateway:v1.10.1`（控制面、certgen Job 与 shutdownManager）
  - `docker.io/envoyproxy/envoy:distroless-v1.40.2`（数据面 Envoy 代理）
  - `docker.io/envoyproxy/ratelimit:a7a61514`（可选全局限流后端）
  （`zone = "cn"` 时 chart 与以上三个镜像均自动切至 `docker.m.daocloud.io`，digest 与上游逐字节一致）

## 默认 GatewayClass / default GatewayClass

Envoy Gateway 控制面就绪后，需要至少一个指向
`gateway.envoyproxy.io/gatewayclass-controller` 的 `GatewayClass` 才能承接
`Gateway` 资源。通过 `gatewayClass` 参数可由安装后的内置 `apply` hook
自动创建：

```toml
[addons.envoy-gateway]
enabled = true
values = { gatewayClass = "eg", deployment = { replicas = 2 } }
```

`gatewayClass` 留空则不创建任何集群级 `GatewayClass`，方便已有 Gateway API
GitOps 管理的集群自行维护。

## 常用参数 / common parameters

| 参数 | 默认 | 说明 |
|---|---|---|
| `deployment.replicas` | `1` | 控制面副本数（1–8） / controller replicas |
| `gatewayClass` | — | 安装后自动创建的默认 `GatewayClass` 名称（如 `eg`）；留空不创建 / default `GatewayClass` name; empty skips creation |
| `topologyInjector.enabled` | `true` | 是否启用代理拓扑注入 Webhook / enable proxy topology injector webhook |

## 就绪 / readiness

`Deployment/envoy-gateway` 可用；所需 TLS 证书由 chart 内建 `certgen` Job
在安装时生成。

## 依赖 / dependencies

无硬依赖（`requires: []`）。与 `ingress-nginx` 不冲突（分别面向 Gateway API
与 Ingress API，可共存）。若希望 Envoy 数据面 `Service` 自动分配外部 IP，
可配合 `metallb` 使用。提供 `provides: [gateway-api]`。
