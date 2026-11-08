# 4.4 HA/Dynamic 验收报告（migration-completion-roadmap 4.4）

- 任务：验收 HA/Dynamic 的故障转移、恢复、节点选择和 ZooKeeper 宿主行为；验证未配置真实宿主的项目保持 NOT_RUN。
- 日期：2026-11-08
- 环境：Windows 10.0.26200 + Git Bash；Docker 29.8.1（zookeeper:3.9，容器 `druid-ha-zk-44`，端口映射 `127.0.0.1:21813→2181`，网络 `ha-zk-net`）；构建 `CARGO_TARGET_DIR=D:/cargo-target/ha-44`。
- 产物：`crates/druid/tests/ha_dynamic_acceptance_test.rs`（新增 18 用例，全部通过）、`.agent-tmp/ha_44_defects.txt`（缺陷登记 D-1/D-2/D-3）、本报告。
- Java 基线：druid-1.2.28 `com.alibaba.druid.pool.ha.*`（sources：`D:/druid-oracle/druid-1.2.28-sources`）。

## 0. 结论速览

| 验收面 | 结论 | 关键证据 |
|---|---|---|
| 面 1 故障转移 | PASS | 阈值失败后 2.28s 拉黑故障节点，20 次选择/10 次取连接 100% 落在健康节点；错误分类链完整 |
| 面 2 恢复 | PASS | 宿主恢复后恢复任务摘除黑名单，40 次选择命中恢复节点 20 次，验证成功时间重建；持续故障节点 3 个恢复周期不误回收 |
| 面 3 节点选择 | PASS | random 分布 60 次 = {18,22,20}（有界 [5,45]）；外层/selector 黑名单、繁忙节点排除；byName/sticky/负载均衡器合同全过 |
| 面 4 ZooKeeper 宿主 | PASS（带缺陷/观察项） | 真实注册回读、watcher 发现/两阶段摘除、断网同会话重连、临时 member 会话过期清理全部实跑；D-1（会话过期不可恢复）、D-2（重连窗口事件丢失）登记 |
| 未配置真实宿主 → NOT_RUN | PASS（纪律验证） | 测试内置 `require_zk`/`require_docker_container` TCP/容器探测门控，宿主缺失时打印 NOT_RUN 并返回，不伪造结果 |

回归：`cargo test -p druid` 全量（结果见 §8）；`rustfmt --check` 干净；`cargo clippy -p druid --test ha_dynamic_acceptance_test` 0 warning。

## 1. 被验收实现清单（真实路径）

- `crates/druid/src/dynamic/high_available_data_source.rs`：HA 数据源（数据源 map + 外层 blacklist + selector + init/destroy + Pool trait）。
- `crates/druid/src/dynamic/selector/`：`RandomDataSourceSelector`（候选=可用−外层 blacklist−验证 blacklist−繁忙让位）、`RandomDataSourceValidateTask`（阈值拉黑，默认 checking=10s/threshold=3）、`RandomDataSourceRecoverTask`（黑名单探活回收）、`NamedDataSourceSelector`、`StickyRandomDataSourceSelector`、`DataSourceSelectorFactory`。
- `crates/druid/src/dynamic/node/`：`PoolUpdater`（Add 建池 / Delete 两阶段摘除：拉黑→等 idle 关闭→移除）、`FileNodeListener`、`ZookeeperNodeListener`（persistent recursive watcher + 重连 refresh_all_nodes）、`ZookeeperNodeRegister`（临时 member）、`ZookeeperNodeInfo`。
- `crates/druid/src/dynamic/{dynamic_datasource.rs,datasource_group.rs,load_balancer.rs,data_source_creator.rs}`：ArcSwap 热切换、读写分离、负载均衡器、子池工厂。
- 对照既有测试：`dynamic_batch2_ha_pool_test.rs`、`dynamic_batch2_selector_test.rs`、`dynamic_batch2_zk_node_test.rs`、`dynamic_ha_selector_node_test.rs`、`zk_node_listener_coverage_test.rs`、`pool_updater_zk_rdbc_sql_stat_test.rs`、`ha_config_setters_test.rs`（全部随全量回归继续通过）。

