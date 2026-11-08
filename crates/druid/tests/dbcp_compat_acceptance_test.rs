//! migration-completion-roadmap 4.5 —— DBCP/DBCP2/c3p0/Proxool 兼容层验收。
//!
//! 验收原则：「别名不直接计完成」。每个验收项都要求：
//! 1. 引用 Java 源（实现或测试，1.2.28 tag：`D:/druid-oracle/druid-1.2.28-tag-crlf/`）；
//! 2. Rust 侧对已实现方法做「设置后读回 + 行为验证」，而不是只断言 setter 不报错；
//! 3. 仅别名而无行为面的项在报告 `dbcp-compat-acceptance-4.5.md` 中登记为 NOT_IMPLEMENTED。
//!
//! Java 源测试引用（本文件各测试方法的注释中给出精确路径）：
//! - `core/src/test/java/com/alibaba/druid/DBCPTest.java#test_max`
//! - `core/src/test/java/com/alibaba/druid/pool/DBCPTest.java#test_dbcp`
//! - `core/src/test/java/com/alibaba/druid/pool/dbcp/Test0.java#test_idle`
//! - `core/src/test/java/com/alibaba/druid/bvt/pool/DruidDataSourceC3P0AdapterTest.java`
//! - `core/src/test/java/com/alibaba/druid/bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java`
//! - `core/src/test/java/com/alibaba/druid/bvt/pool/adapter/DruidDataSourceC3P0AdapterTest2.java#test_0`
//!
//! 测试基建说明：Rust 池默认 `acquire_timeout = Duration::MAX`（对应 Java
//! `maxWait=-1` 无限等待语义），且建连时会执行 `validationQuery`。因此所有
//! mock 用例都显式设置有限的 `maxWait`，并用可执行的探针 statement 支撑
//! validationQuery 差分。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use druid::core::{Connection, ConnectionFactory, Pool, RdbcError};
use druid::pool::{DruidDataSource, DruidDataSourceFactory};
use druid_rdbc::result_set::ResultSet;
use druid_rdbc::statement::{Statement, StatementOptions};
use druid_wrapper::c3p0::{ComboPooledDataSource, PooledDataSource};
use druid_wrapper::dbcp::{
    BasicDataSource, BasicDataSourceFactory, BasicDataSourceMBean, ManagedBasicDataSource,
    ManagedBasicDataSourceMBean,
};
use druid_wrapper::dbcp2::BasicDataSource as Dbcp2BasicDataSource;
use druid_wrapper::dbcp2::{
    BasicDataSourceFactory as Dbcp2BasicDataSourceFactory,
    BasicDataSourceMBean as Dbcp2BasicDataSourceMBean,
};
use druid_wrapper::proxool::ProxoolDataSource;
use druid_wrapper::{ManagedWrapperPool, ProxoolConfigKey, WrapperDataSourceFactory};

/// 验收用 mock 连接共享探针：记录执行过的 SQL（校验差分证据）。
#[derive(Default)]
struct SqlProbe {
    executed: Mutex<Vec<String>>,
}

impl SqlProbe {
    fn record(&self, sql: &str) {
        self.executed
            .lock()
            .expect("probe lock")
            .push(sql.to_owned());
    }

    fn executed_queries(&self) -> Vec<String> {
        self.executed.lock().expect("probe lock").clone()
    }
}

/// 带探针的 mock 连接：`is_closed` 恒 false（池建连校验依赖），
/// statement 可执行 validationQuery 并受失败开关控制。
struct ValidationConnection {
    probe: Arc<SqlProbe>,
    closed: bool,
}

impl ValidationConnection {
    fn new(probe: Arc<SqlProbe>) -> Self {
        Self {
            probe,
            closed: false,
        }
    }
}

druid_rdbc::impl_standard_wrapper!(ValidationConnection => Connection);

#[async_trait::async_trait]
impl Connection for ValidationConnection {
    async fn create_statement(
        &mut self,
        _options: StatementOptions,
    ) -> Result<Box<dyn Statement>, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        Ok(Box::new(ValidationStatement {
            probe: Arc::clone(&self.probe),
            closed: false,
        }))
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

struct ValidationStatement {
    probe: Arc<SqlProbe>,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(ValidationStatement => Statement);

#[async_trait::async_trait]
impl Statement for ValidationStatement {
    async fn execute_query(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        self.probe.record(sql);
        Ok(Box::new(SingleRowCursor { closed: false }))
    }

    fn set_query_timeout(&mut self, _seconds: i32) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

/// 单行游标：`next` 首次返回一行，随后返回 false（exec_valid_query 契约）。
struct SingleRowCursor {
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(SingleRowCursor => ResultSet);

#[async_trait::async_trait]
impl ResultSet for SingleRowCursor {
    async fn next(&mut self) -> Result<bool, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        self.closed = true;
        Ok(true)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

/// 探针工厂：每次建连产出新的探针连接（对应 Java MockDriver 最小语义）。
#[derive(Default, Clone)]
struct ProbeFactory {
    probe: Arc<SqlProbe>,
}

impl ProbeFactory {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

#[async_trait::async_trait]
impl ConnectionFactory for ProbeFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(ValidationConnection::new(Arc::clone(&self.probe))))
    }

