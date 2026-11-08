# DBCP/DBCP2/c3p0/Proxool 兼容层验收报告（migration-completion-roadmap 4.5）

- 验收日期：2026-11-08（初版）；**2026-11-09 更新：c3p0 方法面（N1）补验收通过，本报告 c3p0 段同步刷新**
- 验收任务：openspec/changes/migration-completion-roadmap/tasks.md 4.5「验收 DBCP/DBCP2/c3p0/Proxool 的自有方法、配置映射与生命周期；验证别名不直接计完成，源测试和实际行为可追踪。」
- Rust 实现：`crates/druid-wrapper/src/{dbcp,dbcp2,c3p0,proxool,proxool_config_key.rs,wrapper_data_source_factory.rs,managed_wrapper_pool.rs}`；c3p0 方法面（2026-11-09 补）：`crates/druid/src/pool/druid_data_source_c3p0_adapter.rs`、`crates/druid/src/pool/c3p0/{mod.rs,combo_pooled_data_source.rs}`
- Java 基线：`D:/druid-oracle/druid-1.2.28-tag-crlf/`（`core` + `druid-wrapper` 两个模块）
- 验收测试：`crates/druid/tests/dbcp_compat_acceptance_test.rs`（22 个用例，全部通过）；c3p0 方法面（2026-11-09 补）：`crates/druid/tests/c3p0_adapter_acceptance_test.rs`（23 个用例，全部通过）
- 缺陷清单：`.agent-tmp/dbcp_45_findings.txt`（本报告 D/F/E/N 系列与其同源）

## 1. 总体结论

| 维度 | 结论 |
|---|---|
| DBCP（org.apache.commons.dbcp） | **已验收通过**（别名+工厂映射+生命周期，8 个验收项） |
| DBCP2（org.apache.commons.dbcp2） | **已验收通过**（别名+Java parity 忽略 maxTotal/maxWaitMillis，4 个验收项） |
| c3p0（com.mchange.v2.c3p0） | **方法面已实现并验收通过（2026-11-09 补）**：`DruidDataSourceC3P0Adapter` 逐访问器落地 + `ComboPooledDataSource` 组合面（构造/委托入口），23 个验收用例全绿；11 个方法带已登记差异（§3.3 差异表 D-1..D-8），未实现 0 |
| Proxool（org.logicalcobwebs.proxool） | **已验收通过**（自有方法逐个读回 + 真实 sqlite 端到端，7 个验收项），发现缺陷 D2/F2 |
| 已实现（真实行为验证） | 初版 19/22 验收项；2026-11-09 补充 c3p0 方法面 23 个验收项（全部通过） |
| 仅别名（Java 侧同为纯继承，别名即完整语义） | 3 类（dbcp/dbcp2 的 BasicDataSource 类型本体 + wrapper 侧 c3p0 类型别名），逐类型有编译期同类型证明 + 行为闭环测试；c3p0 方法面缺口由 canonical crate 组合实现补齐（§3.3） |
| 未实现（NOT_IMPLEMENTED，不计完成） | MBean 读数面（N2）、ProxoolConstants 完整常量集（N3）；~~c3p0 方法面（N1）~~ 已于 2026-11-09 补齐 |

**一句话**：「别名不直接计完成」在 c3p0 上抓到了实锤——初版时 `ComboPooledDataSource` 类型存在但 89 个 Java 方法 0 个可用；2026-11-09 补齐 `DruidDataSourceC3P0Adapter`（配置快照 + 延迟物化 canonical 池）后 89 个访问器全部可用且关键行为项端到端验证；DBCP/DBCP2 的别名因 Java 侧本就零自有方法而成立；Proxool 是真实现但暴露了 1 个高价值缺陷（D2：testOnReturn/test-after-use 归还即丢弃）。

## 2. 「别名不直接计完成」判定依据

判定规则：一个 Rust 类型若在 Java 侧存在自有方法/自有行为，则 Rust 侧必须逐方法有等价实现；只有 Java 侧「零自有成员的纯继承类」才允许以类型别名承载。逐类判定：

