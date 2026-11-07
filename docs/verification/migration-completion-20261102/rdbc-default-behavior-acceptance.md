# RDBC 默认行为分型验收（migration-completion-roadmap 4.3）

- 日期：2026-11-08
- 任务原文：「验收 RDBC 默认 `UnsupportedOperation` 与 `0A000` 分型、错误分类、NULL、批处理与资源生命周期；验证默认不支持行为不会被代理回退成成功。」
- 分型事实源：`crates/druid-rdbc/src/error/rdbc_error.rs`（`UnsupportedOperation{operation}` → `java.lang.UnsupportedOperationException`，非 JDBC 兼容；`feature_not_supported(operation)` → SQLState `0A000`、`java.sql.SQLFeatureNotSupportedException`、assignable `java.sql.SQLNonTransientException`；`rdbc_resource_closed(name)` → SQLState `HY010`）。
- 负能力分母：`docs/verification/rdbc-first/java8-method-evidence.tsv` capability=`UNSUPPORTED` 260 行（每行带 `unsupported_evidence`/`unsupported_result` 精确断言文本）。
- 本文只汇总证据与登记缺口；不改生产源码、不改 TSV、不改 openspec。

## 1. 分型清单（源码静态盘点）

对 `crates/druid-rdbc/src/` 全量 grep trait 默认实现中的默认不支持入口：

| 分型 | 入口形态 | 规模（源码静态） | Java 语义对应 |
|---|---|---|---|
| `RdbcError::UnsupportedOperation` | 不重复 operation 字符串 | **134** 个 | `java.lang.UnsupportedOperationException`（非 JDBC 兼容边界：canonical 扩展入口、typed option、exec core 等） |
| `RdbcError::feature_not_supported` | 不重复 operation 字符串 | **43** 个（含 `wrapper_unwrap_target`、`pooled_connection_*` 5 个、`metadata_*` 3 个、LOB/Struct 资源 6 个） | `SQLFeatureNotSupportedException` / SQLState `0A000` |
| `DatabaseMetaData` typed request | 5 个 typed 入口（boolean/string/integer/result_set/row_id_lifetime），operation 名 = `request.operation().as_str()` 动态生成 | 5 入口（operation 名全集由 `DatabaseMetaDataOperation` 枚举驱动，JDBC-like 名约 240 个） | 按方法各自的 JDBC 文档分型 |
| `RdbcError::Other(AbstractMethodError)` | JDBC 4.2 默认方法语义 | **5** 个（`get/set_large_max_rows`、`execute_large_update`、`execute_large_batch`、`get_large_update_count`） | JDK 8 `AbstractMethodError` |
| `ResultSetUpdate` LOB 流名 | `unsupported_lob_stream_operation` 动态名 | 6 个（`result_set_update_{blob_stream,clob_reader,n_clob_reader}[_by_label]`）+ 2 个静态名（`result_set_update_value[_by_label]`） | updateXxx(InputStream/Reader) 重载身份 |
| 特殊包装分型 | ClientInfo / BatchUpdate / XA | `connection_set_client_info`（0A000 → `ClientInfoException`，failedProperties 保留状态名）、`exec_batch`（typed cause → `BatchUpdateException` 无损计数）、`xa_connection_xa_resource`（`XaError(XAER_RMERR)` 保留 0A000 typed source） | SQLClientInfoException / BatchUpdateException / XAException |
| 参数拒绝分型 | `InvalidArgument` | wrapper NULL target、`set_client_info_properties(None)`、`get_more_results_current(0)`、`ColumnIndex/ParameterIndex 0`、wrapper NULL 目标 | 非不支持、非成功，参数合同明确拒绝 |
| 资源生命周期分型 | `rdbc_resource_closed(name)` | SQLState `HY010`（free 后拒绝、重复 free 无副作用由 StandardResourceValue 状态机与 druid 产品资源实现承载） | use-after-free 明确拒绝 |

按家族分布（`UnsupportedOperation` 不重复名）：Statement 32、PreparedStatement 10、CallableStatement 7、Connection 36、ResultSet 47（不含 6 个 LOB 流动态名）、CommonDataSource 1、ResultSetMetaData 1、ParameterMetaData 1、PreparedInputParameter 2（native-adapter 拒绝）、typed-custom 目标 1。

按家族分布（`0A000` 固定名）：Statement 5、Connection 10、ResultSet 2、Wrapper 2、CommonDataSource 2、DataSource 2、ConnectionPoolDataSource 1、XaDataSource 1、XaConnection 1（XaError 包装）、PooledConnection 5、DatabaseMetaData 3。

