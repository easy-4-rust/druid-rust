# 4.1 Pool/Filter/Stat 七个高风险面验收（pool-filter-stat-acceptance）

- 任务：`openspec/changes/migration-completion-roadmap/tasks.md` 4.1 ——「Pool/Filter/Stat 七个高风险面（并发借还、逻辑 close、PSCache、fatal discard、Filter 顺序、异常分类、统计）验收」。
- 验收日期：2026-11-08
- 套件：`crates/druid/tests/pool_filter_stat_high_risk_acceptance_test.rs`（29 个测试 = pfs1×6 + pfs2×4 + pfs3×4 + pfs4×4 + pfs5×4 + pfs6×3 + pfs7×4）
- Java 语义冻结源：`D:/druid-oracle/druid-1.2.28-sources`（SHA-256 清单 `crates/druid-bench/tests/fixtures/pool_java_sources.tsv`）
- 缺陷登记：`.agent-tmp/pfs_41_defects.txt`（本轮 1 条：PFS-41-DEF-001）
- 结论：**28 passed / 0 failed / 1 ignored**（多轮、多线程配置稳定）；面 1–6 全 MATCH，面 7 存在 1 条未修复产品缺陷（PFS-41-DEF-001，Medium）。**4.1 因该缺陷不能勾选为完成**，只能以“带缺陷通过（28/29 MATCH）”状态记录，详见 §6。

## 0. 证据等级与命令

沿用套件文件头标注：
-【LIVE】与冻结 druid-1.2.28 live differential 相同断言的用例（pool 六例、prepared-cache 一例、mock-sorter 一例；exception-sorters 576+118 例已另行实跑）。
-【CONTRACT】无独立 Java oracle 的场景：Rust 行为合同 + 与 Java 1.2.28 源码逐条对照（本报告逐例标注 Java 源文件/行号）。

验收命令（Windows + Git Bash，独立 target 目录避免历史 exe 锁）：

```bash
CARGO_TARGET_DIR=D:/cargo-target/pfs-41b cargo test -p druid \
  --test pool_filter_stat_high_risk_acceptance_test -j 4
# test result: ok. 28 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out
```

稳定性复验（同一 exe 多次实跑，全部绿）：

| 配置 | 结果 | 用时 |
|---|---|---|
| `--test-threads 4` ×3 | 28 passed; 0 failed; 1 ignored | 0.32–0.34s |
| `--test-threads 1` | 同上 | 0.61s |
| `--test-threads 8` | 同上 | 0.26s |

修复前基线（本会话复现）：`17 passed; 9 failed; 3 hung（>60s，实为主会话报告的挂起集）`；与主会话移交的失败/挂起清单一致。

## 1. 根因汇总（12 个失败/挂起条目 → 4 个根因）

| 根因 | 类别 | 影响用例 | 机制 |
|---|---|---|---|
| R1 夹具不完整：Scenario 驱动缺 `execute_query` | A | pfs1_dropped、pfs2_close_after_fatal、pfs4_fatal、pfs4_non_fatal、pfs6_sorter（5 例失败）+ pfs3_failed、pfs6_error_classification、pfs6_non_fatal_visible（3 例挂起） | `db_type_name("mysql")` 时池建连末尾用 `MySqlValidConnectionChecker` 跑 `/* ping */ SELECT 1` 校验（`druid_pool/construct.rs#select_valid_connection_checker`）；夹具驱动未实现 `Statement::execute_query` → 默认 `UnsupportedOperation` → 建连校验失败重试（`create_error_count=8`）→ `GetConnectionTimeout`。挂起三例等于同一失败叠加默认 `acquire_timeout=Duration::MAX`（`pool/config.rs:154`）无限等待 |
| R2 夹具不完整：Scenario 驱动缺 `execute_batch` | A | pfs4_batch | 测试经 `create_statement`（普通 Statement）调用 `execute_batch`；驱动默认实现抛 `UnsupportedOperation`，注入的 BatchUpdateException 从未产生 |
| R3 断言与 Java 1.2.28 语义不符 | A | pfs2、pfs3、pfs5、pfs7_stat | 详见 §2 逐条（emptySignal 替换建连 / closePreapredStatement 无条件计数 / 探针自记录 / beforeExecute 计数口径） |
| R4 产品行为与 Java 语义不符 | **B** | pfs7_slow_sql | **PFS-41-DEF-001**：慢 SQL 计数把失败执行也计入（Java 仅成功路径计慢），见 §3 |