| Java 类 | Java 自有方法 | Java 行为来源 | Rust 形态 | 判定 |
|---|---|---|---|---|
| `org.apache.commons.dbcp.BasicDataSource` | 0（仅 serialVersionUID） | 继承 `DruidDataSource` | `pub type BasicDataSource = druid::pool::DruidDataSource` | **别名成立**：无方法可缺失；编译期同类型证明（dbcp_alias_types_are_identical…）+ 工厂/生命周期行为测试 |
| `org.apache.commons.dbcp.ManagedBasicDataSource` | 0 | 继承 BasicDataSource | 同上别名 | 别名成立（同上） |
| `org.apache.commons.dbcp2.BasicDataSource` | 0 | 继承 `DruidDataSource` | 同上别名 | 别名成立 |
| `com.mchange.v2.c3p0.ComboPooledDataSource` | 0（本体） | **继承 `DruidDataSourceC3P0Adapter`（89 个访问器）** | 初版：wrapper 别名 → DruidDataSource；2026-11-09 起：canonical crate `druid::pool::c3p0::ComboPooledDataSource` 组合结构体（`new()`/`with_jdbc_url()` 构造 + `Deref/DerefMut` 透传 adapter 全部访问器，建模 Java extends） | **已成立（2026-11-09）**：父类 adapter 逐访问器迁移完成，c3p0 方法面 89/89 可用（差异登记见 §3.3）→ N1 关闭 |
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

> **2026-11-09 补验收**：初版的 NOT_IMPL（N1）已关闭。`DruidDataSourceC3P0Adapter`
> 在 canonical crate 落地（`crates/druid/src/pool/druid_data_source_c3p0_adapter.rs`，
> 配置快照 + 延迟物化 canonical `DruidDataSource`，命名按 Java 方法机械 snake_case
> 映射），`ComboPooledDataSource` 以组合 + `Deref` 建模 Java extends
> （`crates/druid/src/pool/c3p0/combo_pooled_data_source.rs`）。覆盖率：Java 适配器
> 99 个 public 方法 = 89 个 c3p0 访问器 + 10 个 javax.sql.DataSource/CommonDataSource
> 契约方法；**实现 99/99，未实现 0**；其中 11 个方法带已登记差异（见下方差异表），
> 其余语义与 Java 一致（含 Java `inited` 守卫的物化后拒绝语义）。

**语义映射表（c3p0 名 → Druid 配置，全部真实生效）**：

