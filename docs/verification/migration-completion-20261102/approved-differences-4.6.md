# 4.6 全域批准差异清单（approved differences）

- 任务：`openspec/changes/migration-completion-roadmap/tasks.md` 4.6 ——「汇总当前全域 Java golden/live differential，保留原始输出与批准差异清单」。
- 汇总日期：2026-11-08
- 结论：当前全域共有 **29 条已批准差异** = 2.3 source-parity 口径 13 条 + bench live 差分口径 16 条（两条口径对同一批 Java 用例有 13 条重叠，bench 口径额外含 exception_sorters 3 条；去重后独立 Java 用例为 **16 个**，见 §4）。未批准差异（2.3 的 22 条 MISMATCH、4.2 的 89 条 DIFFERENT 等）**不在本清单**，见 `domain-differential-summary-4.6.md` 差距报告。

## 1. 批准状态汇总

| 来源域 | 口径 | 批准条数 | 冻结产物 |
|---|---|---:|---|
| 2.3 source parity | `APPROVED_DIFFERENCE` 状态 | 13 | `docs/verification/migration-completion-20261102/source-parity-status.tsv` |
| bench live differential（2026-10-21 批准，fixture 冻结） | `APPROVED_STANDARD_DIFFERENCE` | 16 | `crates/druid-bench/tests/fixtures/approved_java_druid_differences.tsv` + `docs/verification/rdbc-first/approved-differences-20261021/*.tsv` |
| 4.2 SQL 四列 | 无批准（89 DIFFERENT 全部未批准，登记为缺陷 D1–D7） | 0 | `sql-differential/status-summary.tsv`、`sql-four-column-differential-4.2.md` |
| 9.x driver/fault matrix | 无批准（NOT_RUN 是环境纪律，不是差异） | 0 | `driver-matrix/**` |

## 2. 2.3 source parity 的 13 条（状态 `APPROVED_DIFFERENCE`）

来源：`source-parity-status.tsv` 中 disposition=ADAPTED 且 status=APPROVED_DIFFERENCE 的行。
批准依据：`docs/verification/rdbc-first/approved-differences-20261021/README.md`（2026-10-21 统一基准模块实跑，25 tests passed，逐字段 mutation 检查）。

| # | Java 用例（src/test/java/com/alibaba/druid/bvt/pool/） | 差异实质 | 批准依据 |
|---|---|---|---|
| 1 | DruidDataSourceTest_getConnection.java#test_conn_password_error | Java 抛 `UnsupportedOperationException`("Not supported by DruidDataSource")；Rust 抛 `SQLFeatureNotSupportedException` + SQLState 0A000（RDBC 语义化错误合同） | JDBC 标准要求密码错误走 `SQLFeatureNotSupportedException`；Rust 更符合标准，接受 |
| 2 | DruidDataSourceTest_getConnection.java#test_conn_user_error | 同上（用户名错误） | 同上 |
| 3 | DruidDataSourceTest_recycle2.java#test_recycle_error | recycle 错误路径的 active/idle 布尔观测不同：Java `statement_closed=false,connection_closed=true` vs Rust `true,true`（Rust 同步关闭资源更彻底） | 资源清理比 Java 更严格，方向安全 |
| 4 | DruidPooledCallableStatementTest.java#test_getObject | Java `errors_before=0` vs Rust `errors_after=1`（错误链暴露时点差异） | 观测窗口差异，行为合同一致（同抛 SQLFeatureNotSupportedException） |
| 5 | DruidPooledCallableStatementTest.java#test_getObject_1 | 同上 | 同上 |
| 6 | DruidPooledCallableStatementTest.java#test_wrap | Java 包装器 `role_raw=true,callable_raw=true,logical=false` vs Rust `false,false,true`（unwrap 语义：Rust 走 logical unwrap） | Rust 逻辑代理语义更一致；包装器 raw 标志差异属实现模型 |
| 7 | DruidPooledCallableStatementTest.java#test_wrap_1 | 同上 | 同上 |
| 8 | DruidPooledCallableStatementTest.java#test_wrap_2 | 同上 | 同上 |
| 9 | DruidPooledPreparedStatementTest.java#test_hitCount | Java 暴露 `first_hit/second_hit/key_present` 内部计数；Rust `NOT_EXPOSED`（不暴露 pool 命中内部字段） | 信息暴露面缩小，非行为差异 |
| 10 | DruidPooledResultSetTest.java#testWrap | Java `raw=true,logical=false` vs Rust `false,true`（同 #6 unwrap 语义） | 同 #6 |
| 11 | DruidPooledResultSetTest2.java#testWrap | 同上 | 同上 |
| 12 | DruidPooledStatementTest.java#test_closeOnCompletion_error | closeOnCompletion 错误路径观测字段差（同 #4 类错误链时点差异） | 行为合同一致 |
| 13 | DruidPooledStatementTest.java#test_isCloseOnCompletion_error | 同上 | 同上 |

## 3. bench live differential 的 16 条（状态 `APPROVED_STANDARD_DIFFERENCE`）

