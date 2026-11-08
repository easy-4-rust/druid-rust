//! JDBC 数据源 SPI adapter 层验收：以生产 `DruidDataSource` + native pool +
//! Toasty SQLite 为 adapter，逐条驱动 CPDS/XADS/监听器/PreparedStatement 的
//! canonical 入口并断言真实行为。
//!
//! 覆盖账本 `java8-method-evidence.tsv` 中 capability=PARTIAL 且
//! adapter=UNASSESSED 的 CPDS 7 行、XADataSource 7 行、
//! ConnectionEventListener 1 行、StatementEventListener 2 行、
//! PreparedStatement#isClosed 1 行的 adapter 层证据。

use druid::pool::{DruidDataSource, DruidPool};
use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    CommonDataSource, ConnectionEvent, ConnectionEventListener, ConnectionPoolDataSource,
    PooledConnection, PooledConnectionEventRegistry, PooledConnectionSource, RdbcLogWriter,
    StatementEvent, StatementEventListener, StatementSource, XaDataSource,
};
use druid_rdbc::error::{RdbcError, RdbcErrorKind, SqlException};
use druid_rdbc::statement::{Statement, StatementOptions};
use druid_rdbc::types::{Row, Value};
use druid_wrapper::toasty::ToastyConnectionFactory;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 构建挂在真实 Toasty SQLite 内存库上的生产数据源（池状态机真实运行）。
async fn make_data_source(name: &str) -> DruidDataSource {
    let factory = ToastyConnectionFactory::new("sqlite::memory:")
        .await
        .expect("toasty factory");
    let pool = DruidPool::builder()
        .name(name)
        .driver_name("toasty-sqlite")
        .login_timeout(3)
        .factory(Arc::new(factory))
        .build()
        .await
        .expect("build pool");
    DruidDataSource::from_pool(pool)
}

/// 进程内诊断接收器；捕获写入字节供断言。
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .expect("capture lock")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_writer() -> (RdbcLogWriter, Arc<Mutex<Vec<u8>>>) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let writer: RdbcLogWriter = Arc::new(parking_lot::Mutex::new(Box::new(Capture(Arc::clone(
        &output,
    )))));
    (writer, output)
}

/// canonical 连接事件监听器探针；记录来源句柄地址与异常保留情况。
#[derive(Default)]
struct SpyConnectionListener {
    closed_source_addrs: Mutex<Vec<usize>>,
    error_events: Mutex<Vec<(usize, bool, String)>>,
}

impl ConnectionEventListener for SpyConnectionListener {
    fn connection_closed(&self, event: &ConnectionEvent) {
        self.closed_source_addrs
            .lock()
            .expect("closed lock")
            .push(Arc::as_ptr(event.source()) as usize);
    }

    fn connection_error_occurred(&self, event: &ConnectionEvent) {
        let exception = event.sql_exception().map_or_else(String::new, |exception| {
            exception.sql_state().unwrap_or_default().to_owned()
        });
        self.error_events.lock().expect("error lock").push((
            Arc::as_ptr(event.source()) as usize,
            !exception.is_empty(),
            exception,
        ));
    }
}

/// canonical 语句事件监听器探针；记录来源与语句句柄地址。
#[derive(Default)]
struct SpyStatementListener {
    closed_events: Mutex<Vec<(usize, usize)>>,
    error_events: Mutex<Vec<(usize, bool, String)>>,
}

impl StatementEventListener for SpyStatementListener {
    fn statement_closed(&self, event: &StatementEvent) {
        let statement_addr = event
            .statement()
            .map_or(0, |statement| Arc::as_ptr(statement) as usize);
        self.closed_events
            .lock()
            .expect("closed lock")
            .push((Arc::as_ptr(event.source()) as usize, statement_addr));
    }

    fn statement_error_occurred(&self, event: &StatementEvent) {
        let exception = event.sql_exception().map_or_else(String::new, |exception| {
            exception.sql_state().unwrap_or_default().to_owned()
        });
        self.error_events.lock().expect("error lock").push((
            Arc::as_ptr(event.source()) as usize,
            !exception.is_empty(),
            exception,
        ));
    }
}

fn sql_state_of(error: &RdbcError) -> Option<String> {
    error
        .sql_exception()
        .and_then(|exception| exception.sql_state())
        .map(str::to_owned)
}