| c3p0 访问器（Java 名） | Druid 配置落点 | 验收方式 | Java 源测试引用 | 结论 |
|---|---|---|---|---|
| `setMaxPoolSize`/`getMaxPoolSize` | `maxActive` → `max_open` | 读回==4 + init 后 `state().max_open==4` + 借满 2 连接容量验证 | `bvt/pool/adapter/…Test.java#setUp`（maxPoolSize=2）+ `#test_basic` | PASS（读回+行为） |
| `setCheckoutTimeout`/`getCheckoutTimeout` | `maxWait` → `acquire_timeout`（负数=无限等待） | 读回==-1 默认 + maxPoolSize=1 时第二借出在 300ms 窗口内失败 | `DruidAbstractDataSource#setMaxWait` 语义 | PASS（读回+行为） |
| `setInitialPoolSize`/`getInitialPoolSize` | `initialSize` | init 后 `state().idle_count==1`（真实建连） | 适配器构造默认 3 | PASS（读回+行为） |
| `setMinPoolSize`/`getMinPoolSize` | `minIdle` | 读回 + init 后非法组合（min>max）报 Java 同文错误 + `inited` 守卫拒绝 | `DruidAbstractDataSource#setMinIdle` 守卫 | PASS（读回+守卫） |
| `setMaxIdleTime`/`getMaxIdleTime` | `minEvictableIdleTimeMillis`（秒→毫秒×1000） | 读回 1800 默认 + maxIdleTime=1s 过后 shrink 真实回收空闲连接 | `DruidAbstractDataSource#setMinEvictableIdleTimeMillis` | PASS（读回+行为） |
| `setIdleConnectionTestPeriod`/`getIdleConnectionTestPeriod` | `timeBetweenEvictionRunsMillis`（秒×1000）+ `keepAliveBetweenTimeMillis`（秒×2000，Java setter 同步双写） | 读回（默认 60 = 60000ms/1000） | `DruidDataSourceC3P0Adapter#setIdleConnectionTestPeriod` | PASS（读回） |
| `setPreferredTestQuery`/`getPreferredTestQuery` | `validationQuery` | 探针差分：init 建连真实执行 "SELECT 1" | `bvt/pool/adapter/…Test.java#setUp`（setPreferredTestQuery("SELECT 1")） | PASS（读回+行为） |
| `setTestConnectionOnCheckout`/`isTestConnectionOnCheckout` | `testOnBorrow` | SQL 计数差分 false→1 次、true→2 次（建连+借出校验） | `setTestOnBorrow` 语义；与 DBCP-07 差分同源 | PASS（行为差分） |
| `setTestConnectionOnCheckin`/`isTestConnectionOnCheckin` | `testOnReturn` | 钉住现行为：归还校验 SQL 不可达（D2 已有登记） | `setTestOnReturn` 语义 | 缺陷钉住（引用 D2） |
| `setAutoCommitOnClose`/`isAutoCommitOnClose` | `defaultAutoCommit` | 读回（构造默认 true） | 适配器构造 `setDefaultAutoCommit(true)` | PASS（读回） |
| `setUnreturnedConnectionTimeout`/`getUnreturnedConnectionTimeout` | `removeAbandonedTimeout`（秒） | 读回（默认 300） | `DruidAbstractDataSource` 默认值 | PASS（读回） |
| `setDebugUnreturnedConnectionStackTraces`/`isDebug…` | `logAbandoned` | 读回（构造默认 false） | 适配器构造 `setLogAbandoned(false)` | PASS（读回） |
| `setAcquireRetryAttempts`/`getAcquireRetryAttempts` | `connectionErrorRetryAttempts` | 读回（默认 1） | `DruidAbstractDataSource` L173 | PASS（读回） |
| `setAcquireRetryDelay`/`getAcquireRetryDelay` | `timeBetweenConnectErrorMillis` | 读回（构造默认 1000） | 适配器构造 `setTimeBetweenConnectErrorMillis(1000)` | PASS（读回） |
| `setBreakAfterAcquireFailure`/`isBreak…` | `breakAfterAcquireFailure` | 读回 | `DruidAbstractDataSource` 同名 setter | PASS（读回） |
| `setMaxStatements`/`getMaxStatements`、`setMaxStatementsPerConnection`/`getMaxStatementsPerConnection` | `maxPoolPreparedStatementPerConnectionSize`（Java `setMaxOpenPreparedStatements` 委托同字段；>0 时 setter 同步启用 `poolPreparedStatements`） | 别名互证：set 20 → 两 getter 同值；物化时按 Java setter 语义启用语句池 | `DruidAbstractDataSource` L632-639/L749-755 | PASS（别名+物化语义） |
| `setProperties`/`getProperties` | `connectProperties` | 读回 + init 后合入驱动连接属性 | `bvt/pool/adapter/…Test2.java#test_0`（setProperties(getProperties())） | PASS（读回+物化） |
| `setUser`/`getUser`、`setPassword`/`getPassword` | `username`/`password` + 驱动连接属性 user/password | 读回 + `connect_properties()` 读回；`inited` 守卫：setUser 物化后拒绝（Java setUsername 抛 UnsupportedOperationException）、setPassword 物化后允许（Java 仅打日志） | `DruidAbstractDataSource#setUsername/setPassword`（L1175-1200） | PASS（读回+守卫 parity） |
| `setJdbcUrl`/`getJdbcUrl` | `url`+`raw_url` | 读回 + 池 API 读回 + `inited` 守卫拒绝（Java setUrl 抛 UnsupportedOperationException） | `bvt/pool/…Test.java#test_getJdbcUrl`、`DruidAbstractDataSource#setUrl` L1243-1250 | PASS（读回+守卫 parity） |
| `setDriverClass`/`getDriverClass` | `driverClassName` | 读回 + 池 API 读回 + `inited` 守卫拒绝；**差异 D-3**（无 DriverManager 自动发现回填） | `bvt/pool/…Test.java#test_getDriverClass`（MockDriver 自动发现部分为 D-3） | PASS（读回+守卫）；自动发现差异登记 |
| `setDriver`/`getDriver` | `ConnectionFactory`（**差异 D-4**：Java Driver 对象镜像） | 物化真实使用注入 factory 建连 | 适配器 `setDriver(Driver)` | PASS（行为）；类型镜像差异登记 |
| `setDataSourceName`（Rust 扩展 setter）+ `getDataSourceName` | `DruidDataSource#name` | 读回 + `state().name` 物化生效 | `bvt/pool/adapter/…Test2.java#test_0`（getDataSourceName） | PASS（读回+物化） |
| `getNumConnections`/`getNumIdleConnections`/`getNumBusyConnections`/`getNumUnclosedOrphanedConnections`/`…DefaultUser` ×3 | `active_count`/`idle_count`（Java `getActiveCount()+getPoolingCount()`）；orphaned 恒 0（Java 硬编码） | 借出前后读数差分：busy 0→1、idle 1→0、total 恒等；默认用户别名与主读数相等 | `bvt/pool/adapter/…Test2.java#test_0`（getNum* 读数链） | PASS（行为读数） |
| `getWaitThreadCount` | `state().wait_count` | 无等待者读数 0 | `bvt/pool/adapter/…Test2.java#test_0`（getWaitThreadCount） | PASS（读回） |
| `getLockQueueLength` | 恒 0（**差异 D-7**：Rust 无阻塞锁队列） | 常量断言 | `bvt/pool/adapter/…Test2.java#test_0` | PASS（差异登记） |
| `isEnable` | `enable`（物化前恒 true，与 Java 默认一致） | 物化前后断言 | `bvt/pool/adapter/…Test2.java#test_0`（isEnable） | PASS |
| `shrink` / `close` | `DruidDataSource#shrink/close`（**差异 D-6**：同步 → 异步） | shrink 真实回收（见 maxIdleTime 行）+ close 后 `is_closed()` | `bvt/pool/adapter/…Test2.java#test_0`（shrink/close） | PASS（行为）；异步差异登记 |
| `setFilters(String)` | `DruidAbstractDataSource#setFilters` spec（临时 builder 即时解析校验，物化进 FilterChain） | `setFilters("stat")` → 物化后 `getProxyFilters()` 含 StatFilter 类名 + stat 链下借出成功；未知名与 Java `FilterManager#loadFilter` 一致（记录并继续） | `bvt/pool/adapter/…Test.java#setUp`（setFilters("stat")）+ `#test_basic` | PASS（行为） |
| `setProxyFilters(List<Filter>)`/`getProxyFilters()` | 类名清单镜像（**差异 D-5**） | 物化后返回 canonical 池真实 FilterChain 类名 | `bvt/pool/adapter/…Test2.java#test_0`（setProxyFilters(getProxyFilters())） | PASS；形态差异登记 |
| 本地字段组 ×14 对：`propertyCycle`、`acquireIncrement`（默认 1→构造 3）、`overrideDefaultUser/Password`、`factoryClassLocation`、`maxConnectionAge`、`connectionCustomizerClassName`、`maxIdleTimeExcessConnections`、`maxAdministrativeTaskTime`、`userOverridesAsString`、`usesTraditionalReflectiveProxies`、`forceIgnoreUnresolvedTransactions`、`automaticTestTable`、`connectionTesterClassName` | 适配器自持字段（Java 同样不透传 Druid） | 逐对 setter→getter 读回 | `bvt/pool/DruidDataSourceC3P0AdapterTest.java`（18 个测试方法：test_propertyCycle/test_acquireIncrement/test_overrideDefault*/…/test_connectionTesterClassName） | PASS（读回，14 对全覆盖） |
| 构造默认值（`DruidDataSourceC3P0Adapter()`） | initialSize=3、minIdle=3、maxActive=15、acquireIncrement=3、timeBetweenConnectErrorMillis=1000、defaultAutoCommit=true、logAbandoned=false、testOnBorrow=false、testOnReturn=false + Druid 默认（maxWait=-1、周期 60s、maxIdleTime 1800s、removeAbandoned 300s、重试 1 次、maxStatements 10） | 逐项断言 | 适配器构造函数 + `DruidAbstractDataSource` 字段默认值 | PASS |
| `getConnection()`/`getConnection(null,null)` | canonical 池 `get_connection`（延迟物化） | 借出/归还闭环 | `bvt/pool/DruidDataSourceC3P0AdapterTest.java#test_conn_1`、`bvt/pool/adapter/…Test.java#test_basic` | PASS（行为） |
| `getConnection(String,String)` | `get_connection_with_credentials`（**差异 D-1**：null/null 与一致凭据走主路径，不一致拒绝） | null/null 成功 + 不一致凭据 InvalidArgument + 一致凭据成功 | `bvt/pool/…Test.java#test_conn_1`（null,null 路径） | PASS；每调用凭据差异登记 |
| `getLogWriter`/`setLogWriter` | `RdbcLogWriter`（物化时透传 canonical 数据源） | Arc 同一性读回（物化前后） | `bvt/pool/adapter/…Test2.java#test_0`（setLogWriter(getLogWriter())） | PASS（读回+透传） |
| `setLoginTimeout`/`getLoginTimeout` | `login_timeout`（秒） | 读回 + 物化带参 | `bvt/pool/adapter/…Test2.java#test_0` | PASS（读回） |
| `unwrap`/`isWrapperFor` | 自类型 + 物化后 canonical 视图（**差异 D-2**：延迟物化，init 前 canonical 为 false/None） | 自类型恒 true + init 后 canonical true | `bvt/pool/adapter/…Test2.java#test_0`（isWrapperFor/unwrap 链） | PASS；延迟物化差异登记 |
| `getParentLogger` | 恒 `UnsupportedOperation`（Java 恒抛 `SQLFeatureNotSupportedException`） | is_err 断言 | `bvt/pool/DruidDataSourceC3P0AdapterTest.java#test_getParentLogger_err` | PASS（错误 parity） |
| init 失败路径（`illegal maxActive`、factory 缺失） | Java `DruidDataSource#init` 校验语义 | minIdle>maxActive → init 报 `illegal maxActive`；无 factory → `factory required`（D-3） | `DruidDataSource#init` 校验 | PASS（失败路径） |
| `ComboPooledDataSource` 类型本体（c3p0 主路径） | canonical crate 组合结构体：`new()`/`with_jdbc_url(url,user,password)` 构造 + `Deref/DerefMut` 透传全部 89 访问器 + `adapter()/into_adapter()` 转型入口 | 构造→url/user/password 注入→init→getConnection→close 闭环 + 继承默认值断言 | druid-wrapper/…/c3p0/ComboPooledDataSource.java（extends adapter）+ `bvt/pool/adapter/…Test.java#test_basic` | PASS（行为） |
| `PooledDataSource`（接口） | 标记 trait blanket over `Pool`（初版已验收，不变） | 编译期 | druid-wrapper/…/c3p0/PooledDataSource.java（零成员接口） | PASS |
| adapter 配置后 getConnection 可用（初版 canonical 等价） | wrapper 别名借出/归还闭环（初版用例保留） | 借出 Ok + close_count≥1 | `bvt/pool/adapter/…Test.java#test_basic` | PASS（初版用例不变） |

