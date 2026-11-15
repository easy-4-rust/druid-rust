# Druid Pool 优雅关闭与 Tokio Runtime 生命周期

## 目的与边界

本指南定义应用宿主如何使用 PoolCloseReport 完成可验证的优雅关闭。DruidPool 只管理自身连接池和连接清理 Worker；它不拥有应用的 Tokio Runtime，也不负责停止 HTTP listener、定时任务、消息消费或其他业务后台任务。

因此，Runtime 的销毁顺序必须由应用宿主负责。本指南只承诺在 Tokio Runtime 持续运行的前提下，如何等待 Druid 已经接管的清理工作结束；不承诺强制销毁 Runtime 后仍能完成异步数据库驱动关闭。

## 推荐关闭顺序

~~~mermaid
flowchart TD
    A[Stop ingress: HTTP/RPC/consumer] --> B[Stop schedulers and background producers]
    B --> C[Drain in-flight application requests and leases]
    C --> D[Call close_with_report on all pools]
    D --> E{All reports shutdown_complete?}
    E -->|Yes| F[Release remaining app resources]
    F --> G[Shutdown Tokio Runtime]
    E -->|No| H{Worker failed or Filter destroy panicked?}
    H -->|Yes| I[Record degraded shutdown; quarantine failed pool]
    H -->|No| J[Keep Runtime alive; wait for leases or cleanup progress]
    J --> D
~~~

### 1. 停止产生新工作

- 关闭 HTTP/RPC listener 或停止接受新请求。
- 停止定时任务、消息消费者和其他可能获取数据库连接的后台任务。
- 等待应用层正在执行的请求、事务和连接租约退出。
- 不要在还有业务任务可能借用连接时提前销毁 Runtime。

### 2. 并发关闭多个 Pool

多个 Pool 应并发调用 close_with_report，避免逐个等待时把每个 Pool 的 shutdown_timeout 串行叠加。示例：

~~~rust
use std::sync::Arc;
use tokio::task::JoinSet;

use druid::pool::{DruidPool, PoolCloseReport};

pub async fn close_pools(
    pools: Vec<Arc<DruidPool>>,
) -> Result<Vec<PoolCloseReport>, tokio::task::JoinError> {
    let mut tasks = JoinSet::new();
    let expected = pools.len();

    for pool in pools {
        tasks.spawn(async move { pool.close_with_report().await });
    }

    let mut reports = Vec::with_capacity(expected);
    while let Some(result) = tasks.join_next().await {
        reports.push(result?);
    }

    Ok(reports)
}
~~~

DruidDataSource 也提供 close_with_report，可按相同方式收集报告。旧 close() -> () API 保持兼容，但不会向调用方返回关闭状态；需要判断 Runtime 是否可以安全退出时，应使用报告 API。

### 3. 根据报告决定下一步

| 报告状态 | 含义 | 应用宿主动作 |
|---|---|---|
| shutdown_complete=true | 受监管创建、租约、队列、Worker 和 Filter 销毁流程已排空 | 该 Pool 可视为完成生命周期关闭 |
| timed_out=true | 本次关闭调用的某个受监管阶段达到 shutdown deadline | 保持 Runtime 运行；等待进展后再次调用 close_with_report |
| active_connections>0 且 timed_out=false | 仍有应用持有的连接租约；这本身不是关闭超时 | 找出未结束的业务任务，等待租约归还后刷新报告 |
| pending_creators>0 | Factory 创建或转移后的创建清理责任仍在进行 | 保持 Runtime 运行，不要提前释放进程执行器 |
| pending_creators>0 且 total_connections>0，且 originating Runtime 已被强制销毁 | 创建清理所有权已被 fail-closed quarantine；异步物理关闭未完成 | 记录为进程生命周期内的未决隔离状态；不要 restart、重试或报告为成功关闭 |
| quarantined_close_owners>0 | 已提交 Holder 的物理关闭 Future 被 timeout、panic 或 Runtime teardown 中断；PoolInner 保留原始 Holder/driver | shutdown_complete 保持 false；不要 restart 或自动重试；记录未决关闭，Pool drop 时释放隔离对象 |
| pending_close_commands>0 或 close_worker_busy=true，且 close_worker_failed=false | 仍有排队或正在执行的物理关闭责任 | 保持 Runtime 运行并刷新报告 |
| close_worker_failed=true | CloseWorker 因 panic 或异常 JoinError 退出，当前代次无法安全 restart | 将 Pool 标记为失败/隔离；不要重试同一物理 close，也不要将其报告为成功关闭 |
| filters_destroyed=false 且 timed_out=true | Filter 销毁仍可能在后台执行，或本次等待达到期限 | 保持 Runtime 运行；刷新报告等待同一个销毁任务完成 |
| filters_destroyed=false 且 timed_out=false | Filter 销毁任务可能 panic 并已异常终止 | 标记 degraded shutdown；不要 restart 或假设销毁成功 |

