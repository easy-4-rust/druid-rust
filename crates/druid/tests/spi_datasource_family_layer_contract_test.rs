//! SPI/DataSource 家族的 logical_proxy 与 adapter 分层证据。
//!
//! 覆盖 Java 家族：`javax.sql.DataSource` / `ConnectionPoolDataSource` / `XADataSource` /
//! `CommonDataSource` / `PooledConnection` / `XAConnection`、`java.sql.Driver`，
//! 以及 `ConnectionEventListener` / `StatementEventListener`。
//!
//! 分层语义：
//! - **logical_proxy**：最小记录型 stub 实现 canonical trait，测试经 `&dyn` / `&mut dyn` /
//!   `Box<dyn>` trait object 真实调用并断言，证明 `druid_rdbc::data_source::*` 与
//!   `druid_rdbc::driver::Driver` 真的代理暴露了对应 Java 接口方法。
//! - **adapter**：方法在具体生产后端上真实驱动——
//!   * [`druid::pool::DruidDataSource`]：生产池门面，canonical
//!     `DataSource` / `CommonDataSource` / `Wrapper` 实现；
//!   * [`druid::pool::DruidPooledConnectionOwner`]：生产池 owner，canonical
//!     `PooledConnection` 实现，并在持有活跃逻辑租约关闭时真实分发
//!     canonical `connection_closed` 事件。
//!
//! 两个生产后端不在本文件可达范围：druid-wrapper 的生产 `JdbcAgentXaDataSource`
//! 位于 `jdbc-agent` feature 之后（druid 的 dev-dependency 未启用该 feature），
//! 工作区也没有生产 `ConnectionPoolDataSource` 实现。Driver 家族在本仓库没有生产
//! `impl druid_rdbc::driver::Driver`（druid、druid-wrapper、druid-rdbc 的 src 均只有
//! 测试桩；toasty/rbdc 的 `Driver` 是各自 crate 的同名 trait），因此 Driver、
//! ConnectionPoolDataSource 与 canonical 语句事件的 adapter 行保持 UNASSESSED，
//! 不伪造生产后端。
//!
//! 每个被登记 identity 的 token 都在被引用测试函数体里以调用形态出现。

use std::any::TypeId;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use druid::pool::{DruidDataSource, DruidPool};
use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    CommonDataSource, ConnectionEvent, ConnectionEventListener, ConnectionPoolDataSource,
    DataSource as StandardDataSource, PooledConnection, PooledConnectionSource, RdbcLogWriter,
    StatementEvent, StatementEventListener, XaConnection, XaDataSource, XaError, XaPrepareResult,
    XaResource,
};
use druid_rdbc::driver::{
    ConnectionFactory, ConnectionProperties, Driver, DriverExtensionDescriptor, DriverPropertyInfo,
    DriverRegistry,
};
use druid_rdbc::error::{RdbcError, SqlException};
use druid_rdbc::statement::Statement as StandardStatement;
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};

// ---------------------------------------------------------------------------
// adapter 生产池夹具：最小物理连接 + 计数工厂
// ---------------------------------------------------------------------------

/// 生产池使用的最小物理连接；close/is_closed 与 canonical 默认语义一致。
struct PhysicalConnection;

druid_rdbc::impl_standard_wrapper!(PhysicalConnection => Connection);

#[async_trait::async_trait]
impl Connection for PhysicalConnection {
    async fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(false)
    }
}

/// 记录物理建连次数的生产连接工厂。
struct CountingFactory(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl ConnectionFactory for CountingFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(PhysicalConnection))
    }

    fn name(&self) -> &str {
        "spi-family-layer"
    }
}

/// 物理建连始终失败的生产连接工厂；用于触发生产诊断路径。
struct FailingFactory;

#[async_trait::async_trait]
impl ConnectionFactory for FailingFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Err(RdbcError::SqlException(Box::new(
            SqlException::driver(17, "spi adapter physical create failure").with_sql_state("08001"),
        )))
    }

    fn name(&self) -> &str {
        "spi-family-failing"
    }
}

/// 构造一个承载生产状态机的 DruidDataSource（对应 Java `DruidDataSource`）。
async fn production_source(name: &str, login_timeout_seconds: i32) -> DruidDataSource {
    let pool = DruidPool::builder()
        .name(name)
        .driver_name("spi-family-layer")
        .factory(Arc::new(CountingFactory(Arc::new(AtomicUsize::new(0)))))
        .max_open(2)
        .login_timeout(login_timeout_seconds)
        .acquire_timeout(Duration::from_secs(5))
        .build()
        .await
        .expect("production pool builds");
    DruidDataSource::from_pool(pool)
}

/// 构造物理建连必然失败的生产 DruidDataSource，用于触发生产诊断写入路径。
async fn failing_source(name: &str) -> DruidDataSource {
    let pool = DruidPool::builder()
        .name(name)
        .driver_name("spi-family-failing")
        .factory(Arc::new(FailingFactory))
        .max_open(1)
        .acquire_timeout(Duration::from_secs(1))
        .build()
        .await
        .expect("failing pool builds");
    DruidDataSource::from_pool(pool)
}