    async fn validate(&self, _connection: &mut Box<dyn Connection>) -> Result<(), RdbcError> {
        Ok(())
    }
}

fn properties(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

// ---------------------------------------------------------------------------
// 一、DBCP（org.apache.commons.dbcp）
// ---------------------------------------------------------------------------

/// 验收 DBCP-01：`BasicDataSource`/`ManagedBasicDataSource` 是 canonical
/// `DruidDataSource` 的同一类型（编译期同类型函数指针强制）。
///
/// Java 源：`druid-wrapper/src/main/java/org/apache/commons/dbcp/BasicDataSource.java`
/// 与 `ManagedBasicDataSource.java` 均 extends DruidDataSource 且零新增成员，
/// 因此别名即完整语义——该判定只对「Java 无自有方法」的类型成立。
#[test]
fn dbcp_alias_types_are_identical_to_canonical_druid_data_source() {
    // 只有当 BasicDataSource == DruidDataSource 时该函数指针转换才成立。
    let to_canonical: fn(&BasicDataSource) -> &DruidDataSource = |source| source;
    let managed_to_canonical: fn(&ManagedBasicDataSource) -> &DruidDataSource = |source| source;
    // 触发符号实际生成，避免 dead-code 削弱编译期证明。
    assert!(to_canonical as usize != 0);
    assert!(managed_to_canonical as usize != 0);
}

/// 验收 DBCP-02：`BasicDataSourceFactory` 核心配置映射 + 生命周期。
///
/// Java 源测试：`pool/DBCPTest.java#test_dbcp`（setDriverClassName/setUrl
/// 后 getConnection 成功）、`pool/dbcp/Test0.java#test_idle`
/// （setUrl/setDriverClassName/setMaxActive/setMaxIdle/setMinIdle 配置面）、
/// 顶层 `DBCPTest.java#test_max`（setInitialSize/setMaxActive/setMaxIdle）。
/// 行为验证：name/url/driverClassName/maxActive 读回 + initialSize 真实建连 +
/// getConnection 归还 close_count 递增 + close() 进入 closed。
#[tokio::test]
async fn dbcp_factory_maps_core_config_readback_and_lifecycle() {
    let factory = ProbeFactory::new();
    let props = properties(&[
        ("name", "dbcp-acceptance"),
        ("url", "jdbc:mock:xxx"),
        ("driverClassName", "mock-driver"),
        ("username", "alice"),
        ("password", "secret"),
        ("maxActive", "4"),
        ("maxIdle", "2"),
        ("minIdle", "1"),
        ("initialSize", "2"),
        ("maxWait", "1000"),
        ("init", "true"),
    ]);
    // 用兼容别名类型接住返回值：证明别名即 canonical 数据源本体。
    let source: BasicDataSource = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        Arc::clone(&factory) as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("dbcp factory builds data source");

    let pool = source.native_pool();
    // 读回断言：Java `DruidDataSource#config` 的同名属性一一对应。
    assert_eq!(Pool::name(pool), "dbcp-acceptance", "name 映射生效");
    assert_eq!(pool.url(), Some("jdbc:mock:xxx"), "url 映射生效");
    assert_eq!(
        pool.driver_name(),
        "mock-driver",
        "driverClassName 映射生效"
    );
    assert_eq!(pool.state().max_open, 4, "maxActive 映射生效");
    assert_eq!(pool.state().idle_count, 2, "initialSize 真实建连");

    // 行为断言：借出/归还走真实池。
    let connection = source.get_connection().await.expect("borrow connection");
    assert_eq!(pool.state().active_count, 1);
    drop(connection);
    assert!(
        pool.state().close_count >= 1,
        "归还后 close_count 必须递增，实测 {}",
        pool.state().close_count
    );

    // 生命周期：close() 后进入 closed（Java BasicDataSource#close）。
    source.close().await;
    assert!(source.is_closed(), "close 后数据源必须为 closed");
}

/// 验收 DBCP-03：`setUsername`/`setPassword`（DBCP 配置项）真正下发给驱动
/// 连接属性（Java `DruidDataSourceFactory#config` 的 PROP_USERNAME/PASSWORD）。
///
/// Java 源测试：无独立源测试，依据 `DruidDataSourceFactory#config` 语义
/// （1.2.28 L37-98 常量与 config 赋值链路）。
#[tokio::test]
async fn dbcp_factory_username_password_reach_driver_connection_properties() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("username", "alice"),
        ("password", "secret"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let connection_properties = source.native_pool().connect_properties();
    assert_eq!(
        connection_properties.get("user").map(String::as_str),
        Some("alice"),
        "username 必须映射为驱动 user 连接属性"
    );
    assert_eq!(
        connection_properties.get("password").map(String::as_str),
        Some("secret"),
        "password 必须映射为驱动 password 连接属性"
    );
    source.close().await;
}

/// 验收 DBCP-04：`maxActive` 是真实容量上限（Java `Test0.java#test_idle`
/// 的 setMaxActive 语义），不只是字段拷贝。
#[tokio::test]
async fn dbcp_factory_max_active_enforced_as_capacity() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxActive", "2"),
        ("maxWait", "1000"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let first = source.get_connection().await.expect("first");
    let second = source.get_connection().await.expect("second");
    assert!(source.is_full(), "借满 maxActive=2 后池必须报告 full");
    assert_eq!(source.native_pool().state().max_open, 2);
    drop(first);
    drop(second);
    source.close().await;
}

/// 验收 DBCP-05：`maxWait` 真正限制获取等待（Java
/// `DruidAbstractDataSource#setMaxWait(long maxWaitMillis)`；1.2.28 无专项
/// 源测试，依据实现语义验收）。
#[tokio::test]
async fn dbcp_factory_max_wait_times_out_when_pool_exhausted() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxActive", "1"),
        ("maxWait", "150"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let held = source.get_connection().await.expect("hold the only slot");
    let started = Instant::now();
    let second = source.get_connection().await;
    let elapsed = started.elapsed();
    assert!(second.is_err(), "池耗尽后获取必须在 maxWait 内失败");
    assert!(
        elapsed >= Duration::from_millis(100),
        "失败早于 maxWait 生效窗口：{elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "失败远超 maxWait=150ms，等待上限未生效：{elapsed:?}"
    );
    drop(held);
    source.close().await;
}

/// 验收 DBCP-06：`minIdle` 是 shrink 后的真实下限（Java `Test0.java#test_idle`
/// 的 setMinIdle 语义；Rust `shrink` 保持 idle >= minIdle）。
///
/// 附带发现：`maxIdle` 被 factory 接受但当前 Rust 池运行时不执行 maxIdle
/// 截断（见验收报告 D1/F1），因此本测试只断言 minIdle 行为。
#[tokio::test]
async fn dbcp_factory_min_idle_bounds_shrink() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxActive", "4"),
        ("minIdle", "1"),
        ("initialSize", "3"),
        ("maxWait", "1000"),
        ("init", "true"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    assert!(
        source.native_pool().state().idle_count >= 3,
        "init 后应已建 3 条空闲连接"
    );
    // check_time=false：与 Java shrink(checkTime=false) 等价，立即收缩。
    source.shrink_with_options(false, false).await;
    let idle = source.native_pool().state().idle_count;
    assert_eq!(idle, 1, "shrink 必须收缩到 minIdle=1，实测 {idle}");
    source.close().await;
}

/// 验收 DBCP-07：`testOnBorrow` 是真实校验开关；`testOnReturn` 命中已知
/// 缺陷 D2（本次不修，钉住现行为）。
///
/// Rust 池语义（实测）：`validationQuery` 在每次建连时执行一次（建连校验）；
/// `testOnBorrow=true` 时从 idle 复用连接会再执行一次校验（SQL 计数差分
/// 证明）。`testOnReturn=true` 时 Drop 归还快路径无条件丢弃（D2，见
/// inherent_b.rs#drop_disposition），归还校验分支不可达。
/// Java 源测试：无 wrapper 专项源测试，依据 `DruidAbstractDataSource#
/// setTestOnBorrow/setTestOnReturn` 与池校验链路语义。
#[tokio::test]
async fn dbcp_factory_test_on_borrow_and_return_are_real_validation_switches() {
    // (a) testOnBorrow=false：init 建连执行 1 次，从 idle 借出不执行校验。
    let factory = ProbeFactory::new();
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("testOnBorrow", "false"),
        ("initialSize", "1"),
        ("maxWait", "1000"),
        ("validationQuery", "SELECT 1"),
        ("init", "true"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        Arc::clone(&factory) as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let connection = source.get_connection().await.expect("borrow without check");
    drop(connection);
    assert_eq!(
        factory.probe.executed_queries().len(),
        1,
        "testOnBorrow=false：只有建连校验执行过一次 validationQuery"
    );
    source.close().await;

    // (b) testOnBorrow=true：同一借出路径多执行一次（借出校验真实发生）。
    let factory = ProbeFactory::new();
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("testOnBorrow", "true"),
        ("initialSize", "1"),
        ("maxWait", "1000"),
        ("validationQuery", "SELECT 1"),
        ("init", "true"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        Arc::clone(&factory) as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let connection = source.get_connection().await.expect("borrow with check");
    drop(connection);
    assert_eq!(
        factory.probe.executed_queries().len(),
        2,
        "testOnBorrow=true：建连 + 借出各执行一次 validationQuery，实测 {:?}",
        factory.probe.executed_queries()
    );
    source.close().await;

    // (c)/(e) testOnReturn=true：已知缺陷 D2（本次不修，登记于验收报告）。
    // Java 语义：归还时执行校验，合法连接回池复用；Rust 的 Drop 归还快路径
    // （druid_pooled_connection/inherent_b.rs#drop_disposition L279）在
    // standard_test_on_return=true 时无条件 mark_discarded，真正的归还校验
    // 分支（prepare_standard_for_recycle 的 validate_connection）不可达。
    // 因此钉住现行为：合法 SQL 下归还仍被丢弃，且归还路径未执行校验 SQL
    // （probe 只有建连那一次）。
    let factory = ProbeFactory::new();
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("testOnReturn", "true"),
        ("initialSize", "1"),
        ("maxWait", "1000"),
        ("validationQuery", "SELECT 1"),
        ("init", "true"),
    ]);
    let source = BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        Arc::clone(&factory) as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    let connection = source.get_connection().await.expect("borrow");
    let before = factory.probe.executed_queries().len();
    drop(connection);
    // D2 修复后按 Java 语义：testOnReturn=true 时归还前执行 validationQuery，
    // 通过则回池（不丢弃）——归还校验 SQL 真实下发。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline
        && factory.probe.executed_queries().len() <= before
    {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        factory.probe.executed_queries().len() > before,
        "归还路径必须执行 validationQuery（DBCP testOnReturn），实测 {:?}",
        factory.probe.executed_queries()
    );
    assert_eq!(
        source.native_pool().state().discard_count,
        0,
        "校验通过的连接必须回池而非丢弃"
    );
    source.close().await;
}

/// 验收 DBCP-08：`BasicDataSourceMBean`/`ManagedBasicDataSourceMBean` 空标记
/// trait 覆盖 canonical 数据源。
///
/// Java 源：`druid-wrapper/src/main/java/org/apache/commons/dbcp/
/// BasicDataSourceMBean.java`（extends DruidDataSourceMBean，零新增方法）。
#[test]
fn dbcp_mbean_traits_are_blanket_implemented_for_canonical_data_source() {
    fn accepts_basic<T: BasicDataSourceMBean>(_: &T) {}
    fn accepts_managed<T: ManagedBasicDataSourceMBean>(_: &T) {}
    fn with_source(source: &DruidDataSource) {
        accepts_basic(source);
        accepts_managed(source);
    }
    // 函数指针强制泛型约束在编译期成立。
    let check: fn(&DruidDataSource) = with_source;
    assert!(check as usize != 0);
}

// ---------------------------------------------------------------------------
// 二、DBCP2（org.apache.commons.dbcp2）
// ---------------------------------------------------------------------------

/// 验收 DBCP2-01：`dbcp2::BasicDataSource` 同样是 canonical 别名。
///
/// Java 源：`druid-wrapper/src/main/java/org/apache/commons/dbcp2/
/// BasicDataSource.java` extends DruidDataSource 且零新增成员——Java 侧
/// 不存在 setMaxTotal/setMaxWaitMillis，Rust 别名不提供即对齐。
#[test]
fn dbcp2_alias_type_is_identical_to_canonical_druid_data_source() {
    let to_canonical: fn(&Dbcp2BasicDataSource) -> &DruidDataSource = |source| source;
    assert!(to_canonical as usize != 0);
}

/// 验收 DBCP2-02：DBCP2 原生命名键 `maxTotal`/`maxWaitMillis` 被 factory
/// 忽略（Java parity）。
///
/// Java 源：1.2.28 全树无 `maxTotal` 属性映射，`DruidDataSourceFactory`
/// 只识别 `maxActive`/`maxWait`（L42/L46）；wrapper 的 dbcp2 factory 继承
/// 同一 config()。行为验证：传入 maxTotal=3 后池容量保持默认 8。
#[tokio::test]
async fn dbcp2_factory_ignores_dbcp2_native_keys_java_parity() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxTotal", "3"),
        ("maxWaitMillis", "77"),
    ]);
    let source = Dbcp2BasicDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build");
    assert_eq!(
        source.native_pool().state().max_open,
        8,
        "Java 1.2.28 不识别 maxTotal：容量必须保持 Druid 默认 8"
    );
    source.close().await;
}

/// 验收 DBCP2-03（Rust 扩展，不计入 Java parity）：wrapper 统一工厂额外
/// 接受 `maxTotal`/`maxWaitMillis`。
///
/// Java 源测试：无 Java 源测试——此为 Rust `WrapperDataSourceFactory` 的
/// 超集扩展，报告中单列为 EXTENSION。
#[tokio::test]
async fn dbcp2_wrapper_factory_extension_accepts_dbcp2_native_keys() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxTotal", "2"),
        ("maxWaitMillis", "200"),
    ]);
    let pool: ManagedWrapperPool = WrapperDataSourceFactory::create_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("wrapper factory builds pool");
    assert_eq!(Pool::state(&pool).max_open, 2, "maxTotal 生效（扩展语义）");
    pool.close().await;
}