fn expect_feature_not_supported(error: RdbcError, what: &str) {
    assert_eq!(
        sql_state_of(&error).as_deref(),
        Some("0A000"),
        "{what} reports SQLState 0A000"
    );
    assert_eq!(
        error.kind(),
        RdbcErrorKind::SqlFeatureNotSupported,
        "{what} reports SQLFeatureNotSupported kind"
    );
}

/// CPDS 共享配置 5 入口经 `Box<dyn ConnectionPoolDataSource>` 真实驱动生产
/// DruidDataSource：日志读写回环 + 诊断真实落盘、父命名空间、login timeout 读
/// 返回池配置值、写回精确报告构建后不可变。
#[tokio::test]
async fn cpds_config_entries_drive_production_druid_data_source() {
    let source = make_data_source("cpds-config-spi").await;
    let mut ds: Box<dyn ConnectionPoolDataSource> = Box::new(source);
    let common: &dyn CommonDataSource = ds.as_ref();

    // getLogWriter 初始为空，setLogWriter 后按同一 Arc 身份读回。
    assert!(common.get_log_writer().is_none(), "log writer starts empty");
    let (writer, output) = capture_writer();
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    let stored = common.get_log_writer().expect("log writer configured");
    assert!(
        Arc::ptr_eq(&stored, &writer),
        "same writer identity round-trips"
    );

    // getParentLogger 返回 Druid 生产命名空间。
    assert_eq!(
        common.get_parent_logger().expect("parent logger"),
        "druid.pool",
        "production Druid parent logger namespace"
    );

    // getLoginTimeout 读回池构建期配置的 3 秒。
    let timeout = common
        .try_login_timeout()
        .expect("read login timeout")
        .expect("configured login timeout");
    assert_eq!(
        timeout,
        Duration::from_secs(3),
        "pool login timeout surfaces"
    );

    // setLoginTimeout 构建后精确拒绝：UnsupportedOperation + 专属操作名。
    // （先结束不可变借用再取可变借用。）
    let common_mut = ds.as_mut() as &mut dyn CommonDataSource;
    let error = common_mut
        .set_login_timeout(Duration::from_secs(5))
        .expect_err("set_login_timeout is rejected after build");
    match &error {
        RdbcError::UnsupportedOperation { operation } => {
            assert_eq!(*operation, "set_login_timeout_after_build");
        }
        other => panic!("expected UnsupportedOperation, got {other:?}"),
    }
    drop(common_mut);

    // write_diagnostic 把安全分类真实写入已配置的接收器（非空输出）。
    let common: &dyn CommonDataSource = ds.as_ref();
    let probe_error = RdbcError::feature_not_supported("spi_probe");
    common
        .write_diagnostic("spi_probe", &probe_error)
        .expect("diagnostic write");
    let written = output.lock().expect("capture lock").clone();
    assert!(
        String::from_utf8_lossy(&written).contains("operation=spi_probe"),
        "diagnostic sink received real bytes: {}",
        String::from_utf8_lossy(&written)
    );
}

/// CPDS getPooledConnection 入口经生产池发放 owner，owner 再发放的逻辑连接
/// 对真实 SQLite 执行查询并取回真实数据。
#[tokio::test]
async fn cpds_pooled_connection_issues_working_logical_connection() {
    let source = make_data_source("cpds-pooled-spi").await;
    let ds: Box<dyn ConnectionPoolDataSource> = Box::new(source);

    let mut pooled = ds.pooled_connection().await.expect("pooled connection");
    let mut logical = pooled.connection().await.expect("logical connection");
    let rows: Vec<Row> = logical
        .fetch("SELECT 40+2", Vec::new())
        .await
        .expect("real query through pooled connection");
    assert_eq!(rows.len(), 1, "one row returned");
    assert_eq!(rows[0].get(0), Some(&Value::Int(42)), "SQLite computed 42");
}

/// CPDS 带凭据入口精确拒绝：SQLState 0A000（构建后凭据固定是 Druid 语义）。
#[tokio::test]
async fn cpds_pooled_connection_with_credentials_rejected_precisely() {
    let source = make_data_source("cpds-credentials-spi").await;
    let ds: Box<dyn ConnectionPoolDataSource> = Box::new(source);

    let Err(error) = ds
        .pooled_connection_with_credentials("spi-user", "spi-password")
        .await
    else {
        panic!("credentials overload must be rejected after build");
    };
    expect_feature_not_supported(error, "cpds credentials overload");
}