## 2. 面 1：故障转移（PASS）

设计：HA 数据源本身不做单次内重试（与 Java `HighAvailableDataSource#getConnection` 一致，selector 单次选择）；故障转移由验证任务按阈值把故障节点拉黑实现，另有「全黑名单回退全量候选」兜底（Java `RandomDataSourceSelector` 同款）。

测试：`failover_blacklists_failed_node_and_switches_traffic`（真故障节点 = 建连/校验持续失败的真实 DruidPool 子池，healthy/mock 工厂可控）。

实测（checking=1s、blacklist_threshold=2、recovery=1s）：

```text
[evidence] 故障节点直连错误分类: GetConnectionTimeout { wait_millis: 603, active_count: 0, max_active: 16,
            create_error_count: 1, cause: Some(DriverError("simulated host down: connect refused")) }
[evidence] 摘除前 4 次取连接成功 4/4（随机可能命中故障节点；验证任务首个周期后繁忙让位机制亦参与排除）
[evidence] 切换时机: 2.2755661s 后 fo-replica 进入黑名单（checking=1s, threshold=2）
```

断言（全部通过）：

- 切换时机：故障节点在 2 次（阈值）健康检查失败后进入 selector 黑名单，实测 2.28s（≥1s 检查间隔 + 调度），健康节点全程未被误拉黑；
- 错误分类：故障节点错误为 `RdbcError::GetConnectionTimeout` 且 `create_error_count` 递增、`cause` 保留 `DriverError("simulated host down: connect refused")`，健康节点仅有 `success_time` 成功记录（错误只落在故障节点）；
- 切换后回归：黑名单生效后 20 次 `selector.get()` 从不返回 fo-replica，10 次 `Pool::get(&ha)` 全部成功。

全节点不可用错误语义（`failover_all_nodes_down_error_semantics`，PASS）：

```text
[evidence] 全节点拉黑后取连接错误分类: wait millis 610, active 0, maxActive 16, creating 0, createErrorCount 2
[evidence] 无节点错误分类: datasource is not available
```

- 唯一节点被拉黑后 selector 仍回退全量候选继续尝试（与 Java「黑名单全覆盖回退」一致），错误保留 `GetConnectionTimeout + cause` 分类链；
- 完全无节点的 HA 保持 Java null 语义：`get_connection() == Ok(None)`，`Pool::get/get_timeout == Err(RdbcError::Other("datasource is not available"))`。

Dynamic 层故障转移（`dynamic_hot_switch_failover_moves_traffic_to_new_master`，PASS）：

```text
[evidence] Dynamic 旧主库故障错误分类: Rdbc(GetConnectionTimeout { ... cause: Some(DriverError("simulated host down: connect refused")) })
```

- 旧主库故障 → `get_connection()`（Auto/Write）报错且分类链完整；`switch()` ArcSwap 热切换后新主库立即供连；Read 路由走从库；从库为空时 Read 回退主库。

故障转移生命周期（与 Java 对齐）：

```mermaid
flowchart LR
    A[健康检查周期 ValidateTask] -->|成功| B[error_count=0<br/>记录 success_time]
    A -->|失败| C[error_count+1]
    C -->|count ≥ threshold| D[加入 selector 黑名单<br/>候选排除该节点]
    C -->|count < threshold| A
    D --> E[RecoverTask 周期探活]
    E -->|探活成功| F[摘除黑名单<br/>重新进入候选分布]
    E -->|探活失败| D
    B -.->|全部节点均拉黑| G[回退全量候选继续尝试<br/>错误保留 cause 链]
```

## 3. 面 2：恢复（PASS）

测试 `recovery_readmits_recovered_node_and_revalidates`：

- 拉黑后宿主未恢复期间观察 ≥2 个恢复周期（1s 间隔）：节点保持黑名单，无误回收；
- 宿主恢复（工厂健康开关翻转）后：恢复任务探活成功并摘除黑名单；
- 回归：40 次 `selector.get()` 命中 rc-replica 20 次（重新进入分布）；`RandomDataSourceValidateTask::success_time("rc-replica")` 重新记录（验证任务恢复对该节点验证且错误计数归零）；10 次 `Pool::get` 全部成功。