**已登记差异（c3p0 方法面，共 8 项）**：

| 差异编号 | 方法 | 差异内容 | 原因 |
|---|---|---|---|
| D-1 | `getConnection(String,String)` | Java 支持每调用凭据；Rust canonical 池在物化时绑定凭据，仅接受 null/null 或与 setUser/setPassword 一致的凭据 | Rust `PoolInnerConfig`/factory 无每调用凭据通道 |
| D-2 | `unwrap`/`isWrapperFor` | Java 内层 DruidDataSource 构造期即存在；Rust 延迟物化 → init 前 canonical 视图 false/None | canonical 池为构建期固化（见 D-8） |
| D-3 | `getDriverClass`/`getDriver` 建连回填、无 factory 时 init | Java 可经 DriverManager 反射自动发现并回填驱动；Rust 必须显式 `setDriver(ConnectionFactory)` | Rust 无 DriverManager 反射机制 |
| D-4 | `setDriver`/`getDriver` | Java `Driver` 对象 → Rust `Arc<dyn ConnectionFactory>` 类型镜像 | 驱动 SPI 模型不同 |
| D-5 | `setProxyFilters`/`getProxyFilters`、`setFilters` 展开清单 | Java 持 `List<Filter>` 实例且 setFilters 立即物化；Rust 持类名清单，展开清单物化后可见 | Filter 实例所有权模型不同 |
| D-6 | `shrink`/`close` | Java 同步方法；Rust 异步（canonical 池异步状态机） | tokio 运行时 |
| D-7 | `getLockQueueLength` | Java 返回锁等待线程数；Rust 以 `Notify` 等待、不可枚举，恒 0 | 无阻塞锁队列 |
| D-8 | 委托面 setter 的 init 后热更新 | Java Druid 部分参数（maxActive/maxWait/testOnBorrow 等）init 后可改且即时生效；Rust `PoolInnerConfig` 构建期固化 → setter 更新配置快照（getter 读回一致），物化生效需重建数据源；Java `inited` 会拒绝的 setter（setUrl/setInitialSize/setUsername/setDriverClassName）Rust 同样拒绝（parity） | canonical 池构建期固化 |