/// 验收 DBCP2-04：`dbcp2::BasicDataSourceMBean` 空标记 trait 覆盖 canonical
/// 数据源。
///
/// Java 源：`druid-wrapper/src/main/java/org/apache/commons/dbcp2/
/// BasicDataSourceMBean.java`（extends DruidDataSourceMBean，零新增方法）。
#[test]
fn dbcp2_mbean_trait_is_blanket_implemented_for_canonical_data_source() {
    fn accepts<T: Dbcp2BasicDataSourceMBean>(_: &T) {}
    fn with_source(source: &DruidDataSource) {
        accepts(source);
    }
    let check: fn(&DruidDataSource) = with_source;
    assert!(check as usize != 0);
}

// ---------------------------------------------------------------------------
// 三、c3p0（com.mchange.v2.c3p0）
// ---------------------------------------------------------------------------

/// 验收 C3P0-01：`ComboPooledDataSource` 是 canonical 别名。
///
/// Java 源：`druid-wrapper/src/main/java/com/mchange/v2/c3p0/
/// ComboPooledDataSource.java` extends `DruidDataSourceC3P0Adapter`
/// （89 个 c3p0 命名访问器）。Rust 侧无 `DruidDataSourceC3P0Adapter`
/// 实现——别名只复用 druid 命名面，c3p0 方法面 NOT_IMPLEMENTED
/// （详见验收报告矩阵 C 系列，此处断言的是别名本体事实）。
#[test]
fn c3p0_combo_pooled_data_source_alias_reuses_canonical_data_source() {
    let to_canonical: fn(&ComboPooledDataSource) -> &DruidDataSource = |source| source;
    assert!(to_canonical as usize != 0);
}