/// XADataSource 家族共享配置 5 入口经 `Box<dyn XaDataSource>` 真实驱动生产
/// DruidDataSource（supertrait upcast）：日志回环、父命名空间、login timeout
/// 读写边界与 CPDS 同一实现。
#[tokio::test]
async fn xa_family_config_entries_drive_production_druid_data_source() {
    let source = make_data_source("xa-config-spi").await;
    let mut xa: Box<dyn XaDataSource> = Box::new(source);
    let common: &dyn CommonDataSource = xa.as_ref();

    assert!(common.get_log_writer().is_none(), "log writer starts empty");
    let (writer, output) = capture_writer();
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    let stored = common.get_log_writer().expect("log writer configured");
    assert!(
        Arc::ptr_eq(&stored, &writer),
        "same writer identity round-trips"
    );

    assert_eq!(
        common.get_parent_logger().expect("parent logger"),
        "druid.pool",
        "production Druid parent logger namespace"
    );

    let timeout = common
        .try_login_timeout()
        .expect("read login timeout")
        .expect("configured login timeout");
    assert_eq!(
        timeout,
        Duration::from_secs(3),
        "pool login timeout surfaces"
    );

    let common_mut = xa.as_mut() as &mut dyn CommonDataSource;
    let error = common_mut
        .set_login_timeout(Duration::from_secs(5))
        .expect_err("set_login_timeout is rejected after build");
    match &error {
        RdbcError::UnsupportedOperation { operation } => {
            assert_eq!(*operation, "set_login_timeout_after_build");
        }
        other => panic!("expected UnsupportedOperation, got {other:?}"),
    }
    // 生产实现把拒绝原因写入已配置的诊断接收器（安全分类，不含敏感数据）。
    let bytes = output.lock().expect("capture lock").clone();
    let written = String::from_utf8_lossy(&bytes);
    assert!(
        written.contains("operation=set_login_timeout"),
        "diagnostic sink observed the rejected write: {written}"
    );
}

/// XA 两个获取入口精确报告不支持：SQLState 0A000 的 SQLFeatureNotSupported，
/// 声明的是能力边界（Druid pool 不是 XA 资源管理器），不是 XA 支持。
#[tokio::test]
async fn xa_connection_entries_report_precise_feature_not_supported() {
    let source = make_data_source("xa-acquire-spi").await;
    let xa: Box<dyn XaDataSource> = Box::new(source);

    let Err(error) = xa.xa_connection().await else {
        panic!("druid pool must not issue XA connections");
    };
    expect_feature_not_supported(error, "xa_connection");

    let Err(credential_error) = xa
        .xa_connection_with_credentials("spi-user", "spi-password")
        .await
    else {
        panic!("credentials XA overload must be rejected");
    };
    expect_feature_not_supported(credential_error, "xa_connection_with_credentials");
}

/// canonical ConnectionEventListener：owner 真实 close 触发 connection_closed，
/// 生产事件注册表 notify_connection_error 保留来源句柄身份与 SQL 异常。
#[tokio::test]
async fn canonical_connection_error_listener_receives_production_source() {
    let source = make_data_source("listener-connection-spi").await;
    let mut owner = source
        .get_pooled_connection_owner()
        .await
        .expect("pool owner");
    let spy = Arc::new(SpyConnectionListener::default());
    let listener: Arc<dyn ConnectionEventListener> =
        Arc::clone(&spy) as Arc<dyn ConnectionEventListener>;

    // 生产 owner 注册入口（对应 PooledConnection#addConnectionEventListener）。
    PooledConnection::add_connection_event_listener(&mut owner, Arc::clone(&listener))
        .expect("register listener");

    // 真实 lease 生命周期触发 connection_closed：借出逻辑连接再归还。
    let mut logical = PooledConnection::connection(&mut owner)
        .await
        .expect("issue logical connection");
    Connection::close(&mut *logical)
        .await
        .expect("close logical connection");
    let closed = spy.closed_source_addrs.lock().expect("closed lock").clone();
    assert_eq!(
        closed.len(),
        1,
        "connection_closed fired exactly once on logical close"
    );

    // owner 装箱为事件来源句柄；生产注册表派发错误事件并保留 Arc 身份。
    let source_handle: PooledConnectionSource = Arc::new(tokio::sync::Mutex::new(
        Box::new(owner) as Box<dyn PooledConnection>
    ));
    let registry = PooledConnectionEventRegistry::new();
    registry.add_connection_event_listener(listener);

    let exception = Arc::new(SqlException::new(
        8,
        Some("08006".to_owned()),
        Some("connection failure".to_owned()),
    ));
    let panicked = registry.notify_connection_error(Arc::clone(&source_handle), exception);
    assert_eq!(panicked, 0, "no listener panicked");

    let events = spy.error_events.lock().expect("error lock").clone();
    assert_eq!(events.len(), 1, "connection_error_occurred fired once");
    let (event_source_addr, has_exception, sql_state) = events[0].clone();
    assert_eq!(
        event_source_addr,
        Arc::as_ptr(&source_handle) as usize,
        "event preserves the original source Arc identity"
    );
    assert!(has_exception, "SQL exception is preserved on the event");
    assert_eq!(sql_state, "08006", "SQLState survives dispatch");
}