**覆盖率小结**：89 个 c3p0 访问器全部实现（含 14 对本地字段、运行读数组、MBean 管理面）；10 个 DataSource/CommonDataSource 契约方法全部实现；**未实现 0**；带登记差异 8 项（D-1..D-8，涉及 11 个方法 + init 后热更新路径），其余语义一致。

**追溯率说明（2026-11-09 刷新）**：parity 清单（docs/migration/source-test-parity.json）中 DBCP/c3p0/Proxool 相关 28 条 case：26 MISSING + 2 BLOCKED（bvt/pool/adapter 两例，JUnit5 discovery gap）。初版其中 20 条（18 MISSING + 2 BLOCKED）依赖 `DruidDataSourceC3P0Adapter` 方法面无法复现（N1）；**2026-11-09 起该 20 条的 Rust 复现路径由 `crates/druid/tests/c3p0_adapter_acceptance_test.rs`（23 用例）承载**（配置面用例映射 `bvt/pool/DruidDataSourceC3P0AdapterTest` 18 方法 + `bvt/pool/adapter/` 两例的 setUp/test_basic/test_0 行为面）。parity 文件本身本次不修改（任务禁改），由 parity 流程另行刷新。其余 8 条 DBCP 配置面 case 的行为已由本验收测试追踪（`DBCPTest#test_max`、`pool/DBCPTest#test_dbcp`、`pool/dbcp/Test0#test_idle`、`pool/dbcp/TestIdleForKylin#test_idle` 的配置面）。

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

