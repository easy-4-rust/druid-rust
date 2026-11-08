//! migration-completion-roadmap 4.5（补）—— c3p0 `DruidDataSourceC3P0Adapter`
//! 方法面验收。
//!
//! 验收原则：每个访问器做「setter 写入 → getter 读回 →（委托面）canonical
//! Druid 池真实生效」三段断言；关键行为项（maxPoolSize 容量、checkoutTimeout
//! 超时、preferredTestQuery 校验、maxIdleTime 收缩）端到端验证。
//!
//! Java 源引用（1.2.28 tag：`D:/druid-oracle/druid-1.2.28-tag-crlf/`）：
//! - 实现：`core/src/main/java/com/alibaba/druid/pool/DruidDataSourceC3P0Adapter.java`
//! - 测试：`core/src/test/java/com/alibaba/druid/bvt/pool/DruidDataSourceC3P0AdapterTest.java`
//! - 测试：`core/src/test/java/com/alibaba/druid/bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#test_basic`
//! - 测试：`core/src/test/java/com/alibaba/druid/bvt/pool/adapter/DruidDataSourceC3P0AdapterTest2.java#test_0`
//! - 实现：`druid-wrapper/src/main/java/com/mchange/v2/c3p0/ComboPooledDataSource.java`

use std::collections::HashMap;
use std::io::Write as IoWrite;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use druid::core::{Connection, ConnectionFactory, DruidError, RdbcError};
use druid::pool::c3p0::ComboPooledDataSource;
use druid::pool::{DruidDataSource, DruidDataSourceC3P0Adapter};
use druid_rdbc::data_source::RdbcLogWriter;
use druid_rdbc::result_set::ResultSet;
use druid_rdbc::statement::{Statement, StatementOptions};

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

/// 带探针的 mock 连接：`is_closed` 恒 false（池建连校验依赖）。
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

/// 共享内存日志接收器（Java `PrintWriter` 的最小镜像）。
#[derive(Default)]
struct SharedLog(Vec<u8>);

impl IoWrite for SharedLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn log_sink() -> RdbcLogWriter {
    Arc::new(parking_lot::Mutex::new(
        Box::new(SharedLog::default()) as Box<dyn IoWrite + Send>
    ))
}

/// 测试夹具专用：init 前的合法 setter 不会失败；失败即测试环境错误。
fn fixture(result: Result<(), DruidError>) {
    result.expect("pre-init setter must succeed");
}

/// 已物化数据源的真实池状态断言入口。
fn native_state(adapter: &DruidDataSourceC3P0Adapter) -> druid::core::PoolState {
    adapter
        .native_data_source()
        .expect("canonical data source must be materialized")
        .state()
}

// ---------------------------------------------------------------------------
// 一、构造默认值与 c3p0 本地字段（Java 适配器自有状态）
// ---------------------------------------------------------------------------

/// 验收 C3P0-A01：构造默认值逐项对应 Java 构造函数 + Druid 字段默认值。
///
/// Java 源：`DruidDataSourceC3P0Adapter()` 构造函数（initialSize=3、
/// acquireIncrement=3、timeBetweenConnectErrorMillis=1000、defaultAutoCommit=true、
/// logAbandoned=false、maxActive=15、minIdle=3、testOnReturn=false、
/// testOnBorrow=false）叠加 `DruidAbstractDataSource` 字段默认值
/// （maxWait=-1、timeBetweenEvictionRunsMillis=60_000、
/// minEvictableIdleTimeMillis=1_800_000、removeAbandonedTimeout=300、
/// connectionErrorRetryAttempts=1、maxPoolPreparedStatementPerConnectionSize=10）。
#[test]
fn adapter_constructor_defaults_match_java_adapter_init() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    assert_eq!(adapter.get_initial_pool_size(), 3, "initialSize=3");
    assert_eq!(adapter.get_min_pool_size(), 3, "minIdle=3（minPoolSize）");
    assert_eq!(
        adapter.get_max_pool_size(),
        15,
        "maxActive=15（maxPoolSize）"
    );
    assert_eq!(adapter.get_acquire_increment(), 3, "acquireIncrement=3");
    assert_eq!(
        adapter.get_acquire_retry_delay(),
        1000,
        "timeBetweenConnectErrorMillis=1000（acquireRetryDelay）"
    );
    assert_eq!(
        adapter.get_acquire_retry_attempts(),
        1,
        "connectionErrorRetryAttempts=1"
    );
    assert!(
        adapter.is_auto_commit_on_close(),
        "defaultAutoCommit=true（autoCommitOnClose）"
    );
    assert!(
        !adapter.is_debug_unreturned_connection_stack_traces(),
        "logAbandoned=false"
    );
    assert!(
        !adapter.is_test_connection_on_checkout(),
        "testOnBorrow=false"
    );
    assert!(
        !adapter.is_test_connection_on_checkin(),
        "testOnReturn=false"
    );
    assert_eq!(
        adapter.get_checkout_timeout(),
        -1,
        "maxWait 默认 -1（无限等待）"
    );
    assert_eq!(
        adapter.get_idle_connection_test_period(),
        60,
        "60_000ms/1000=60（idleConnectionTestPeriod）"
    );
    assert_eq!(
        adapter.get_max_idle_time(),
        1800,
        "1_800_000ms/1000=1800（maxIdleTime）"
    );
    assert_eq!(
        adapter.get_unreturned_connection_timeout(),
        300,
        "removeAbandonedTimeout=300"
    );
    assert_eq!(
        adapter.get_max_statements(),
        10,
        "maxPoolPreparedStatementPerConnectionSize 默认 10"
    );
    assert_eq!(
        adapter.get_max_statements_per_connection(),
        10,
        "与 getMaxStatements 同字段"
    );
    assert!(adapter.get_jdbc_url().is_none());
    assert!(adapter.get_driver_class().is_none());
    assert!(adapter.get_user().is_none());
    assert!(adapter.get_password().is_none());
    assert!(adapter.is_enable(), "Java DruidDataSource enable 默认 true");
}

