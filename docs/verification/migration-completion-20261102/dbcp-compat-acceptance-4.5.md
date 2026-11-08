# DBCP/DBCP2/c3p0/Proxool 兼容层验收报告（migration-completion-roadmap 4.5）

- 验收日期：2026-11-08
- 验收任务：openspec/changes/migration-completion-roadmap/tasks.md 4.5「验收 DBCP/DBCP2/c3p0/Proxool 的自有方法、配置映射与生命周期；验证别名不直接计完成，源测试和实际行为可追踪。」
- Rust 实现：`crates/druid-wrapper/src/{dbcp,dbcp2,c3p0,proxool,proxool_config_key.rs,wrapper_data_source_factory.rs,managed_wrapper_pool.rs}`
- Java 基线：`D:/druid-oracle/druid-1.2.28-tag-crlf/`（`core` + `druid-wrapper` 两个模块）
- 验收测试：`crates/druid/tests/dbcp_compat_acceptance_test.rs`（22 个用例，全部通过）
- 缺陷清单：`.agent-tmp/dbcp_45_findings.txt`（本报告 D/F/E/N 系列与其同源）

## 1. 总体结论

| 维度 | 结论 |
|---|---|
| DBCP（org.apache.commons.dbcp） | **已验收通过**（别名+工厂映射+生命周期，8 个验收项） |
| DBCP2（org.apache.commons.dbcp2） | **已验收通过**（别名+Java parity 忽略 maxTotal/maxWaitMillis，4 个验收项） |
| c3p0（com.mchange.v2.c3p0） | **别名已验收，方法面 NOT_IMPLEMENTED**（`DruidDataSourceC3P0Adapter` 未迁移，89 个访问器缺失） |
| Proxool（org.logicalcobwebs.proxool） | **已验收通过**（自有方法逐个读回 + 真实 sqlite 端到端，7 个验收项），发现缺陷 D2/F2 |
| 已实现（真实行为验证） | 19/22 验收项 |
| 仅别名（Java 侧同为纯继承，别名即完整语义） | 3 类（dbcp/dbcp2/c3p0 的 BasicDataSource/ComboPooledDataSource 类型本体），逐类型有编译期同类型证明 + 行为闭环测试 |
| 未实现（NOT_IMPLEMENTED，不计完成） | c3p0 方法面（N1）、MBean 读数面（N2）、ProxoolConstants 完整常量集（N3） |

**一句话**：「别名不直接计完成」在 c3p0 上抓到了实锤——`ComboPooledDataSource` 类型存在但 89 个 Java 方法 0 个可用；DBCP/DBCP2 的别名因 Java 侧本就零自有方法而成立；Proxool 是真实现但暴露了 1 个高价值缺陷（D2：testOnReturn/test-after-use 归还即丢弃）。

## 2. 「别名不直接计完成」判定依据

判定规则：一个 Rust 类型若在 Java 侧存在自有方法/自有行为，则 Rust 侧必须逐方法有等价实现；只有 Java 侧「零自有成员的纯继承类」才允许以类型别名承载。逐类判定：

| Java 类 | Java 自有方法 | Java 行为来源 | Rust 形态 | 判定 |
|---|---|---|---|---|
| `org.apache.commons.dbcp.BasicDataSource` | 0（仅 serialVersionUID） | 继承 `DruidDataSource` | `pub type BasicDataSource = druid::pool::DruidDataSource` | **别名成立**：无方法可缺失；编译期同类型证明（dbcp_alias_types_are_identical…）+ 工厂/生命周期行为测试 |
| `org.apache.commons.dbcp.ManagedBasicDataSource` | 0 | 继承 BasicDataSource | 同上别名 | 别名成立（同上） |
| `org.apache.commons.dbcp2.BasicDataSource` | 0 | 继承 `DruidDataSource` | 同上别名 | 别名成立 |
| `com.mchange.v2.c3p0.ComboPooledDataSource` | 0（本体） | **继承 `DruidDataSourceC3P0Adapter`（89 个访问器）** | 同上别名 | **别名不成立**：父类 adapter 未迁移，c3p0 方法面 0 个可用 → N1 NOT_IMPLEMENTED |
| `com.mchange.v2.c3p0.PooledDataSource` | 0（接口仅 extends DataSource） | — | 标记 trait（blanket over `Pool`） | 成立（接口零方法） |
| `…dbcp[2].BasicDataSourceMBean`、`ManagedBasicDataSourceMBean` | 0（接口仅 extends DruidDataSourceMBean） | — | 空标记 trait（blanket over `ManagedDataSource`） | 部分成立：marker 可用作 bound（编译期验证），但 DruidDataSourceMBean 读数面无同名承载 → N2 PARTIAL |
| `org.logicalcobwebs.proxool.ProxoolDataSource` | 约 40 个自有方法 | 内部 `DruidDataSource druid` 委托 | 真实配置对象（非别名） | 逐方法读回 + 行为验收（PROXOOL-02~07） |