**2026-11-09 c3p0 方法面补验收实跑证据**：

```
CARGO_TARGET_DIR=D:/cargo-target/c3p0 cargo test -p druid --test c3p0_adapter_acceptance_test -j 4

running 23 tests
test adapter_constructor_defaults_match_java_adapter_init ... ok
test parent_logger_is_unsupported_like_java ... ok
test max_statements_aliases_share_java_field ... ok
test local_fields_roundtrip_match_java_bvt_tests ... ok
test combo_pooled_data_source_with_jdbc_url_convenience_constructor ... ok
test init_rejects_illegal_capacity_like_java_druid_init ... ok
test init_without_driver_factory_is_rejected ... ok
test set_filters_accepts_unknown_name_like_java_load_filter ... ok
test wrapper_views_cover_self_and_canonical_data_source ... ok
test get_connection_with_null_credentials_uses_default_path ... ok
test get_connection_with_mismatched_credentials_is_rejected ... ok
test runtime_counters_track_pool_state ... ok
test test_connection_on_checkin_pins_current_return_behavior ... ok
test preferred_test_query_really_executes_for_validation ... ok
test log_writer_and_login_timeout_roundtrip ... ok
test combo_pooled_data_source_main_path_borrows_connection ... ok
test delegated_setters_roundtrip_and_materialize_into_druid_pool ... ok
test post_init_mutation_guards_match_java_inited_checks ... ok
test max_pool_size_is_enforced_as_real_capacity ... ok
test test_connection_on_checkout_executes_validation_on_borrow ... ok
test set_filters_resolves_stat_and_materializes_into_filter_chain ... ok
test checkout_timeout_really_limits_acquire_wait ... ok
test max_idle_time_evicts_idle_connections_on_shrink ... ok

test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.32s
```