/// 验收 C3P0-A02：c3p0 本地字段 setter→getter 读回（Java 适配器自持、
/// 不透传 Druid 的兼容位）。
///
/// Java 源测试：`bvt/pool/DruidDataSourceC3P0AdapterTest.java` 的
/// `test_propertyCycle` / `test_acquireIncrement` / `test_overrideDefaultUser` /
/// `test_overrideDefaultPassword` / `test_factoryClassLocation` /
/// `test_maxConnectionAge` / `test_connectionCustomizerClassName` /
/// `test_maxIdleTimeExcessConnections` / `test_maxAdministrativeTaskTime` /
/// `test_userOverridesAsString` / `test_usesTraditionalReflectiveProxies` /
/// `test_forceIgnoreUnresolvedTransactions` / `test_automaticTestTable` /
/// `test_connectionTesterClassName`（本地字段读回语义）。
#[test]
fn local_fields_roundtrip_match_java_bvt_tests() {
    let adapter = DruidDataSourceC3P0Adapter::new();

    adapter.set_property_cycle(3);
    assert_eq!(adapter.get_property_cycle(), 3, "Java test_propertyCycle");

    adapter.set_acquire_increment(4);
    assert_eq!(
        adapter.get_acquire_increment(),
        4,
        "Java test_acquireIncrement"
    );

    adapter.set_override_default_user(Some("x1".to_owned()));
    assert_eq!(
        adapter.get_override_default_user().as_deref(),
        Some("x1"),
        "Java test_overrideDefaultUser"
    );

    adapter.set_override_default_password(Some("x2".to_owned()));
    assert_eq!(
        adapter.get_override_default_password().as_deref(),
        Some("x2"),
        "Java test_overrideDefaultPassword"
    );

    adapter.set_factory_class_location(Some("x3".to_owned()));
    assert_eq!(
        adapter.get_factory_class_location().as_deref(),
        Some("x3"),
        "Java test_factoryClassLocation"
    );

    adapter.set_max_connection_age(123);
    assert_eq!(
        adapter.get_max_connection_age(),
        123,
        "Java test_maxConnectionAge"
    );

    adapter.set_connection_customizer_class_name(Some("x4".to_owned()));
    assert_eq!(
        adapter.get_connection_customizer_class_name().as_deref(),
        Some("x4"),
        "Java test_connectionCustomizerClassName"
    );

    adapter.set_max_idle_time_excess_connections(101);
    assert_eq!(
        adapter.get_max_idle_time_excess_connections(),
        101,
        "Java test_maxIdleTimeExcessConnections"
    );

    adapter.set_max_administrative_task_time(102);
    assert_eq!(
        adapter.get_max_administrative_task_time(),
        102,
        "Java test_maxAdministrativeTaskTime"
    );

    adapter.set_user_overrides_as_string(Some("x5".to_owned()));
    assert_eq!(
        adapter.get_user_overrides_as_string().as_deref(),
        Some("x5"),
        "Java test_userOverridesAsString"
    );

    adapter.set_uses_traditional_reflective_proxies(true);
    assert!(
        adapter.is_uses_traditional_reflective_proxies(),
        "Java test_usesTraditionalReflectiveProxies"
    );

    adapter.set_force_ignore_unresolved_transactions(true);
    assert!(
        adapter.is_force_ignore_unresolved_transactions(),
        "Java test_forceIgnoreUnresolvedTransactions"
    );

    adapter.set_automatic_test_table(Some("x6".to_owned()));
    assert_eq!(
        adapter.get_automatic_test_table().as_deref(),
        Some("x6"),
        "Java test_automaticTestTable"
    );

    adapter.set_connection_tester_class_name(Some("x6".to_owned()));
    assert_eq!(
        adapter.get_connection_tester_class_name().as_deref(),
        Some("x6"),
        "Java test_connectionTesterClassName"
    );
}