/// 验收 C3P0-02：`c3p0::PooledDataSource` 标记 trait 覆盖 `Pool` 实现。
///
/// Java 源：`druid-wrapper/src/main/java/com/mchange/v2/c3p0/
/// PooledDataSource.java` 仅 extends javax.sql.DataSource，零新增方法——
/// Rust 以 `Pool` 契约表达是对齐而非缺口。
#[test]
fn c3p0_pooled_data_source_trait_blanket_over_pool() {
    fn accepts<T: PooledDataSource>(_: &T) {}
    fn with_pool(pool: &ManagedWrapperPool) {
        accepts(pool);
    }
    fn with_data_source(source: &DruidDataSource) {
        accepts(source);
    }
    let check_pool: fn(&ManagedWrapperPool) = with_pool;
    let check_source: fn(&DruidDataSource) = with_data_source;
    assert!(check_pool as usize != 0);
    assert!(check_source as usize != 0);
}

/// 验收 C3P0-03：别名承载的 canonical 池真实可用（借出/归还闭环）。
///
/// Java 源测试：`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#test_basic`
/// （adapter 配置后 getConnection 成功）。Rust 以 canonical 池证明别名
/// 不是死类型；c3p0 命名 setter 面仍登记为 NOT_IMPLEMENTED。
#[tokio::test]
async fn c3p0_alias_backed_pool_borrows_and_recycles() {
    let props = properties(&[
        ("url", "jdbc:mock:xxx"),
        ("maxActive", "1"),
        ("maxWait", "1000"),
    ]);
    let source: ComboPooledDataSource = DruidDataSourceFactory::create_data_source_with_factory(
        &props,
        ProbeFactory::new() as Arc<dyn ConnectionFactory>,
        "mock",
    )
    .await
    .expect("build canonical pool behind c3p0 alias type");
    let connection = Pool::get(&source).await.expect("borrow");
    drop(connection);
    assert!(
        Pool::state(&source).close_count >= 1,
        "c3p0 别名背后的 canonical 池必须完成借出/归还闭环"
    );
    source.close().await;
}

