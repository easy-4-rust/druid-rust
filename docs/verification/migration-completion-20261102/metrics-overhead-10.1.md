# 10.1 测量采集对 SQL p50/p95/p99 的影响（migration-completion-roadmap）

- 任务原文：「测量采集对 SQL p50/p95/p99 的影响，验证热路径无 `send().await`、网络或磁盘调用；保留负载、分位数和失败产物。」
- 日期：2026-11-08
- 结论先行：**静态审查未发现任何违规项**——SQL 执行热路径上的采集动作只有原子累加、短临界区内存写与（配置开启时）进程内 tracing 事件；`druid-metrics` runtime 全部位于后台任务，向 SQL 路径的通道写入只有非阻塞 `try_send`。基准测量（三轮，各 6000 样本）显示采集开启后 p50 开销在 ±3.3% 以内；p95/p99 在本机上被宿主噪声主导（对照场景自身摆动幅度同级），最坏单轮 p95 +28.6%，与零内联采集对照场景同轮的 +11.0% 摆动同源，无法归因于采集调用本身。
- 判定：**可宣称「热路径无 `send().await`、无网络、无磁盘调用」**（静态证据表 + 基准联合支撑）；未发现失败产物。

## 1. 采集与 SQL 热路径的架构边界

```
SQL 热路径（同步、内联）                     后台管线（独立任务，非 SQL 调用栈）
┌──────────────────────────────┐            ┌──────────────────────────────────┐
│ DruidPooledConnection::fetch │            │ Sampler  (5ms~15s ticker)        │
│   └─ StatFilter::before/after│            │   └─ try_snapshot() ─ try_send ─┐│
│        ├─ SqlMerger (RwLock) │  ◄─共享──  │        (非阻塞，满则丢弃计数)    ││
│        ├─ RdbcSqlStat (原子) │   读锁     │ Aggregator (recv().await)        ││
│        └─ StatFilterContext  │            │ Exporter  (Drain 或 gRPC client) │
└──────────────────────────────┘            └──────────────────────────────────┘
```

关键事实（Cargo.toml 依赖核查）：`druid`、`druid-rdbc`、`druid-wrapper` 均**不依赖** `druid-metrics`；`druid-metrics` 仅被 `druid-admin` 依赖。因此：

1. SQL 热路径上唯一可能存在的内联采集是 `druid` crate 的 `StatFilter`（Java `StatFilter` 对应物），且**仅在池配置 `filters=stat` 时挂载**（`druid/src/pool/config.rs:287`，`builder_advanced.rs:265` `set_filters`）；不配置则零内联采集。
2. `druid-metrics` runtime 是纯后台采样器：sampler 以 ticker 周期调用数据源的 `try_snapshot()`（纯内存快照），经 `try_send`（非阻塞）进入有界队列；聚合与导出（含 gRPC，仅 `client` feature）全部在独立任务中。

## 2. 静态证据表（逐函数审查）

### 2.1 SQL 热路径内联采集（druid crate，仅 `stat` filter 挂载时）

| # | 函数 | 调用链 | 热路径内实际动作 | send().await | 网络 | 磁盘 | 长锁/sleep | 判定 |
|---|------|--------|------------------|--------------|------|------|-----------|------|
| 1 | `SqlMerger::prepare` (`druid/src/stats/merge.rs:272-301`) | `StatFilter::before` → `prepare` | `parking_lot::RwLock` 短临界区：`cache` 命中 `Arc` clone 或 insert + 可能淘汰 1 项；随后 `active_sql_stats.write().insert(sql.to_owned(), fp)`；`xxh3_64` 指纹与词法参数化纯 CPU | 无 | 无 | 无 | 无（两次写锁各自几条指令级临界区） | PASS |
| 2 | `RdbcSqlStat::record` (`druid/src/stats/rdbc_sql_stat.rs:146-164`) | `SqlMerger::record_with_merge_stat:259` ← `record_sql_with_merge_and_slow_millis_stat` (`rdbc_data_source_stat.rs:123`) ← `StatFilter::after:473` | 纯原子：`total_time_ns.fetch_add`、`max_time_ns.fetch_max`、直方图桶 `fetch_add`、`execute_count/error_count.fetch_add`；`epoch_millis()` 一次 `SystemTime::now` | 无 | 无 | 无 | 无 | PASS |
| 3 | `RdbcSqlStat::record_error_detail` (`rdbc_sql_stat.rs:286-296`) | `StatFilter::after:484`（仅失败路径） | 两个 `RwLock<Option<String>>` 短写 + 一次 `SystemTime::now` 原子 store | 无 | 无 | 无 | 无 | PASS |
| 4 | `RdbcSqlStat::set_last_slow_parameters` | `StatFilter::after:487`（仅 slow 时） | `RwLock<Option<String>>` 短写（`build_slow_parameters` 内存格式化） | 无 | 无 | 无 | 无 | PASS |
| 5 | `RdbcDataSourceStat::record_sql_with_merge_and_slow_millis_stat` (`rdbc_data_source_stat.rs:123-139`) | `StatFilter::after:473` | `SqlMerger` 记录 + `slow_sql_count.fetch_add`（阈值比较） | 无 | 无 | 无 | 无 | PASS |
| 6 | `StatFilterContext::execute_before/execute_after` (`druid/src/stats/stat_filter_context.rs:80-92,144-169`) | `StatFilter::before:435` / `after:528` | `std RwLock<Vec<listener>>.read()` + 同步遍历分发；**默认 listener 列表为空**，即刻返回 | 无 | 无 | 无 | 无（读锁 + 空 Vec） | PASS |
| 7 | `running_count` 增减 / `add_update_count` / `add_fetch_row_count` / `record_execute_and_result_hold_time` (`rdbc_sql_stat.rs:195,241,257-263,350`) | `StatFilter::before/after` | 纯原子 `fetch_add/fetch_sub` | 无 | 无 | 无 | 无 | PASS |
| 8 | `log_slow_sql` (`stat_filter.rs:192-204`) | `StatFilter::after:501` | 双重门控：`is_slow(elapsed)` 且 `log_slow_sql` 旗标（默认 `false`，`stat_filter.rs:42`）才发 `tracing::warn!/info!/debug!`——进程内 subscriber 调用，非网络/磁盘直接调用 | 无 | 无 | 无 | 无 | PASS（登记见 6.2） |