## 2. 新增验收测试（缺口补齐）

新建 3 个文件（`crates/druid-rdbc/tests/`，均为本次独占新建）：

| 文件 | 测试函数 | `UnsupportedOperation` 精确断言 | `0A000` 精确断言 | 覆盖默认入口 |
|---|---|---|---|---|
| `rdbc_default_typing_acceptance_statement_test.rs` | 15 | 65 处 | 8 处 | Statement 32 + PreparedStatement 10 + CallableStatement 7 + JDBC 4.2 AbstractMethodError 5 + 批处理 no-op（clear_batch/clear_warnings/clear_parameters/clear_prepared_batch = 幂等成功，不伪装不支持）+ 流式 setter native-adapter 拒绝 |
| `rdbc_default_typing_acceptance_connection_test.rs` | 18 | 46 处 | 26 处 | Connection 36 + Connection 0A000 10 + ClientInfo 包装分型 2 + NULL 三态（可空凭据/可空 properties/generated keys）+ exec_batch 部分失败无损计数 + begin/abort/ping 委派 + DataSource/CPDS/XADS/PooledConnection/XaConnection 默认凭据与监听器入口 + HY010 分型 + wrapper（2 个 0A000 + NULL→InvalidArgument + canonical identity） |
| `rdbc_default_typing_acceptance_result_set_test.rs` | 17 | 77 处 | 7 处 | ResultSet 47 + LOB 流名 8（含 6 个动态名）+ close/is_closed 0A000 + release_owned 默认 Drop + typed-custom 先读列后拒绝 + value/was_null 委派保留入口身份 + DatabaseMetaData 5 typed 入口动态名 + 3 个 JDBC8 0A000 + tables/database_product_name 委派 + ResultSetMetaData/ParameterMetaData descriptor 默认 + setObject 自定义值 native-adapter 拒绝 |
| 合计 | **50** | **188 处** | **41 处** | |

每个断言都是**精确断言**：错误变体 + operation 名逐字符相等 + `class_name()`（`java.lang.UnsupportedOperationException` / `java.sql.SQLFeatureNotSupportedException`）+ SQLState（`0A000`/`HY010`）+ message（`RDBC operation is not supported: <operation>`）+ `RdbcErrorKind`（`UnsupportedOperation` / `SqlFeatureNotSupported`）+ `is_instance_of("java.sql.SQLNonTransientException")`。不是「是个错误」级别的断言。

## 3. 「默认不支持不被代理回退成成功」验收

| 代理/边界层 | 证据 | 结论 |
|---|---|---|
| dispatch 一次性入口（公开路径） | `rdbc_default_typing_acceptance_connection_test.rs::dispatch_one_shot_preserves_default_unsupported_operation_as_typed_source`：`dispatch_fetch` 返回 `DispatchError::OperationFailed{operation="fetch", source=UnsupportedOperation{connection_fetch}}`，typed source 与直接调用逐字段相等 | 不吞错、不转成功、不泛化 Other；另 `src/dispatch/dispatch_operation.rs` 内嵌测试 `fetch_preserves_original_unsupported_operation` 同源 |
| 委派代理（标准层模拟池化代理） | `..._statement_test.rs::delegating_statement_proxy_preserves_default_typing_exactly`：显式转发代理对 warnings/get_update_count/execute_query/execute_batch/close 的错误与直连默认实现 `assert_eq` 完全相等 | 委派不改变分型（typed source 保留） |
| trait-object 分发 | `statement_options_default_error_survives_trait_object_dispatch`：经 `Box<dyn Statement>` 调用默认入口，operation 精确保留 | 动态分发不改变分型 |
| Wrapper unwrap 边界 | `wrapper_identity_is_preserved_for_default_connection` / `..._result_set_test.rs::wrapper_target_identity_default_for_result_set_objects`：未知目标 `0A000`（不静默 false/success）、NULL 目标 `InvalidArgument`、canonical identity 可解包 | unwrap 默认 fail-closed |
| ClientInfo 包装 | `connection_set_client_info_wraps_0a000_into_client_info_exception` / `..._set_client_info_properties_rejects_null_and_propagates_typed_failure`：`ClientInfoException.failed_properties` 保留状态名，cause 仍是 0A000 SqlException | 部分失败不宣称原子成功 |
| 批处理聚合 | `connection_exec_batch_default_aggregation_preserves_partial_counts_and_cause`：第 2 条命令失败 → `BatchUpdateException{update_counts=[3], cause=UnsupportedOperation{...}}`，第 3 条不被伪造为成功；全默认连接 → counts 为空 + cause=`connection_exec` | 无损计数 + typed cause |
| XA 边界 | `xa_connection_default_xa_resource_reports_typed_xa_error_with_0a000_source`：`XaError(XAER_RMERR)` 且 source 是 0A000 | 不以本地事务替代 XA |
| druid 产品代理层（DruidPooledConnection/Statement/ResultSet/CallableStatement、Filter 链） | 既有测试承载（不在本次文件所有权内，未重复建设）：`crates/druid/tests/unsupported_interface_negative_test.rs`（SQLInput#readObject(Class)/SQLOutput#writeObject(Object,SQLType)/RowSet updateBlob stream 精确 0A000）、`java_callable_was_null_error_parity_test.rs`、`connection_family_layer_contract_test.rs`、`druid_pooled_result_set/diagnostic_tests/navigation_defaults_result_set_probe.rs`、`druid_pooled_result_set/diagnostic_tests/filter_defaults_*.rs`、`java_statement_*_filter_parity_test.rs` 系列 | 标准层已证明「委派保型」合同成立；产品层由同一合同下的 parity 测试持续守护 |