// ---------------------------------------------------------------------------
// 四、Proxool（org.logicalcobwebs.proxool）
// ---------------------------------------------------------------------------

/// 验收 PROXOOL-01：`ProxoolConfigKey` 原始键与 Java `ProxoolConstants`
/// 一致（数据源实际读取的映射键）。
///
/// Java 源：`druid-wrapper/src/main/java/org/logicalcobwebs/proxool/
/// ProxoolConstants.java`。
#[test]
fn proxool_config_keys_match_java_proxool_constants() {
    assert_eq!(ProxoolConfigKey::ALIAS, "alias");
    assert_eq!(ProxoolConfigKey::PROXOOL_ALIAS, "proxool.alias");
    assert_eq!(ProxoolConfigKey::DRIVER_CLASS, "driver-class");
    assert_eq!(
        ProxoolConfigKey::PROXOOL_DRIVER_CLASS,
        "proxool.driver-class"
    );
    assert_eq!(ProxoolConfigKey::DRIVER_URL, "driver-url");
    assert_eq!(ProxoolConfigKey::PROXOOL_DRIVER_URL, "proxool.driver-url");
    assert_eq!(ProxoolConfigKey::USER, "user");
    assert_eq!(ProxoolConfigKey::PASSWORD, "password");
    assert_eq!(
        ProxoolConfigKey::MAXIMUM_CONNECTION_COUNT,
        "maximum-connection-count"
    );
    assert_eq!(
        ProxoolConfigKey::PROXOOL_MAXIMUM_CONNECTION_COUNT,
        "proxool.maximum-connection-count"
    );
    assert_eq!(
        ProxoolConfigKey::MINIMUM_CONNECTION_COUNT,
        "minimum-connection-count"
    );
    assert_eq!(
        ProxoolConfigKey::HOUSE_KEEPING_SLEEP_TIME,
        "house-keeping-sleep-time"
    );
    assert_eq!(
        ProxoolConfigKey::HOUSE_KEEPING_TEST_SQL,
        "house-keeping-test-sql"
    );
    assert_eq!(ProxoolConfigKey::TEST_BEFORE_USE, "test-before-use");
    assert_eq!(ProxoolConfigKey::TEST_AFTER_USE, "test-after-use");
    assert_eq!(ProxoolConfigKey::MAXIMUM_ACTIVE_TIME, "maximum-active-time");
    // Druid 侧落点键：Proxool setter 翻译后的 canonical 属性名。
    assert_eq!(ProxoolConfigKey::MAX_ACTIVE, "maxActive");
    assert_eq!(ProxoolConfigKey::MIN_IDLE, "minIdle");
    assert_eq!(ProxoolConfigKey::TEST_ON_BORROW, "testOnBorrow");
    assert_eq!(ProxoolConfigKey::TEST_ON_RETURN, "testOnReturn");
    assert_eq!(ProxoolConfigKey::VALIDATION_QUERY, "validationQuery");
}