反方向（`recovery_still_failing_node_stays_blacklisted`，PASS）：宿主持续故障时 3 个恢复周期后仍在黑名单，健康节点不受影响——无虚假恢复。

## 4. 面 3：节点选择（PASS）

多次请求分布（60 次，3 节点，期望各 20，断言范围 [5,45] 而非精确值）：

```text
[evidence] random 选择分布(60 次): {"dist-c": 18, "dist-b": 22, "dist-a": 20}
```

| 用例 | 断言 | 结果 |
|---|---|---|
| `selection_random_distribution_covers_all_nodes` | 3 节点全覆盖、各节点占比有界 | PASS |
| `selection_excludes_outer_blacklisted_node` | `ha.add_blacklist` 后 60 次选择从不命中；full map 仍含该节点 | PASS |
| `selection_excludes_selector_blacklist` | 验证黑名单节点 60 次不命中；`remove_blacklist` 后 40 次内回归候选 | PASS |
| `selection_prefers_non_busy_nodes` | idle=0 节点在有空闲候选时让位（40 次不命中）；恢复 idle=1 后 40 次内回归分布 | PASS |
| `selection_named_target_default_and_fallback` | 显式目标精确命中；无目标+默认名缺失→None；`set_default_name` 生效；单节点兜底（目标名不存在仍返回唯一节点，Java 行为） | PASS |
| `selection_sticky_holds_and_repicks_on_blacklist` | 同一 task 5 次连续选择固定同一节点；持有节点进随机子选择器黑名单后立即重选且重新粘住 | PASS |
| `balancers_round_robin_random_and_empty` | RoundRobin 精确轮转 `a,b,c,a,b,c`；Random 40 次全覆盖；空集合 None | PASS |
| `dynamic_hot_switch_failover...` | Read 走从库、Write/Auto 走主库、空从库回退主库 | PASS |

## 5. 面 4：ZooKeeper 宿主行为（PASS，带缺陷/观察项）

环境：Docker `zookeeper:3.9`（`docker pull` 成功；`zkServer.sh status` → `Mode: standalone`）；测试 TCP 探测门控 + `DRUID_HA_ZK_CONNECT/DRUID_HA_ZK_CONTAINER` 覆盖。
宿主搭建命令（复现）：

```bash
docker pull zookeeper:3.9
docker run -d --name druid-ha-zk-44 --network ha-zk-net -p 21813:2181 zookeeper:3.9
# 复跑验收后清理：docker rm -f druid-ha-zk-44 && docker network rm ha-zk-net
```

| 用例 | 实测证据 | 结果 |
|---|---|---|
| `zk_client_error_classification_without_host`（无宿主可跑） | register 未初始化→`Other("...has not been initialized")`；缺 zkConnectString→`InvalidArgument`；不可达端口→`Other("ZooKeeper: timeout")`；listener 参数校验顺序 connect string→urlTemplate→path 全部精确分类 | PASS |
| `zk_register_roundtrip_and_ephemeral_member` | 真实注册 member 后服务器侧回读 `{"ha.host":"10.20.30.40","ha.port":"55444","ha.database":"haaccept"}`；重复注册返回 false；deregister 后节点消失；私有 client 注销即释放（再注册需重新 init，文档契约）；外部 client 注销后保留可直接再注册 | PASS |
| `zk_listener_discovers_updates_and_two_phase_removal` | 子节点 db1（显式 url）与 db2（host/port/database 经 urlTemplate `jdbc:mock://#{host}:#{port}/#{database}#` 渲染）经 persistent recursive watcher 实时发现并建池（键 `ha.db1`/`ha.db2`，与 Java `replaceFirst(prefix, prefix+"."+nodeName)` 映射一致）；真实取连接 `exec("select 1")` 成功；删除 db1 → NodeDeleted → 两阶段摘除（拉黑→purge 周期 1s 等 idle→移除）完成，db2 持续供连 | PASS |
| `zk_connection_loss_reconnect_preserves_subscription` | `docker network disconnect` 10s（< 20s 会话超时）→ 网络恢复 → 原 client 同一会话重连成功；重连后新增节点事件投递命中 D-2 观察窗口（见 §7），同 client 新注册 watcher 实测正常收到 `NodeCreated(db3)` | PASS（D-2 观察） |
| `zk_host_pause_outage_behavior_is_recorded` | `docker pause` 12s（> 默认会话超时 6s）→ 恢复后：临时 member 被服务端过期清理 = **true**（临时语义在真实宿主上成立）；原 client 永久失联 = **true** → **D-1 缺陷实锤** | PASS（记录型） |