/// 写入共享缓冲的日志接收器，用于断言生产 set_log_writer 的真实接线。
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuffer {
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

// ---------------------------------------------------------------------------
// logical_proxy stub 家族：最小记录型 canonical trait 实现
// ---------------------------------------------------------------------------

/// 最小 canonical 连接桩。
struct LpConnection;

druid_rdbc::impl_standard_wrapper!(LpConnection => Connection);

#[async_trait::async_trait]
impl Connection for LpConnection {
    async fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(false)
    }

    fn driver_name(&self) -> Result<String, RdbcError> {
        Ok("lp-spi-family".to_owned())
    }
}

/// 记录 log writer 的 canonical `DataSource` 家族桩（含 CommonDataSource 覆写）。
#[derive(Default)]
struct LpStandardSource {
    writer: Mutex<Option<RdbcLogWriter>>,
    parent_logger: &'static str,
}

impl CommonDataSource for LpStandardSource {
    fn get_log_writer(&self) -> Option<RdbcLogWriter> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_log_writer(&self, writer: Option<RdbcLogWriter>) -> Result<(), RdbcError> {
        *self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = writer;
        Ok(())
    }

    fn get_parent_logger(&self) -> Result<&'static str, RdbcError> {
        Ok(self.parent_logger)
    }
}

druid_rdbc::impl_standard_wrapper!(LpStandardSource => DataSource);

#[async_trait::async_trait]
impl StandardDataSource for LpStandardSource {
    async fn connection(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(LpConnection))
    }
}

/// 记录 log writer 的 canonical `ConnectionPoolDataSource` 家族桩。
#[derive(Default)]
struct LpPoolSource {
    writer: Mutex<Option<RdbcLogWriter>>,
    parent_logger: &'static str,
}

impl CommonDataSource for LpPoolSource {
    fn get_log_writer(&self) -> Option<RdbcLogWriter> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_log_writer(&self, writer: Option<RdbcLogWriter>) -> Result<(), RdbcError> {
        *self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = writer;
        Ok(())
    }

    fn get_parent_logger(&self) -> Result<&'static str, RdbcError> {
        Ok(self.parent_logger)
    }
}

/// 最小 pooled owner 桩；canonical `PooledConnection` 继承默认合同。
struct LpStubPooledConnection;

#[async_trait::async_trait]
impl PooledConnection for LpStubPooledConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(LpConnection))
    }
}

#[async_trait::async_trait]
impl ConnectionPoolDataSource for LpPoolSource {
    async fn pooled_connection(&self) -> Result<Box<dyn PooledConnection>, RdbcError> {
        Ok(Box::new(LpStubPooledConnection))
    }
}

/// 记录 log writer 的 canonical `XADataSource` 家族桩。
#[derive(Default)]
struct LpXaSource {
    writer: Mutex<Option<RdbcLogWriter>>,
    parent_logger: &'static str,
}

impl CommonDataSource for LpXaSource {
    fn get_log_writer(&self) -> Option<RdbcLogWriter> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_log_writer(&self, writer: Option<RdbcLogWriter>) -> Result<(), RdbcError> {
        *self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = writer;
        Ok(())
    }

    fn get_parent_logger(&self) -> Result<&'static str, RdbcError> {
        Ok(self.parent_logger)
    }
}

/// 最小 XA 资源桩；只用于验证 `xa_resource` 入口的可调用性。
struct LpXaResource;

#[async_trait::async_trait]
impl XaResource for LpXaResource {
    async fn start(
        &mut self,
        _xid: &druid_rdbc::data_source::Xid,
        _flags: i32,
    ) -> Result<(), XaError> {
        Ok(())
    }

    async fn end(
        &mut self,
        _xid: &druid_rdbc::data_source::Xid,
        _flags: i32,
    ) -> Result<(), XaError> {
        Ok(())
    }

    async fn prepare(
        &mut self,
        _xid: &druid_rdbc::data_source::Xid,
    ) -> Result<XaPrepareResult, XaError> {
        Ok(XaPrepareResult::ReadOnly)
    }

    async fn commit(
        &mut self,
        _xid: &druid_rdbc::data_source::Xid,
        _one_phase: bool,
    ) -> Result<(), XaError> {
        Ok(())
    }

    async fn rollback(&mut self, _xid: &druid_rdbc::data_source::Xid) -> Result<(), XaError> {
        Ok(())
    }

    async fn forget(&mut self, _xid: &druid_rdbc::data_source::Xid) -> Result<(), XaError> {
        Ok(())
    }

    async fn recover(&self, _flags: i32) -> Result<Vec<druid_rdbc::data_source::Xid>, XaError> {
        Ok(Vec::new())
    }

    async fn is_same_rm(&self, _other: &dyn XaResource) -> Result<bool, XaError> {
        Ok(false)
    }

    async fn get_transaction_timeout(&self) -> Result<u64, XaError> {
        Ok(0)
    }