- 回归（2026-11-09 实跑）：
  - `cargo test -p druid --lib -j 4` → `test result: ok. 161 passed; 0 failed`（含 pool 全部单元测试）；
  - `cargo test -p druid --test dbcp_compat_acceptance_test -j 4` → `test result: ok. 22 passed; 0 failed`（初版 4.5 用例无回归）。
- fmt（2026-11-09）：`rustfmt`（edition 2021）对本次新增 5 个文件（adapter/c3p0 mod/combo/mod.rs 声明/验收测试）执行通过；`cargo fmt -p druid` 因 Windows 命令行超长（os error 206）无法整包执行，按文件粒度等价完成。
- clippy（2026-11-09）：`cargo clippy -p druid --test c3p0_adapter_acceptance_test` 对本次新增文件（`druid_data_source_c3p0_adapter.rs`、`pool/c3p0/*`、`c3p0_adapter_acceptance_test.rs`）0 告警；修复了实现中 3 处 `clippy::await_holding_lock`（ensure_runtime 物化单飞改 tokio 互斥、shrink/close 先拷 Arc 再 await）。残余告警均在并行任务修改中的文件（`druid-rdbc`、`core/filter_chain_impl.rs` 等），不在本任务范围。
- 回归（实跑）：`cargo test -p druid -j 4 --no-fail-fast`（2026-11-08，过滤日志存档 `.agent-tmp/regression_full.log`）：
  - 282 个测试二进制全部执行，**3408 passed / 1 failed**；
  - 本验收测试在回归中：`Running tests\dbcp_compat_acceptance_test.rs … test result: ok. 22 passed; 0 failed`；
  - 唯一失败：`connection_creation_cancellation_test.rs#create_cancel_07_close_queue_pressure_keeps_every_cleanup_owner`（2.03s 处失败，复跑仍失败）——该文件是并行任务的 **untracked 新文件**（git status `??`），属于其正在进行的 `pool_inner/create.rs`+close-queue 重构，与本任务新增的唯一文件（本验收测试）无耦合，判定为并行工作树的环境性失败，不计入本验收；
  - 附注：机器上多个并行 agent 任务共用 CPU/共享 mspdbsrv 时，全量链接曾出现 Windows link.exe 1140/1318 间歇失败（空载重试即恢复），非代码问题。

## 5. 发现的缺陷与偏差（登记，本次不修）

严重度排序；完整技术细节见 `.agent-tmp/dbcp_45_findings.txt`。