## 4. NULL / 批处理 / 资源生命周期默认语义验收

- **NULL 三态**：
  - `set_cursor_name_nullable(None)` → 0A000（`statement_set_cursor_name_nullable`）；`Some` → 委托 `set_cursor_name`（不吞 None 分支）。
  - `set_client_info_properties(None)` → `InvalidArgument` + 空 failedProperties（不静默当空集合清除）；`Some` → 先读快照（默认 0A000）包装为 ClientInfoException，失败负载覆盖全部请求属性。
  - `connection_with_nullable_credentials`：(None,None) 委托无凭据入口（sentinel 原样返回，无 0A000 包装）；(Some,Some) 委托凭据入口（默认 0A000）；部分 NULL → 获取前精确 0A000。
  - `prepare_statement_with_generated_keys(None)` → 委托普通准备入口（`connection_prepare_statement`）；非 None → 创建句柄前精确拒绝（`connection_prepare_statement_generated_keys`）。
  - `create_struct(None,None)` / `create_array_of(None,None)` → 0A000 且保留 None 输入语义（message 携带入口名，不把 None 换成空串）。
  - `CallableStatement::out_parameter_with_type_map(_, None)` → 默认拒绝（None 与空 map 语义由驱动层区分，默认 fail-closed）。
  - `ResultSet::was_null` 默认 → `UnsupportedOperation`（不伪造「未读到 NULL」状态）；`string_value` 委托 `value` 保留入口身份。
- **批处理**：`clear_batch`/`clear_warnings`/`clear_parameters`/`clear_prepared_batch` 默认为幂等成功（与 add/execute 的默认不支持互为对照，不伪装不支持也不把重置误报为失败）；`add_batch`/`batch`/`execute_batch`/`add_prepared_batch`/`add_parameter_batch`/`execute_prepared_batch` 默认精确不支持；`Connection::exec_batch` 聚合保留无损部分计数与 typed cause；`exec_prepared_batch` 先清批（成功）再在参数批次入口保留精确错误。
- **资源生命周期**：`close`/`is_closed` 默认全部 fail-closed 0A000（statement/result_set/connection/pooled_connection 四族一致，不谎报已关闭）；`release_owned` 默认 Drop 交接（无副作用成功）；free 后拒绝的分型 `rdbc_resource_closed` 精确 HY010 + 消息 `<资源名> has been freed or invalidated`（重复 free 无副作用的状态机证据由 `standard_resource_unconfirmed_retry_contract_test` 与 druid 产品资源测试承载）。

## 5. 既有验收设施映射（未重复建设）

| 设施 | 承载内容 |
|---|---|
| `java8-method-evidence.tsv` 260 行 `UNSUPPORTED` | 每行有 `unsupported_evidence`（测试文件#测试名）+ `unsupported_result`（期望错误形状）；其中 `buffered_row_set_resource_update` 40 行、`row_set_lob_stream_update` 22 行已按 0A000 message 精确登记 |
| `scripts/test_verify_java8_method_evidence.py` | TSV 完整性门禁（SHA/基线/未评估项保护） |
| `crates/druid-rdbc/tests/straggler_surface_contract_test.rs` | `assert_feature_not_supported` 精确助手 + XA/PooledConnection 继承入口 0A000 + `result_set_get_statement` 精确 operation |
| `database_meta_data_trait_defaults_test.rs` | 3 个 JDBC8 能力查询默认 0A000 精确断言 |
| `row_set_resource_update_contract_test.rs` / `result_set_stream_update_contract_test.rs` / `result_set_character_stream_update_negative_test.rs` | RowSet/ResultSet LOB 流更新负例 |
| `crates/druid-rdbc/src/dispatch/dispatch_operation.rs` 内嵌测试 | 代理保留 typed source 的同源证据 |
| `crates/druid/tests/unsupported_interface_negative_test.rs` | druid 产品侧 SQLInput/SQLOutput/RowSet 精确 0A000 负例 |
| `crates/druid-bench/tests/java_rust_statement_errors_differential.rs` 等 | Java/Rust 差分目标（错误分类差分在 bench 层持续跑） |
| `task6_method_behavior_generated/*.inc.rs`（435 tests） | receiver-exact 路由身份（trace 断言，非 typed-error 断言；与本次精确分型互补） |