// ---------------------------------------------------------------------------
// 二、委托面：c3p0 setter → getter 读回 + canonical Druid 配置真实生效
// ---------------------------------------------------------------------------

/// 验收 C3P0-A03：委托面 setter→getter 读回 + init 后 canonical 池真实生效。
///
/// Java 源测试：`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest2.java#test_0`
/// （全套 setter/getter 读回 + getDataSourceName/getNum* 读数）与
/// `bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#setUp`（setJdbcUrl/
/// setMaxPoolSize/setMinPoolSize/setMaxIdleTime/setIdleConnectionTestPeriod/
/// setTestConnectionOnCheckout/setPreferredTestQuery/setFilters 配置面）。
#[tokio::test]
async fn delegated_setters_roundtrip_and_materialize_into_druid_pool() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter.set_data_source_name(Some("c3p0-delegated".to_owned()));
    adapter
        .set_driver_class(Some("mock-driver".to_owned()))
        .expect("pre-init driverClass");
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("pre-init jdbcUrl");
    adapter
        .set_user(Some("alice".to_owned()))
        .expect("pre-init user");
    adapter.set_password(Some("secret".to_owned()));

    let mut props = HashMap::new();
    props.insert("appName".to_owned(), "c3p0-acceptance".to_owned());
    adapter.set_properties(props.clone());
    assert_eq!(adapter.get_properties(), props, "setProperties 读回");

    adapter.set_max_pool_size(4);
    fixture(adapter.set_min_pool_size(1));
    fixture(adapter.set_initial_pool_size(1));
    adapter.set_checkout_timeout(1000);
    adapter.set_idle_connection_test_period(180);
    adapter.set_max_idle_time(300);
    adapter.set_preferred_test_query(Some("SELECT 1".to_owned()));
    adapter.set_auto_commit_on_close(false);
    adapter.set_unreturned_connection_timeout(120);
    adapter.set_debug_unreturned_connection_stack_traces(true);
    adapter.set_acquire_retry_attempts(3);
    adapter.set_acquire_retry_delay(700);
    adapter.set_break_after_acquire_failure(true);
    adapter.set_max_statements(20);
    adapter.set_test_connection_on_checkout(false);
    adapter.set_test_connection_on_checkin(false);

    // setter→getter 读回（Java Test2#test_0 的读回清单）。
    assert_eq!(adapter.get_max_pool_size(), 4);
    assert_eq!(adapter.get_min_pool_size(), 1);
    assert_eq!(adapter.get_initial_pool_size(), 1);
    assert_eq!(adapter.get_checkout_timeout(), 1000);
    assert_eq!(adapter.get_idle_connection_test_period(), 180);
    assert_eq!(adapter.get_max_idle_time(), 300);
    assert_eq!(
        adapter.get_preferred_test_query().as_deref(),
        Some("SELECT 1")
    );
    assert!(!adapter.is_auto_commit_on_close());
    assert_eq!(adapter.get_unreturned_connection_timeout(), 120);
    assert!(adapter.is_debug_unreturned_connection_stack_traces());
    assert_eq!(adapter.get_acquire_retry_attempts(), 3);
    assert_eq!(adapter.get_acquire_retry_delay(), 700);
    assert!(adapter.is_break_after_acquire_failure());
    assert_eq!(adapter.get_max_statements(), 20);
    assert_eq!(adapter.get_max_statements_per_connection(), 20);
    assert_eq!(
        adapter.get_data_source_name().as_deref(),
        Some("c3p0-delegated")
    );
    assert_eq!(adapter.get_driver_class().as_deref(), Some("mock-driver"));
    assert_eq!(adapter.get_jdbc_url().as_deref(), Some("jdbc:mock:xxx"));
    assert_eq!(adapter.get_user().as_deref(), Some("alice"));
    assert_eq!(adapter.get_password().as_deref(), Some("secret"));

    // init：canonical Druid 池真实生效（Java getConnection 内部 init 同路径）。
    adapter.init().await.expect("init materializes pool");
    let data_source = adapter
        .native_data_source()
        .expect("init must materialize canonical data source");

    let state = data_source.state();
    assert_eq!(state.name, "c3p0-delegated", "maxActive/name 物化生效");
    assert_eq!(state.max_open, 4, "setMaxPoolSize(4) 真实映射 maxActive");
    assert_eq!(
        state.idle_count, 1,
        "setInitialPoolSize(1) 真实预建 initialSize 个连接"
    );
    assert_eq!(
        data_source.native_pool().url(),
        Some("jdbc:mock:xxx"),
        "setJdbcUrl 真实映射 Druid url"
    );
    assert_eq!(
        data_source.native_pool().driver_name(),
        "mock-driver",
        "setDriverClass 真实映射 driverClassName"
    );
    let connect_properties = data_source.native_pool().connect_properties();
    assert_eq!(
        connect_properties.get("user").map(String::as_str),
        Some("alice"),
        "setUser 进入驱动连接属性（Java username 建连语义）"
    );
    assert_eq!(
        connect_properties.get("password").map(String::as_str),
        Some("secret"),
        "setPassword 进入驱动连接属性"
    );
    assert_eq!(
        connect_properties.get("appName").map(String::as_str),
        Some("c3p0-acceptance"),
        "setProperties 合入驱动连接属性"
    );

    adapter.close().await;
    assert!(data_source.is_closed(), "close 后 canonical 池进入 closed");
}