    async fn set_transaction_timeout(&mut self, _seconds: u64) -> Result<bool, XaError> {
        Ok(false)
    }
}

/// 最小 XA owner 桩；验证 XAConnection 的继承连接入口与 xa_resource 入口。
struct LpXaConnection {
    resource: LpXaResource,
}

impl LpXaConnection {
    fn new() -> Self {
        Self {
            resource: LpXaResource,
        }
    }
}

#[async_trait::async_trait]
impl PooledConnection for LpXaConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(LpConnection))
    }
}

impl XaConnection for LpXaConnection {
    fn xa_resource_name(&self) -> &str {
        "lp-xa"
    }

    fn xa_resource(&mut self) -> Result<&mut (dyn XaResource + '_), XaError> {
        Ok(&mut self.resource)
    }
}

#[async_trait::async_trait]
impl XaDataSource for LpXaSource {
    async fn xa_connection(&self) -> Result<Box<dyn XaConnection>, RdbcError> {
        Ok(Box::new(LpXaConnection::new()))
    }
}

/// 记录监听器的 canonical pooled owner 桩；验证 add/remove 的注册合同。
#[derive(Default)]
struct LpOwnerPooledConnection {
    listeners: Mutex<Vec<Arc<dyn ConnectionEventListener>>>,
}

#[async_trait::async_trait]
impl PooledConnection for LpOwnerPooledConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(LpConnection))
    }

    fn add_connection_event_listener(
        &mut self,
        listener: Arc<dyn ConnectionEventListener>,
    ) -> Result<(), RdbcError> {
        self.listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(listener);
        Ok(())
    }

    fn remove_connection_event_listener(
        &mut self,
        listener: &Arc<dyn ConnectionEventListener>,
    ) -> Result<bool, RdbcError> {
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = listeners
            .iter()
            .position(|candidate| Arc::ptr_eq(candidate, listener))
        {
            listeners.remove(index);
            return Ok(true);
        }
        Ok(false)
    }
}

/// 同时实现两类事件监听器的记录桩；保留事件来源与异常的共享身份。
#[derive(Default)]
struct LpEventRecorder {
    closed_sources: Mutex<Vec<PooledConnectionSource>>,
    error_states: Mutex<Vec<Option<String>>>,
    statement_closed_sources: Mutex<Vec<PooledConnectionSource>>,
    statement_error_states: Mutex<Vec<Option<String>>>,
}

impl ConnectionEventListener for LpEventRecorder {
    fn connection_closed(&self, event: &ConnectionEvent) {
        self.closed_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::clone(event.source()));
    }

    fn connection_error_occurred(&self, event: &ConnectionEvent) {
        self.error_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(
                event
                    .sql_exception()
                    .and_then(|exception| exception.sql_state())
                    .map(str::to_owned),
            );
    }
}

impl StatementEventListener for LpEventRecorder {
    fn statement_closed(&self, event: &StatementEvent) {
        self.statement_closed_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::clone(event.source()));
    }

    fn statement_error_occurred(&self, event: &StatementEvent) {
        self.statement_error_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(
                event
                    .sql_exception()
                    .and_then(|exception| exception.sql_state())
                    .map(str::to_owned),
            );
    }
}

/// 精确返回 4.2 版本并接受 `jdbc:lp:` URL 的 canonical Driver 桩。
struct LpVersionedDriver;

#[async_trait::async_trait]
impl Driver for LpVersionedDriver {
    fn name(&self) -> &str {
        "lp-versioned"
    }