报告是多个原子计数器组成的点时快照，不是事务性快照。活动租约归还或 Worker 继续推进后，之前的报告不会自动变化；宿主需要再次调用 close_with_report 获取新快照。

### 4. 只在所有 Pool 完成后销毁 Runtime

建议宿主在以下条件全部满足后，才进入正常 Runtime shutdown：

1. 所有可能借用连接的应用任务已经停止或完成。
2. 所有需要正常关闭的 Pool 报告 shutdown_complete=true。
3. 没有待处理的创建清理、活动租约、队列命令或正常关闭 Worker。
4. 宿主已经处理并记录所有失败报告。

若某个 Pool 的 close_worker_failed=true，或 filters_destroyed=false 且 timed_out=false，应用可以根据进程退出策略选择以 degraded shutdown 退出，但必须记录为**非成功关闭**，不能把 shutdown_complete=false 改写为成功。Worker 已异常退出时，不要无限轮询或重试物理 close；未知的部分执行结果可能导致重复关闭。若 timed_out=true 且 Worker/Filter 任务仍在运行，则应保持 Runtime 存活并刷新报告，而不是启动第二个关闭任务。

## 报告字段语义

- shutdown_complete：受监管生命周期工作是否真正排空；它不代表每一个驱动 close 回调都成功。
- timed_out：本次调用是否遇到配置的关闭期限；活动租约未归还时可以是 false。
- pending_creators：包含创建任务，以及随 ConnectionCreationGuard 转移的创建清理注册。
- pending_close_commands：只统计队列中尚未被 Worker 接收的命令。
- close_worker_busy：Worker 当前处理命令；若 Worker 在命令中途异常退出，该值保持 true，表示命令结果未决，并不代表任务仍在运行。
- close_worker_terminated：只表示 Worker 按正常 drain 流程退出。
- close_worker_failed：Worker task 异常退出的 sticky 状态；该 Pool 代次不能安全 restart。
- filters_destroyed：Filter 销毁链完整执行返回；现有 FilterChain 会记录并吞掉单个 Filter.destroy 返回的错误，因此该字段不是逐个 Filter 回调成功率。
- quarantined_close_owners：已提交 Holder 的异步物理关闭被中断后，仍由 PoolInner 保留的 Holder 数量；非零时 shutdown_complete=false，restart 会被拒绝，Pool drop 时释放隔离对象。
- close_timeout_total 和 close_queue_rejected_total：已有的超时与队列拒绝累计指标。当前没有覆盖 Factory、Filter、Driver 所有失败路径的统一 close_failures 计数。

## 强制 Runtime 终止的明确限制

CREATE-CANCEL-11 已证明：如果唯一执行物理关闭 Future 的 Tokio Runtime 被整体销毁，Connection.close 可能没有机会完成。单纯再 tokio::spawn 一个任务仍然依赖同一个 Runtime；将 SQLx 等驱动对象移交到第二个 Runtime/线程也不能在没有驱动 affinity 契约的情况下保证安全。

