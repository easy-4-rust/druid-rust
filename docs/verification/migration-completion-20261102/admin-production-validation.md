# Admin 生产验证（migration-completion-roadmap 10.3）：鉴权 / TLS / K8s / 部署 / 真实浏览器

日期：2026-11-08。任务：`openspec/changes/migration-completion-roadmap/tasks.md` 10.3——「验证 Admin K8s、鉴权、TLS、部署和真实浏览器行为，覆盖部分失败、字段脱敏和只读能力；验证实际运行环境不支持项明确标记」。本报告只验证不改产品代码；`crates/druid-admin/src/**`、`openspec/**`、账本未改动。

## 结论总表

| 验证项 | 结论 | 证据 |
|---|---|---|
| 鉴权（session/bearer/CORS/角色分离/gRPC 边界） | **PASS** | `admin_production_validation_auth_test.rs` 9 passed；既有 `admin_bearer_cors_test.rs` 4 passed 复核通过 |
| 字段脱敏（Java 兼容路由 + metrics + operator 视图边界） | **PASS**（附 1 条一致性发现，见 §8.1） | 同上 `sensitive_fields_are_redacted_on_java_routes_and_absent_from_metrics` |
| TLS（rustls 材料 + 真实握手 + 不可信客户端拒绝 + Secure cookie） | **PASS** | `admin_production_validation_tls_test.rs` 4 passed（真实 rustls 握手）；既有 `admin_binary_test` 16 passed 复核通过 |
| K8s/部署（manifest/Dockerfile/Helm 静态校验 + 集群实跑） | **NOT_SUPPORTED**（仓库无部署产物）+ **NOT_RUN**（本机无可达集群） | §4 全仓扫描证据 |
| 真实浏览器（Chrome headless + CDP，登录→列表→详情→分页/hash 导航→响应式） | **PASS**（12/12 步） | `browser-103/` 14 张截图 + `validation-result.json` |
| 部分失败降级 / 只读能力 | **PASS** | `partial_failure_keeps_available_data_readable`、`data_routes_are_get_only_and_command_path_fails_closed` 等 |
| druid-admin 全量回归 | **PASS**：217 passed / 0 failed（29 个测试目标） | `browser-103/admin-regression-103.log` |

运行环境：Windows + Git Bash；`CARGO_TARGET_DIR=D:/cargo-target/admin-103`；`--offline --locked`；工具链为仓库锁定 stable（rust-version 1.95 基线）。

---

## 1. 鉴权（PASS）

新增集成测试 `crates/druid-admin/tests/admin_production_validation_auth_test.rs`（9 项），补齐既有 `admin_bearer_cors_test.rs` 之外缺失的断言：

- **会话登录语义（Java 兼容）**：`login_flow_issues_session_cookie_and_rejects_wrong_credentials`——错误密码返回 HTTP 200 + `error` 且不发 cookie（Java MonitorViewServlet 平价语义）；正确凭据返回 `success` + `druid-session` cookie（`HttpOnly; SameSite=Lax`，明文 HTTP 下无 `Secure`）；该 cookie 可访问受保护路由。
- **缺失/错误/伪造凭据**：`protected_routes_reject_missing_wrong_and_forged_credentials`——无凭据、错误用户名、错误密码、伪造 cookie 全部 302 → `/druid/login.html`；`/druid/login.html`、`/druid/nopermit.html` 保持公开。说明：本实现的未认证语义是 **302 重定向（Java 平价）而非 401**；真正的 401/403 存在于命令端点与 gRPC 边界（下两条），已断言。
- **Bearer 变体**：`bearer_and_basic_variants_gate_the_operator_surface`——正确 Bearer 200；错误令牌、空 `Bearer`、小写 `bearer` scheme、错误 scheme、缺失头全部 302（Bearer 比较为常量时间，`subtle::ct_eq`）；配置 Basic 凭据时正确的 Basic 头同为目标 operator 通道。
- **gRPC ingest 边界（401 等价）**：`grpc_ingest_boundary_rejects_missing_wrong_and_operator_role`——缺 metadata、ingest 密码错误、operator 凭据冒充 ingest 全部 `tonic::Code::Unauthenticated`；正确 ingest 凭据放行并携带 `AdminRole::Ingest`；`authorizes_role_header` 侧同样角色隔离。
- **CORS 预检 + 实际请求**：`cors_only_configured_origins_get_preflight_and_actual_headers`——配置来源的预检返回 `allow-origin/allow-methods(GET,POST)/allow-headers(含 authorization)`；实际跨源 GET 按来源回显；未配置来源零 CORS 头。
- **会话 TTL 过期**：见 §7 NOT_RUN——公开 API 无可注入时钟，无法在集成测试中加速 2 小时 TTL；过期剪除逻辑在每次访问/登录时执行（`monitor_view_servlet.rs` SESSION_TTL 剪枝），行为未变。