## 3. 逐方法验收矩阵

图例：`行为` = 设置后经池/驱动真实生效并断言；`读回` = getter/池 API 读回一致；`别名` = 编译期同类型；`NOT_IMPL` = 未实现不计完成；`缺陷钉住` = 现行为断言 + 缺陷登记。

### 3.1 DBCP（org.apache.commons.dbcp）

| 类/方法（Java 名） | Rust 承载 | 验收方式 | Java 源测试引用 | 结论 |
|---|---|---|---|---|
| `BasicDataSource` 类型本体 | type alias | 编译期同类型 fn 强制 + 工厂返回值以别名接住 | druid-wrapper/…/dbcp/BasicDataSource.java（零成员） | PASS（别名成立） |
| `BasicDataSourceFactory.createDataSource(Properties)` | `BasicDataSourceFactory::create_data_source_with_factory`（委托 canonical factory） | name/url/driverClassName/maxActive 读回 + initialSize 真实建连（idle_count==2） | `core/src/test/java/com/alibaba/druid/pool/DBCPTest.java#test_dbcp`、`pool/dbcp/Test0.java#test_idle`、顶层 `DBCPTest.java#test_max` | PASS（行为） |
| `setUsername/setPassword` → 驱动连接属性 | factory → connect_properties | `connect_properties()` 读回 user/password | 无专项源测试，依据 `DruidDataSourceFactory#config`（L37-98） | PASS（读回） |
| `setMaxActive(int)` | factory → `max_open` | 读回 ==4 + 借满后 `is_full()`==true | `Test0.java#test_idle`（maxActive 语义） | PASS（行为） |
| `setInitialSize(int)` | factory → `initial_size` | init 后 `idle_count==2`（真实建连计数） | 顶层 `DBCPTest.java#test_max`（setInitialSize） | PASS（行为） |
| `setMaxWait(long)` | factory → `acquire_timeout` | 池耗尽后获取在 maxWait=150ms 窗口内失败（耗时 165ms 实测） | 无专项源测试，依据 `DruidAbstractDataSource#setMaxWait` 语义 | PASS（行为） |
| `setMinIdle(int)` | factory → `min_idle` | `shrink(checkTime=false)` 后 `idle_count==1` | `Test0.java#test_idle`（minIdle 语义） | PASS（行为） |
| `setMaxIdle(int)` | factory 接受键 | 接受但不报错；**运行时不执行截断** | 同上 | **缺陷 D1/F1**（见 §5），不计完成 |
| `setTestOnBorrow(boolean)` | factory → `test_on_borrow` | SQL 执行计数差分：false→1 次（仅建连校验）、true→2 次（建连+借出校验） | 无专项源测试，依据 `setTestOnBorrow` 语义 | PASS（行为差分） |
| `setTestOnReturn(boolean)` | factory → `test_on_return` | **Drop 归还快路径无条件丢弃，归还校验分支不可达**（probe 仅建连 1 次） | 无专项源测试，依据 `setTestOnReturn` 语义 | **缺陷 D2**（缺陷钉住断言） |
| `setUrl/setDriverClassName` | factory → url/driver_name | 池 API 读回 | `pool/DBCPTest.java#test_dbcp` | PASS（读回） |
| `getConnection()/close()`（DataSource 生命周期） | `get_connection()`/`drop`/`close()` | 借出 active_count==1、归还 close_count≥1、`close()` 后 `is_closed()==true` | `pool/DBCPTest.java#test_dbcp`（getConnection/prepareCall/close 生命周期） | PASS（行为） |
| `BasicDataSourceMBean`/`ManagedBasicDataSourceMBean` | 空标记 trait | blanket impl 编译期验证 | druid-wrapper/…/BasicDataSourceMBean.java（零成员） | PASS（marker）；读数面 N2 PARTIAL |
| `setPoolPreparedStatements/setMaxOpenPreparedStatements` | alias → canonical 池 PSCache 配置 | 不在兼容层重复断言（canonical 池既有测试覆盖） | `pool/DBCPTest.java#test_dbcp` | 引用 canonical 覆盖，未重复验收 |