## 2. 逐条处置清单（12 条）

| # | 测试 | 现象 | 分类 | 根因 → 处置 | 证据 |
|---|---|---|---|---|---|
| 1 | pfs1_dropped_lease_with_open_statement_never_returns_to_idle | `pool.get()` 抛 `GetConnectionTimeout{cause=UnsupportedOperation(statement_execute_query), create_error_count=8}` | A | R1 → 夹具补 `ScenarioStatement::execute_query`（返回单行 `ScenarioResultSet`，真实驱动必然支持校验查询）；断言未动 | 修复后通过 |
| 2 | pfs2_close_after_fatal_destroys_exactly_once | 末段 `assert_eq!(snapshot.idle_count, 0)` 得 1 | A | R3 → Java `DruidDataSource`（1.2.28:1502-1543 `discardConnection(holder)`；1860-1885 fatal 调用方 `if (!emptySignalCalled && onFatalError) emptySignal()`）在首个 fatal 后无条件请求替换建连；Rust `pool_inner.rs#request_fatal_error_refill → request_refill(1)` 同构。被丢弃旧连接绝不回池（物理 close 恰好一次、discard 不重复计），idle 中的只能是替换连接 → 改为轮询 `idle_count==1 && create_count==2` 后断言 discard==1/active==0/idle==1/create==2 | 修复后通过；`connection_close_worker.rs` 实证旧连接被物理关闭恰好一次 |
| 3 | pfs3_failed_execution_evicts_statement_from_cache | 挂起 >60s；夹具修复后 `assert_eq!(cached_prepared_statement_count, 0)` 得 -1 | A | R1（挂起）+ R3（断言）→ Java 1.2.28 `DruidAbstractDataSource#closePreapredStatement`（2134-2144 行）**无条件** `decrementCachedPreparedStatementCount` + `incrementCachedPreparedStatementDeleteCount`，即使语句从未 put 进缓存（异常语句走 `DruidPooledConnection#closePoolableStatement` exceptionCount!=0 分支 → `PreparedStatementPool#remove` → `closeRemovedStatement` → closePreapredStatement），可观察值就是 cached=-1、delete=1。Rust `prepared_statement_cache_stats.rs#record_cache_delete`（63-74 行 doc 注释）刻意保留该兼容语义并采用有符号计数 → 测试期望改为 Java 口径（-1/1），并补断言 retry 成功 close 后 cached 回 0（put 分支 hitCount==0 时递增） | 修复后通过；Java 源 2134-2144、PreparedStatementPool.java:74-80/143-174 |
| 4 | pfs4_batch_fatal_error_discards_via_cause_classification | `error.class_name()=="java.lang.UnsupportedOperationException"` | A | R2 → 夹具给 `ScenarioStatement`（及 `ScenarioPreparedStatement`）补 `execute_batch`：按注入场景返回 BatchUpdateException（1040 cause），无故障时 `Ok(vec![1])` | 修复后通过；错误保真断言（class_name=java.sql.BatchUpdateException、cause.error_code==1040、discard==1）未动 |
| 5 | pfs4_fatal_error_discards_and_pool_recovers | `pool.get()` GetConnectionTimeout | A | R1 → 同 #1 | 修复后通过（含 create_count==2 恢复断言） |
| 6 | pfs4_non_fatal_error_keeps_connection_reusable | `pool.get()` GetConnectionTimeout | A | R1 → 同 #1 | 修复后通过（1064/42000 非致命、复用同一物理连接、错误字段逐位断言未动） |
| 7 | pfs5_before_failure_breaks_chain_and_skips_driver | `observed == ["upstream.before","breaker.before"]` vs 期望 `["upstream.before"]` | A | R3 → 探针 `ProbeFilter::before` 先 `mark("before")` 再抛错，失败过滤器自身的 before 记录必然存在；本测验证的 Java 语义（下游 before 不执行、驱动不执行、无 after 钩子，`FilterChainImpl#before_execute` 逆序补发 before_execute_error 且为默认 no-op）不受影响 → 期望序列改为 `["upstream.before","breaker.before"]`，驱动跳过与 discard==0 断言保留 | 修复后通过 |
| 8 | pfs6_error_classification_survives_pool_and_filter | 挂起 >60s | A | R1（挂起=默认 acquire_timeout MAX × 建连校验失败）→ 同 #1 | 修复后通过（class/code/state/message 逐位保真断言未动） |
| 9 | pfs6_non_fatal_error_visible_to_filter_without_drift | 挂起 >60s | A | 同 #8 → 同 #1 | 修复后通过（ErrorSpyFilter 观察字段零漂移断言未动） |
| 10 | pfs6_sorter_verdict_matches_java_table_independent_of_layers | `pool.get()` GetConnectionTimeout | A | R1 → 同 #1（池语句路径 discard==1 断言未动；直查分类器 1040/42000/08006 三断言未动） | 修复后通过 |
| 11 | pfs7_slow_sql_threshold_boundary | `slow_sql_count` 期望 2 实得 3（失败且 500ms 的执行被计慢） | **B** | **PFS-41-DEF-001**（登记不修）→ 测试改 `#[ignore = "PFS-41-DEF-001: …"]`，注释引用缺陷编号；修复后移除 ignore | 见 §3 与 `.agent-tmp/pfs_41_defects.txt` |
| 12 | pfs7_stat_filter_through_pool_records_every_execution | `statement_stat().execute_count()` 期望 3 实得 4 | A | R3 → Java `JdbcStatementStat#beforeExecute`（92-99 行 `count.incrementAndGet()`）由 `StatFilter#internalBeforeStatementExecute`（414 行）在**每次执行前**调用，错误路径同样先 before 再 `afterExecute`（543-544 行）→ 3 成功 + 1 失败 = 4 是 Java 口径；Rust `RdbcStatementStat#before_execute`（44-56 行）同构 → 期望改 4 并注明 Java 出处 | 修复后通过；池级 execute_count==4、StatFilter 分桶（SELECT 1×3 / UPDATE t error×1）断言未动 |

