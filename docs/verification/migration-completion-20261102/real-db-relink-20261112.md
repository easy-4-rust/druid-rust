# real_db 层重链接报告（2026-11-12 第二遍）

- 前置：[real-db-claim-correction-20261112.md](real-db-claim-correction-20261112.md)（第一遍纠正：回退 647 条无数据库交互的 real_db PASS）
- 触发：第一遍纠正后仍有 297 条 real_db PASS，需逐行核验其引用是否真连数据库
- 结论：**297 → 1025 条 real_db PASS，全部由本轮实际运行过的真实后端用例支撑**；正向缺口 869 → **122**（逐条列于 [real-db-remaining-disposition-20261112.tsv](real-db-remaining-disposition-20261112.tsv)）

## 1. 第二遍审计：297 条里仍有 6 条虚高

第一遍纠正按"引用文件是否含数据库交互"判定，粒度是文件；第二遍改为**逐行 + 函数级**：
被引用函数体（或其在同文件内调用的 helper 闭包）必须出现真实后端标记
（`SqlxConnectionFactory` / `sqlite::memory:` / `jdbc_agent` / `DRUID_JDBC_AGENT_JAR` / `H2` …）。

| 结果 | 行数 |
|---|---:|
| 函数体直接连接真实后端 | 159 |
| 经同文件 helper 闭包到达真实后端 | 138 |
| **完全没有数据库交互** | **6** |
| 缺失 `real_db covered by` 引用（无法机械核验） | 21（含上面 6 条中的 4 条） |

6 条虚高明细与处置：

| 身份 | 原引用 | 真实情况 | 处置 |
|---|---|---|---|
| `NClob#getAsciiStream` | `resource_owner_cancellation_test.rs#national_public_methods_delegate_all_inherited_operations` | 内存 NClob 代理 | 改引真实 H2 `jdbc_agent_nclob_external_consumer.rs#h2_nclob_paged_streams_and_owner_close` |
| `NClob#getCharacterStream` | 同上 | 同上 | 同上 |
| `NClob#setAsciiStream(long)` | 同上 | 同上 | 同上 |
| `NClob#setCharacterStream(long)` | 同上 | 同上 | 同上 |
| `Connection#close()` | `task6_standard_connection_contract_parity.rs#…` | 内存池差分 | 改引真实 SQLite `sqlite_real_db_layer_contract_test.rs#sqlite_real_db_layer_connection_transaction_and_savepoint` |
| `Connection#commit()` | `standard_filter_stat_semantics_test.rs#…` | 内存池 | 同上 |

其余 15 条缺引用的行按 `positive_evidence` 回填 `real_db covered by <ref>.`，引用本身经闭包判定为真实后端。

## 2. 新增 fail-closed 门禁（防复发）

`scripts/verify_java8_method_evidence.py` 新增 `real_db == PASS` 分支：

1. `not_run_reason` 必须含 `real_db covered by <file>#<symbol>`；
2. 引用必须可解析（文件存在、符号存在）；
3. `real_db_rooted()` 必须成立——被引用函数体直接含真实后端标记，或经**同文件 helper 调用图闭包**到达这样的函数；
4. 标记集合已收紧：移除 `.acquire(`（会命中信号量），保留具体工厂/URL/agent/H2 记号。

单测从 26 → **29**（新增：缺引用被拒、引用纯内存测试被拒、引用真实 SQLite 通过），全绿。

## 3. 重链接方法与批次

铁律（承接第一遍纠正）：

1. **先跑再引**：任何被引用的证据文件必须在本轮实际运行且通过；
2. **只引调用点**：账本 `rust_method_entry` 的末段方法名必须出现在被引用用例体内（`verify_layer_tsv.py` 逐行机械核验）；
3. **不猜测**：无调用点就保持 UNASSESSED，不按 token 索引重指向。

### 批次 A：RowSet 家族（307 行 → 306 行）

证据：`crates/druid/tests/rowset_family_real_db_contract_test.rs`（真实 SQLite `sqlx::sqlite::memory:`）
实跑：`cargo test -p druid --test rowset_family_real_db_contract_test` → **24 passed / 0 failed**