    fn accepts_url(&self, url: &str) -> bool {
        url.starts_with("jdbc:lp:")
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Option<Box<dyn Connection>>, RdbcError> {
        if url.starts_with("jdbc:lp:") {
            Ok(Some(Box::new(LpConnection)))
        } else {
            Ok(None)
        }
    }

    fn property_info(
        &self,
        _url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Vec<DriverPropertyInfo>, RdbcError> {
        let mut descriptor = DriverPropertyInfo::new("ssl", Some("true".to_owned()));
        descriptor.required = true;
        Ok(vec![descriptor])
    }

    fn major_version(&self) -> u32 {
        4
    }

    fn minor_version(&self) -> u32 {
        2
    }

    fn rdbc_compliant(&self) -> bool {
        true
    }

    fn parent_logger(&self) -> Result<&str, RdbcError> {
        Ok("app.driver")
    }
}

/// 构造带共享缓冲的日志接收器（lp 桩与 adapter 生产类型共用）。
fn shared_log_writer(buffer: Arc<Mutex<Vec<u8>>>) -> RdbcLogWriter {
    Arc::new(parking_lot::Mutex::new(Box::new(SharedBuffer(buffer))))
}

/// 构造池化连接事件来源的共享句柄。
fn lp_event_source() -> PooledConnectionSource {
    Arc::new(tokio::sync::Mutex::new(
        Box::new(LpOwnerPooledConnection::default()) as Box<dyn PooledConnection>,
    ))
}

// ---------------------------------------------------------------------------
// logical_proxy：CommonDataSource 继承配置入口（DataSource / CPDS / XADS / CommonDataSource）
// ---------------------------------------------------------------------------

/// javax.sql.DataSource 家族经 canonical trait object 代理暴露
/// CommonDataSource 的 getLogWriter / setLogWriter / getParentLogger。
#[tokio::test]
async fn lp_data_source_family_config_entries_through_trait_object() {
    let source = LpStandardSource {
        parent_logger: "lp.standard",
        ..LpStandardSource::default()
    };
    // 家族 trait object：javax.sql.DataSource 的 Rust canonical 对应物。
    let boxed: Box<dyn StandardDataSource> = Box::new(source);
    // 继承入口经 trait upcast 到 CommonDataSource 视图。
    let common: &dyn CommonDataSource = boxed.as_ref();

    // getLogWriter：未配置时返回 None（对应 Java null PrintWriter）。
    assert!(common.get_log_writer().is_none());
    // setLogWriter：配置后 getLogWriter 原样返回同一接收器。
    let writer = shared_log_writer(Arc::new(Mutex::new(Vec::new())));
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    let stored = common.get_log_writer().expect("log writer stored");
    assert!(Arc::ptr_eq(&stored, &writer));
    // 禁用后回到 None。
    common.set_log_writer(None).expect("disable log writer");
    assert!(common.get_log_writer().is_none());
    // getParentLogger：返回精确命名空间。
    assert_eq!(
        common.get_parent_logger().expect("parent logger"),
        "lp.standard"
    );
}

/// javax.sql.ConnectionPoolDataSource 家族经 canonical trait object 代理暴露
/// CommonDataSource 的 getLogWriter / setLogWriter / getParentLogger。
#[tokio::test]
async fn lp_connection_pool_data_source_family_config_entries_through_trait_object() {
    let source = LpPoolSource {
        parent_logger: "lp.pooled",
        ..LpPoolSource::default()
    };
    // 家族 trait object：javax.sql.ConnectionPoolDataSource 的 Rust canonical 对应物。
    let boxed: Box<dyn ConnectionPoolDataSource> = Box::new(source);
    let common: &dyn CommonDataSource = boxed.as_ref();

    assert!(common.get_log_writer().is_none());
    let writer = shared_log_writer(Arc::new(Mutex::new(Vec::new())));
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    assert!(Arc::ptr_eq(
        &common.get_log_writer().expect("log writer stored"),
        &writer
    ));
    common.set_log_writer(None).expect("disable log writer");
    assert!(common.get_log_writer().is_none());
    assert_eq!(
        common.get_parent_logger().expect("parent logger"),
        "lp.pooled"
    );
}

/// javax.sql.XADataSource 家族经 canonical trait object 代理暴露
/// CommonDataSource 的 getLogWriter / setLogWriter / getParentLogger。
#[tokio::test]
async fn lp_xa_data_source_family_config_entries_through_trait_object() {
    let source = LpXaSource {
        parent_logger: "lp.xa",
        ..LpXaSource::default()
    };
    // 家族 trait object：javax.sql.XADataSource 的 Rust canonical 对应物。
    let boxed: Box<dyn XaDataSource> = Box::new(source);
    let common: &dyn CommonDataSource = boxed.as_ref();

    assert!(common.get_log_writer().is_none());
    let writer = shared_log_writer(Arc::new(Mutex::new(Vec::new())));
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    assert!(Arc::ptr_eq(
        &common.get_log_writer().expect("log writer stored"),
        &writer
    ));
    common.set_log_writer(None).expect("disable log writer");
    assert!(common.get_log_writer().is_none());
    assert_eq!(common.get_parent_logger().expect("parent logger"), "lp.xa");
}

/// javax.sql.CommonDataSource 自身的 getLogWriter / setLogWriter / getParentLogger
/// 经 `&dyn CommonDataSource` trait object 真实调用。
#[tokio::test]
async fn lp_common_data_source_entries_through_trait_object() {
    let source = LpStandardSource {
        parent_logger: "lp.common",
        ..LpStandardSource::default()
    };
    let common: &dyn CommonDataSource = &source;

    // getLogWriter 未配置时为 None。
    assert!(common.get_log_writer().is_none());
    // setLogWriter 后同一接收器可读回。
    let writer = shared_log_writer(Arc::new(Mutex::new(Vec::new())));
    common
        .set_log_writer(Some(Arc::clone(&writer)))
        .expect("set log writer");
    assert!(Arc::ptr_eq(
        &common.get_log_writer().expect("log writer stored"),
        &writer
    ));
    // setLogWriter(None) 禁用诊断。
    common.set_log_writer(None).expect("disable log writer");
    assert!(common.get_log_writer().is_none());
    // getParentLogger 精确返回实现声明的命名空间。
    assert_eq!(
        common.get_parent_logger().expect("parent logger"),
        "lp.common"
    );
}

// ---------------------------------------------------------------------------
// logical_proxy：Wrapper（DataSource#isWrapperFor / unwrap）
// ---------------------------------------------------------------------------

/// javax.sql.DataSource#isWrapperFor / #unwrap 经 canonical Wrapper trait object 代理暴露。
#[tokio::test]
async fn lp_wrapper_entries_through_trait_object() {
    let source = LpStandardSource::default();
    let wrapper: &dyn Wrapper = &source;

    // isWrapperFor：自报 DataSource 视图为真。
    let data_source_target = TypeId::of::<dyn StandardDataSource>();
    assert!(wrapper
        .is_wrapper_for(Some(data_source_target))
        .expect("is_wrapper_for data source"));
    // 非实现目标为假。
    let statement_target = TypeId::of::<dyn StandardStatement>();
    assert!(!wrapper
        .is_wrapper_for(Some(statement_target))
        .expect("is_wrapper_for statement"));
    // 空目标对应 Java null Class，返回参数错误。
    let error = wrapper.is_wrapper_for(None).expect_err("null target");
    assert!(matches!(error, RdbcError::InvalidArgument(_)));

    // unwrap：返回 DataSource 标准视图并保留对象身份。
    match wrapper.unwrap(Some(data_source_target)).expect("unwrap") {
        StandardUnwrapped::DataSource(_) => {}
        other => panic!("expected DataSource view, got {other:?}"),
    }
    // 不支持的目标返回 SQLState 0A000。
    let error = wrapper
        .unwrap(Some(statement_target))
        .expect_err("unsupported unwrap target");
    assert_eq!(
        error.sql_exception().and_then(|value| value.sql_state()),
        Some("0A000")
    );
}

// ---------------------------------------------------------------------------
// logical_proxy：PooledConnection 事件注册与逻辑连接入口
// ---------------------------------------------------------------------------

/// javax.sql.PooledConnection 的 addConnectionEventListener / getConnection /
/// removeConnectionEventListener 经 `Box<dyn PooledConnection>` trait object 代理暴露。
#[tokio::test]
async fn lp_pooled_connection_event_entries_through_trait_object() {
    let mut pooled: Box<dyn PooledConnection> = Box::new(LpOwnerPooledConnection::default());
    let recorder = Arc::new(LpEventRecorder::default());

    // addConnectionEventListener：接受监听器并保留重复注册（Java CopyOnWriteArrayList 语义）。
    let listener: Arc<dyn ConnectionEventListener> =
        Arc::clone(&recorder) as Arc<dyn ConnectionEventListener>;
    pooled
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("add listener");
    pooled
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("duplicate add is allowed");

    // getConnection：发放一个 owned 逻辑连接。
    let mut logical = pooled.connection().await.expect("logical connection");
    assert!(!logical.is_closed().expect("lease state"));
    logical.close().await.expect("close logical connection");

    // removeConnectionEventListener：按 Arc 身份逐个移除，重复项逐次返回 true，耗尽后 false。
    assert!(pooled
        .remove_connection_event_listener(&listener)
        .expect("remove first duplicate"));
    assert!(pooled
        .remove_connection_event_listener(&listener)
        .expect("remove second duplicate"));
    assert!(!pooled
        .remove_connection_event_listener(&listener)
        .expect("remove exhausted"));
}

// ---------------------------------------------------------------------------
// logical_proxy：XAConnection 的继承连接入口与 XA 资源入口
// ---------------------------------------------------------------------------

/// javax.sql.XAConnection#getConnection（继承自 PooledConnection）与 #getXAResource
/// 经 `Box<dyn XaConnection>` trait object 代理暴露。
#[tokio::test]
async fn lp_xa_connection_entries_through_trait_object() {
    let mut xa: Box<dyn XaConnection> = Box::new(LpXaConnection::new());

    // XAConnection#getConnection：PooledConnection 继承入口在 XA trait object 上真实发放逻辑连接。
    let mut logical = xa.connection().await.expect("logical lease");
    assert!(!logical.is_closed().expect("lease state"));
    logical.close().await.expect("close logical lease");

    // XAConnection#getXAResource：返回实现持有的可操作资源视图。
    assert_eq!(xa.xa_resource_name(), "lp-xa");
    let resource = xa.xa_resource().expect("xa resource");
    assert!(resource.resource_manager_identity().is_none());
}

// ---------------------------------------------------------------------------
// logical_proxy：连接与语句事件监听器回调
// ---------------------------------------------------------------------------

/// javax.sql.ConnectionEventListener 的 connectionClosed / connectionErrorOccurred
/// 经 `&dyn ConnectionEventListener` trait object 真实回调，并保留事件来源与异常身份。
#[tokio::test]
async fn lp_connection_event_listener_callbacks_receive_original_event() {
    let recorder = Arc::new(LpEventRecorder::default());
    let listener: &dyn ConnectionEventListener = recorder.as_ref();
    let source = lp_event_source();

    // connectionClosed：回调收到原事件来源（共享句柄身份，不复制底层连接）。
    let closed_event = ConnectionEvent::new(Arc::clone(&source));
    listener.connection_closed(&closed_event);
    // connectionErrorOccurred：同一来源，且事件保留原 SQL 异常的共享引用。
    let exception = Arc::new(SqlException::driver(7, "lp fatal error").with_sql_state("08006"));
    let error_event = ConnectionEvent::with_sql_exception(Arc::clone(&source), Some(exception));
    listener.connection_error_occurred(&error_event);

    let closed = recorder
        .closed_sources
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(closed.len(), 1);
    assert!(Arc::ptr_eq(&closed[0], &source));
    drop(closed);
    let errors = recorder
        .error_states
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(errors.as_slice(), &[Some("08006".to_owned())]);
}

/// javax.sql.StatementEventListener 的 statementClosed / statementErrorOccurred
/// 经 `&dyn StatementEventListener` trait object 真实回调，保留来源与异常身份。
#[tokio::test]
async fn lp_statement_event_listener_callbacks_receive_original_event() {
    let recorder = Arc::new(LpEventRecorder::default());
    let listener: &dyn StatementEventListener = recorder.as_ref();
    let source = lp_event_source();

    // statementClosed：语句句柄为 None 保留 Java 的 null 语义，来源身份仍保留。
    let closed_event = StatementEvent::new(Arc::clone(&source), None);
    listener.statement_closed(&closed_event);
    // statementErrorOccurred：事件携带原 SQL 异常的共享引用。
    let exception =
        Arc::new(SqlException::driver(11, "lp statement error").with_sql_state("S1009"));
    let error_event =
        StatementEvent::with_sql_exception(Arc::clone(&source), None, Some(exception));
    listener.statement_error_occurred(&error_event);

    let closed = recorder
        .statement_closed_sources
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(closed.len(), 1);
    assert!(Arc::ptr_eq(&closed[0], &source));
    drop(closed);
    let errors = recorder
        .statement_error_states
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(errors.as_slice(), &[Some("S1009".to_owned())]);
}

// ---------------------------------------------------------------------------
// logical_proxy：Driver 家族（registry 协商 + trait object 属性入口）
// ---------------------------------------------------------------------------

/// java.sql.Driver 家族经 canonical DriverRegistry 协商与 `Arc<dyn Driver>`
/// trait object 真实调用：acceptsURL / connect / getMajorVersion / getMinorVersion /
/// getParentLogger / getPropertyInfo / jdbcCompliant。
#[tokio::test]
async fn lp_driver_entries_through_registry_and_trait_object() {
    let mut registry = DriverRegistry::new();
    registry.register(DriverExtensionDescriptor::new(
        "lp-versioned",
        Arc::new(LpVersionedDriver) as Arc<dyn Driver>,
        None,
    ));

    // acceptsURL：registry 按 accepts_url 协商返回首个接受的 trait object。
    let accepted = registry.first_accepted_driver("jdbc:lp://probe");
    assert!(accepted.is_some(), "accepting driver must be found");
    assert!(registry
        .first_accepted_driver("jdbc:other://probe")
        .is_none());
    let driver = accepted.expect("accepted driver");
    assert_eq!(driver.name(), "lp-versioned");

    // connect：registry 依次调用 trait object 的 connect；未接受 URL 返回 Ok(None)。
    let mut properties = ConnectionProperties::new();
    properties.insert("ssl".to_owned(), "true".to_owned());
    let connected = registry
        .connect("jdbc:lp://probe", &properties)
        .await
        .expect("registry connect");
    let mut connection = match connected {
        Some(connection) => connection,
        None => panic!("accepting driver must return a connection"),
    };
    assert!(!connection.is_closed().expect("live connection"));
    connection
        .close()
        .await
        .expect("close negotiation connection");
    assert!(registry
        .connect("jdbc:other://probe", &properties)
        .await
        .expect("registry connect")
        .is_none());

    // getMajorVersion / getMinorVersion：精确返回声明的版本号。
    assert_eq!(driver.major_version(), 4);
    assert_eq!(driver.minor_version(), 2);
    // jdbcCompliant：精确返回声明的一致性。
    assert!(driver.rdbc_compliant());
    // getParentLogger：Java getter 命名入口精确返回覆盖后的命名空间。
    assert_eq!(
        driver.get_parent_logger().expect("parent logger"),
        "app.driver"
    );
    // getPropertyInfo：对同一 URL 精确返回描述符。
    let descriptors = driver
        .property_info("jdbc:lp://probe", &properties)
        .expect("property info");
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].name, "ssl");
    assert_eq!(descriptors[0].value.as_deref(), Some("true"));
    assert!(descriptors[0].required);
}