来源：`docs/verification/rdbc-first/approved-differences-20261021/{callable,pool,prepared_cache,result_set,statement,exception_sorters}.tsv`（逐字段 Java/Rust 记录 + 状态列）。
批准依据：同 §2 README；fixture `approved_java_druid_differences.tsv` 被 `crates/druid-bench/tests/*_differential.rs` 的 allowance 检查锁定——任何字段漂移都会 fail（2026-11-08 实跑复验 26/26 passed）。

### 3.1 callable（5 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 14 | DruidPooledCallableStatementTest.test_getObject | `-` trace；errors_after=0 | `-` trace；errors_after=1 | 错误链暴露时点；异常类/码/状态一致 |
| 15 | DruidPooledCallableStatementTest.test_getObject_1 | 同上 | 同上 | 同上 |
| 16 | DruidPooledCallableStatementTest.test_wrap | role_raw=true,callable_raw=true,logical=false | false,false,true | unwrap 走 logical 代理 |
| 17 | DruidPooledCallableStatementTest.test_wrap_1 | 同上 | 同上 | 同上 |
| 18 | DruidPooledCallableStatementTest.test_wrap_2 | 同上 | 同上 | 同上 |

### 3.2 pool（3 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 19 | DruidDataSourceTest_getConnection.test_conn_password_error | UnsupportedOperationException | SQLFeatureNotSupportedException + 0A000 + 语义化 message | JDBC 标准错误族更准确 |
| 20 | DruidDataSourceTest_getConnection.test_conn_user_error | 同上 | 同上 | 同上 |
| 21 | DruidDataSourceTest_recycle2.test_recycle_error | statement_closed=false,connection_closed=true | true,true | Rust 资源清理更彻底 |

### 3.3 prepared_cache（1 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 22 | test_hitCount | first_hit=0,second_hit=1,key_present=true | NOT_EXPOSED×3（pool_hits=1 行为一致） | 内部命中计数不对外暴露，可观测行为一致 |

### 3.4 result_set（2 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 23 | DruidPooledResultSetTest.testWrap | raw=true,logical=false | false,true | unwrap 走 logical 代理 |
| 24 | DruidPooledResultSetTest2.testWrap | 同上 | 同上 | 同上 |

### 3.5 statement（2 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 25 | DruidPooledStatementTest.test_closeOnCompletion_error | 错误链观测差 | 同（异常合同一致） | 同 #4 |
| 26 | DruidPooledStatementTest.test_isCloseOnCompletion_error | 同上 | 同上 | 同上 |

### 3.6 exception_sorters（3 条）
| # | case | Java | Rust | 批准依据 |
|---|---|---|---|---|
| 27 | oceanbase_oracle_null_message | sorter 收到 null message 时 Java 抛 NullPointerException | Rust 不抛（宽容处理） | Java 行为是自身缺陷（null message 崩溃）；Rust 侧按宽容合同处理，登记为标准差异 |
| 28 | oracle_null_message | 同上 | 同上 | 同上 |
| 29 | phoenix_null_message | 同上 | 同上 | 同上 |

## 4. 两条口径的重叠关系（去重）

2.3 的 13 条与 bench 的 16 条描述的是**同一批底层 Java 用例**的同一批行为差异（bench 口径比 2.3 多出 statement 2 条的显式对照与 exception_sorters 3 条）。去重后独立的已批准 Java 用例为 **16 个**：

- pool 数据源错误族：2（test_conn_password_error / test_conn_user_error）
- pool recycle 错误：1（test_recycle_error）
- pooled callable：5（getObject ×2 + wrap ×3）
- pooled statement closeOnCompletion：2
- pooled prepared hitCount：1
- pooled resultSet wrap：2
- exception sorter null-message：3

## 5. 明确不属于"已批准差异"的项（防止误读）

1. **4.2 的 89 条 DIFFERENT**（format 44 + parameterize 37 + wall 8）——未批准，登记为缺陷 D1–D7，见 `sql-four-column-differential-4.2.md` §5 与 `sql-differential/comparison.tsv`。
2. **2.3 的 22 条 MISMATCH**——未批准，见 `source-parity-status.tsv`（targets 列指向对应 Rust 测试）。
3. **9.3/9.4 的 NOT_RUN / UNSUPPORTED_CONFIRMED**——前者是环境缺失纪律（缺 runtime/凭据/驱动时不写产物、不覆盖真实证据），后者是负能量精确合同成立（0A000/UnsupportedOperation 精确返回），都不是"行为差异批准"。
4. **9.4 http-sql 的 `types_bytes_defect` 行**——实测 FAIL 缺陷证据（rqlite Bytes 静默存 NULL），登记为缺陷待修，不批准。
5. **3.x ledger 的 UNSUPPORTED/PARTIAL capability**——能力分级与负向能力登记（0A000 + 精确 message），不是差异批准。

## 6. 批准差异的机器可读锚点

- 2.3 口径：`source-parity-status.tsv` 第 3 列 = `APPROVED_DIFFERENCE`（13 行，case_id ↔ targets 列关联 Rust 测试）。
- bench 口径：`crates/druid-bench/tests/fixtures/approved_java_druid_differences.tsv`（scope+case_id+两侧完整字段记录），由 `approved_difference_support/allowance.rs` 在每次实跑中做逐字段 exact 校验，漂移即 fail。
- 历史 JSON 记录：`docs/verification/rdbc-first/jdbc42-oracle.json`、`unified-java-differential-59d8246-20261021.{md,tsv}`。