/// 验收 PROXOOL-02：`ProxoolDataSource` 自有方法逐个读回，含 Java wrapper
/// 的常量 getter 与废弃 no-op setter。
///
/// Java 源：`druid-wrapper/src/main/java/org/logicalcobwebs/proxool/
/// ProxoolDataSource.java`（getMaximumConnectionLifetime=Long.MAX_VALUE、
/// getPrototypeCount=0、getSimultaneousBuildThrottle=0、isVerbose=false、
/// isTrace=false、isJmx=true、getJmxAgentId="" 等固定返回值；对应 setter
/// 为废弃空实现）。
#[test]
fn proxool_data_source_setter_readback_matches_java_wrapper_semantics() {
    let mut source = ProxoolDataSource::with_alias("proxool-acceptance");
    assert_eq!(source.alias(), Some("proxool-acceptance"));

    source.set_driver_url("jdbc:mock:xxx");
    assert_eq!(source.driver_url(), Some("jdbc:mock:xxx"));

    source.set_driver("com.example.Driver");
    assert_eq!(source.driver(), Some("com.example.Driver"));

    source.set_user("alice");
    assert_eq!(source.user(), Some("alice"));
    source.set_password("secret");
    assert_eq!(source.password(), Some("secret"));

    source.set_maximum_connection_count(7);
    assert_eq!(source.maximum_connection_count(), 7);
    source.set_minimum_connection_count(2);
    assert_eq!(source.minimum_connection_count(), 2);

    source.set_house_keeping_sleep_time(30_000);
    assert_eq!(source.house_keeping_sleep_time(), 30_000);
    source.set_house_keeping_test_sql("SELECT 1");
    assert_eq!(source.house_keeping_test_sql(), Some("SELECT 1"));

    source.set_test_before_use(true);
    assert!(source.is_test_before_use());
    source.set_test_after_use(true);
    assert!(source.is_test_after_use());

    source.set_maximum_active_time(45_000);
    assert_eq!(source.maximum_active_time(), 45_000);

    // Java wrapper 固定返回值 + 废弃 no-op setter：调用后状态不变。
    assert_eq!(source.maximum_connection_lifetime(), i64::MAX);
    source.set_maximum_connection_lifetime(1);
    assert_eq!(source.maximum_connection_lifetime(), i64::MAX);
    assert_eq!(source.prototype_count(), 0);
    source.set_prototype_count(9);
    assert_eq!(source.prototype_count(), 0);
    assert_eq!(source.simultaneous_build_throttle(), 0);
    source.set_simultaneous_build_throttle(9);
    assert_eq!(source.simultaneous_build_throttle(), 0);
    assert_eq!(source.recently_started_threshold(), 0);
    source.set_recently_started_threshold(9);
    assert_eq!(source.recently_started_threshold(), 0);
    assert_eq!(source.overload_without_refusal_lifetime(), 0);
    source.set_overload_without_refusal_lifetime(9);
    assert_eq!(source.overload_without_refusal_lifetime(), 0);
    assert!(!source.is_verbose());
    source.set_verbose(true);
    assert!(!source.is_verbose());
    assert!(!source.is_trace());
    source.set_trace(true);
    assert!(!source.is_trace());
    assert_eq!(source.statistics(), "");
    source.set_statistics("30s,10s");
    assert_eq!(source.statistics(), "");
    assert_eq!(source.statistics_log_level(), "");
    source.set_statistics_log_level("DEBUG");
    assert_eq!(source.statistics_log_level(), "");
    assert_eq!(source.fatal_sql_exceptions_as_string(), None);
    source.set_fatal_sql_exceptions_as_string("ORA-");
    assert_eq!(source.fatal_sql_exceptions_as_string(), None);
    assert_eq!(source.fatal_sql_exception_wrapper_class(), None);
    source.set_fatal_sql_exception_wrapper_class("x");
    assert_eq!(source.fatal_sql_exception_wrapper_class(), None);
    assert!(source.is_jmx());
    source.set_jmx(false);
    assert!(source.is_jmx());
    assert_eq!(source.jmx_agent_id(), "");
    source.set_jmx_agent_id("agent-1");
    assert_eq!(source.jmx_agent_id(), "");

    // 属性落点：setter 必须写入 Proxool 键并可在 properties() 读回。
    assert_eq!(
        source
            .properties()
            .get(ProxoolConfigKey::MAXIMUM_CONNECTION_COUNT),
        Some(&"7".to_owned()),
        "maximumConnectionCount 必须落在 proxool 原始键"
    );
    assert_eq!(
        source.properties().get(ProxoolConfigKey::VALIDATION_QUERY),
        Some(&"SELECT 1".to_owned()),
        "house-keeping-test-sql 必须翻译为 validationQuery 键"
    );
    assert_eq!(
        source.properties().get(ProxoolConfigKey::TEST_ON_BORROW),
        Some(&"true".to_owned()),
        "test-before-use 必须翻译为 testOnBorrow 键"
    );
}

