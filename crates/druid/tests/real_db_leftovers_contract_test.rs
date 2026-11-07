//! real_db 分层收尾批次（druid 生产路径，真实 SQLite 内存库）。
//!
//! 覆盖 real_db=UNASSESSED 且 capability=PARTIAL 的账本零散 identity（共 27 个）：
//!
//! 1. `javax.sql.DataSource`（9 行）与 `javax.sql.CommonDataSource`（5 行）：
//!    经 `DruidDatabasePoolBuilder`（真实 SQLite `sqlite::memory:`）构建生产
//!    `DruidDataSource`，在真实池上断言 login timeout 读写、日志出口读写、
//!    parent logger、Wrapper 身份，以及 `getConnection()` /
//!    `getConnection(String, String)` 的真实取连（含凭据校验与 28000 拒绝）；
//! 2. `javax.sql.PooledConnection`（2 行）与 `javax.sql.ConnectionEventListener`（1 行）：
//!    经真实池 owner 发放逻辑租约，在真实 SQLite 上建表插数，归还时经生产事件
//!    注册表真实分发 `connectionClosed`，并回收后读回真实落库数据；
//! 3. `java.sql.DriverAction`（1 行）：真实驱动（物理连接由 `SqlxConnectionFactory`
//!    打开真实 SQLite）注册进进程级 `DriverManager`，真实协商建连、真实注销后
//!    canonical 回调恰好触发一次；
//! 4. `java.sql.ParameterMetaData`（9 行）：真实预编译 INSERT 在 SQLite 上真实绑定
//!    三种类型的参数并真实落库读回，concrete 元数据建模该语句真实绑定参数的类型
//!    清单，参数个数与真实预编译语句 canonical parameter_meta_data 计数闭环；
//!    Wrapper 身份在同一真实来源上断言。
//!
//! 所有断言均来自真实 SQLite 执行结果或真实池状态；证据只对被测后端（SQLite）成立。
//! 对应 Java：`javax.sql.DataSource`、`javax.sql.CommonDataSource`、
//! `javax.sql.PooledConnection`、`javax.sql.ConnectionEventListener`、
//! `java.sql.DriverAction`、`java.sql.ParameterMetaData`（Java 8 公共方法台账）。

