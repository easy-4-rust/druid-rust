# real_db 证据过度声明纠正（2026-11-12）

## 发现

审计 `real_db = PASS` 的 944 行时逐行打开其 `positive_evidence` 指向的测试文件，按真实后端特征
（`SqlxConnectionFactory` / `DruidPooledConnection` / `sqlite::` / `mysql://` / `postgres` /
`JdbcAgent` / `ToastyConnectionFactory` / `duckdb::` / `rqlite` / `DruidDatabasePoolBuilder`）扫描，
发现 **647 行（68.5%）** 的证据文件**不含任何数据库交互**——它们引用的是纯内存/纯值对象的契约测试，例如：

| 证据文件 | 行数 | 实际内容 |
|---|---:|---|
| `standard_row_set_full_surface_contract_test.rs` | 78 | 只用 `SharedRowSet::new()`（内存行集） |
| `standard_sql_mapping_contract_test.rs` | 54 | 纯类型映射断言 |
| `jdbc_datetime_ext_contract_test.rs` | 47 | ext trait 对值对象操作 |
| `standard_row_set_metadata_contract_test.rs` | 38 | 内存元数据 snapshot |
| `row_set_null_getter_contract_test.rs` | 35 | 内存行集 NULL 语义 |
| `row_set_typed_getters_contract_test.rs` | 34 | 内存行集取值 |
| `row_set_update_contract_test.rs` | 32 | 内存行集 update |
| 其余 41 个文件 | 329 | 同类 |

## 处置

**全部 647 行 `real_db` 回退为 UNASSESSED**，并在 `not_run_reason` 逐行写明原引用为何不成立。
未做「自动重指向」——尝试过 grep 真实后端测试文件的 token 索引，但 `next`/`close`/`get_string`
这类通用 token 会命中无关函数，比原问题更不严谨，因此放弃。

## 纠正前后

| 指标 | 纠正前（虚高） | 纠正后（真实） |
|---|---:|---:|
| `real_db` PASS | 944 | **297** |
| `real_db` UNASSESSED | 482 | 1129（含 260 UNSUPPORTED 定义性留白，正向缺口 869） |
| capability SUPPORTED | 1454 | **844** |
| capability PARTIAL | 287 | **897** |
| `incomplete` | 547 | **1157** |

`adapter`（1199 PASS，正向缺口 0）与 `logical_proxy`（1195 PASS + 546 NA，正向缺口 0）不受影响——
这两层的证据引用均为对应层的真实驱动测试。

## 结论与后续

1. **此前的 real_db 进度数字（944 / SUPPORTED 1454 / incomplete 547）不可信**；以本次纠正后的
   297 / 844 / 1157 为准。
2. 这 647 行**不是「缺陷」而是「证据缺口」**：其中相当部分（RowSet 家族、temporal ext、SQL 映射）
   在真实后端测试里确有覆盖（如 `rowset_family_real_db_contract_test.rs`、
   `sqlite_real_db_batch2_contract_test.rs`），只是**当前账本引用错了测试**。
   正确的后续动作是**逐行人工重链接**（而不是自动按 token 匹配），并按家族分批：
   RowSet ≈ 180 行、temporal ≈ 47 行、SQL 映射/类型 ≈ 54 行、ResultSet 系 ≈ 120 行、其余 ≈ 246 行。
3. 该纠正使 `3.7`（回填并要求「真实数据库证据只来自实际运行」）的达成度显著后退——
   之前若按虚高数字勾选即为错误；本文件即为该判据的纠正证据。