// ---------------------------------------------------------------------------
// adapter：生产 DruidDataSource 的 CommonDataSource 配置入口
// ---------------------------------------------------------------------------

/// 生产 DruidDataSource（对应 Java com.alibaba.druid.pool.DruidDataSource）真实驱动
/// javax.sql.DataSource 家族与 javax.sql.CommonDataSource 的 getLogWriter / setLogWriter /
/// getLoginTimeout / setLoginTimeout / getParentLogger。
#[tokio::test]
async fn adapter_druid_data_source_drives_common_data_source_config() {
    let mut source = production_source("spi-adapter-common-config", 15).await;

    // DataSource#getLogWriter：未配置时 None。
    assert!(CommonDataSource::get_log_writer(&source).is_none());
    // DataSource#setLogWriter：配置同一接收器后读回共享身份。
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = shared_log_writer(Arc::clone(&buffer));
    CommonDataSource::set_log_writer(&source, Some(Arc::clone(&writer))).expect("set log writer");
    assert!(Arc::ptr_eq(
        &CommonDataSource::get_log_writer(&source).expect("log writer stored"),
        &writer
    ));
    // 生产接线：物理建连失败时 get_connection 走生产 record_connection_failure 路径，
    // 通过已配置的接收器输出安全诊断（只含操作名与 SQLState 分类）。
    let diagnostic_source = failing_source("spi-adapter-common-diagnostic").await;
    let diagnostic_buffer = Arc::new(Mutex::new(Vec::new()));
    CommonDataSource::set_log_writer(
        &diagnostic_source,
        Some(shared_log_writer(Arc::clone(&diagnostic_buffer))),
    )
    .expect("set diagnostic log writer");
    let acquire_error = diagnostic_source
        .get()
        .await
        .expect_err("failing factory must surface the physical error");
    // 生产池把物理创建失败聚合为 GetConnectionTimeout 诊断，cause 链保留原始 SQL 异常（08001）。
    let druid::core::DruidError::GetConnectionTimeout { cause, .. } = &acquire_error else {
        panic!("expected acquisition timeout diagnosis, got {acquire_error:?}");
    };
    let cause = cause
        .as_ref()
        .expect("timeout must keep the physical cause");
    let exception = cause
        .sql_exception()
        .expect("physical cause must keep the SQL exception");
    assert_eq!(exception.sql_state(), Some("08001"));
    let diagnostic = String::from_utf8(
        diagnostic_buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    )
    .expect("diagnostic is UTF-8");
    assert!(
        diagnostic.contains("operation=get_connection"),
        "diagnostic missing operation: {diagnostic}"
    );
    assert!(
        diagnostic.contains("sql_state=08001"),
        "diagnostic missing sql state: {diagnostic}"
    );

    // DataSource#setLoginTimeout：生产门面在构建后拒绝改写，保留类型化错误且原值不变。
    let error = CommonDataSource::set_login_timeout(&mut source, Duration::from_secs(9))
        .expect_err("production rejects login timeout rewrite");
    assert!(matches!(
        error,
        RdbcError::UnsupportedOperation {
            operation: "set_login_timeout_after_build"
        }
    ));
    // DataSource#getLoginTimeout：生产实现把池的 login timeout 秒数按原精度读回。
    assert_eq!(
        CommonDataSource::try_login_timeout(&source).expect("login timeout read"),
        Some(Duration::from_secs(15))
    );
    // DataSource#getParentLogger：生产命名空间精确为 druid.pool。
    assert_eq!(
        CommonDataSource::get_parent_logger(&source).expect("parent logger"),
        "druid.pool"
    );
    // 禁用诊断接收器后回到 None。
    CommonDataSource::set_log_writer(&source, None).expect("disable log writer");
    assert!(CommonDataSource::get_log_writer(&source).is_none());
}