注册/订阅关键证据：

```text
[evidence] ZooKeeper member 回读: {"ha.database": "haaccept", "ha.host": "10.20.30.40", "ha.port": "55444"}
[evidence] deregister 释放私有 client，再注册需重新 init（文档契约）
[evidence] 外部 client 在 deregister 后保留，可直接再注册
[evidence] db1 经 ZooKeeper watcher 发现并建池（键 ha.db1）
[evidence] db2 经 urlTemplate 渲染 URL 并建池（键 ha.db2）
[evidence] db1 删除事件触发两阶段摘除完成
[evidence] 原 client 已重连
[evidence-defect D-2] db2 的 NodeCreated 在重连重建窗口内丢失（池键 ["ha.db1"]）；
  同 client 新注册 watcher 正常收到 Ok(WatchedEvent { event_type: NodeCreated, ... path: ".../db3", zxid: 692 })
[evidence] 停机超会话超时后：临时 member 被服务端过期清理 = true
[evidence] 会话过期后原 client 是否恢复可用 = false（登记缺陷 D-1）
```

## 6. NOT_RUN 清单（任务要求的「未配置真实宿主保持 NOT_RUN」验证）

- 本机 Docker 可用、zookeeper:3.9 拉取并启动成功 → **ZK 面全部实跑，无 NOT_RUN 条目**。
- 测试内置门控确保宿主缺失时保持 NOT_RUN（不伪造）：
  - `require_zk`：对 `DRUID_HA_ZK_CONNECT`（默认 `127.0.0.1:21813`）做 2s TCP 探测，失败即打印 `NOT_RUN [test]: ZooKeeper 未配置或不可达 (...)；按验收纪律保持 NOT_RUN，不伪造结果` 并跳过该用例（4 个 ZK 实跑用例受门控）；
  - `require_docker_container`：`docker ps --filter name=^<container>$` 校验容器在运行，缺失即打印 NOT_RUN（2 个 Docker 用例受门控）。
- 明确不在验收矩阵内的条目：真实 MySQL/PostgreSQL 主从复制拓扑下的故障转移（任务允许 mock/stub 节点 + 真故障节点，本面未搭建真库复制拓扑，不计 PASS 也不计 NOT_RUN，如实记录）。kafka 客户端不在本仓库 HA 依赖面（任务模板提及，无对应实现，无验收对象）。

## 7. 缺陷与观察项登记（详版见 `.agent-tmp/ha_44_defects.txt`）

| 编号 | 级别 | 结论 | 要点 |
|---|---|---|---|
| D-1 | 缺陷（中） | 真实差距 | ZooKeeper 会话过期（停机 > 会话超时）后私有 client 与 listener watcher 永久失联，无重建路径；Java Curator+RetryForever 可无限恢复。库层根因 zookeeper-client 0.11（SessionExpired 终态），本仓未做超时配置/重建兜底 |
| D-2 | 观察项（非差异缺陷） | 与 Java 同构 | 重连重建窗口内的节点事件可能丢失（zookeeper-client 0.11 文档明示 ZOOKEEPER-4698 类风险）；Java ZookeeperNodeListener 同为 CONNECTION_RECONNECTED→一次性 rebuild 设计，Curator 同受影响。建议增强：重连后重挂 watch 或周期对账 |
| D-3 | 缺陷（中低） | 真实差距 | HA 子池 URL 为非层级（opaque，如 `jdbc:sqlite:...`）且配置凭据时，`DataSourceCreator::apply_credentials` 写 URL 失败 → 节点被 `PoolUpdater` 静默忽略（仅 error 日志）；Java 凭据走独立属性不拼 URL。建议：凭据走 connection_properties，opaque URL 不做 apply_credentials |