/// canonical StatementEventListener：真实 prepared statement 作为 StatementSource
/// 进入生产注册表，statement_closed/statement_error_occurred 保留来源与语句身份。
#[tokio::test]
async fn canonical_statement_event_listener_receives_real_statement() {
    let source = make_data_source("listener-statement-spi").await;
    let ds: Box<dyn ConnectionPoolDataSource> = Box::new(source);
    let mut pooled = ds.pooled_connection().await.expect("pooled connection");
    let mut logical = pooled.connection().await.expect("logical connection");
    let mut statement = logical
        .prepare_statement("SELECT 1", StatementOptions::default())
        .await
        .expect("real prepared statement");

    // 真实语句关闭后再发布事件，保证事件负载是已生产出来的语句句柄。
    Statement::close(statement.as_mut())
        .await
        .expect("close statement before publishing event");

    let source_handle: PooledConnectionSource = Arc::new(tokio::sync::Mutex::new(pooled));
    let statement_source: StatementSource = Arc::new(tokio::sync::Mutex::new(statement));
    let spy = Arc::new(SpyStatementListener::default());
    let listener: Arc<dyn StatementEventListener> =
        Arc::clone(&spy) as Arc<dyn StatementEventListener>;

    let registry = PooledConnectionEventRegistry::new();
    registry.add_statement_event_listener(listener);

    // statementClosed：真实语句句柄身份透传。
    let panicked =
        registry.notify_statement_closed(Arc::clone(&source_handle), Arc::clone(&statement_source));
    assert_eq!(panicked, 0, "no listener panicked");
    let closed = spy.closed_events.lock().expect("closed lock").clone();
    assert_eq!(closed.len(), 1, "statement_closed fired once");
    assert_eq!(
        closed[0].0,
        Arc::as_ptr(&source_handle) as usize,
        "source identity kept"
    );
    assert_eq!(
        closed[0].1,
        Arc::as_ptr(&statement_source) as usize,
        "statement identity kept"
    );

    // statementErrorOccurred：SQL 异常保留。
    let exception = Arc::new(SqlException::new(
        1064,
        Some("42000".to_owned()),
        Some("syntax error".to_owned()),
    ));
    let panicked = registry.notify_statement_error(source_handle, statement_source, exception);
    assert_eq!(panicked, 0, "no listener panicked");
    let errors = spy.error_events.lock().expect("error lock").clone();
    assert_eq!(errors.len(), 1, "statement_error_occurred fired once");
    assert!(errors[0].1, "SQL exception preserved");
    assert_eq!(errors[0].2, "42000", "SQLState survives dispatch");
}

/// PreparedStatement#isClosed 经生产 DruidPooledPreparedStatement adapter 真实
/// 追踪 close 生命周期：关闭前 false、关闭后 true、重复 close 幂等仍 true。
#[tokio::test]
async fn pooled_prepared_statement_is_closed_tracks_close_idempotently() {
    let source = make_data_source("ps-is-closed-spi").await;
    let ds: Box<dyn ConnectionPoolDataSource> = Box::new(source);
    let mut pooled = ds.pooled_connection().await.expect("pooled connection");
    let mut logical = pooled.connection().await.expect("logical connection");
    let mut statement = logical
        .prepare_statement("SELECT 1", StatementOptions::default())
        .await
        .expect("prepared statement");

    assert!(
        !Statement::is_closed(statement.as_ref()).expect("is_closed before close"),
        "prepared statement starts open"
    );
    Statement::close(statement.as_mut()).await.expect("close");
    assert!(
        Statement::is_closed(statement.as_ref()).expect("is_closed after close"),
        "prepared statement reports closed"
    );
    // 重复 close 幂等（Java PreparedStatement#close 合同）。
    Statement::close(statement.as_mut())
        .await
        .expect("second close idempotent");
    assert!(
        Statement::is_closed(statement.as_ref()).expect("is_closed stays observable"),
        "is_closed remains true after repeated close"
    );
}