// ---------------------------------------------------------------------------
// adapter：生产 DruidDataSource 的标准获取入口
// ---------------------------------------------------------------------------

/// 生产 DruidDataSource 真实驱动 javax.sql.DataSource#getConnection 与
/// #getConnection(String, String)：无参入口复用原生池，带凭据入口保留标准 0A000 拒绝。
#[tokio::test]
async fn adapter_druid_data_source_drives_standard_acquisition() {
    let source = production_source("spi-adapter-acquisition", 0).await;
    let standard: &dyn StandardDataSource = &source;

    // DataSource#getConnection：从生产池取得 owned 标准连接，归还后回到空闲。
    let mut first = standard.connection().await.expect("first acquisition");
    assert_eq!(source.state().active_count, 1);
    first.close().await.expect("return first connection");
    drop(first);
    assert_eq!(source.state().active_count, 0);
    assert_eq!(source.state().idle_count, 1);

    // DataSource#getConnection(String, String)：生产门面不能校验调用方凭据，
    // canonical 默认入口返回 SQLState 0A000，且不发生物理建连。
    let error = match standard
        .connection_with_credentials("caller", "secret")
        .await
    {
        Ok(_) => panic!("core source cannot verify caller credentials"),
        Err(error) => error,
    };
    assert_eq!(
        error.sql_exception().and_then(|value| value.sql_state()),
        Some("0A000")
    );
    assert_eq!(source.state().active_count, 0);
    source.close().await;
}