## 2. 字段脱敏（PASS）

- `sensitive_fields_are_redacted_on_java_routes_and_absent_from_metrics`：同一份含敏感值的仓库（`jdbc:postgresql://…?password=top-secret`、用户名 `orders_app`、SQL 原文 `select secret from orders`）挂两个 servlet：
  - 认证开启时 Java 兼容路由 `datasource.json` 的 `URL`/`UserName`、`sql.json` 的 `SQL` 全部 `[REDACTED]`；`ActiveCount`/`Identity`/`ExecuteCount` 等计数保留真实值；响应全文不含密码/用户名/JDBC URL 原文。
  - `/metrics` exposition 只含身份标签，无 URL/用户/密码泄漏。
  - secure 模式禁止用 search 推断被隐藏原文：`/druid/api/v1/sql?search=secret` 零命中。
  - 同仓库无认证（loopback 兼容模式）保留原文、`sqlTextVisible=true`：脱敏严格跟随认证边界（`AdminRedactionPolicy` secure/compatibility）。
- 既有 `admin_trace_redaction_test.rs`、`admin_v1_api_test.rs`、`stat_view_servlet_injection_test.rs` 随全量回归继续通过。

## 3. TLS（PASS，真跑握手）

新增 `crates/druid-admin/tests/admin_production_validation_tls_test.rs`（4 项），复用仓库自带自签 fixture（CN=localhost，SAN=DNS:localhost + IP:127.0.0.1，有效期至 2036）：

- **部署安全门禁**：`remote_bind_requires_tls_and_separate_roles`——非环回 bind 无 TLS/无认证 → `InsecureRemoteBind`；非环回 TLS + 单一 Basic → `RemoteRoleSeparationRequired`；两角色同凭据 → `InvalidBasicCredentials`；环回 TLS-only 允许；完整非环回配置通过校验。
- **无效材料**：`invalid_tls_material_is_rejected_before_listening`——非 PEM 材料在任何监听启动前报 `InvalidTlsMaterial/TlsMaterialRead`。
- **真实握手**：`https_serves_the_production_router_and_rejects_untrusted_clients`——用与 standalone binary 相同的 `AdminTlsMaterial::http_server_config()`（rustls/tokio-rustls）起 HTTPS 服务：信任 fixture 的客户端完成 TLS+Bearer 请求 200；默认客户端（不信任自签证书）握手被拒；明文 HTTP 打 TLS 端口失败；TLS 下 `submitLogin` 下发的会话 cookie 带 `Secure`。
- **gRPC 共用材料**：`shared_tls_material_configures_both_grpc_sides`——同一证书链+私钥装配 `tonic::transport::ServerTlsConfig::identity` 与 `ClientTlsConfig::ca_certificate`。
- **真实进程复核**：既有 `admin_binary_test`（16 项，含 `remote_http_and_grpc_use_tls_and_require_authentication`：0.0.0.0 + TLS + 双角色实跑 HTTP/gRPC）在空闲机器复跑全绿；手动以生产二进制起 TLS（`DRUID_ADMIN_TLS_CERT_PATH/KEY_PATH`）`curl -k https://127.0.0.1:8796/health` → 200。
- 未实现项（如实登记）：服务器侧未启用 mTLS（`with_no_client_auth`），因此"服务器拒绝无效客户端证书"无对应代码路径，标记 **NOT_SUPPORTED**；证书域名不匹配用例因 fixture SAN 同时覆盖 localhost+127.0.0.1 无法构造，由"不可信客户端拒绝"覆盖信任面。

## 4. K8s / 部署（NOT_SUPPORTED + NOT_RUN，如实标记）