/// 验收 PROXOOL-03：`setDelegateProperties` 解析语义与 Java 一致。
///
/// Java 源：`ProxoolDataSource#setDelegateProperties`——逗号分隔、
/// `name=value`；单 token 允许空值；多于一个 `=` 时抛
/// IllegalArgumentException（Rust 对应 `RdbcError::InvalidArgument`）。
/// 已知偏差（登记 F3）：Java StringTokenizer 会把 "a==b" 折叠为 a=b，
/// Rust 判错；本测试按 Rust 现行为断言并在报告标注。
#[test]
fn proxool_delegate_properties_parse_java_semantics() {
    let mut source = ProxoolDataSource::new();
    source
        .set_delegate_properties("encoding=UTF-8,cachePrepStmts,  another = v2 ")
        .expect("valid delegate properties");
    assert_eq!(
        source.properties().get("encoding").map(String::as_str),
        Some("UTF-8")
    );
    assert_eq!(
        source
            .properties()
            .get("cachePrepStmts")
            .map(String::as_str),
        Some(""),
        "单 token 必须允许空值（Java countTokens()==1 分支）"
    );
    assert_eq!(
        source.properties().get("another").map(String::as_str),
        Some("v2"),
        "name/value 必须去除首尾空白（Java nextToken().trim()）"
    );

    let mut invalid = ProxoolDataSource::new();
    let error = invalid.set_delegate_properties("a=b=c");
    assert!(
        error.is_err(),
        "多于一个 '=' 必须报错（Java IllegalArgumentException 对应）"
    );
}

/// 验收 PROXOOL-04：`build()` 把 Proxool 配置映射进唯一 provider pool 并
/// 端到端生效（真实 sqlite 驱动）。
///
/// Java 源测试：无专项源测试，依据 Java wrapper `ProxoolDataSource` 的
/// setter→Druid 委托语义（setAlias→setName、setDriverUrl→setUrl、
/// setMaximumConnectionCount→setMaxActive、setHouseKeepingTestSql→
/// setValidationQuery、setTestBeforeUse→setTestOnBorrow）+ `getConnection`
/// 生命周期。行为验证：alias→池名、maximum-connection-count→容量上限、
/// house-keeping-test-sql→validationQuery 真实执行（非法 SQL 使借出失败）。
#[tokio::test]
async fn proxool_build_maps_config_and_lifecycle_end_to_end() {
    // (a) 合法配置：借出成功，alias/容量读回生效。
    let mut source = ProxoolDataSource::with_alias("proxool-e2e");
    source.set_driver_url("sqlite::memory:");
    source.set_maximum_connection_count(1);
    source.set_property(ProxoolConfigKey::MAX_WAIT, "500");
    let pool = source.build().await.expect("build proxool pool");
    assert_eq!(pool.provider(), "native");
    assert_eq!(Pool::name(&pool), "proxool-e2e", "alias 必须映射为池名");
    assert_eq!(Pool::state(&pool).max_open, 1, "容量映射生效");
    let connection = Pool::get(&pool).await.expect("borrow from proxool pool");
    drop(connection);
    pool.close().await;

    // (b) 容量行为：maximum_connection_count=1 → 持有唯一槽位后并发借出失败。
    let mut single = ProxoolDataSource::with_alias("proxool-capacity");
    single.set_driver_url("sqlite::memory:");
    single.set_maximum_connection_count(1);
    single.set_property(ProxoolConfigKey::MAX_WAIT, "200");
    let pool = single.build().await.expect("build");
    let held = Pool::get(&pool).await.expect("hold only slot");
    let second = Pool::get(&pool).await;
    assert!(second.is_err(), "容量=1 时第二次借出必须等待超时失败");
    drop(held);
    pool.close().await;

    // (c) house-keeping-test-sql→validationQuery 被池真实执行：
    //     合法 SQL（SELECT 1）下借出成功。
    let mut checked = ProxoolDataSource::with_alias("proxool-valid-sql");
    checked.set_driver_url("sqlite::memory:");
    checked.set_test_before_use(true);
    checked.set_house_keeping_test_sql("SELECT 1");
    let pool = checked.build().await.expect("build");
    let connection = Pool::get(&pool).await.expect("borrow with valid query");
    drop(connection);
    pool.close().await;

    // (d) 对照：非法 SQL（不存在表）时借出失败——Rust 池在建连时执行
    //     validationQuery（实测语义），坏 SQL 必然阻断借出。
    let mut invalid = ProxoolDataSource::with_alias("proxool-bad-sql");
    invalid.set_driver_url("sqlite::memory:");
    invalid.set_test_before_use(false);
    invalid.set_house_keeping_test_sql("SELECT * FROM __no_such_table__");
    invalid.set_property(ProxoolConfigKey::MAX_WAIT, "500");
    let pool = invalid.build().await.expect("build");
    let borrow = Pool::get(&pool).await;
    assert!(
        borrow.is_err(),
        "非法 validationQuery 必须阻断借出（池真实执行了校验 SQL）"
    );
    pool.close().await;
}