// ---------------------------------------------------------------------------
// adapter：生产 DruidDataSource 的 Wrapper 身份入口
// ---------------------------------------------------------------------------

/// 生产 DruidDataSource 真实驱动 javax.sql.DataSource#isWrapperFor / #unwrap：
/// 自报 DataSource 与 CommonDataSource 视图并保留对象身份，未知目标返回 0A000。
#[tokio::test]
async fn adapter_druid_data_source_unwraps_standard_views() {
    let source = production_source("spi-adapter-wrapper", 0).await;
    let standard: &dyn StandardDataSource = &source;
    let wrapper: &dyn Wrapper = &source;

    // isWrapperFor：DataSource 与继承的 CommonDataSource 目标均为真。
    let data_source_target = TypeId::of::<dyn StandardDataSource>();
    let common_target = TypeId::of::<dyn CommonDataSource>();
    assert!(wrapper
        .is_wrapper_for(Some(data_source_target))
        .expect("inspect data source target"));
    assert!(wrapper
        .is_wrapper_for(Some(common_target))
        .expect("inspect common target"));
    // Statement 目标不受支持。
    assert!(!wrapper
        .is_wrapper_for(Some(TypeId::of::<dyn StandardStatement>()))
        .expect("inspect unsupported target"));
    // 空目标对应 Java null Class。
    assert!(matches!(
        wrapper.is_wrapper_for(None).expect_err("null target"),
        RdbcError::InvalidArgument(_)
    ));

    // unwrap：DataSource 视图保留对象身份（指针相等）。
    match wrapper.unwrap(Some(data_source_target)).expect("unwrap") {
        StandardUnwrapped::DataSource(view) => assert!(std::ptr::addr_eq(view, standard)),
        other => panic!("expected DataSource view, got {other:?}"),
    }
    // unwrap：CommonDataSource 视图同样可用。
    match wrapper.unwrap(Some(common_target)).expect("unwrap") {
        StandardUnwrapped::CommonDataSource(_) => {}
        other => panic!("expected CommonDataSource view, got {other:?}"),
    }
    // 不支持目标返回 SQLState 0A000。
    let error = wrapper
        .unwrap(Some(TypeId::of::<dyn StandardStatement>()))
        .expect_err("unsupported unwrap target");
    assert_eq!(
        error.sql_exception().and_then(|value| value.sql_state()),
        Some("0A000")
    );
    source.close().await;
}