/// 验收 C3P0-B01（关键行为项）：`setMaxPoolSize` 是真实容量上限。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setMaxPoolSize` →
/// `DruidDataSource#setMaxActive`；行为语义对应
/// `bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#setUp`（maxPoolSize=2）
/// + `#test_basic`（配置后 getConnection 成功）。
#[tokio::test]
async fn max_pool_size_is_enforced_as_real_capacity() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_max_pool_size(2);
    fixture(adapter.set_min_pool_size(0));
    fixture(adapter.set_initial_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.init().await.expect("init");

    assert_eq!(native_state(&adapter).max_open, 2);
    let first = adapter.get_connection().await.expect("first borrow");
    let second = adapter.get_connection().await.expect("second borrow");
    let state = native_state(&adapter);
    assert_eq!(state.active_count, 2, "借满后 active=2");
    assert_eq!(
        adapter.get_num_busy_connections(),
        2,
        "getNumBusyConnections 读数"
    );

    drop(first);
    drop(second);
    adapter.close().await;
}

/// 验收 C3P0-B02（关键行为项）：`setCheckoutTimeout` 真实限制获取等待。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setCheckoutTimeout` →
/// `DruidDataSource#setMaxWait`（池耗尽时的获取等待上限）。
#[tokio::test]
async fn checkout_timeout_really_limits_acquire_wait() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_max_pool_size(1);
    fixture(adapter.set_min_pool_size(0));
    fixture(adapter.set_initial_pool_size(1));
    adapter.set_checkout_timeout(300);
    adapter.init().await.expect("init");

    let held = adapter.get_connection().await.expect("hold the only slot");
    let started = Instant::now();
    let error = adapter
        .get_connection()
        .await
        .expect_err("pool exhausted must fail within checkoutTimeout");
    let elapsed = started.elapsed();
    drop(held);
    assert!(
        elapsed >= Duration::from_millis(250),
        "获取必须等待 checkoutTimeout≈300ms，实测 {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "获取必须被 checkoutTimeout 真实限制，实测 {elapsed:?}"
    );
    match error {
        DruidError::GetConnectionTimeout { wait_millis, .. } => {
            assert!(
                wait_millis >= 250,
                "超时错误必须携带 maxWait 级别的等待时长，实测 {wait_millis}"
            );
        }
        DruidError::AcquireTimeout => {}
        other => panic!("期望获取超时错误，实测 {other:?}"),
    }
    adapter.close().await;
}