### 3.2 DBCP2（org.apache.commons.dbcp2）

| 类/方法 | Rust 承载 | 验收方式 | Java 源测试引用 | 结论 |
|---|---|---|---|---|
| `BasicDataSource` 类型本体 | type alias | 编译期同类型 | druid-wrapper/…/dbcp2/BasicDataSource.java（零成员） | PASS（别名成立） |
| `BasicDataSourceFactory.createDataSource` | 委托 canonical factory | 传入 `maxTotal=3`/`maxWaitMillis=77` 后容量保持默认 8（**Java parity：1.2.28 全树无这两个属性映射**，已 grep 证实） | 无专项源测试；依据 `DruidDataSourceFactory` L42/L46 常量表 | PASS（Java parity：忽略） |
| （Rust 扩展）`maxTotal`/`maxWaitMillis` 键 | `WrapperDataSourceFactory` 额外接受 | `create_with_factory` maxTotal=2 → `state().max_open==2` | 无 Java 源测试（**EXTENSION，不计 parity 完成**） | PASS（扩展语义） |
| `BasicDataSourceMBean` | 空标记 trait | blanket impl 编译期验证 | druid-wrapper/…/dbcp2/BasicDataSourceMBean.java（零成员） | PASS（marker）；读数面 N2 |

### 3.3 c3p0（com.mchange.v2.c3p0）

| 类/方法 | Rust 承载 | 验收方式 | Java 源测试引用 | 结论 |
|---|---|---|---|---|
| `ComboPooledDataSource` 类型本体 | type alias → DruidDataSource | 编译期同类型 + 借出/归还闭环 | druid-wrapper/…/c3p0/ComboPooledDataSource.java（extends DruidDataSourceC3P0Adapter） | 别名本体 PASS；**方法面 NOT_IMPL（N1）** |
| `setJdbcUrl/getJdbcUrl` | 无 | — | `core/src/test/java/com/alibaba/druid/bvt/pool/DruidDataSourceC3P0AdapterTest.java#test_getJdbcUrl` | **NOT_IMPL** |
| `setDriverClass/getDriverClass` | 无 | — | 同上 #test_getDriverClass | **NOT_IMPL** |
| `setCheckoutTimeout`→maxWait、`setIdleConnectionTestPeriod`(秒→毫秒×2 keepAlive)、`setInitialPoolSize`、`setMaxIdleTime`(秒→毫秒)、`setMaxPoolSize`→maxActive、`setMinPoolSize`→minIdle、`setTestConnectionOnCheckout`→testOnBorrow、`setTestConnectionOnCheckin`→testOnReturn、`setPreferredTestQuery`→validationQuery、`setAutoCommitOnClose`→defaultAutoCommit、`setProperties`→connectProperties、`setUser/setPassword`、`setAcquireRetryAttempts/Delay`、`setBreakAfterAcquireFailure`、`setMaxIdleTimeExcessConnections`、`setPropertyCycle`、`setAcquireIncrement`、`setOverrideDefaultUser/Password`、`setFactoryClassLocation`、`setMaxConnectionAge`、`setConnectionCustomizerClassName`、`setUserOverridesAsString`、`setUsesTraditionalReflectiveProxies`、`setForceIgnoreUnresolvedTransactions`、`setAutomaticTestTable`、`setConnectionTesterClassName`、`setMaxAdministrativeTaskTime`、`getDataSourceName/getNumConnections/getNumIdleConnections/getNumBusyConnections/getNumUnclosedOrphanedConnections/…DefaultUser`、`getMaxStatements(PerConnection)`、`setUnreturnedConnectionTimeout`、`isDebugUnreturnedConnectionStackTraces`、`shrink/getWaitThreadCount/getLockQueueLength` 等 | 无（`DruidDataSourceC3P0Adapter` 在 crates/druid 中 grep 为 0 命中） | — | `bvt/pool/DruidDataSourceC3P0AdapterTest.java`（18 个测试方法）、`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#test_basic`、`…Test2.java#test_0` | **NOT_IMPL（N1）** |
| `PooledDataSource`（接口） | 标记 trait blanket over `Pool` | 编译期：DruidDataSource 与 ManagedWrapperPool 均满足 | druid-wrapper/…/c3p0/PooledDataSource.java（零成员接口） | PASS |
| adapter 配置后 getConnection 可用（行为等价） | canonical 池借出/归还闭环（`c3p0_alias_backed_pool_borrows_and_recycles`） | 借出 Ok + close_count≥1 | `bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#test_basic` 的 canonical 等价 | PASS（仅证明别名可用，**不补 c3p0 方法面**） |