// ---------------------------------------------------------------------------
// adapter：生产池 owner 的事件监听器注册与 connection_closed 真实分发
// ---------------------------------------------------------------------------

/// 生产 DruidPooledConnectionOwner（经 DruidDataSource#getPooledConnectionOwner 取得）真实驱动
/// javax.sql.PooledConnection#addConnectionEventListener / #close，并在持有活跃租约关闭时
/// 经生产事件注册表真实分发 javax.sql.ConnectionEventListener#connectionClosed。
#[tokio::test]
async fn adapter_pool_owner_registers_listeners_and_fires_connection_closed() {
    let source = production_source("spi-adapter-owner-events", 0).await;
    let mut owner = source
        .get_pooled_connection_owner()
        .await
        .expect("production pooled owner");

    let recorder = Arc::new(LpEventRecorder::default());
    let listener: Arc<dyn ConnectionEventListener> =
        Arc::clone(&recorder) as Arc<dyn ConnectionEventListener>;

    // PooledConnection#addConnectionEventListener：生产 owner 接受监听器，重复注册保留。
    owner
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("add listener");
    owner
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("duplicate add is allowed");

    // 发放逻辑租约，使 owner close 进入带活跃租约的生产关闭路径。
    let mut logical = owner.connection().await.expect("logical lease");
    assert!(!logical.is_closed().expect("lease state"));
    logical.close().await.expect("release logical lease");

    // PooledConnection#close：生产 owner 幂等关闭物理连接。
    owner.close().await.expect("owner close");
    assert_eq!(source.state().active_count, 0);

    // owner close 幂等，不再重复通知。
    owner.close().await.expect("idempotent owner close");
    assert_eq!(
        recorder
            .closed_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        2
    );

    // 生产注册的监听器对象与 canonical trait object 是同一实现：经 &dyn ConnectionEventListener
    // 以 canonical 回调签名再驱动一次 probe 事件，确认注册进生产注册表的
    // 真是 canonical ConnectionEventListener 实现（生产分发本身来自上面的 owner close）。
    let probe_source = lp_event_source();
    let canonical_listener: &dyn ConnectionEventListener = recorder.as_ref();
    canonical_listener.connection_closed(&ConnectionEvent::new(probe_source));
    assert_eq!(
        recorder
            .closed_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        3
    );

    // remove_connection_event_listener：按 Arc 身份移除后，后续关闭不再通知该监听器。
    let mut second_owner = source
        .get_pooled_connection_owner()
        .await
        .expect("second production owner");
    second_owner
        .add_connection_event_listener(Arc::clone(&listener))
        .expect("add listener on second owner");
    assert!(second_owner
        .remove_connection_event_listener(&listener)
        .expect("remove registered listener"));
    assert!(!second_owner
        .remove_connection_event_listener(&listener)
        .expect("remove unknown listener"));
    let _ = second_owner.connection().await.expect("second lease");
    second_owner.close().await.expect("second owner close");
    assert_eq!(
        recorder
            .closed_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        3,
        "removed listener must not receive further events"
    );
    source.close().await;
}