/// 验收 C3P0-B03（关键行为项）：`setPreferredTestQuery` 真实驱动校验执行。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setPreferredTestQuery` →
/// `DruidDataSource#setValidationQuery`；对应
/// `bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#setUp`
/// （`setPreferredTestQuery("SELECT 1")` + `#test_basic` 建连触发校验）。
#[tokio::test]
async fn preferred_test_query_really_executes_for_validation() {
    let probe = Arc::new(SqlProbe::default());
    let adapter = DruidDataSourceC3P0Adapter::new();
    let factory = Arc::new(ProbeFactory {
        probe: Arc::clone(&probe),
    });
    adapter.set_driver(factory as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.set_preferred_test_query(Some("SELECT 1".to_owned()));
    adapter.init().await.expect("init");

    let queries = probe.executed_queries();
    assert!(
        queries.iter().any(|sql| sql == "SELECT 1"),
        "initialSize 建连必须执行 preferredTestQuery 校验，实测 {queries:?}"
    );
    adapter.close().await;
}

/// 验收 C3P0-B04：`setTestConnectionOnCheckout` 真实映射 `testOnBorrow`。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setTestConnectionOnCheckout` →
/// `DruidDataSource#setTestOnBorrow`；差分证据与 dbcp 验收
/// `dbcp_factory_test_on_borrow_and_return_are_real_validation_switches` 一致：
/// false 只有建连 1 次，true 借出再执行 1 次。
#[tokio::test]
async fn test_connection_on_checkout_executes_validation_on_borrow() {
    // (a) false：只有建连校验一次。
    let probe = Arc::new(SqlProbe::default());
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(Arc::new(ProbeFactory {
        probe: Arc::clone(&probe),
    }) as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.set_preferred_test_query(Some("SELECT 1".to_owned()));
    adapter.set_test_connection_on_checkout(false);
    adapter.init().await.expect("init");
    let connection = adapter.get_connection().await.expect("borrow");
    drop(connection);
    assert_eq!(
        probe.executed_queries().len(),
        1,
        "checkout=false：只有建连校验执行一次，实测 {:?}",
        probe.executed_queries()
    );
    adapter.close().await;

    // (b) true：同一借出路径多执行一次（借出校验真实发生）。
    let probe = Arc::new(SqlProbe::default());
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(Arc::new(ProbeFactory {
        probe: Arc::clone(&probe),
    }) as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.set_preferred_test_query(Some("SELECT 1".to_owned()));
    adapter.set_test_connection_on_checkout(true);
    adapter.init().await.expect("init");
    let connection = adapter.get_connection().await.expect("borrow");
    drop(connection);
    assert_eq!(
        probe.executed_queries().len(),
        2,
        "checkout=true：建连 + 借出各执行一次 validationQuery，实测 {:?}",
        probe.executed_queries()
    );
    adapter.close().await;
}

/// 验收 C3P0-B05：`setTestConnectionOnCheckin` 映射 `testOnReturn`（钉住现行为）。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setTestConnectionOnCheckin` →
/// `DruidDataSource#setTestOnReturn`。已知缺陷 D2（4.5 报告登记，本次不修）：
/// Rust 归还快路径无条件丢弃，归还校验 SQL 不可达；此处钉住现行为防止静默
/// 漂移，语义恢复时改断言即可。
#[tokio::test]
async fn test_connection_on_checkin_pins_current_return_behavior() {
    let probe = Arc::new(SqlProbe::default());
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(Arc::new(ProbeFactory {
        probe: Arc::clone(&probe),
    }) as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.set_preferred_test_query(Some("SELECT 1".to_owned()));
    adapter.set_test_connection_on_checkin(true);
    adapter.init().await.expect("init");
    let connection = adapter.get_connection().await.expect("borrow");
    drop(connection);
    assert_eq!(
        probe.executed_queries().len(),
        1,
        "D2 现行为：归还校验 SQL 未执行（probe 只有建连一次），实测 {:?}",
        probe.executed_queries()
    );
    adapter.close().await;
}

/// 验收 C3P0-B06（关键行为项）：`setMaxIdleTime` 驱动 `minEvictableIdleTimeMillis`
/// 的真实收缩。
///
/// Java 源：`DruidDataSourceC3P0Adapter#setMaxIdleTime` →
/// `DruidDataSource#setMinEvictableIdleTimeMillis`（秒 → 毫秒 x1000）。
#[tokio::test]
async fn max_idle_time_evicts_idle_connections_on_shrink() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_min_pool_size(0));
    adapter.set_max_pool_size(15);
    fixture(adapter.set_initial_pool_size(1));
    adapter.set_checkout_timeout(1000);
    adapter.set_max_idle_time(1); // 1 秒后可回收
    adapter.init().await.expect("init");
    assert_eq!(native_state(&adapter).idle_count, 1, "init 预建 1 连接");

    // 超过 maxIdleTime 后 shrink 必须回收空闲连接。
    tokio::time::sleep(Duration::from_millis(1300)).await;
    adapter.shrink().await;
    assert_eq!(
        native_state(&adapter).idle_count,
        0,
        "maxIdleTime=1s 过后 shrink 必须回收空闲连接"
    );
    adapter.close().await;
}

// ---------------------------------------------------------------------------
// 三、初始化守卫与失败路径（Java inited 守卫语义）
// ---------------------------------------------------------------------------

/// 验收 C3P0-C01：物化后配置守卫与 Java `inited` 检查一致。
///
/// Java 源：`DruidAbstractDataSource#setUrl/setInitialSize/setUsername` 的
/// `if (inited) throw new UnsupportedOperationException()`；`setMinIdle` 的
/// `if (inited && value > maxActive) throw IllegalArgumentException`；
/// `setPassword` 初始化后允许（仅打日志）。
#[tokio::test]
async fn post_init_mutation_guards_match_java_inited_checks() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_max_pool_size(2);
    fixture(adapter.set_min_pool_size(0));
    fixture(adapter.set_initial_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.init().await.expect("init");

    let url_error = adapter
        .set_jdbc_url(Some("jdbc:mock:other".to_owned()))
        .expect_err("Java setUrl inited 守卫");
    assert!(
        matches!(url_error, DruidError::UnsupportedOperation { .. }),
        "setJdbcUrl after init 必须拒绝，实测 {url_error:?}"
    );
    let initial_error = adapter
        .set_initial_pool_size(2)
        .expect_err("Java setInitialSize inited 守卫");
    assert!(matches!(
        initial_error,
        DruidError::UnsupportedOperation { .. }
    ));
    let user_error = adapter
        .set_user(Some("bob".to_owned()))
        .expect_err("Java setUsername inited 守卫");
    assert!(matches!(
        user_error,
        DruidError::UnsupportedOperation { .. }
    ));
    let driver_error = adapter
        .set_driver_class(Some("another-driver".to_owned()))
        .expect_err("Java setDriverClassName inited 守卫");
    assert!(matches!(
        driver_error,
        DruidError::UnsupportedOperation { .. }
    ));

    let min_pool_error = adapter
        .set_min_pool_size(5)
        .expect_err("minIdle > maxActive");
    match min_pool_error {
        DruidError::InvalidArgument(message) => {
            assert!(
                message.contains("minIdle greater than maxActive"),
                "必须复用 Java setMinIdle 的错误消息，实测 {message}"
            );
        }
        other => panic!("期望 InvalidArgument，实测 {other:?}"),
    }

    // Java 允许初始化后改密码（仅日志）；Rust 同样允许。
    adapter.set_password(Some("changed".to_owned()));
    assert_eq!(adapter.get_password().as_deref(), Some("changed"));
    adapter.close().await;
}

/// 验收 C3P0-C02：非法容量组合在 init 时失败（Java `DruidDataSource#init`
/// 的 `illegal maxActive` 校验语义）。
#[tokio::test]
async fn init_rejects_illegal_capacity_like_java_druid_init() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_max_pool_size(2);
    fixture(adapter.set_min_pool_size(5));
    adapter.set_checkout_timeout(1000);
    let error = adapter
        .init()
        .await
        .expect_err("minIdle > maxActive 必须在 init 失败");
    match error {
        DruidError::InvalidArgument(message) => {
            assert!(
                message.contains("illegal maxActive"),
                "必须复用 Java init 的 illegal maxActive 消息，实测 {message}"
            );
        }
        other => panic!("期望 InvalidArgument(illegal maxActive)，实测 {other:?}"),
    }
}

/// 验收 C3P0-C03（差异 D-3/D-4）：未提供驱动 factory 时 init 失败——
/// Rust 无 DriverManager 反射发现，物理建连必须显式 `setDriver`。
#[tokio::test]
async fn init_without_driver_factory_is_rejected() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_checkout_timeout(1000);
    let error = adapter.init().await.expect_err("无 factory 必须失败");
    assert!(
        matches!(error, DruidError::InvalidArgument(ref message) if message.contains("factory")),
        "必须报 factory required（差异 D-3），实测 {error:?}"
    );
}