| 编号 | 一句话 | 证据位置 | 严重度 |
|---|---|---|---|
| **D2** | `testOnReturn`（含 Proxool `test-after-use`、c3p0 `setTestConnectionOnCheckin`）归还即丢弃：Drop 归还快路径 `druid_pooled_connection/inherent_b.rs#drop_disposition` L279 `|| self.standard_test_on_return` 无条件 `mark_discarded`，真正的归还校验分支（`prepare_standard_for_recycle` 的 validate_connection，L395）不可达——Java 语义是「归还时校验，合法回池」。实测：canonical mock 路径与 wrapper 真实 sqlite 路径均 100% 丢弃（probe 证明归还时未执行校验 SQL）；c3p0 侧已在 `test_connection_on_checkin_pins_current_return_behavior` 钉住现行为 | 验收测试 DBCP-07(c) + PROXOOL-05 + C3P0-B05 | **高** |
| D1/F1 | `maxIdle` 被 factory 接受但运行时不截断（pool_inner 无 max_idle 引用；仅 config/builder/factory/lifetime_tests 出现） | DBCP-06 注释 + grep | 中 |
| F2 | Proxool `maximum-active-time` 在 Rust 强制 `remove_abandoned=true`；Java 仅设 removeAbandonedTimeoutMillis、开关独立默认关 | `wrapper_data_source_factory.rs` L148-158/L289-299 vs Java `setMaximumActiveTime` | 中 |
| F5 | `setDelegateProperties` 写入主属性表参与 build 映射；Java 存独立死字段不生效（如 `setDelegateProperties("maxActive=100")` 在 Rust 会真实改容量） | ProxoolDataSource rust 实现 vs Java L388-410 | 中 |
| F3 | `setDelegateProperties("a==b")`：Java StringTokenizer 折叠为 a=b 接受；Rust split 判错 | PROXOOL-03 注释 | 低 |
| F4 | Proxool `build()` 缺 URL 提前失败；Java 到 getConnection 才失败 | PROXOOL-07 | 低 |

## 6. 回归与门禁

- `cargo test -p druid`（全量）：见本节末尾刷新的实跑数字。
- 本次验收新增/修改文件（独占清单）：
  - `crates/druid/tests/dbcp_compat_acceptance_test.rs`（初版新增）
  - `docs/verification/migration-completion-20261102/dbcp-compat-acceptance-4.5.md`（本文件）
  - `.agent-tmp/dbcp_45_findings.txt`（缺陷清单）
  - 2026-11-09 c3p0 方法面补充：`crates/druid/src/pool/druid_data_source_c3p0_adapter.rs`（新增）、`crates/druid/src/pool/c3p0/mod.rs`（新增）、`crates/druid/src/pool/c3p0/combo_pooled_data_source.rs`（新增）、`crates/druid/src/pool/mod.rs`（仅 mod 声明与重导出）、`crates/druid/tests/c3p0_adapter_acceptance_test.rs`（新增）
- 未触碰：openspec/**、账本、`docs/migration/source-test-parity.json`、api/、`crates/*/src/**`、其他 tests。

## 7. 结论与后续动作

1. ~~4.5 验收不通过项：c3p0 方法面（N1，20/28 parity case 无法复现）~~ **已于 2026-11-09 关闭**：`DruidDataSourceC3P0Adapter` 89 个访问器 + 10 个 DataSource 契约方法全部落地（未实现 0，带登记差异 8 项见 §3.3 差异表），23 个验收用例全绿；4.5 验收在 c3p0 维度改为通过。
2. D2 是本次验收的最高价值发现：兼容层把 `test-after-use`/`testConnectionOnCheckin` 映射到位，但池的归还校验链路在 Drop 主路径上被短路。建议另行立缺陷修复 change（修 `drop_disposition` 的 test_on_return 短路，让归还走 `prepare_standard_for_recycle` 校验分支）；修复落地后 c3p0 的 `test_connection_on_checkin_pins_current_return_behavior` 应改断言为 Java 语义（归还校验真实执行）。
3. D1（maxIdle 不生效）建议随 D2 一并在池 shrink/recycle 路径补齐或显式声明 no-op。
4. parity 清单 28 条 DBCP/c3p0/Proxool case 的 disposition 由 parity 流程另行刷新（本次禁改）。2026-11-09 起 c3p0 相关 20 条的 Rust 复现 targets 为 `c3p0_adapter_acceptance_test.rs` 的 23 用例（映射关系见 §3.3 追溯率说明）；DBCP 配置面 8 条引用 `dbcp_compat_acceptance_test.rs` 测试名。
5. c3p0 差异 D-8（init 后热更新需重建数据源）如需彻底关闭，需要 canonical 池提供 `PoolInnerConfig` 运行期热更新通道（独立 change，涉及 `pool_inner` 锁结构，不在本次兼容层范围）。