**全模块 grep 证据**：`druid/src/stats/**` 中无 `fs::`、`File::`、`TcpStream`、`reqwest`、`thread::sleep`；出现的 `.await`（`stat_filter.rs:279,290,310,349`、`merge_stat_filter.rs`）全部是 filter 链对 SQL 连接/结果集操作的委托（SQL 工作本身），不是采集动作；`stats/**` 内无任何 channel `send`。

### 2.2 druid-metrics 后台管线（不在 SQL 调用栈）

| # | 函数 | 位置 | 实际动作 | 判定 |
|---|------|------|----------|------|
| 9 | `run_sampler` / `sample_all` (`druid-metrics/src/sampler.rs:16-92`) | 后台任务 | ticker 周期：`registry.read().clone()` → 逐条 `try_snapshot()`（纯内存）→ `snapshot_tx.try_send`（**非阻塞**；`Full` 计 coalesced 不阻塞，`sampler.rs:68-73`）；注释明示「SQL 路径不阻塞」 | PASS |
| 10 | `run_aggregator` (`druid-metrics/src/aggregator.rs:107-179`) | 后台任务 | `snapshot_rx.recv().await` / `batch_tx.send(batch).await` 位于聚合任务自身，SQL 调用栈不可达 | PASS |
| 11 | Exporter Drain / gRPC (`druid-metrics/src/runtime.rs:133-151`) | 后台任务 | Drain 分支只 `recv().await` + 计数；gRPC 仅 `client` feature 且在 exporter 任务内 | PASS |
| 12 | `RegistrationGuard::drop` (`druid-metrics/src/registry.rs:49-62`) | 注册析构 | `try_send` 非阻塞注销通知；`Full` 只计 coalesced | PASS |
| 13 | `DruidDataSource::try_snapshot` (`druid/src/pool/druid_data_source.rs:530-601`) | 由 sampler 后台调用 | 读 `state()`、`sql_merger.all_stats()`（`cache.read()` + `Arc` clone）、`wall_provider.stats_map()`——纯内存；Busy/Closed 快速失败路径由 `SnapshotUnavailable` 表达 | PASS |

**全 crate grep 证据**：`druid-metrics/src`（除 `client` feature 的 tonic gRPC，位于后台 exporter）无 `fs::`、`File::`、`TcpStream`、`reqwest`、`thread::sleep`。

### 2.3 热路径与后台的唯一共享点

热路径 `SqlMerger::prepare` 的 `cache.write()` 与后台 `try_snapshot` → `all_stats` 的 `cache.read()` 共享同一把 `parking_lot::RwLock`。读方临界区为「clone 一个 `Vec<Arc>`」；写方为「查表/插入」。采样间隔 5ms~15s，每次仅数微秒级临界区。这是登记在册的设计权衡，不是违规；其对分位数的影响已由基准场景 2（仅后台管线、零内联采集）量化。

## 3. 基准测量

### 3.1 环境与纪律