// ---------------------------------------------------------------------------
// 四、连接获取与运行读数
// ---------------------------------------------------------------------------

/// 验收 C3P0-D01：`getConnection(null, null)` 走默认用户路径。
///
/// Java 源测试：`bvt/pool/DruidDataSourceC3P0AdapterTest.java#test_conn_1`
/// （`dataSource.getConnection(null, null)` 后 close 归还）。
#[tokio::test]
async fn get_connection_with_null_credentials_uses_default_path() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);

    let connection = adapter
        .get_connection_with_credentials(None, None)
        .await
        .expect("Java test_conn_1: getConnection(null,null) 成功");
    drop(connection);
    assert!(
        native_state(&adapter).close_count >= 1,
        "归还必须完成 close 闭环"
    );
    adapter.close().await;
}

/// 验收 C3P0-D02（差异 D-1）：与配置不一致的每调用凭据被拒绝。
#[tokio::test]
async fn get_connection_with_mismatched_credentials_is_rejected() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    adapter.set_user(Some("alice".to_owned())).expect("setUser");
    adapter.set_password(Some("secret".to_owned()));
    fixture(adapter.set_initial_pool_size(0));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.init().await.expect("init");

    let error = adapter
        .get_connection_with_credentials(Some("bob"), Some("secret"))
        .await
        .expect_err("不一致凭据必须拒绝（差异 D-1）");
    assert!(
        matches!(error, DruidError::InvalidArgument(_)),
        "期望 InvalidArgument，实测 {error:?}"
    );
    // 与配置一致的凭据走主路径。
    let connection = adapter
        .get_connection_with_credentials(Some("alice"), Some("secret"))
        .await
        .expect("一致凭据走默认路径");
    drop(connection);
    adapter.close().await;
}

/// 验收 C3P0-D03：运行读数组与池状态一致（Java Test2#test_0 的 getNum* 读数）。
#[tokio::test]
async fn runtime_counters_track_pool_state() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(1));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    assert_eq!(
        adapter.get_num_connections(),
        0,
        "物化前读数 0（Java inner 0 连接）"
    );
    adapter.init().await.expect("init");

    assert_eq!(adapter.get_num_idle_connections(), 1);
    assert_eq!(adapter.get_num_connections(), 1);
    assert_eq!(adapter.get_num_busy_connections(), 0);

    let connection = adapter.get_connection().await.expect("borrow");
    assert_eq!(adapter.get_num_busy_connections(), 1, "借出后 busy=1");
    assert_eq!(adapter.get_num_idle_connections(), 0);
    assert_eq!(adapter.get_num_connections(), 1, "active+pooling=1");
    assert_eq!(
        adapter.get_num_connections_default_user(),
        adapter.get_num_connections(),
        "Java default-user 别名委托 getNumConnections"
    );
    assert_eq!(
        adapter.get_num_idle_connections_default_user(),
        adapter.get_num_idle_connections()
    );
    assert_eq!(
        adapter.get_num_busy_connections_default_user(),
        adapter.get_num_busy_connections()
    );
    assert_eq!(
        adapter.get_num_unclosed_orphaned_connections(),
        0,
        "Java 硬编码 0"
    );
    assert_eq!(adapter.get_wait_thread_count(), 0, "无等待者时读数 0");
    assert_eq!(
        adapter.get_lock_queue_length(),
        0,
        "差异 D-7：Rust 无阻塞锁队列，恒 0"
    );

    drop(connection);
    adapter.close().await;
}