## 6. 缺口与处置（如实登记）

1. **DatabaseMetaData typed-request 动态名全集未逐项断言**：本次对 5 个 typed 入口各断言 1 个代表 operation 名（`all_procedures_are_callable`/`get_url`/`get_max_connections`/`get_row_id_lifetime`/`get_tables`），并证明默认入口按 `request.operation().as_str()` 逐字符保留动态名。约 240 个 JDBC-like 名的逐项行为由 `database_meta_data_*_generated`（563+647+428+289 行）、`metadata_family_layer_contract_test` 与 TSV 的 46 行 `DatabaseMetaData` UNSUPPORTED 行承载；TSV 中这些行的 `unsupported_result` 文本明确写着「operation name and Java SQLState are not asserted by this test」（druid 侧 adapter 层观察而非精确断言）——该文本属 TSV 与 druid 测试所有权，本次不改；canonical 层的精确分型现已由本次新增测试锁死。
2. **资源接口动态 operation 名（`Ref#getBaseTypeName`、`Struct#getAttributes`、`StandardResourceValue::require_capability` 传参名）未在本轮逐项断言**：这些入口经 `RdbcRef/RdbcStruct` 等共享句柄（构造器 pub(crate)），公开路径由 `resource_family_layer_contract_test`（151 tests）、`resource_standard_support/*` 与 druid 侧 `unsupported_interface_negative_test` 承载；本轮锁定的是其分型构造器本身（SQLState/class/message 形状，见 `rdbc_resource_closed_error_carries_exact_hy010_typing`）与 SQLInput/SQLOutput 两个固定名（druid 侧精确断言）。
3. **druid 产品代理层未新增测试**：文件所有权限定在 druid-rdbc；产品层委派由 §3 表末行既有测试承载。若后续要在产品层复验 4.3 口径，建议在 druid crate 以同一 `assert_unsupported/assert_feature_not_supported` 助手补一个家族清单测试（另立任务）。
4. **验证窗口内的在途并发修改**：本次验证期间另一会话正在修改 `crates/druid-rdbc/src/filter/*`（`after_filter.rs`/`before_filter.rs` 曾出现 `FilterContext::Error` 未满足 `Send/Sync` 的编译错误，短暂破坏 lib 构建）。该在途工作随后自行恢复；最终全量回归在恢复后完成。此非 4.3 范围缺陷，本次未触碰其代码，仅如实记录。

## 7. 验证证据（实跑）

```
cargo test -p druid-rdbc
  → exit=0；104 个测试目标全部 ok；TOTAL PASSED=1298（基线 1248 + 新增 50）、FAILED=0
    （rdbc_default_typing_acceptance_statement_test 15、
      rdbc_default_typing_acceptance_connection_test 18、
      rdbc_default_typing_acceptance_result_set_test 17）

cargo clippy -p druid-rdbc --tests -- -D warnings -A clippy::pedantic
  → 无 error（门禁通过）

rustfmt --edition 2021 --check <三个新文件>
  → FMT CLEAN
```

## 8. 结论

- 分型清单闭环：canonical trait 默认入口的 `UnsupportedOperation`（134 静态名 + 6 LOB 动态名 + 5 typed-request 动态入口）、`0A000`（43 名）、`AbstractMethodError`（5）、参数拒绝（InvalidArgument）与特殊包装（ClientInfo/BatchUpdate/XA/HY010）全部有源码级清单与测试级精确断言。
- 「默认不支持不被代理回退成成功」在 dispatch 代理、委派代理、trait-object 分发、Wrapper 边界、批处理聚合、ClientInfo 包装、XA 边界七个路径上均有 typed source 保留的精确证据。
- 剩余缺口均为「已有承载、未重复建设」或「他方文件所有权」，无本次范围虚报；如需产品层复验或 TSV 文本升级，另立任务。