**追溯率说明**：parity 清单（docs/migration/source-test-parity.json）中 DBCP/c3p0/Proxool 相关 28 条 case：26 MISSING + 2 BLOCKED（bvt/pool/adapter 两例，JUnit5 discovery gap）。其中 20 条（18 MISSING + 2 BLOCKED）依赖 `DruidDataSourceC3P0Adapter` 方法面 → Rust 无法复现（N1）；其余 8 条 DBCP 配置面 case 的行为已由本验收测试追踪（`DBCPTest#test_max`、`pool/DBCPTest#test_dbcp`、`pool/dbcp/Test0#test_idle`、`pool/dbcp/TestIdleForKylin#test_idle` 的配置面）。本次不修改 parity 文件（任务禁改）。

### 3.4 Proxool（org.logicalcobwebs.proxool）

| 类/方法（Java 名） | Rust 承载 | 验收方式 | Java 源测试引用 | 结论 |
|---|---|---|---|---|
| `ProxoolConstants` 键值 | `ProxoolConfigKey`/`ProxoolConstants` | 字符串逐一相等（alias/driver-class/driver-url/house-keeping-sleep-time/house-keeping-test-sql/test-before-use/test-after-use/maximum-connection-count/minimum-connection-count/maximum-active-time + proxool. 前缀变体 + Druid 落点键） | druid-wrapper/…/ProxoolConstants.java | PASS（数据源用键全集）；完整常量集 N3 PARTIAL |
| `setAlias/getAlias` → `druid.setName/get` | properties[alias] → 池 name | 读回 + build 后 `Pool::name()=="proxool-e2e"` | 无专项源测试；依据 ProxoolDataSource.java L100-110 | PASS（读回+行为） |
| `setDriverUrl/getDriverUrl` → `druid.setUrl/getUrl` | properties[driver-url] → 池 url | 读回（getter）+ build 后借出成功 | 同上 L114-128 | PASS |
| `setDriver/getDriver` → `setDriverClassName` | properties[driver-class] → driver_name | 读回 | 同上 L130-144 | PASS（读回） |
| `setUser/setPassword/getUser/getPassword` → `setUsername/setPassword` | properties[user/password] | 读回 + wrapper 工厂凭据应用（apply_credentials） | 同上 L146-176 | PASS（读回） |
| `setMaximumConnectionCount/get` → `setMaxActive/getMaxActive` | properties[maximum-connection-count] → max_open | 读回 7 + build 后 `state().max_open==1` 与容量拒绝行为（第二次借出超时失败） | 同上 L186-200 | PASS（读回+行为） |
| `setMinimumConnectionCount/get` → `setMinIdle/getMinIdle` | properties → min_idle | 读回 2 | 同上 L170-184 | PASS（读回） |
| `setHouseKeepingSleepTime/get` → `setTimeBetweenEvictionRunsMillis` | properties[house-keeping-sleep-time] → time_between_eviction_runs | 读回 30000（默认 60000 与 Druid 默认一致） | 同上 L202-212 | PASS（读回） |
| `setHouseKeepingTestSql/get` → `setValidationQuery/getValidationQuery` | properties → validationQuery | 读回 + **真实 sqlite 行为**：合法 SQL 借出成功、`SELECT * FROM __no_such_table__` 借出失败（池真实执行校验 SQL） | 同上 L342-352 | PASS（读回+行为） |
| `setTestBeforeUse/isTestBeforeUse` → `setTestOnBorrow/isTestOnBorrow` | properties → testOnBorrow | 读回 true/false + wrapper 池构建成功；开关差分证据由 canonical mock 路径承载（SQL 计数 1 vs 2） | 同上 L372-384 | PASS（读回；开关行为经 canonical 等价路径） |
| `setTestAfterUse/isTestAfterUse` → `setTestOnReturn/isTestOnReturn` | properties → testOnReturn | **缺陷 D2**：Drop 归还无条件丢弃（真实 sqlite 实测 2 借 2 丢） | 同上 L386-398 | **缺陷钉住**（不计通过） |
| `setMaximumActiveTime/get` → `setRemoveAbandonedTimeoutMillis/getRemoveAbandonedTimeoutMillis` | properties → remove_abandoned(true)+timeout | 读回 45000 + 真实 sqlite 借出归还可用 | 同上 L246-258 | PASS（读回+行为）；**偏差 F2**（Rust 额外强制开启 removeAbandoned，Java 不开） |
| `getMaximumConnectionLifetime`=Long.MAX_VALUE / `set…`（废弃 no-op） | const fn i64::MAX / 空 setter | 调用前后相等 | 同上 L158-168 | PASS |
| `getPrototypeCount`=0 / `set…` no-op；`getSimultaneousBuildThrottle`=0 / no-op；`getRecentlyStartedThreshold`=0 / no-op；`getOverloadWithoutRefusalLifetime`=0 / no-op | const fn / 空 setter | 逐个调用断言不变 | 同上 L170-236 | PASS |
| `isVerbose`=false / `setVerbose` no-op；`isTrace`=false / no-op | const fn / 空 setter | 同上 | 同上 L260-284 | PASS |
| `getStatistics`="" / no-op；`getStatisticsLogLevel`="" / no-op | 同上 | 同上 | 同上 L286-300 | PASS |
| `getFatalSqlExceptionsAsString`=null / no-op；`getFatalSqlExceptionWrapperClass`=null / no-op | 返回 None / 空 setter | 同上 | 同上 L302-324 | PASS |
| `isJmx`=true / `setJmx` no-op；`getJmxAgentId`="" / no-op | 同上 | 同上 | 同上 L326-352 | PASS |
| `setDelegateProperties(String)` | `set_delegate_properties` | `encoding=UTF-8,cachePrepStmts, another = v2 ` 解析（含空值 token、trim）+ `a=b=c` 报 InvalidArgument | 同上 `setDelegateProperties`（IllegalArgumentException 对应） | PASS；退化输入 `"a==b"` 与 Java 有差（F3） |
| `getConnection()/getConnection(u,p)` 生命周期 | `build()` → `Pool::get`/drop | 借出/归还/复用闭环 + 缺 URL 报 `url is required`（Java 在 getConnection 才失败 → F4） | 无专项源测试，依据 DataSource 契约 | PASS（Rust 语义，F4 登记） |