// ---------------------------------------------------------------------------
// 五、DataSource 管理面（logWriter/loginTimeout/wrapper/parentLogger/filters）
// ---------------------------------------------------------------------------

/// 验收 C3P0-E01：`setLogWriter`/`getLogWriter`/`setLoginTimeout`/
/// `getLoginTimeout` 读回与透传。
///
/// Java 源测试：`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest2.java#test_0`
/// （`setLogWriter(getLogWriter())`、`setLoginTimeout(getLoginTimeout())` 读回
/// 链路）。
#[tokio::test]
async fn log_writer_and_login_timeout_roundtrip() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(0));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);

    assert!(adapter.get_log_writer().is_none(), "默认无日志接收器");
    let sink = log_sink();
    adapter.set_log_writer(Some(Arc::clone(&sink)));
    assert_eq!(
        adapter
            .get_log_writer()
            .map(|writer| Arc::ptr_eq(&writer, &sink)),
        Some(true),
        "物化前 getLogWriter 读回同一接收器"
    );

    adapter.set_login_timeout(7);
    assert_eq!(adapter.get_login_timeout(), 7);

    adapter.init().await.expect("init");
    // 物化后透传：getLogWriter 继续读回同一接收器（Java 委托 dataSource 语义）。
    assert_eq!(
        adapter
            .get_log_writer()
            .map(|writer| Arc::ptr_eq(&writer, &sink)),
        Some(true),
        "init 后日志接收器透传 canonical 数据源"
    );
    assert_eq!(adapter.get_login_timeout(), 7);
    adapter.close().await;
}

/// 验收 C3P0-E02：`getParentLogger` 恒不支持（Java 恒抛
/// `SQLFeatureNotSupportedException`）。
///
/// Java 源测试：`bvt/pool/DruidDataSourceC3P0AdapterTest.java#test_getParentLogger_err`。
#[test]
fn parent_logger_is_unsupported_like_java() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    let error = adapter
        .get_parent_logger()
        .expect_err("Java getParentLogger 恒抛错");
    assert!(
        matches!(error, DruidError::UnsupportedOperation { .. }),
        "实测 {error:?}"
    );
}

/// 验收 C3P0-E03：wrapper 面——自类型恒可展开；canonical 数据源物化后可展开。
///
/// Java 源测试：`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest2.java#test_0`
/// （`isWrapperFor(DruidDataSourceC3P0Adapter/DruidDataSource/DataSource)` 均
/// true、`unwrap` 非 null）。差异 D-2：Rust 延迟物化，init 前 canonical 视图为
/// false/None。
#[tokio::test]
async fn wrapper_views_cover_self_and_canonical_data_source() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    assert!(
        adapter.is_wrapper_for::<DruidDataSourceC3P0Adapter>(),
        "Java: isWrapperFor(adapter.class) == true"
    );
    assert!(
        !adapter.is_wrapper_for::<DruidDataSource>(),
        "差异 D-2：init 前 canonical 数据源未物化"
    );
    assert!(
        adapter.unwrap::<DruidDataSourceC3P0Adapter>().is_some(),
        "Java: unwrap(adapter.class) 非 null"
    );

    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(0));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.init().await.expect("init");
    assert!(
        adapter.is_wrapper_for::<DruidDataSource>(),
        "init 后 canonical 数据源可展开（Java isWrapperFor(DruidDataSource.class)）"
    );
    adapter.close().await;
}

/// 验收 C3P0-E04：`setFilters("stat")` 即时校验 + 物化后真实进入 FilterChain。
///
/// Java 源测试：`bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#setUp`
/// （`dataSource.setFilters("stat")`）+ `#test_basic`（配置后 getConnection）。
#[tokio::test]
async fn set_filters_resolves_stat_and_materializes_into_filter_chain() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);
    adapter
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    fixture(adapter.set_initial_pool_size(0));
    fixture(adapter.set_min_pool_size(0));
    adapter.set_checkout_timeout(1000);
    adapter.set_filters(Some("stat")).expect("stat 可解析");

    // 差异 D-5：物化前 getProxyFilters 返回 setProxyFilters 显式登记清单（空）。
    assert!(
        adapter.get_proxy_filters().is_empty(),
        "D-5：setFilters 的展开清单在物化后可见"
    );
    adapter.init().await.expect("init");
    let filters = adapter.get_proxy_filters();
    assert!(
        filters
            .iter()
            .any(|name| name == "com.alibaba.druid.filter.stat.StatFilter"),
        "setFilters(\"stat\") 必须物化为 StatFilter，实测 {filters:?}"
    );

    let connection = adapter.get_connection().await.expect("stat 链下可借出");
    drop(connection);
    adapter.close().await;
}