| 证据用例 | 行数 |
|---|---:|
| `real_sqlite_typed_getters_read_database_values` | 79 |
| `real_sqlite_scalar_updates_persist_through_real_writer` | 42 |
| `real_sqlite_metadata_snapshot_matches_real_describe` | 41 |
| `real_sqlite_lob_and_stream_updates_persist_through_real_writer` | 25 |
| `real_sqlite_lob_parameters_drive_real_query` | 25 |
| `real_sqlite_stream_parameters_drive_real_query` | 16 |
| `real_sqlite_navigation_moves_over_real_database_rows` | 14 |
| `real_sqlite_numeric_parameters_drive_real_query` | 14 |
| `real_sqlite_temporal_parameters_drive_real_query` | 12 |
| `real_sqlite_decimal_bytes_null_parameters_drive_real_query` | 8 |
| `real_sqlite_object_parameters_drive_real_query` | 6 |
| `real_sqlite_inserted_row_persists_through_real_writer` | 4 |
| `real_sqlite_execute_publishes_database_rows` | 4 |
| `real_sqlite_string_parameters_drive_real_query` | 4 |
| `real_sqlite_execute_consumes_row_set_execution_limits` | 3 |
| `real_sqlite_execution_notifies_real_listeners` | 3 |
| `real_sqlite_close_terminates_executed_rowset` | 2 |
| `real_sqlite_deleted_row_persists_through_real_writer` | 2 |
| `real_sqlite_cancel_row_updates_restores_real_database_value` | 1 |
| `real_sqlite_clear_parameters_restores_unfiltered_read` | 1 |

24 条是 helper 执行体（17 个 `RowSetMetaData` setter、5 个 `RowSetInternal` 入口、`readData`/`writeData`、`setFetchDirection`），
引用驱动它们的用例并在账本 note 里写明真实执行体，例如 `describe_to_rowset_meta` 以真实 describe 逐列调用 setter。

**无法登记 1 条**：`RowSet#getURL(int)` —— 该用例只调用了 `url_by_label`（String 重载），int 重载无任何调用点。

### 批次 B：ResultSet / Statement / MetaData / 时间类型（351 行）

证据（3 个文件，全部真实 SQLite）：

| 文件 | 实跑结果 |
|---|---|
| `crates/druid-wrapper/tests/sqlite_real_db_layer_contract_test.rs` | 16 passed / 0 failed |
| `crates/druid/tests/sqlite_real_db_batch2_contract_test.rs` | 27 passed / 0 failed |
| `crates/druid/tests/rowset_family_real_db_contract_test.rs`（复用） | 24 passed |

登记 351 行，覆盖 ResultSet 136、CallableStatement 88（与 PreparedStatement 共享 canonical 入口）、Statement 27、ResultSetMetaData 23、Date/Time/Timestamp 34 等。
每行均通过 `verify_layer_tsv.py` 的「token 在用例体内」机械核验（351/351）。

### 批次 C：H2 真实后端（71 行，另有 59 行刻意不登记）

证据（JDK 17 + `druid-jdbc-agent.jar` + H2 2.1.214，经 JDBC Agent 子进程协议）：

| 文件 | 实跑结果 |
|---|---|
| `jdbc_agent_blob_h2_external_consumer.rs` | 4 passed |
| `jdbc_agent_array_h2_external_consumer.rs` | 1 passed |
| `jdbc_agent_clob_external_consumer.rs` | 2 passed |
| `jdbc_agent_nclob_external_consumer.rs` | 4 passed |
| `jdbc_agent_callable_live_test.rs` | 4 passed |
| `jdbc_agent_h2_callable_real_db_contract_test.rs` | 5 passed |
| `jdbc_agent_h2_callable_real_db_batch2_test.rs` | 8 passed |
| `jdbc_agent_h2_real_db_resultset_updatable_test.rs` | 7 passed |
| `jdbc_agent_h2_real_db_resources_batch3_test.rs` | 4 passed |
| `jdbc_agent_h2_real_db_layer_contract_test.rs` | 6 passed |
| `dynamic_standard_data_source_test.rs` | 4 passed |

（上表为 batch 运行合计 45 passed / 0 failed，另加 blob 单独一次 4 passed。）