- **仓库部署产物扫描（NOT_SUPPORTED）**：全仓扫描（排除 `vendor/`、`node_modules/`、`target/`）未发现任何 `Dockerfile*`、`*.dockerfile`、`Chart.yaml`、Helm charts、K8s Deployment/Service/Ingress manifest、`docker-compose*`——静态校验（YAML 解析、必填字段、探针/资源限制、镜像 tag 非 latest）无对象可校验。这不是遗漏性结论：本仓库当前交付形态是 **crate + 自包含二进制**，不含容器/集群部署描述。
- **集群实跑（NOT_RUN）**：本机存在 kubectl 客户端 v1.36.1（Docker Desktop 附带），但无可达集群（`kubectl version` → dial [::1]:8080 拒绝）；且即便有集群也没有可部署的 manifest/镜像。kind/helm 未安装。
- **K8s 代码能力面（如实记录）**：`service::K8sDiscoveryClient` + `K8sDiscoveryProvider` SPI + `KubeRsDiscoveryProvider`（kube 4.2.0，Pod/Service 发现与 Java 去重规则）已实现并随回归编译；但生产装配 `AdminDiscoveryConfig::from_env` 只支持 `push/poll/both` + 静态 endpoints（源码注明"Kubernetes 发现留作后续；本切片只支持静态节点"）。即：K8s 服务发现作为**可嵌入 SPI 存在、未接入生产配置**。
- **部署就绪面（已有能力，非本次新增）**：环境变量驱动的完整安全配置（TLS 证书对、`basic` 认证、operator/ingest 角色分离、CORS、Bearer、shutdown deadline）、非环回 bind 的强制 TLS+认证+角色分离校验、HTTP/gRPC 双监听优雅关停——生产二进制具备被部署系统编排的配置面。

## 5. 真实浏览器（PASS，12/12 步）

设施：本仓库无 Playwright/CDP 脚本；本机有 Chrome（`--headless=new` + 内置 DevTools 协议）。本轮新增零依赖 CDP 驱动（Node 24 内置 fetch/WebSocket）：`docs/verification/migration-completion-20261102/browser-103/cdp-console-validation.mjs`，配合 mock 被监控节点（`mock-monitored-node.mjs`，Java 兼容 poll 来源：2 数据源 + 55 条 SQL，其中 5 条慢 SQL）与**真实 druid-admin 生产二进制**（poll 发现 + basic 认证，`admin-binary.log`）。

关键路径 12 步全 PASS（详见 `browser-103/validation-result.json`）：

1. 未认证访问 `/druid/console/` → 302 到登录页；2. 错误密码显示登录错误提示且不进入控制台；3. 正确凭据登录进入 hash 路由控制台；4. 概览页渲染真实 poll 数据（数据源 2、SQL 55、驱动 mysql/postgresql、后端"轮询"）；5. 数据源列表含 `orders-pool`；6. 数据源详情 hash 参数路由渲染；7. **SQL 列表服务端分页**：total 55、第一页 50 行、点击下一页后 5 行（`07-sql-page1.png`/`08-sql-page2.png`）；8. 点击行内"详情"进入 SQL 详情（含解析面板）；9. 慢 SQL 页恰 5 条超阈值行；10. 采集健康/驱动能力/Wall 页可达；11. **移动端视口 390×884 无页面级横向溢出**（Emulation.setDeviceMetricsOverride）；12. 全程 0 条浏览器 console/JS 错误（排除 favicon 类网络噪声）。

产物：`browser-103/screenshots/`（14 张 PNG：登录、登录错误、概览桌面、数据源列表/详情、SQL 两页、SQL 详情、慢 SQL、健康、能力、Wall、移动端概览）+ `validation-result.json`（逐步 PASS/耗时/断言数据）+ `admin-binary.log`（真实二进制运行日志）。

## 6. 部分失败与只读能力（PASS）

- **部分失败**：`partial_failure_keeps_available_data_readable`——一个健康 poll 节点 + 一个不可达节点：`/druid/api/v1/datasources` 返回 200 + `partial:true` + `failures` 恰 1 条（带 `reason`）+ `observedAt`；健康节点行（`activeCount=4`、`source=poll`）在列且**详情可读**（`/datasources/1?serviceId=…` 200）；SQL 列表同样 partial 且可用。全部来源失败 → 502 的语义由既有 `failed_poll_is_not_reported_as_an_empty_healthy_source` 覆盖，随回归通过。
- **只读面**：`data_routes_are_get_only_and_command_path_fails_closed`——`POST datasource.json`/`PUT sql.json`/`DELETE v1/datasources`/`PATCH v1/health` 全部 405：管理数据面 GET-only。命令通道（唯一的"写方向"入口）失败关闭：无认证配置 → 403；Bearer 不能开命令通道 → 401；错误 Basic → 401；正确凭据无 broker → 503；有 broker 无 live stream → 503 且响应只含类别文本 `target service is unavailable`（broker 诊断不回显）；`reset-all.json` 无接入流时是安全空操作（`ResultCode=1`、Content null）。