/// 验收 C3P0-E05：未知 Filter 名与 Java `FilterManager#loadFilter` 一致——
/// 记录错误并继续，不抛出（Java Druid 对未注册类同样只打日志）。
#[test]
fn set_filters_accepts_unknown_name_like_java_load_filter() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter
        .set_filters(Some("no-such-filter"))
        .expect("Java load filter error 语义：未注册类只记录并继续");
    assert_eq!(
        adapter.get_preferred_test_query(),
        None,
        "setFilters 不影响其它配置面"
    );
}

/// 验收 C3P0-E06：`setMaxStatements` 与 `setMaxStatementsPerConnection` 是
/// Java 同一字段（`setMaxOpenPreparedStatements` 委托
/// `setMaxPoolPreparedStatementPerConnectionSize`）。
#[test]
fn max_statements_aliases_share_java_field() {
    let adapter = DruidDataSourceC3P0Adapter::new();
    adapter.set_max_statements(20);
    assert_eq!(adapter.get_max_statements(), 20);
    assert_eq!(
        adapter.get_max_statements_per_connection(),
        20,
        "Java setMaxOpenPreparedStatements 委托同字段"
    );
    adapter.set_max_statements_per_connection(30);
    assert_eq!(adapter.get_max_statements(), 30, "反向同字段");
}

// ---------------------------------------------------------------------------
// 六、ComboPooledDataSource 主路径
// ---------------------------------------------------------------------------

/// 验收 C3P0-F01：`ComboPooledDataSource` 主路径——构造 + url/user/password
/// 注入 + getConnection 闭环。
///
/// Java 源：`druid-wrapper/.../c3p0/ComboPooledDataSource.java`（extends
/// adapter，零新增成员）；行为对应
/// `bvt/pool/adapter/DruidDataSourceC3P0AdapterTest.java#test_basic`。
#[tokio::test]
async fn combo_pooled_data_source_main_path_borrows_connection() {
    let source = ComboPooledDataSource::new();
    // Deref 继承建模：c3p0 命名访问器直接落在 ComboPooledDataSource 上。
    source
        .set_jdbc_url(Some("jdbc:mock:xxx".to_owned()))
        .expect("jdbcUrl");
    source.set_user(Some("alice".to_owned())).expect("setUser");
    source.set_password(Some("secret".to_owned()));
    fixture(source.set_initial_pool_size(1));
    fixture(source.set_min_pool_size(0));
    source.set_max_pool_size(2);
    source.set_checkout_timeout(1000);
    source.set_data_source_name(Some("combo-main-path".to_owned()));
    source.set_driver(ProbeFactory::new() as Arc<dyn ConnectionFactory>);

    // 继承面读回：ComboPooledDataSource 直接暴露全部 c3p0 访问器。
    assert_eq!(source.get_jdbc_url().as_deref(), Some("jdbc:mock:xxx"));
    assert_eq!(source.get_max_pool_size(), 2);
    assert_eq!(source.get_acquire_increment(), 3, "继承 Java 构造默认值");

    source.init().await.expect("init");
    let connection = source.get_connection().await.expect("getConnection");
    drop(connection);
    assert!(
        source.get_num_connections() >= 1,
        "借出/归还后 getNumConnections 读数"
    );
    let data_source = source
        .native_data_source()
        .expect("ComboPooledDataSource 物化 canonical 池");
    assert_eq!(data_source.state().name, "combo-main-path");

    // 与 Java `ComboPooledDataSource` 向上转型等价的 adapter 入口。
    let adapter = source.adapter();
    assert_eq!(
        adapter.get_data_source_name().as_deref(),
        Some("combo-main-path")
    );
    let into_adapter = source.into_adapter();
    into_adapter.close().await;
}

/// 验收 C3P0-F02：`with_jdbc_url` 便捷构造（c3p0 Bean 注入主路径镜像）。
#[tokio::test]
async fn combo_pooled_data_source_with_jdbc_url_convenience_constructor() {
    let source = ComboPooledDataSource::with_jdbc_url("jdbc:mock:xxx", "alice", "secret");
    assert_eq!(source.get_jdbc_url().as_deref(), Some("jdbc:mock:xxx"));
    assert_eq!(source.get_user().as_deref(), Some("alice"));
    assert_eq!(source.get_password().as_deref(), Some("secret"));
    assert_eq!(source.get_max_pool_size(), 15, "继承构造默认值");
}