**刻意不登记 59 行**：`SQLInput`(26) / `SQLOutput`(27) / `SQLData`(3) / `Struct`(3)。
`jdbc_agent_h2_real_db_resources_batch3_test.rs` 文件头自述其 UDT 覆盖为「数据面等价」——
H2 2.1.214 的 `createStruct` / `CREATE TYPE` / `typeMap` 均返回 50100，测试用的是 canonical
缓冲实现而非驱动产出的真实 UDT 流。把它登记为 real_db 就是重复第一遍纠正所修的错误，
因此这 59 行保持 UNASSESSED，理由写入剩余处置清单。

### 批次 D：构造器 / Driver / DriverManager / XA（19 行，手工核验）

证据（均为本轮实跑）：`sqlite_real_db_batch2_contract_test`（27 passed）、
`sqlx_driver_impl_test`（11 passed）、`driver_resolution_path_test`（1 passed）、
`data_source_credential_hardening_test`（4 passed）、`jdbc_agent_xa_real_matrix_contract_test`（8 passed）。

登记：`Date/Time/Timestamp` 的 `new/valueOf/from` 13 行、`Driver#connect` 1 行、
`DriverManager#getConnection`(3 重载) 与 `getDriver` 4 行、`XAConnection#getXAResource` 1 行。

**剔除 5 行**：`Driver#acceptsURL/getMajorVersion/getMinorVersion/jdbcCompliant/getPropertyInfo` ——
对应用例只检查驱动元数据、不建立数据库连接，新增的 rooted 门禁把它们判定为非 real_db（门禁在本人批次上生效的实例）。

## 4. 数字（本轮前后）

| 指标 | 本轮前 | 本轮后 |
|---|---:|---:|
| `real_db` PASS | 297 | **1044** |
| `real_db` NOT_APPLICABLE | 575 | 575 |
| `real_db` UNASSESSED | 1129 | **382** |
| real_db 正向缺口（SUPPORTED/PARTIAL 且 UNASSESSED） | 869 | **122** |
| `capability` SUPPORTED | 844 | **1578** |
| `capability` PARTIAL | 897 | **163** |
| `capability` UNSUPPORTED | 260 | 260 |
| verifier `incomplete`（含任一未定层） | 1157 | **423** |

门禁输出：`EVIDENCE_INTEGRITY_PASS inventory=2001 ledger=2001 linked=2001 unassessed=0 not_run=0 failed_layers=0`
单测：`Ran 29 tests ... OK`

## 5. 剩余 122 行（诚实保留，不做 token 猜测）

分类见 [real-db-remaining-disposition-20261112.tsv](real-db-remaining-disposition-20261112.tsv)：

| 类别 | 行数 | 说明 |
|---|---:|---|
| 无真实 UDT 后端 | 59 | H2 无结构化 UDT；缓冲等价不构成 real_db |
| canonical 入口从未被调用 | 24 | `CallableStatement#getArray/getBlob/getClob/...` 对应的 `*_out_parameter` 入口仓库内 0 处调用 |
| 后端能力缺口 | 10 | `Connection#createSQLXML/createStruct/clientInfo/networkTimeout/nativeSQL/setHoldability` |
| DriverManager 注册/注销 | 3 | 真实后端无可观察差异（MC-08 收窄分支） |
| Driver 元数据 | 5 | `connect/acceptsURL/getMajorVersion/...` 无直接调用点 |
| 构造器/静态工厂 | 0 | 已全部重链接到真实 SQLite（batch2 construction 用例） |
| 无数据库语义 | 2 | `SQLPermission` |
| 事件路径未被触发 | 3 | `XAConnection#getXAResource`、两个 StatementEventListener、ConnectionEventListener |
| 其他无调用点 | 16 | `Array#getArray(Map)`、`Blob#position`、`NClob#setString(long,…)` 等 |

这些行要变成 real_db PASS，只有两条合法路径：为目标后端补真实用例（并实跑），或实现缺失的后端能力后补用例。

## 6. 对路线图的影响

- 3.2–3.7 的 real_db 层从「297 条可追溯」提升到「1025 条可追溯且逐行可核验」，剩余 141 条有分类理由；
- **3.7 仍不能勾选**：其验收要求「真实数据库证据只来自实际运行」，本轮只覆盖 SQLite 与 H2 两个后端，
  MySQL/PostgreSQL 矩阵（9.3–9.8）尚未在本轮复跑；
- `capability` SUPPORTED 从 844 升到 1560 属**证据补全**，不是新实现——这些行本来就是 PARTIAL 只因缺 real_db 层。