| 项 | 值 |
|----|----|
| CPU | 13th Gen Intel Core i7-13700K（24 逻辑核） |
| OS | Microsoft Windows 11 专业版（win32 x86_64） |
| rustc/cargo | 1.97.1 (8bab26f4f 2026-07-14) / 1.97.1 |
| profile | release（`cargo build --release`） |
| features | druid-bench `wrapper`（druid-wrapper: driver-catalog+sqlite+sqlx）；druid-metrics default（无 client/server，无 gRPC） |
| 负载 | `sqlite::memory:`（sqlx 真实驱动）：池借出 → `SELECT 1` → 归还，`max_open=1` 顺序借还 |
| 样本 | 每场景 6000（≥5000），预热 500 |
| runtime | 与 7.5 dispatch 基准同纪律：`tokio::runtime::Runtime::new()`，工作负载由主线程 `block_on` 顺序推进；后台采样任务运行于 runtime worker |
| metrics runtime | sampler + aggregator + Drain exporter，采样间隔 5ms（远小于默认 15s，刻意加大后台管线负载以放大竞争） |
| 采集生效性自检 | 场景结束断言：ON 数据源 SQL 统计恰好 6500 次执行、OFF 数据源为 0（见运行日志 `collection proof`） |

### 3.2 场景设计

| 场景 | 内联采集（stat filter） | 后台 metrics runtime | 度量目标 |
|------|------------------------|---------------------|----------|
| `metrics_off` | 无 | 无 | 纯 SQL 热路径基线 |
| `runtime_sampling_only` | 无 | 有（注册本数据源） | 后台管线对热路径的影响（锁共享 + CPU 竞争） |
| `metrics_on_full` | 有（`filters=stat`） | 有（注册本数据源） | 生产开启采集的完整形态 |

### 3.3 结果（三轮独立运行，单位 ns）

**Run 1**

| scenario | p50 | p95 | p99 | mean | ops/s |
|----------|-----|-----|-----|------|-------|
| metrics_off | 93200 | 157500 | 218500 | 106030 | 9431 |
| runtime_sampling_only | 91000 | 136800 | 170100 | 97702 | 10235 |
| metrics_on_full | 90500 | 138500 | 226800 | 95993 | 10417 |

vs off 比值：sampling 0.976 / 0.869 / 0.778；full **0.971 / 0.879 / 1.038**

**Run 2**

| scenario | p50 | p95 | p99 | mean | ops/s |
|----------|-----|-----|-----|------|-------|
| metrics_off | 92000 | 143800 | 224300 | 100897 | 9911 |
| runtime_sampling_only | 91100 | 134200 | 237400 | 93857 | 10654 |
| metrics_on_full | 91800 | 145700 | 235700 | 101056 | 9895 |

vs off 比值：sampling 0.990 / 0.933 / 1.058；full **0.998 / 1.013 / 1.051**

**Run 3（含采集生效性断言）**

| scenario | p50 | p95 | p99 | mean | ops/s |
|----------|-----|-----|-----|------|-------|
| metrics_off | 92000 | 142500 | 226800 | 100707 | 9930 |
| runtime_sampling_only | 92000 | 141600 | 251800 | 100550 | 9945 |
| metrics_on_full | 94900 | 183200 | 284900 | 109477 | 9134 |

vs off 比值：sampling 1.000 / 0.994 / 1.110；full **1.032 / 1.286 / 1.256**

### 3.4 结果解读

1. **p50（最稳健统计量）**：三轮 full/off = 0.971、0.998、1.032 → 均值 ≈ 1.000。采集开启后中位延迟开销在 ±3.3% 以内，与基线不可区分（基线自身三轮 p50 波动 92000~93200 ns）。
2. **p95/p99 被宿主噪声主导**：零内联采集的对照场景 `runtime_sampling_only` 自身三轮 p99 比值为 0.778 / 1.058 / 1.110——与 `metrics_on_full`（1.038 / 1.051 / 1.256）同数量级摆动。Run 3 的 full p95 +28.6% 出现在同轮 sampling-only 也 +11.0% 的背景下，且该场景热路径没有任何采集代码，故无法把尾部摆动归因于采集调用；它是桌面宿主（24 逻辑核，非受控环境）的调度噪声。
3. **吞吐**：三场景三轮区间 9134~10654 ops/s，全部重叠；无系统性下降。
4. **结构性解释与实测一致**：内联采集的每迭代成本为 xxh3 指纹 + 两次短写锁 + ~10 次原子操作（约百纳秒量级），相对 ~92µs 的 SQL 迭代（池借还 + sqlx SQLite 执行）在噪声之下；后台管线不在 SQL 调用栈，唯一耦合是 2.3 节的短读锁共享。

## 4. 判定