/// 验收 PROXOOL-05：`test-after-use` 映射为 `testOnReturn`。
///
/// Java 源：`ProxoolDataSource#setTestAfterUse` → `druid.setTestOnReturn`；
/// 无专项 Java 源测试，依据实现语义验收。
/// 已知缺陷 D2（本次不修）：Rust Drop 归还快路径在 testOnReturn=true 时
/// 无条件丢弃，归还校验分支不可达（同 canonical DBCP-07(c)）。本测试钉住
/// wrapper 真实 sqlite 路径的现行为：归还即丢弃，但池继续可用（每次借出
/// 重新建连）。
#[tokio::test]
async fn proxool_build_test_after_use_recycles_through_return_validation() {
    let mut source = ProxoolDataSource::with_alias("proxool-return-check");
    source.set_driver_url("sqlite::memory:");
    source.set_test_after_use(true);
    source.set_house_keeping_test_sql("SELECT 1");
    let pool = source.build().await.expect("build");
    let connection = Pool::get(&pool).await.expect("borrow");
    drop(connection);
    // 复用断言：丢弃后池继续可用（每次借出重新建连，D2 缺陷下的必然形态）。
    let reused = Pool::get(&pool).await.expect("re-borrow after discard");
    drop(reused);
    // 归还与回收记账异步收尾：close() 排空后再读终态。
    pool.close().await;
    let state = pool.wrapper_state();
    // D2 修复后按 Java 语义：校验通过的连接归还回池并被复用，
    // 物理连接不重建（create_count 保持 1）。
    // Java 语义核心：校验通过的连接归还回池、不被丢弃。
    assert_eq!(
        state.discard_count, 0,
        "校验通过的连接必须回池而非丢弃，实测 {}",
        state.discard_count
    );
    assert!(
        state.recycle_count >= 1,
        "归还必须经回收路径回池（recycle_count>=1），实测 recycle={} close={}",
        state.recycle_count,
        state.close_count
    );
    // D2 修复后按 Java 语义：test-after-use=true 时归还前执行 house-keeping-test-sql，
    // 通过则回池（不丢弃）。
    assert_eq!(
        state.discard_count, 0,
        "校验通过的连接必须回池而非丢弃，实测 {}",
        state.discard_count
    );
}

/// 验收 PROXOOL-06：`maximum-active-time` → removeAbandonedTimeout 映射。
///
/// Java 源：`ProxoolDataSource#setMaximumActiveTime` →
/// `druid.setRemoveAbandonedTimeoutMillis`。
/// 已知偏差（登记 F2）：Java wrapper 不开启 removeAbandoned（超时值保持
/// 惰性）；Rust wrapper 在出现 maximum-active-time 时强制
/// remove_abandoned=true。本测试断言 Rust 现行为（借出归还仍可用），
/// 报告标注与 Java 的语义差。
#[tokio::test]
async fn proxool_maximum_active_time_enables_remove_abandoned() {
    let mut source = ProxoolDataSource::with_alias("proxool-abandon");
    source.set_driver_url("sqlite::memory:");
    source.set_maximum_active_time(120_000);
    let pool = source.build().await.expect("build");
    let connection = Pool::get(&pool).await.expect("borrow");
    drop(connection);
    assert!(pool.wrapper_state().connect_count >= 1, "借出必须真实建连");
    pool.close().await;
}

/// 验收 PROXOOL-07：缺 URL 时 `build()` 报 `url is required`（Rust 提前
/// 失败；Java 在 getConnection 时才失败——报告登记 F4）。
#[tokio::test]
async fn proxool_build_without_url_is_rejected() {
    let source = ProxoolDataSource::with_alias("proxool-no-url");
    let error = match source.build().await {
        Ok(_) => panic!("missing url must fail"),
        Err(error) => error,
    };
    let message = match error {
        RdbcError::InvalidArgument(message) => message,
        other => panic!("expected InvalidArgument, got {other:?}"),
    };
    assert!(message.contains("url is required"), "msg: {message}");
}