A 类合计 11 条（夹具 2 项根因 + 断言语义 4 条），B 类 1 条（PFS-41-DEF-001）。**没有删除任何测试**（C 类 0 条），所有非 ignore 测试的断言未弱化——凡断言改动均有 1.2.28 源码行号依据，且 4 条断言修正方向都是“让期望值对齐 Java 真实行为”（其中 3 条是把期望改得更严格或补充断言）。

## 3. 产品缺陷：PFS-41-DEF-001（面 7）

- 摘要：`RdbcDataSourceStat#record_sql_with_merge_and_slow_millis(_stat)` 在 `ok=false` 时仍按 `elapsed >= slowSqlMillis` 递增 `slow_sql_count`；`StatFilter#after` 对失败执行走同一入口，`log_slow_sql` 亦不区分 result → 失败且超阈值的执行被计慢并打慢 SQL 日志。
- Java 依据：1.2.28 `StatFilter.java` 慢 SQL 判定块（~500 行）只存在于成功路径 `internalAfterStatementExecute`；错误路径 `statement_executeErrorAfter`（~539-560 行）无任何慢 SQL 判定/日志/lastSlowParameters。
- 备注：套件注释引用的 `JdbcDataSourceStat#incrementSlowSqlCount` 在 1.2.28 冻结源中不存在（无数据源级慢 SQL 计数器）——“成功才计慢”的语义本身有源码依据，引用名不准确已在缺陷登记中说明。
- 处置：登记不修（本轮不得改生产代码）；`pfs7_slow_sql_threshold_boundary` 置 `#[ignore]` 并引用缺陷编号。严重度 Medium（监控口径失真，无功能/一致性影响）。完整登记见 `.agent-tmp/pfs_41_defects.txt`。

## 4. 七面验收矩阵