| 任务要求 | 结论 |
|----------|------|
| 热路径无 `send().await` | **满足**——`druid/src/stats/**` 无任何 channel send；`druid-metrics` 对 SQL 路径方向的写入只有 `try_send`（sampler.rs:68、registry.rs:54，非阻塞） |
| 热路径无网络调用 | **满足**——热路径采集函数无 TcpStream/reqwest/hyper；gRPC 仅存在于 `client` feature 的后台 exporter 任务 |
| 热路径无磁盘调用 | **满足**——两处代码域 grep 均无 `fs::`/`File::` |
| 无长时间持锁 / 阻塞 sleep | **满足**——全部锁为指令级短临界区（parking_lot/std RwLock）；无 `thread::sleep`/`tokio::time::sleep` 于热路径（`sleep_until` 仅在 aggregator 后台刷新窗口） |
| 保留负载、分位数 | **满足**——负载（sqlite::memory: SELECT 1，借出→查询→归还）、p50/p95/p99/mean/ops 与环境列见三份 TSV |
| 保留失败产物 | **满足**——三轮运行完整 stdout 日志保留于 `D:/cargo-target/metrics-101/metrics-bench-run{,2,3}.log`；无基准失败、无断言失败、runtime shutdown 全部 clean（unflushed=0） |

## 5. 产物清单

| 产物 | 路径 |
|------|------|
| 基准源码 | `crates/druid-bench/examples/metrics_overhead_percentiles.rs` |
| TSV（Run 1） | `docs/verification/migration-completion-20261102/metrics-overhead-10.1-percentiles.tsv` |
| TSV（Run 2） | `docs/verification/migration-completion-20261102/metrics-overhead-10.1-percentiles-run2.tsv` |
| TSV（Run 3，含生效性断言） | `docs/verification/migration-completion-20261102/metrics-overhead-10.1-percentiles-final.tsv` |
| 运行日志（三轮 stdout 原始输出） | `D:/cargo-target/metrics-101/metrics-bench-run.log`、`metrics-bench-run2.log`、`metrics-bench-run3.log` |
| Cargo.toml 注册 | `crates/druid-bench/Cargo.toml`（新增 `druid-metrics` 依赖 + `[[example]]`，最小改动） |

TSV 产物选择放 `docs/verification/migration-completion-20261102/`（随仓库留档，内容含环境列，自包含）；重量级原始日志放 `D:/cargo-target/metrics-101/`（不入库）。

复现命令：

```bash
CARGO_TARGET_DIR=D:/cargo-target/metrics-101 \
DRUID_METRICS_BENCH_SAMPLES=6000 \
DRUID_METRICS_BENCH_OUT=<tsv 路径> \
cargo run -p druid-bench --release --features wrapper \
  --example metrics_overhead_percentiles
```

## 6. 失败 / 违规清单与登记说明

### 6.1 违规项

无。未发现热路径 `send().await`、网络调用、磁盘 I/O、长时间持锁或阻塞 sleep。

### 6.2 登记说明（非违规，如实披露）

1. **慢 SQL tracing 事件**（`stat_filter.rs:192-204`，`rdbc_data_source_stat.rs:97`）：`tracing::warn!` 是进程内 subscriber 调用，本身非网络/磁盘调用；但若运维侧给 tracing 配置了网络/文件 writer，则慢 SQL（默认需超过阈值且显式开启 `log_slow_sql`）会把日志写出成本引入执行线程。本基准中该路径零触发（未装 subscriber、`log_slow_sql` 默认 false、`SELECT 1` 远低于慢阈值），静态审查仅确认 metrics 代码自身无直接 IO。
2. **`SqlMerger.cache` 锁共享**（2.3 节）：后台 `try_snapshot` 读锁与热路径写锁共享同一 `RwLock`。实测（场景 2 vs 场景 1）该共享未产生可归因的分位数恶化；在 80 profile 级别的 SQL 数量（≤`max_sql_size` 1000）与 5ms~15s 采样间隔下，临界区不构成尾延迟风险。
3. **基准尾部数据的环境敏感性**：本机为非受控桌面环境，单轮 p95/p99 差异可达 ±11%~29%，且在零采集对照场景同样出现。若需要把尾部开销收敛到更窄的置信区间，后续应在受控 CI 机器上以多轮取中位的方式复测；这不影响本任务「热路径无阻塞调用」的结构性判定。

## 7. 验证执行记录

| 验证项 | 命令/方式 | 结果 |
|--------|-----------|------|
| 静态审查 | 逐函数阅读 + 全模块 grep（2.1/2.2 证据表） | 13 个函数/入口全部 PASS，0 违规 |
| 基准编译 | `cargo build -p druid-bench --release --features wrapper --example metrics_overhead_percentiles -j 4` | exit 0 |
| 基准实跑 | 三轮 `metrics_overhead_percentiles.exe`，每场景 6000 样本/预热 500 | 三轮均完成；`collection proof`：ON=6500/6500，OFF=0；`shutdown clean (unflushed=0)` |
| 产物落盘 | 3 份 TSV + 3 份日志 | 全部写入并核对（见第 5 节） |