CREATE-CANCEL-16 又覆盖了 Holder 已提交后的 CloseWorker 路径：若 Runtime 在 Holder.close_standard_connection() 中途销毁，PendingHolderClose 会把仍持有 raw driver 的 Holder 转移到 PoolInner.quarantined_close_owners。PoolCloseReport 暴露该数量，shutdown_complete 保持 false，restart 被拒绝。该 Holder 不会被 mem::forget；它由 Pool 持有直到 Pool drop。由于驱动 close Future 可能已部分执行，Druid 不自动重试，也不把 quarantine 伪装成物理关闭成功。

创建阶段的 PendingConnectionClose 仍会隔离原始 ConnectionInfo，并保留 max_open slot reservation 与 creating-task registration；保留的 Pool 后续报告仍显示 pending_creators/total_connections 未排空。两种 quarantine 都是 fail-closed 终态，不会在新 Runtime 中自动恢复。

不引入独立 executor，也不承诺任意驱动对象可以跨 Runtime/线程迁移。要求成功物理关闭的宿主必须遵守前述顺序，保持创建该连接的 Runtime 存活，直到关闭回调返回。

## 可选的 Host-owned DriverRuntime lease（研究候选，尚未实现）

本节是下一阶段的设计候选，不改变当前已实现的生产契约。当前 Pool 若未显式配置 Runtime lease，仍要求宿主保持创建连接的 Runtime 存活直到 Pool 清理完成；强制销毁仍走 fail-closed quarantine。

研究发现：只把 close Future 放到第二个 Runtime 不会迁移 SQLx 网络连接已注册的 Tokio reactor；只保存 Handle 也不能阻止 Runtime 销毁。更有希望的方案是由宿主提供强所有权 Arc<tokio::runtime::Runtime>，让 Druid 从连接创建到物理关闭始终持有同一个 Runtime lease。

拟议的 DruidPoolBuilder::driver_runtime(Arc<Runtime>)（尚不存在）需要满足：

1. 宿主创建并配置 Runtime；Druid 不自行创建 Runtime 或线程。推荐 multi-thread + I/O/time drivers。
2. Factory 创建 Future 在该 Runtime 的 entered context 中轮询，使 SQLx 等运行时绑定资源注册到同一个 reactor；不能把创建任务无监管地 detach。
3. CloseWorker 与队列溢出 fallback cleanup 在同一 Runtime 执行；PendingConnectionClose/PoolInner 保留强 Runtime 所有权。
4. 应用 Runtime 可停止，但 DriverRuntime 必须继续运行到 PoolCloseReport 完成、Pool 释放 Runtime lease。
5. 必须通过 SQLx MySQL 8 / PostgreSQL 16 实际服务端 session 验证，以及跨 Runtime 使用、游标取消、Filter 取消测试。未经验证不得宣称通用驱动兼容。

Tokio 官方文档明确区分了 Handle 与 Arc<Runtime> 的生命周期所有权；SQLx 0.8.6 也区分 Tokio/async-std 运行时，并将 SQLite 视为 runtime-agnostic 的主要例外。参考：[SQLx 0.8.6 Runtime Support](https://docs.rs/crate/sqlx/0.8.6/source/src/lib.md)、[Tokio Handle](https://docs.rs/tokio/1.54.1/tokio/runtime/struct.Handle.html)、[Tokio Runtime](https://docs.rs/tokio/1.54.1/tokio/runtime/struct.Runtime.html)、[Tokio I/O Registration](https://docs.rs/tokio/1.54.1/src/tokio/runtime/io/registration.rs.html)。

在最小验证门通过前，不要实现这个 API；也不要将 Send、Handle 或新 Runtime 当作跨 Runtime 安全证明。


## 实现与验收依据

- 公共报告类型：../../crates/druid/src/pool/pool_close_report.rs
- Pool API 与关闭状态机：../../crates/druid/src/pool/druid_pool/state.rs
- DataSource 转发 API：../../crates/druid/src/pool/druid_data_source.rs
- CloseWorker：../../crates/druid/src/pool/connection_close_worker.rs
- 报告与故障注入测试：../../crates/druid/tests/pool_close_report_test.rs
- Runtime 强制终止 RED：../../crates/druid/tests/connection_creation_cancellation_test.rs（CREATE-CANCEL-11，常规测试中故意 ignored）