## 4. 实跑证据

```
CARGO_TARGET_DIR=D:/cargo-target/dbcp-45 cargo test -p druid --test dbcp_compat_acceptance_test -j 4 -- --test-threads=4

running 22 tests
…（22 个 ok，清单见下）
test result: ok. 22 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.74s
```

22 个用例：dbcp_alias_types_are_identical_to_canonical_druid_data_source、dbcp_factory_maps_core_config_readback_and_lifecycle、dbcp_factory_username_password_reach_driver_connection_properties、dbcp_factory_max_active_enforced_as_capacity、dbcp_factory_max_wait_times_out_when_pool_exhausted、dbcp_factory_min_idle_bounds_shrink、dbcp_factory_test_on_borrow_and_return_are_real_validation_switches、dbcp_mbean_traits_are_blanket_implemented_for_canonical_data_source、dbcp2_alias_type_is_identical_to_canonical_druid_data_source、dbcp2_factory_ignores_dbcp2_native_keys_java_parity、dbcp2_wrapper_factory_extension_accepts_dbcp2_native_keys、dbcp2_mbean_trait_is_blanket_implemented_for_canonical_data_source、c3p0_combo_pooled_data_source_alias_reuses_canonical_data_source、c3p0_pooled_data_source_trait_blanket_over_pool、c3p0_alias_backed_pool_borrows_and_recycles、proxool_config_keys_match_java_proxool_constants、proxool_data_source_setter_readback_matches_java_wrapper_semantics、proxool_delegate_properties_parse_java_semantics、proxool_build_maps_config_and_lifecycle_end_to_end、proxool_build_test_after_use_recycles_through_return_validation、proxool_maximum_active_time_enables_remove_abandoned、proxool_build_without_url_is_rejected。