## 7. NOT_RUN / NOT_SUPPORTED 清单

| 项 | 标记 | 原因 |
|---|---|---|
| K8s manifest 静态校验 | NOT_SUPPORTED | 仓库不存在任何 Dockerfile/Helm/K8s manifest/docker-compose 产物（§4 扫描） |
| K8s 集群部署实跑 | NOT_RUN | 本机无可达 kubectl 集群；无可部署镜像/manifest；kind/helm 未安装 |
| 会话 2h TTL 过期 | NOT_RUN | 公开 API 无可注入时钟，集成测试无法加速真实时间；TTL 剪枝逻辑存在且每次访问/登录执行 |
| 服务器拒绝无效客户端证书（mTLS） | NOT_SUPPORTED | 生产 TLS 配置为 `with_no_client_auth()`，无 mTLS 代码路径 |
| 证书主机名不匹配用例 | NOT_RUN | fixture SAN 同时含 DNS:localhost 与 IP:127.0.0.1，无法构造不匹配；信任面由"不可信客户端拒绝"覆盖 |
| spawn 类测试在本机高负载窗口的偶发失败 | FLAKY(环境) | 见 §8.2 |
| 真实用户业务集群端到端接入 | NOT_RUN | 延续 `admin-live-console-20261102.md` 的边界：本地无业务应用接入，不能称为已上线 |

## 8. 发现登记（不修，按任务约束移交账本/后续 change）

1. **`sqlTextVisible` 信号与 UI 展示不一致（P3，UI/合同一致性）**：认证开启时 `/druid/api/v1/basic` 返回 `sqlTextVisible:false`（v1 行数据按 operator 视图仍携带 SQL 原文、搜索被服务端禁用），但控制台列表仍渲染 `row.sql` 原文，同时页面提示"SQL 原文已隐藏，搜索不可用"（截图 `browser-103/screenshots/07-sql-page1.png`）。三个面（API 信号、服务端搜索、UI 渲染）对"认证后 SQL 原文可见性"的口径不一致，建议后续 change 明确一种口径（operator 视图全可见，或 UI 服从 `sqlTextVisible`）。
2. **spawn 类测试在共享构建机高负载窗口偶发失败（环境，非产品缺陷）**：`admin_binary_test::stalled_tls_handshake/remote_http_and_grpc`、`grpc_network_e2e_test` 5 项在一次全量回归中失败（进程启动 3s 截止 + TLS 握手 1s 截止）；同机空闲复跑 16/16 + 51/51 全绿，手动生产二进制 TLS 探测 200。失败窗口与后台回归 + 并行会话（47 个 node 进程）重叠。建议后续为 spawn 类测试的启动截止引入环境自适应（如按负载放大截止）或串行化标记；本路线不改测试基线。
3. **既有遗留（沿用 `admin-live-console-20261102.md` §真实缺口）**：OpenAPI 索引仍是手写摘要，未达全参数/响应 schema 同源生成；push wire 不携带 SQL 原文/最大耗时/错误详情/直方图；跨重启持久化与长期趋势未实现。本轮不改变这些结论。

## 9. 回归与质量门禁证据

- **新测试**：`cargo test --offline --locked -p druid-admin --test admin_production_validation_auth_test --test admin_production_validation_tls_test` → **9 + 4 = 13 passed / 0 failed**。
- **全量回归**：`cargo test --offline --locked -p druid-admin --no-fail-fast` → **217 passed / 0 failed / 0 ignored**（29 个测试目标，`browser-103/admin-regression-103.log`）。基线对比：2026-11-02 `admin-live-console` 记录 197 passed；现 217（+20，含本轮新增 13），无回归。
- **fmt**：`cargo fmt -p druid-admin -- --check` 干净（全仓 `cargo fmt --all` 在本机触发 Windows os error 206"文件名或扩展名太长"，为环境限制，与本次改动无关；按包作用域校验）。
- **clippy**：`cargo clippy --offline --locked -p druid-admin --all-targets`——本轮新增测试文件 0 警告；`druid-admin` 既有 `build.rs`/`src` 及其他 crate 的既有 pedantic 警告与改动前一致（任务禁止改 `src/**`，未处理）。
- **未改文件**：`crates/druid-admin/src/**`、`crates/druid-admin/Cargo.toml`（无需新增 dev-deps）、`openspec/**`、tasks.md、druid-wrapper、druid 均未改动；`git status` 中 `driver-matrix/README.md`、`driver-profile-*` 为并行会话产物，与本任务无关。