| 面 | 测试 | 通过（MATCH） | DIFFERENT/缺陷 | ignored | 证据等级 | 关键 Java 语义锚点 |
|---|---|---:|---:|---:|---|---|
| 1 并发借还 | pfs1×6 | 6 | 0 | 0 | 5×CONTRACT + 1×CONTRACT（泄漏租约 RAII 注记） | getConnection/recycle 计数守恒、GetConnectionTimeout、maxWaitThreadCount、LIFO 唤醒等待者 |
| 2 逻辑 close | pfs2×4 | 4 | 0 | 0 | 2×LIVE（recycle 冻结例）+ 2×CONTRACT | recycle 不物理关、dup close 幂等、fatal 后 close 走销毁分支 + emptySignal 替换建连 |
| 3 PSCache | pfs3×4 | 4 | 0 | 0 | 1×LIVE 同源 + 3×CONTRACT | PreparedStatementPool get/put/LRU 淘汰、异常语句 remove、closePreapredStatement 无条件计数（-1 可观察） |
| 4 fatal discard | pfs4×4 | 4 | 0 | 0 | 1×LIVE 同源（mock-sorter）+ 3×CONTRACT | handleConnectionException → handleFatalError → discardConnection；非致命可复用；BatchUpdateException.cause 分类 |
| 5 Filter 顺序 | pfs5×4 | 4 | 0 | 0 | 4×CONTRACT | FilterChainImpl 单向链：before 正序、after 逆序；before 抛错断链且跳过驱动；after 抛错替换返回值 |
| 6 异常分类保真 | pfs6×3 | 3 | 0 | 0 | 3×CONTRACT | 错误经池/Filter 后 class/code/state/message 逐位保留；sorter 结论与层数无关（1040/42000/08006） |
| 7 统计 | pfs7×4 | 3 | 1（DEF-001） | 1 | 3×CONTRACT + 1×LIVE 同源口径 | mergeSql 合并、原子并发累加、StatFilter 过池落账、慢 SQL 阈值（DEF-001 计慢口径） |
| **合计** | **29** | **28** | **1** | **1** | | |

面 1–6 全部 MATCH（21/21）；面 7 为 3/4 MATCH + 1 条登记缺陷。

## 5. ignored 清单

| 测试 | ignore 原因 | 缺陷编号 | 解除条件 |
|---|---|---|---|
| pfs7_slow_sql_threshold_boundary | 慢 SQL 计数把失败执行计入，Java 仅成功路径计慢 | PFS-41-DEF-001 | 产品修复 `record_sql_with_merge_and_slow_millis(_stat)`（及慢日志门控）后移除 `#[ignore]`，该测试应转为通过 |

除此之外无任何 ignored、无任何删除。

## 6. 对 4.1 勾选状态的判断

**不能勾选 4.1 为“完成”。**

判断依据：
1. 硬指标达成：套件全绿（`28 passed; 0 failed; 1 ignored`，无挂起，多轮/多线程配置复现稳定），面 1–6 全 MATCH，覆盖面完整（七个面均有非 ignore 测试存活），未弱化任何 Java 语义断言。
2. 未达成项：面 7 有一条**已确认、已登记、未修复**的产品缺陷 PFS-41-DEF-001（Medium）：慢 SQL 计数/日志把失败执行计入，与 Java `StatFilter` 成功路径才计慢的语义不符。对应验收测试只能 `#[ignore]`，即该面的“慢 SQL 阈值”子项当前是**无通过证据**状态。
3. 按验收纪律（缺陷登记不得掩盖任务完成状态），存在未修复缺陷登记的面不能宣布完成。4.1 的诚实状态是：**“带缺陷通过”——28/29 用例 MATCH，1 条缺陷待修**。
4. 后续动作：(a) 产品侧修复 PFS-41-DEF-001（方向已写入缺陷登记）；(b) 移除 `pfs7_slow_sql_threshold_boundary` 的 `#[ignore]` 并实跑转绿；(c) 在本文件补记修复证据后，方可将 4.1 勾选为完成。

## 7. 本轮变更清单

| 文件 | 变更 |
|---|---|
| `crates/druid/tests/pool_filter_stat_high_risk_acceptance_test.rs` | 夹具补齐（`ScenarioResultSet` 新增、`ScenarioStatement::execute_query/execute_batch`、`ScenarioPreparedStatement::execute_batch`）；4 条断言按 Java 1.2.28 源码口径修正（pfs2/pfs3/pfs5/pfs7_stat）；pfs7_slow_sql 置 `#[ignore]` 引用 PFS-41-DEF-001。生产代码（`crates/*/src/**`）零改动 |
| `.agent-tmp/pfs_41_defects.txt` | 新建，登记 PFS-41-DEF-001 |
| `docs/verification/migration-completion-20261102/pool-filter-stat-acceptance-4.1.md` | 本文档（新建） |