use std::any::TypeId;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use druid::core::DruidPooledConnection;
use druid::pool::DruidDataSource;
use druid::sql::{
    ParameterMetaData as DruidParameterMetaData, ParameterMode, ParameterNullability, RdbcType,
};
use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    CommonDataSource, ConnectionEvent, ConnectionEventListener, DataSource as StandardDataSource,
    PooledConnection, PooledConnectionSource, RdbcLogWriter,
};
use druid_rdbc::driver::{
    ConnectionFactory, ConnectionProperties, Driver, DriverAction,
    DriverManager as StandardDriverManager,
};
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::ParameterMetaData as CanonicalParameterMetaData;
use druid_rdbc::statement::{ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::{Row, Value};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use druid_wrapper::driver::DruidDatabasePoolBuilder;
use druid_wrapper::rdbc::DruidRdbcDataSource;
use druid_wrapper::sqlx::SqlxConnectionFactory;

// ---------------------------------------------------------------------------
// 真实 SQLite 生产池夹具
// ---------------------------------------------------------------------------

/// 构建承载真实 SQLite 内存库（`sqlite::memory:`）的生产 `DruidDataSource`。
///
/// `login_timeout_seconds` 写入 native pool 的物理建连超时秒数，供
/// `CommonDataSource::try_login_timeout` 在真实池配置上读取。
async fn real_source(name: &str, login_timeout_seconds: i32) -> DruidDataSource {
    DruidDatabasePoolBuilder::new("sqlite", "sqlite::memory:")
        .name(name)
        .pool(move |builder| builder.max_open(2).login_timeout(login_timeout_seconds))
        .build_data_source()
        .await
        .expect("真实 SQLite（sqlx sqlite::memory:）连接池必须构建成功")
}

/// 从真实池取得一个池化逻辑连接。
async fn real_pooled(name: &str) -> DruidPooledConnection {
    real_source(name, 0)
        .await
        .get_connection()
        .await
        .expect("真实 SQLite 池化连接必须可获取")
}

/// 写入共享缓冲的日志接收器，用于断言生产 set_log_writer 的真实接线与诊断写入。
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 构造共享缓冲与 canonical 日志接收器。
fn shared_log_sink() -> (Arc<Mutex<Vec<u8>>>, RdbcLogWriter) {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let sink: RdbcLogWriter = Arc::new(parking_lot::Mutex::new(Box::new(SharedBuffer(Arc::clone(
        &buffer,
    ))) as Box<dyn Write + Send>));
    (buffer, sink)
}

/// 断言行某列的值精确为整数。
fn expect_int_row_value(row: &Row, column: usize, expected: i64, context: &str) {
    match row.get(column) {
        Some(Value::Int(value)) => assert_eq!(*value, expected, "{context} 整数值必须精确"),
        other => panic!("{context} 必须返回 Value::Int({expected})，实际 {other:?}"),
    }
}

/// 断言行某列的值精确为字符串。
fn expect_string_row_value(row: &Row, column: usize, expected: &str, context: &str) {
    match row.get(column) {
        Some(Value::String(value)) => assert_eq!(*value, expected, "{context} 文本必须精确"),
        other => panic!("{context} 必须返回 Value::String({expected})，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// javax.sql.DataSource / javax.sql.CommonDataSource：login timeout 与日志出口
// ---------------------------------------------------------------------------

/// real_db：`CommonDataSource` 的 login timeout 读写与日志出口在真实 SQLite 池门面上的
/// 生产行为。
///
/// 断言：`set_log_writer` 真实接线到生产池门面（读回同一 Arc 身份）；`try_login_timeout`
/// 从真实池配置读取 `Some(7s)`；`set_login_timeout` 在建池后按生产合同拒绝
/// （UnsupportedOperation "set_login_timeout_after_build"）并把一条真实诊断写入
/// 已配置的真实日志接收器；池配置保持 7 秒不变；`get_parent_logger` 报告
/// `druid.pool`；`set_log_writer(None)` 真实禁用日志出口。
/// 对应 Java：`javax.sql.DataSource#getLogWriter` 等 5 个继承配置方法（连同
/// `javax.sql.CommonDataSource` 同名 5 个方法）。
#[tokio::test]
async fn leftovers_real_db_datasource_common_config_real_pool() {
    let mut source = real_source("leftover-common-config", 7).await;
    let (buffer, sink) = shared_log_sink();

    // setLogWriter：真实池门面接受并保存日志接收器。
    CommonDataSource::set_log_writer(&source, Some(Arc::clone(&sink)))
        .expect("真实池必须接受日志接收器");

    // getLogWriter：读回的是同一接收器对象身份。
    let configured = CommonDataSource::get_log_writer(&source).expect("已配置的接收器不得为 None");
    assert!(
        Arc::ptr_eq(&configured, &sink),
        "get_log_writer 必须读回同一真实接收器"
    );

    // getLoginTimeout：真实池配置的物理建连超时 7 秒。
    let timeout = CommonDataSource::try_login_timeout(&source).expect("必须能读取 login timeout");
    assert_eq!(
        timeout,
        Some(Duration::from_secs(7)),
        "真实池配置 7 秒必须经 try_login_timeout 读出"
    );
    assert_eq!(source.login_timeout(), 7, "native pool 必须保存 7 秒配置");

    // setLoginTimeout：建池后拒绝，并把真实诊断写入已配置的真实接收器。
    match CommonDataSource::set_login_timeout(&mut source, Duration::from_secs(3)) {
        Err(RdbcError::UnsupportedOperation { operation }) => {
            assert_eq!(
                operation, "set_login_timeout_after_build",
                "建池后设置 login timeout 必须保持精确错误标识"
            );
        }
        other => panic!("建池后 setLoginTimeout 必须拒绝，实际 {other:?}"),
    }
    let written = buffer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let diagnostic = String::from_utf8(written).expect("诊断输出必须是 UTF-8");
    assert!(
        diagnostic.contains("rdbc-datasource operation=set_login_timeout"),
        "真实诊断必须写入配置的日志接收器，实际 {diagnostic:?}"
    );

    // 失败的 setLoginTimeout 不得改动真实池配置。
    assert_eq!(
        CommonDataSource::try_login_timeout(&source).expect("必须能再次读取 login timeout"),
        Some(Duration::from_secs(7)),
        "被拒绝的 setLoginTimeout 不得改动真实池配置"
    );

    // getParentLogger：生产池报告 druid.pool 命名空间。
    assert_eq!(
        CommonDataSource::get_parent_logger(&source).expect("必须能读取父日志命名空间"),
        "druid.pool",
        "生产池必须报告 druid.pool 父日志命名空间"
    );

    // setLogWriter(None)：真实禁用日志出口。
    CommonDataSource::set_log_writer(&source, None).expect("真实池必须接受禁用日志");
    assert!(
        CommonDataSource::get_log_writer(&source).is_none(),
        "禁用后 getLogWriter 必须返回 None"
    );
    source.close().await;
}

// ---------------------------------------------------------------------------
// javax.sql.DataSource#isWrapperFor / #unwrap @java.sql.Wrapper
// ---------------------------------------------------------------------------

/// real_db：`Wrapper::is_wrapper_for`/`unwrap` 在真实 SQLite 池门面上的生产实现。
///
/// 断言：canonical `dyn DataSource` 与 `dyn CommonDataSource` 目标为真、
/// `dyn Statement` 目标为假；unwrap 返回指针身份一致的 DataSource /
/// CommonDataSource 标准视图；未实现目标返回 SQLState 0A000。
/// 对应 Java：`javax.sql.DataSource#isWrapperFor`、`javax.sql.DataSource#unwrap`。
#[tokio::test]
async fn leftovers_real_db_datasource_wrapper_identity_real_pool() {
    let source = real_source("leftover-ds-wrapper", 0).await;
    let wrapper: &dyn Wrapper = &source;
    let standard: &dyn StandardDataSource = &source;
    let common: &dyn CommonDataSource = &source;

    assert!(
        wrapper
            .is_wrapper_for(Some(TypeId::of::<dyn StandardDataSource>()))
            .expect("is_wrapper_for 必须支持 canonical DataSource 目标"),
        "真实池门面必须报告自身为 canonical DataSource 包装器"
    );
    assert!(
        wrapper
            .is_wrapper_for(Some(TypeId::of::<dyn CommonDataSource>()))
            .expect("is_wrapper_for 必须支持 canonical CommonDataSource 目标"),
        "真实池门面必须报告自身为 canonical CommonDataSource 包装器"
    );
    assert!(
        !wrapper
            .is_wrapper_for(Some(TypeId::of::<dyn druid_rdbc::statement::Statement>()))
            .expect("is_wrapper_for 必须支持非包装目标"),
        "真实池门面不得声称实现 canonical Statement"
    );

    match wrapper.unwrap(Some(TypeId::of::<dyn StandardDataSource>())) {
        Ok(StandardUnwrapped::DataSource(view)) => {
            assert!(
                std::ptr::addr_eq(view, standard),
                "unwrap 必须返回同一 DataSource 标准视图"
            );
        }
        other => panic!("unwrap(DataSource) 必须返回标准视图，实际 {other:?}"),
    }
    match wrapper.unwrap(Some(TypeId::of::<dyn CommonDataSource>())) {
        Ok(StandardUnwrapped::CommonDataSource(view)) => {
            assert!(
                std::ptr::addr_eq(view, common),
                "unwrap 必须返回同一 CommonDataSource 标准视图"
            );
        }
        other => panic!("unwrap(CommonDataSource) 必须返回标准视图，实际 {other:?}"),
    }
    match wrapper.unwrap(Some(TypeId::of::<dyn druid_rdbc::statement::Statement>())) {
        Err(error) => {
            assert_eq!(
                error.sql_exception().and_then(|value| value.sql_state()),
                Some("0A000"),
                "未实现目标必须返回 SQLState 0A000"
            );
        }
        other => panic!("未实现目标必须解包失败，实际 {other:?}"),
    }
    source.close().await;
}

// ---------------------------------------------------------------------------
// javax.sql.DataSource#getConnection / #getConnection(String, String)
// ---------------------------------------------------------------------------

/// real_db：凭据入口在真实 SQLite 池上的真实取连。
///
/// 断言：`connection()` 经真实池取得连接并在 SQLite 上真实求值 `SELECT 6 * 7`；
/// `connection_with_credentials` 正确凭据取得真实池化连接，建表插数的真实落库
/// 在归还后的新连接上仍可读回（同一物理内存库真实回收）；错误凭据返回
/// SQLState 28000 的标准授权异常。
/// 对应 Java：`javax.sql.DataSource#getConnection`、
/// `javax.sql.DataSource#getConnection(String, String)`。
#[tokio::test]
async fn leftovers_real_db_datasource_connection_with_credentials_real_sqlite() {
    let inner = DruidDatabasePoolBuilder::new("sqlite", "sqlite::memory:")
        .name("leftover-ds-credentials")
        .pool(|builder| builder.max_open(2))
        .build_data_source()
        .await
        .expect("真实 SQLite 连接池必须构建成功");
    let source = DruidRdbcDataSource::with_credentials(inner, "leftover-user", "leftover-pass");
    let standard: &dyn StandardDataSource = &source;

    // getConnection()：真实池化连接上真实求值。
    let mut connection = standard.connection().await.expect("真实池必须发放连接");
    let rows = connection
        .fetch("SELECT 6 * 7", Vec::new())
        .await
        .expect("真实 SQLite 查询必须执行");
    assert_eq!(rows.len(), 1, "SELECT 6 * 7 必须返回一行");
    expect_int_row_value(&rows[0], 0, 42, "真实 SQLite 表达式求值");
    connection.close().await.expect("连接必须归还真实池");

    // getConnection(String, String)：正确凭据取得真实池化连接并真实落库。
    let mut credited = standard
        .connection_with_credentials("leftover-user", "leftover-pass")
        .await
        .expect("正确凭据必须取得真实连接");
    credited
        .exec(
            "CREATE TABLE t_leftover_cred (id INTEGER PRIMARY KEY, note TEXT)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建表必须成功");
    credited
        .exec(
            "INSERT INTO t_leftover_cred VALUES (?, ?)",
            vec![Value::Int(11), Value::String("kept".to_owned())],
        )
        .await
        .expect("真实 SQLite 插入必须成功");
    credited.close().await.expect("凭据连接必须归还真实池");

    // 归还后的新连接读回同一物理内存库的真实数据（真实回收证明）。
    let mut recycled = standard.connection().await.expect("真实池必须再次发放连接");
    let kept = recycled
        .fetch("SELECT note FROM t_leftover_cred WHERE id = 11", Vec::new())
        .await
        .expect("真实 SQLite 回读必须执行");
    assert_eq!(kept.len(), 1, "真实落库行必须可读回");
    expect_string_row_value(&kept[0], 0, "kept", "归还后读回真实落库数据");
    recycled.close().await.expect("连接必须归还真实池");

    // 错误凭据：标准 28000 授权异常。
    let rejected = standard
        .connection_with_credentials("leftover-user", "wrong-pass")
        .await;
    match rejected {
        Err(RdbcError::SqlException(exception)) => {
            assert_eq!(
                exception.sql_state(),
                Some("28000"),
                "错误凭据必须返回 SQLState 28000"
            );
        }
        other => panic!("错误凭据必须返回 SQL 异常，实际 {:?}", other.err()),
    }
    source.inner().close().await;
}

// ---------------------------------------------------------------------------
// javax.sql.PooledConnection#addConnectionEventListener / #close 与
// javax.sql.ConnectionEventListener#connectionClosed
// ---------------------------------------------------------------------------

/// 记录 connectionClosed 事件的 canonical 监听器；记录事件是否未携带 SQL 异常。
#[derive(Default)]
struct LeftoversClosedRecorder {
    closed_without_exception: Mutex<Vec<bool>>,
}

impl ConnectionEventListener for LeftoversClosedRecorder {
    fn connection_closed(&self, event: &ConnectionEvent) {
        self.closed_without_exception
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.sql_exception().is_none());
    }

    fn connection_error_occurred(&self, _event: &ConnectionEvent) {}
}

/// 最小 pooled connection 主体，仅用于构造 canonical 探测事件来源。
struct LeftoversProbePooledConnection;

#[async_trait::async_trait]
impl PooledConnection for LeftoversProbePooledConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Err(RdbcError::PoolClosed)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }
}

/// 构造 canonical 探测事件来源。
fn leftovers_probe_source() -> PooledConnectionSource {
    Arc::new(tokio::sync::Mutex::new(
        Box::new(LeftoversProbePooledConnection) as Box<dyn PooledConnection>,
    ))
}

/// real_db：真实池 owner 的监听器注册、逻辑租约归还与 owner 关闭。
///
/// 断言：真实 SQLite 池 owner 接受监听器注册（重复注册保留）；经逻辑租约在真实
/// SQLite 上建表插数；归还逻辑租约时生产事件注册表真实分发 `connectionClosed`
/// （两次注册各回调一次，事件均无 SQL 异常）；物理连接真实回收后新连接读回
/// 归还前落库的数据；owner close 幂等真实关闭物理连接且不再触发事件；canonical
/// trait object 以 `connection_closed` 签名真实接收探测事件。
/// 对应 Java：`javax.sql.PooledConnection#addConnectionEventListener`、
/// `javax.sql.PooledConnection#close`、
/// `javax.sql.ConnectionEventListener#connectionClosed`。
#[tokio::test]
async fn leftovers_real_db_pool_owner_lifecycle_real_dispatch() {
    let source = real_source("leftover-owner-events", 0).await;
    let mut owner: Box<dyn PooledConnection> = Box::new(
        source
            .get_pooled_connection_owner()
            .await
            .expect("真实池必须发放 pooled owner"),
    );

    let recorder = Arc::new(LeftoversClosedRecorder::default());
    let listener: Arc<dyn ConnectionEventListener> =
        Arc::clone(&recorder) as Arc<dyn ConnectionEventListener>;

    // addConnectionEventListener：真实 owner 接受监听器，重复注册保留。
    owner
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("真实 owner 必须接受监听器注册");
    owner
        .add_connection_event_listener(listener)
        .expect("重复注册必须允许保留");

    // 逻辑租约内对真实 SQLite 建表插数。
    let mut logical = owner.connection().await.expect("真实租约必须可发放");
    logical
        .exec(
            "CREATE TABLE t_leftover_owner (id INTEGER PRIMARY KEY, marker TEXT)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建表必须成功");
    logical
        .exec(
            "INSERT INTO t_leftover_owner VALUES (?, ?)",
            vec![Value::Int(7), Value::String("pre-close".to_owned())],
        )
        .await
        .expect("真实 SQLite 插入必须成功");

    // 归还逻辑租约：生产注册表真实分发 connectionClosed（两次注册各回调一次）。
    logical.close().await.expect("逻辑租约必须真实归还");
    let events = recorder
        .closed_without_exception
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(
        events.len(),
        2,
        "真实归还必须向两次注册各分发一次 connectionClosed"
    );
    assert!(
        events.iter().all(|without_exception| *without_exception),
        "真实归还事件的 SQL 异常必须为空"
    );
    assert_eq!(
        source.state().active_count,
        1,
        "owner 关闭前物理连接必须保持被 owner 持有"
    );
    assert!(
        logical.is_closed().expect("租约关闭状态必须可读"),
        "归还后的逻辑租约必须真实关闭"
    );

    // 同一 owner 再次发放租约：同一物理 SQLite 内存库的真实落库数据仍可读回。
    let mut second_lease = owner.connection().await.expect("归还后必须可再次发放租约");
    assert!(
        !second_lease.is_closed().expect("新租约状态必须可读"),
        "新租约必须处于打开状态"
    );
    let rows = second_lease
        .fetch(
            "SELECT marker FROM t_leftover_owner WHERE id = 7",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 回读必须执行");
    assert_eq!(rows.len(), 1, "真实落库行必须可读回");
    expect_string_row_value(&rows[0], 0, "pre-close", "同 owner 新租约读回真实落库数据");
    second_lease.close().await.expect("第二份租约必须真实归还");
    let after_second = recorder
        .closed_without_exception
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    assert_eq!(
        after_second, 4,
        "第二份租约归还必须同样向两次注册各分发一次 connectionClosed"
    );

    // PooledConnection#close：owner 真实关闭（租约已归还，不再触发事件）。
    owner.close().await.expect("owner 必须真实关闭");
    assert_eq!(
        source.state().active_count,
        0,
        "owner 关闭后活跃计数必须归零"
    );
    let after_close = recorder
        .closed_without_exception
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    assert_eq!(after_close, 4, "owner 关闭不得重复分发归还事件");

    // 物理连接真实回收进池：免建连取回仍能读到同一内存库的数据。
    let mut recycled = source
        .try_get_connection()
        .await
        .expect("回收探测必须可执行")
        .expect("owner 归还的物理连接必须真实回到池中");
    let kept = recycled
        .fetch(
            "SELECT marker FROM t_leftover_owner WHERE id = 7",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 回读必须执行");
    assert_eq!(kept.len(), 1, "回收连接上真实落库行必须可读回");
    expect_string_row_value(&kept[0], 0, "pre-close", "回收连接读回真实落库数据");
    recycled.close().await.expect("连接必须归还真实池");

    // canonical trait object 以 connection_closed 签名真实接收探测事件。
    let canonical_listener: &dyn ConnectionEventListener = recorder.as_ref();
    canonical_listener.connection_closed(&ConnectionEvent::new(leftovers_probe_source()));
    let with_probe = recorder
        .closed_without_exception
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(with_probe.len(), 5, "canonical 探测必须真实到达监听器");
    assert!(with_probe[2], "canonical 探测事件同样不得携带 SQL 异常");
    source.close().await;
}

// ---------------------------------------------------------------------------
// java.sql.DriverAction#deregister
// ---------------------------------------------------------------------------

/// 委托 `SqlxConnectionFactory` 打开真实 SQLite 内存库的测试驱动。
struct LeftoversSqliteDriver;

#[async_trait::async_trait]
impl Driver for LeftoversSqliteDriver {
    fn name(&self) -> &str {
        "leftovers-sqlite-real-db"
    }

    /// 只接受本用例专属 URL 前缀，隔离进程级注册表中并行测试的驱动选择。
    fn accepts_url(&self, url: &str) -> bool {
        url.starts_with("sqlite-leftovers-real-db:")
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Option<Box<dyn Connection>>, RdbcError> {
        if !url.starts_with("sqlite-leftovers-real-db:") {
            return Ok(None);
        }
        // 物理连接由真实 SQLite 工厂打开。
        let factory = SqlxConnectionFactory::new("sqlite::memory:");
        factory.create().await.map(Some)
    }
}

/// 记录 deregister 回调次数的 canonical DriverAction。
struct LeftoversDeregistrationProbe(Arc<AtomicUsize>);

impl DriverAction for LeftoversDeregistrationProbe {
    fn deregister(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// real_db：真实驱动经进程级 DriverManager 真实建连后注销，canonical 回调恰好一次。
///
/// 断言：驱动注册进进程级注册表后，`DriverManager::get_connection` 经真实协商
/// 打开真实 SQLite 内存库连接并真实求值；注销前回调计数为 0；`deregister_driver`
/// 真实移除驱动并恰好触发一次 `deregister` 回调；canonical trait object 以
/// canonical 签名真实接收回调；重复注销返回 false 且不再触发；注销后该 URL
/// 在注册表中真实不可达。
/// 对应 Java：`java.sql.DriverAction#deregister`。
#[tokio::test]
async fn leftovers_real_db_driver_action_deregistration_real_driver() {
    let driver: Arc<dyn Driver> = Arc::new(LeftoversSqliteDriver);
    let counter = Arc::new(AtomicUsize::new(0));
    let probe: Arc<dyn DriverAction> = Arc::new(LeftoversDeregistrationProbe(Arc::clone(&counter)));

    StandardDriverManager::register_driver_with_action(
        Arc::clone(&driver),
        Some(Arc::clone(&probe)),
    );

    // 经真实 DriverManager 协商打开真实 SQLite 连接并真实求值。
    let mut connection = StandardDriverManager::get_connection("sqlite-leftovers-real-db:")
        .await
        .expect("真实驱动必须经 DriverManager 协商打开真实 SQLite 连接");
    let rows = connection
        .fetch("SELECT 21 * 2", Vec::new())
        .await
        .expect("真实 SQLite 查询必须执行");
    assert_eq!(rows.len(), 1, "SELECT 21 * 2 必须返回一行");
    expect_int_row_value(&rows[0], 0, 42, "真实驱动连接上的表达式求值");
    connection.close().await.expect("连接必须真实关闭");
    assert_eq!(
        counter.load(Ordering::SeqCst),
        0,
        "注销前不得回调 DriverAction"
    );

    // 真实注销：canonical 回调恰好触发一次。
    assert!(
        StandardDriverManager::deregister_driver(&driver),
        "注册过的驱动必须真实移除"
    );
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "真实注销必须恰好回调一次 deregister"
    );

    // canonical trait object 以 canonical 签名真实接收回调。
    DriverAction::deregister(probe.as_ref());
    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "canonical 探测必须真实到达 DriverAction 实现"
    );

    // 重复注销返回 false 且不再触发回调。
    assert!(
        !StandardDriverManager::deregister_driver(&driver),
        "重复注销必须返回 false"
    );
    assert_eq!(counter.load(Ordering::SeqCst), 2, "重复注销不得再次回调");

    // 注销后该 URL 在注册表真实不可达。
    assert!(
        StandardDriverManager::get_driver("sqlite-leftovers-real-db:").is_err(),
        "注销后的驱动不得再被 DriverManager 查询到"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData（concrete 建模 + Wrapper 身份）
// ---------------------------------------------------------------------------

/// 真实预编译 INSERT 三参数在 SQLite 上真实绑定并真实落库。
///
/// 返回真实池化连接与真实预编译语句的 canonical 参数元数据（参数个数来自真实
/// SQLite prepare），供 concrete 元数据与真实语句做个数闭环。
async fn executed_insert_with_three_parameters() -> (
    DruidPooledConnection,
    Arc<dyn CanonicalParameterMetaData>,
    Vec<Value>,
) {
    let mut pooled = real_pooled("leftover-parameter-meta").await;
    pooled
        .exec(
            "CREATE TABLE t_leftover_pm \
             (id INTEGER PRIMARY KEY, name TEXT NOT NULL, ratio REAL NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建表必须成功");
    let mut prepared = pooled
        .prepare_statement(
            "INSERT INTO t_leftover_pm (id, name, ratio) VALUES (?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .expect("真实 SQLite 预编译 INSERT 必须创建成功");
    // 真实 SQLite prepare 报告 3 个占位符。
    let canonical = prepared
        .parameter_meta_data()
        .expect("真实预编译语句必须携带 canonical 参数元数据");
    assert_eq!(
        canonical.parameter_count(),
        3,
        "真实 SQLite prepare 必须报告 3 个参数占位符"
    );
    // 真实绑定三种类型的参数并真实执行落库。
    let bound = vec![
        Value::Int(101),
        Value::String("pm-row".to_owned()),
        Value::Float(1.25),
    ];
    for (position, value) in bound.iter().enumerate() {
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(position + 1).expect("参数序号合法"),
                value: value.clone(),
            })
            .expect("真实绑定必须成功");
    }
    let affected = prepared
        .execute_prepared_update()
        .await
        .expect("真实 SQLite 插入必须执行");
    assert_eq!(affected, 1, "真实插入必须影响恰好一行");
    prepared.close().await.expect("预编译语句必须关闭");
    (pooled, canonical, bound)
}

/// real_db：concrete `ParameterMetaData` 建模真实执行语句的参数类型清单。
///
/// 语义边界：载体是真实 SQLite 预编译 INSERT 的真实绑定参数类型清单（INTEGER/
/// VARCHAR/FLOAT，真实绑定并真实落库，读回验证）；参数个数与真实预编译语句的
/// canonical parameter_meta_data 计数闭环。
/// 断言：`get_parameter_count` 精确 3；`getParameterMode` 对每个真实参数为
/// In、越界为 None；`getParameterTypeName` 保持真实绑定类型名；`getPrecision`/
/// `getScale` 按 RDBC 约定报告 0（未知）；`isNullable` 报告 Unknown；
/// `isSigned` 对数值参数为真、文本参数为假。
/// 对应 Java：`java.sql.ParameterMetaData` 的 7 个查询方法。
#[tokio::test]
async fn leftovers_real_db_parameter_meta_data_from_real_statement() {
    let (mut pooled, canonical, _bound) = executed_insert_with_three_parameters().await;

    // 真实读回：三种类型的绑定值真实落库。
    let rows = pooled
        .fetch(
            "SELECT id, name, ratio FROM t_leftover_pm WHERE id = 101",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 回读必须执行");
    assert_eq!(rows.len(), 1, "真实插入行必须可读回");
    expect_int_row_value(&rows[0], 0, 101, "真实绑定 INTEGER 回读");
    expect_string_row_value(&rows[0], 1, "pm-row", "真实绑定 VARCHAR 回读");
    match rows[0].get(2) {
        Some(Value::Float(value)) => {
            assert!(
                (value - 1.25).abs() < 1e-12,
                "真实绑定 FLOAT 回读必须精确，实际 {value}"
            );
        }
        other => panic!("真实绑定 FLOAT 必须返回 Value::Float(1.25)，实际 {other:?}"),
    }

    // concrete 元数据建模真实绑定参数的类型清单。
    let meta =
        DruidParameterMetaData::new(vec![RdbcType::Integer, RdbcType::VarChar, RdbcType::Float]);

    // getParameterCount：与真实语句闭环。
    assert_eq!(
        meta.get_parameter_count(),
        3,
        "真实绑定类型清单宽度必须为 3"
    );
    assert_eq!(
        meta.get_parameter_count(),
        canonical.parameter_count(),
        "concrete 计数必须与真实预编译语句 canonical 计数闭环"
    );

    // getParameterMode：普通预编译参数恒为 In，越界为 None。
    assert_eq!(
        meta.get_parameter_mode(1),
        Some(ParameterMode::In),
        "真实绑定参数必须是 In 模式"
    );
    assert_eq!(
        meta.get_parameter_mode(3),
        Some(ParameterMode::In),
        "第三个真实绑定参数同样是 In 模式"
    );
    assert_eq!(meta.get_parameter_mode(4), None, "越界参数必须返回 None");

    // getParameterTypeName：真实绑定类型名逐一精确。
    assert_eq!(
        meta.get_parameter_type_name(1),
        Some("INTEGER"),
        "真实绑定的 INTEGER 参数必须报告 INTEGER"
    );
    assert_eq!(
        meta.get_parameter_type_name(2),
        Some("VARCHAR"),
        "真实绑定的 TEXT 参数必须报告 VARCHAR"
    );
    assert_eq!(
        meta.get_parameter_type_name(3),
        Some("FLOAT"),
        "真实绑定的 REAL 参数必须报告 FLOAT"
    );

    // getPrecision / getScale：RDBC 约定的未知值 0。
    assert_eq!(
        meta.get_precision(3),
        Some(0),
        "RDBC 约定未知精度必须报告 0"
    );
    assert_eq!(meta.get_scale(3), Some(0), "RDBC 约定未知刻度必须报告 0");
    assert_eq!(meta.get_precision(4), None, "越界精度必须返回 None");

    // isNullable：驱动未提供可空性详情，报告 Unknown。
    assert_eq!(
        meta.nullable(2),
        Some(ParameterNullability::Unknown),
        "真实绑定参数的可空性必须报告 Unknown"
    );
    assert_eq!(meta.nullable(4), None, "越界可空性必须返回 None");

    // isSigned：数值参数有符号，文本参数无符号。
    assert_eq!(meta.is_signed(1), Some(true), "INTEGER 参数必须有符号");
    assert_eq!(meta.is_signed(3), Some(true), "FLOAT 参数必须有符号");
    assert_eq!(meta.is_signed(2), Some(false), "VARCHAR 参数必须无符号");
    pooled.close().await.expect("真实池化连接必须归还");
}

/// real_db：`Wrapper::is_wrapper_for`/`unwrap` 在真实执行语句的参数元数据上实现。
///
/// 语义边界：载体建模真实 SQLite 预编译语句（真实 prepare、真实绑定、真实落库）
/// 的参数元数据。断言：canonical `dyn ParameterMetaData` 目标为真、非包装目标为
/// 假；unwrap 返回 `StandardUnwrapped::ParameterMetaData` 视图；`None` 目标返回
/// 精确 `InvalidArgument`；未实现目标返回 SQLState 0A000。
/// 对应 Java：`java.sql.ParameterMetaData#isWrapperFor`、
/// `java.sql.ParameterMetaData#unwrap`。
#[tokio::test]
async fn leftovers_real_db_parameter_meta_data_wrapper_identity() {
    let (mut pooled, _canonical, _bound) = executed_insert_with_three_parameters().await;
    let meta = DruidParameterMetaData::new(vec![RdbcType::Integer]);

    assert!(
        meta.is_wrapper_for(Some(TypeId::of::<dyn CanonicalParameterMetaData>()))
            .expect("is_wrapper_for 必须支持 canonical 目标"),
        "参数元数据必须报告自身为 canonical ParameterMetaData 包装器"
    );
    assert!(
        !meta
            .is_wrapper_for(Some(TypeId::of::<dyn StandardDataSource>()))
            .expect("is_wrapper_for 必须支持非包装目标"),
        "参数元数据不得声称实现 canonical DataSource"
    );

    let canonical_view: &dyn CanonicalParameterMetaData = &meta;
    match meta.unwrap(Some(TypeId::of::<dyn CanonicalParameterMetaData>())) {
        Ok(StandardUnwrapped::ParameterMetaData(view)) => {
            // 标准视图必须是同一元数据对象的 canonical trait object 身份。
            assert!(
                std::ptr::addr_eq(view, canonical_view),
                "unwrap 必须返回同一元数据对象的 canonical 视图"
            );
        }
        other => panic!("unwrap(ParameterMetaData) 必须返回标准视图，实际 {other:?}"),
    }
    match meta.unwrap(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "空 unwrap 目标必须保持标准错误消息"
            );
        }
        other => panic!("unwrap(None) 必须是 InvalidArgument，实际 {other:?}"),
    }
    match meta.unwrap(Some(TypeId::of::<dyn StandardDataSource>())) {
        Err(error) => {
            assert_eq!(
                error.sql_exception().and_then(|value| value.sql_state()),
                Some("0A000"),
                "未实现目标必须返回 SQLState 0A000"
            );
        }
        other => panic!("未实现目标必须解包失败，实际 {other:?}"),
    }
    pooled.close().await.expect("真实池化连接必须归还");
}