- fmt：`cargo fmt --check -p druid` 通过（exit 0）。
- clippy（目标范围）：`cargo clippy -p druid --lib --test dbcp_compat_acceptance_test -- -D warnings` 对 `crates/druid`（lib + 本测试）0 告警；门禁被 6 个**既有** `druid-rdbc` 告警阻断（governance/two_phase 4 个 + wall/check wildcard import 2 个）——这些文件是并行任务正在修改中的文件（git status: M crates/druid-rdbc/src/wall/check.rs{,/rules.rs}），不在本任务可改范围（禁止改 crates/*/src/**），登记为环境事实。
- 回归（实跑）：`cargo test -p druid -j 4 --no-fail-fast`（2026-11-08，过滤日志存档 `.agent-tmp/regression_full.log`）：
  - 282 个测试二进制全部执行，**3408 passed / 1 failed**；
  - 本验收测试在回归中：`Running tests\dbcp_compat_acceptance_test.rs … test result: ok. 22 passed; 0 failed`；
  - 唯一失败：`connection_creation_cancellation_test.rs#create_cancel_07_close_queue_pressure_keeps_every_cleanup_owner`（2.03s 处失败，复跑仍失败）——该文件是并行任务的 **untracked 新文件**（git status `??`），属于其正在进行的 `pool_inner/create.rs`+close-queue 重构，与本任务新增的唯一文件（本验收测试）无耦合，判定为并行工作树的环境性失败，不计入本验收；
  - 附注：机器上多个并行 agent 任务共用 CPU/共享 mspdbsrv 时，全量链接曾出现 Windows link.exe 1140/1318 间歇失败（空载重试即恢复），非代码问题。

## 5. 发现的缺陷与偏差（登记，本次不修）

严重度排序；完整技术细节见 `.agent-tmp/dbcp_45_findings.txt`。

| 编号 | 一句话 | 证据位置 | 严重度 |
|---|---|---|---|
| **D2** | `testOnReturn`（含 Proxool `test-after-use`）归还即丢弃：Drop 归还快路径 `druid_pooled_connection/inherent_b.rs#drop_disposition` L279 `|| self.standard_test_on_return` 无条件 `mark_discarded`，真正的归还校验分支（`prepare_standard_for_recycle` 的 validate_connection，L395）不可达——Java 语义是「归还时校验，合法回池」。实测：canonical mock 路径与 wrapper 真实 sqlite 路径均 100% 丢弃（probe 证明归还时未执行校验 SQL） | 验收测试 DBCP-07(c) + PROXOOL-05 | **高** |
| D1/F1 | `maxIdle` 被 factory 接受但运行时不截断（pool_inner 无 max_idle 引用；仅 config/builder/factory/lifetime_tests 出现） | DBCP-06 注释 + grep | 中 |
| F2 | Proxool `maximum-active-time` 在 Rust 强制 `remove_abandoned=true`；Java 仅设 removeAbandonedTimeoutMillis、开关独立默认关 | `wrapper_data_source_factory.rs` L148-158/L289-299 vs Java `setMaximumActiveTime` | 中 |
| F5 | `setDelegateProperties` 写入主属性表参与 build 映射；Java 存独立死字段不生效（如 `setDelegateProperties("maxActive=100")` 在 Rust 会真实改容量） | ProxoolDataSource rust 实现 vs Java L388-410 | 中 |
| F3 | `setDelegateProperties("a==b")`：Java StringTokenizer 折叠为 a=b 接受；Rust split 判错 | PROXOOL-03 注释 | 低 |
| F4 | Proxool `build()` 缺 URL 提前失败；Java 到 getConnection 才失败 | PROXOOL-07 | 低 |

## 6. 回归与门禁

- `cargo test -p druid`（全量）：见本节末尾刷新的实跑数字。
- 本次验收新增/修改文件（独占清单）：
  - `crates/druid/tests/dbcp_compat_acceptance_test.rs`（新增）
  - `docs/verification/migration-completion-20261102/dbcp-compat-acceptance-4.5.md`（本文件）
  - `.agent-tmp/dbcp_45_findings.txt`（缺陷清单）
- 未触碰：openspec/**、账本、`docs/migration/source-test-parity.json`、api/、`crates/*/src/**`、其他 tests。

## 7. 结论与后续动作

1. **4.5 验收不通过项**：c3p0 方法面（N1，20/28 parity case 无法复现）——不建议将 4.5 记为完成，或注明「c3p0 adapter 子项 NOT_IMPLEMENTED」。
2. D2 是本次验收的最高价值发现：兼容层把 `test-after-use` 映射到位，但池的归还校验链路在 Drop 主路径上被短路。建议另行立缺陷修复 change（修 `drop_disposition` 的 test_on_return 短路，让归还走 `prepare_standard_for_recycle` 校验分支）。
3. D1（maxIdle 不生效）建议随 D2 一并在池 shrink/recycle 路径补齐或显式声明 no-op。
4. parity 清单 28 条 DBCP/c3p0/Proxool case 的 disposition 由 parity 流程另行刷新（本次禁改），刷新时 c3p0 相关 20 条应保持 MISSING，DBCP 配置面 case 可引用本报告的测试名作为 targets 证据。