说明：D-1/D-2 已由实跑证据锁定（见 §5 输出）；D-3 由专门用例
`ha_node_credentials_on_opaque_url_is_dropped_with_evidence` 实跑锁定
（输出 `[evidence-defect D-3] 带凭据 opaque URL 节点被忽略后池键 = ["plain"]`），
并有代码语义佐证（`url::Url::set_username` 对 cannot-be-a-base URL 返回 Err）。

## 8. 验证证据（实跑命令与结果）

```text
# 构建+验收（三次稳定跑均 17~18 passed 0 failed）
$ CARGO_TARGET_DIR=D:/cargo-target/ha-44 CARGO_PROFILE_DEV_DEBUG=0 \
    cargo test -p druid --test ha_dynamic_acceptance_test -j 4 -- --nocapture
test result: ok. 17 passed; 0 failed; ... finished in 64.66s   # 第 1 次（含 D-1/D-2 证据输出）
test result: ok. 17 passed; 0 failed; ... finished in 65.57s   # 第 2 次（稳定复跑）
test result: ok. 18 passed; 0 failed; ... finished in 64.73s   # 第 3 次（新增 D-3 用例后）

# 格式与 lint（该目标）
$ rustfmt --edition 2021 --check crates/druid/tests/ha_dynamic_acceptance_test.rs   # 干净
$ cargo clippy -p druid --test ha_dynamic_acceptance_test -j 4                       # 本文件 0 warning

# 全量回归
$ CARGO_TARGET_DIR=D:/cargo-target/ha-44 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
    cargo test -p druid -j 4 --no-fail-fast        # 日志：/d/cargo-target/ha44-reg.log
```

### 回归结果（2026-11-08 实跑）

```text
293 个测试目标 + Doc-tests：
  passed: 3408    failed: 1    skipped: 1
本验收目标在回归中同样全绿：
  Running tests\ha_dynamic_acceptance_test.rs ... test result: ok. 18 passed; 0 failed
唯一失败（非本任务范围）：
  create_cancel_07_close_queue_pressure_keeps_every_cleanup_owner
  → crates/druid/tests/connection_creation_cancellation_test.rs:663
  该文件为未跟踪（??）的并行任务在制品（4.x 另一验收批次），与 HA/Dynamic
  无共享状态（独立测试进程、无 src 改动交集）；按归属登记，不由本任务修复。
既有 HA/Dynamic 测试（dynamic_batch2_ha_pool/selector/zk_node、
dynamic_ha_selector_node、zk_node_listener_coverage、pool_updater_zk_rdbc_sql_stat、
ha_config_setters）随全量回归全部通过。
```

## 9. 剩余风险与后续动作

1. D-1 会话过期不可恢复：生产环境 ZK 滚动重启/长抖动（> 会话超时）会导致 HA 节点动态更新静默停摆。建议单独开 change：listener 会话重建 + `with_session_timeout` 配置化 + 对账。
2. D-2 事件丢失窗口：与 Java 同构，短期可接受；长期随 D-1 的重挂/对账一起收窄。
3. D-3 凭据 opaque URL：修复成本低（凭据改走 connection_properties），建议随下一批 HA 修复一并处理。
4. 并发验收提示：本验收测试组内对依赖 selector 验证循环与 Docker pause 的用例做了互斥锁串行化（`VALIDATE_LOOP_LOCK`），因 `RandomDataSourceValidateTask` 的 `success_times` 为进程级共享表且 Docker pause 影响共享容器——新增同类用例应继续持有该锁。

—— 本报告对应 openspec/changes/migration-completion-roadmap/tasks.md 4.4；不修改 openspec/**、账本与 `crates/*/src/**`（缺陷只登记不修）。
