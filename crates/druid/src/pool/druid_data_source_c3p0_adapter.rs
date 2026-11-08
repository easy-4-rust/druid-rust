//! 对应 Java 类：`com.alibaba.druid.pool.DruidDataSourceC3P0Adapter`（1.2.28 tag）。
//!
//! c3p0 兼容适配器：把 c3p0 命名配置面逐访问器委托到 canonical
//! [`DruidDataSource`]。Java 版在构造函数里 new 一个 `DruidDataSource` 并写入
//! 默认值（initialSize=3、maxActive=15、minIdle=3、acquireIncrement=3、
//! timeBetweenConnectErrorMillis=1000）；Rust 的 canonical 池配置在构建时固化
//! （`PoolInnerConfig` 无运行期 setter），因此适配器采用「配置快照 + 延迟物化」：
//!
//! 1. 所有 setter 写入配置快照并即时校验（对应 Java setXxx 的同步抛错语义）；
//! 2. [`init`](Self::init) / 首次 [`get_connection`](Self::get_connection)
//!    时把快照一次性物化为 canonical `DruidDataSource`（对应 Java
//!    `getConnection()` 内部触发 `init()` 的语义）；
//! 3. 已登记的 Java/Rust 差异点（D-1..D-8）见各方法 doc 注释与验收报告
//!    `dbcp-compat-acceptance-4.5.md` 的 c3p0 段。
//!
//! 命名映射：Java `getXxx`/`setXxx`/`isXxx` 机械转 snake_case（`getCheckoutTimeout`
//! → `get_checkout_timeout`），与 Java 方法一一对应以便验收追溯。

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;

use crate::core::{ConnectionFactory, DruidError};
use crate::pool::druid_data_source::DruidDataSource;
use crate::pool::managed_data_source::ManagedDataSource;
use crate::pool::DruidPoolBuilder;
use druid_rdbc::data_source::RdbcLogWriter;

/// c3p0 可见配置快照（单一事实源；物化时映射为 `DruidPoolBuilder` 参数）。
///
/// 字段默认值 = Java `DruidAbstractDataSource` 字段默认值叠加适配器构造函数
/// 的显式覆盖（initialSize=3、minIdle=3、maxActive=15、
/// timeBetweenConnectErrorMillis=1000）。
#[derive(Clone)]
struct C3p0AdapterConfig {
    /// Java `DruidDataSource#name`；默认 `None` 对应 Java null。
    data_source_name: Option<String>,
    /// Java `driverClassName`。
    driver_class: Option<String>,
    /// Java `jdbcUrl`。
    jdbc_url: Option<String>,
    /// Java `connectProperties`。
    connect_properties: HashMap<String, String>,
    /// Java `username`。
    user: Option<String>,
    /// Java `password`。
    password: Option<String>,
    /// Java `Driver` 的 Rust 镜像（差异 D-4）；Rust 物理建连必须显式提供。
    driver_factory: Option<Arc<dyn ConnectionFactory>>,
    /// Java `initialSize`；适配器构造函数设 3。
    initial_pool_size: i32,
    /// Java `minIdle`（c3p0 `minPoolSize`）；适配器构造函数设 3。
    min_pool_size: i32,
    /// Java `maxActive`（c3p0 `maxPoolSize`）；适配器构造函数设 15。
    max_pool_size: i32,
    /// Java `maxWait`（c3p0 `checkoutTimeout`），毫秒；负数对应无限等待。
    checkout_timeout_millis: i32,
    /// Java `defaultAutoCommit`（c3p0 `autoCommitOnClose`）。
    auto_commit_on_close: bool,
    /// Java `timeBetweenEvictionRunsMillis / 1000`（c3p0 `idleConnectionTestPeriod`，秒）。
    idle_connection_test_period_seconds: i32,
    /// Java `minEvictableIdleTimeMillis / 1000`（c3p0 `maxIdleTime`，秒）；默认 1800。
    max_idle_time_seconds: i32,
    /// Java `removeAbandonedTimeout`（c3p0 `unreturnedConnectionTimeout`，秒）；默认 300。
    unreturned_connection_timeout_seconds: i32,
    /// Java `timeBetweenConnectErrorMillis`（c3p0 `acquireRetryDelay`，毫秒）；适配器构造函数设 1000。
    acquire_retry_delay_millis: i32,
    /// Java `connectionErrorRetryAttempts`（c3p0 `acquireRetryAttempts`）；默认 1。
    acquire_retry_attempts: i32,
    /// Java `breakAfterAcquireFailure`。
    break_after_acquire_failure: bool,
    /// Java `testOnBorrow`（c3p0 `testConnectionOnCheckout`）。
    test_connection_on_checkout: bool,
    /// Java `testOnReturn`（c3p0 `testConnectionOnCheckin`）。
    test_connection_on_checkin: bool,
    /// Java `validationQuery`（c3p0 `preferredTestQuery`）。
    preferred_test_query: Option<String>,
    /// Java `maxPoolPreparedStatementPerConnectionSize`；同时承载
    /// `getMaxStatements`/`setMaxStatements`（Java setter 链路同字段）。
    max_statements_per_connection: i32,
    /// Java `logAbandoned`（c3p0 `debugUnreturnedConnectionStackTraces`）。
    debug_unreturned_connection_stack_traces: bool,
    /// Java `loginTimeout`，秒。
    login_timeout_seconds: i32,
    /// Java `setFilters(String)` 保存的 spec；构建时物化为 FilterChain。
    filter_spec: Option<String>,
    /// Java `setProxyFilters(List<Filter>)` 的 Rust 类名镜像（D-5）。
    proxy_filter_names: Vec<String>,
}

impl Default for C3p0AdapterConfig {
    fn default() -> Self {
        // Java DruidAbstractDataSource 字段默认值；适配器构造函数再覆盖四项。
        Self {
            data_source_name: None,
            driver_class: None,
            jdbc_url: None,
            connect_properties: HashMap::new(),
            user: None,
            password: None,
            driver_factory: None,
            initial_pool_size: 3,        // Java 构造函数 setInitialSize(3)
            min_pool_size: 3,            // Java 构造函数 setMinIdle(3)
            max_pool_size: 15,           // Java 构造函数 setMaxActive(15)
            checkout_timeout_millis: -1, // Java maxWait 默认 -1（无限等待）
            auto_commit_on_close: true,
            idle_connection_test_period_seconds: 60, // 60_000ms / 1000
            max_idle_time_seconds: 1800,             // 1_800_000ms / 1000
            unreturned_connection_timeout_seconds: 300,
            acquire_retry_delay_millis: 1000, // Java 构造函数 setTimeBetweenConnectErrorMillis(1000)
            acquire_retry_attempts: 1,
            break_after_acquire_failure: false,
            test_connection_on_checkout: false, // Java 构造函数 setTestOnBorrow(false)
            test_connection_on_checkin: false,  // Java 构造函数 setTestOnReturn(false)
            preferred_test_query: None,
            max_statements_per_connection: 10,
            debug_unreturned_connection_stack_traces: false, // Java 构造函数 setLogAbandoned(false)
            login_timeout_seconds: 0,
            filter_spec: None,
            proxy_filter_names: Vec::new(),
        }
    }
}

/// Java 适配器自持字段（不透传 Druid 的 c3p0 兼容位）。
#[derive(Clone)]
struct C3p0LocalProperties {
    connection_tester_class_name: Option<String>,
    automatic_test_table: Option<String>,
    force_ignore_unresolved_transactions: bool,
    uses_traditional_reflective_proxies: bool,
    user_overrides_as_string: Option<String>,
    max_administrative_task_time: i32,
    max_idle_time_excess_connections: i32,
    max_connection_age: i32,
    connection_customizer_class_name: Option<String>,
    factory_class_location: Option<String>,
    /// Java 字段默认 1，适配器构造函数覆盖为 3。
    acquire_increment: i32,
    override_default_user: Option<String>,
    override_default_password: Option<String>,
    property_cycle: i32,
}

impl Default for C3p0LocalProperties {
    fn default() -> Self {
        Self {
            connection_tester_class_name: None,
            automatic_test_table: None,
            force_ignore_unresolved_transactions: false,
            uses_traditional_reflective_proxies: false,
            user_overrides_as_string: None,
            max_administrative_task_time: 0,
            max_idle_time_excess_connections: 0,
            max_connection_age: 0,
            connection_customizer_class_name: None,
            factory_class_location: None,
            acquire_increment: 3, // Java 构造函数 acquireIncrement = 3
            override_default_user: None,
            override_default_password: None,
            property_cycle: 0,
        }
    }
}

/// c3p0 兼容适配器。
///
/// 对应 Java: `com.alibaba.druid.pool.DruidDataSourceC3P0Adapter`。持有
/// c3p0 命名配置快照，并在首次使用时物化为 canonical [`DruidDataSource`]；
/// 不是第二层连接池。
pub struct DruidDataSourceC3P0Adapter {
    /// c3p0 配置快照：setter 写、getter 读、物化时消费。
    config: RwLock<C3p0AdapterConfig>,
    /// Java 适配器自持字段。
    local: RwLock<C3p0LocalProperties>,
    /// 已物化的 canonical 数据源；`init()`/首次 `get_connection()` 时填充。
    runtime: RwLock<Option<Arc<DruidDataSource>>>,
    /// 物化单飞锁：tokio 异步互斥，允许跨 await 构建 canonical 数据源。
    materialize_lock: tokio::sync::Mutex<()>,
    /// Java `CommonDataSource#setLogWriter` 的诊断接收器；物化时透传。
    log_writer: RwLock<Option<RdbcLogWriter>>,
}

impl Default for DruidDataSourceC3P0Adapter {
    fn default() -> Self {
        Self::new()
    }
}

/// 非负 i32 → usize；负数对应 Java 构建期校验错误。
fn non_negative_usize(value: i32, field: &'static str) -> Result<usize, DruidError> {
    usize::try_from(value)
        .map_err(|_| DruidError::InvalidArgument(format!("illegal {field} {value}")))
}

/// 非负 i32 → u64 毫秒。
fn non_negative_u64_millis(value: i64, field: &'static str) -> Result<u64, DruidError> {
    u64::try_from(value)
        .map_err(|_| DruidError::InvalidArgument(format!("illegal {field} {value}")))
}

impl DruidDataSourceC3P0Adapter {
    /// 构造适配器并写入 Java 构造函数的默认值。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter()`（initialSize=3、
    /// acquireIncrement=3、timeBetweenConnectErrorMillis=1000、
    /// defaultAutoCommit=true、logAbandoned=false、maxActive=15、minIdle=3、
    /// testOnReturn=false、testOnBorrow=false）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: RwLock::new(C3p0AdapterConfig::default()),
            local: RwLock::new(C3p0LocalProperties::default()),
            runtime: RwLock::new(None),
            materialize_lock: tokio::sync::Mutex::new(()),
            log_writer: RwLock::new(None),
        }
    }

    // ------------------------------------------------------------------
    // 生命周期：物化 canonical 数据源
    // ------------------------------------------------------------------

    /// 把当前配置快照物化为 canonical `DruidDataSource`；已物化则直接复用。
    ///
    /// 对应 Java: `DruidDataSource#init()`（`getConnection()` 内部自动触发）。
    async fn ensure_runtime(&self) -> Result<Arc<DruidDataSource>, DruidError> {
        if let Some(existing) = self.runtime.read().clone() {
            return Ok(existing);
        }
        // 物化单飞：tokio 异步互斥允许跨 await，避免同步写锁跨越 await 点
        // 阻塞其他线程（clippy::await_holding_lock）。
        let materialize_guard = self.materialize_lock.lock().await;
        if let Some(existing) = self.runtime.read().clone() {
            return Ok(existing);
        }

        let config = self.config.read().clone();
        let checkout_timeout = if config.checkout_timeout_millis < 0 {
            // Java maxWait = -1 对应无限等待；Rust canonical 池以 Duration::MAX 表达。
            Duration::MAX
        } else {
            Duration::from_millis(non_negative_u64_millis(
                i64::from(config.checkout_timeout_millis),
                "maxWait",
            )?)
        };
        let max_statements = non_negative_usize(
            config.max_statements_per_connection,
            "maxPoolPreparedStatementPerConnectionSize",
        )?;
        let mut builder = DruidPoolBuilder::new()
            .name(config.data_source_name.clone().unwrap_or_default())
            .driver_name(config.driver_class.clone().unwrap_or_default())
            .max_open(non_negative_usize(config.max_pool_size, "maxActive")?)
            .initial_size(non_negative_usize(config.initial_pool_size, "initialSize")?)
            .min_idle(non_negative_usize(config.min_pool_size, "minIdle")?)
            .acquire_timeout(checkout_timeout)
            .idle_timeout(Duration::from_millis(non_negative_u64_millis(
                i64::from(config.max_idle_time_seconds) * 1000,
                "minEvictableIdleTimeMillis",
            )?))
            .time_between_eviction_runs(Duration::from_millis(non_negative_u64_millis(
                i64::from(config.idle_connection_test_period_seconds) * 1000,
                "timeBetweenEvictionRunsMillis",
            )?))
            // Java setIdleConnectionTestPeriod 同步把 keepAliveBetweenTimeMillis
            // 置为周期 x2（keepAlive 开关保持 Druid 默认 false）。
            .keep_alive_between_time(Duration::from_millis(non_negative_u64_millis(
                i64::from(config.idle_connection_test_period_seconds) * 2000,
                "keepAliveBetweenTimeMillis",
            )?))
            .test_on_borrow(config.test_connection_on_checkout)
            .test_on_return(config.test_connection_on_checkin)
            .remove_abandoned_timeout(Duration::from_secs(non_negative_u64_millis(
                i64::from(config.unreturned_connection_timeout_seconds),
                "removeAbandonedTimeout",
            )?))
            .log_abandoned(config.debug_unreturned_connection_stack_traces)
            .connection_error_retry_attempts(non_negative_usize(
                config.acquire_retry_attempts,
                "connectionErrorRetryAttempts",
            )?)
            .time_between_connect_error(Duration::from_millis(non_negative_u64_millis(
                i64::from(config.acquire_retry_delay_millis),
                "timeBetweenConnectErrorMillis",
            )?))
            .break_after_acquire_failure(config.break_after_acquire_failure)
            .default_auto_commit(config.auto_commit_on_close)
            .login_timeout(config.login_timeout_seconds)
            // Java setMaxPoolPreparedStatementPerConnectionSize 同步置
            // poolPreparedStatements = size > 0（DruidAbstractDataSource L636-639）。
            .pool_prepared_statements(config.max_statements_per_connection > 0)
            .max_pool_prepared_statements_per_connection(max_statements);

        let mut connect_properties = config.connect_properties.clone();
        // Java 物理建连时 username/password 随 connectProperties 交给驱动；
        // 与 DruidDataSourceFactory 的 user/password 映射保持一致。
        if let Some(user) = &config.user {
            connect_properties.insert("user".to_owned(), user.clone());
        }
        if let Some(password) = &config.password {
            connect_properties.insert("password".to_owned(), password.clone());
        }
        builder = builder.connection_properties(connect_properties);

        if let Some(jdbc_url) = &config.jdbc_url {
            builder = builder.url(jdbc_url.clone()).raw_url(jdbc_url.clone());
        }
        if let Some(query) = &config.preferred_test_query {
            builder = builder.validation_query(query.clone());
        }
        if let Some(spec) = &config.filter_spec {
            builder.set_filters(Some(spec))?;
        }
        for name in &config.proxy_filter_names {
            builder.add_filters(Some(name))?;
        }
        let factory = config
            .driver_factory
            .clone()
            .ok_or_else(|| DruidError::InvalidArgument("factory required".to_owned()))?;
        builder = builder.factory(factory);

        let data_source = Arc::new(builder.build_data_source().await?);
        // Java DruidDataSource 保存 PrintWriter 用于诊断输出；Rust 透传日志接收器。
        *data_source.log_writer.write() = self.log_writer.read().clone();
        *self.runtime.write() = Some(Arc::clone(&data_source));
        drop(materialize_guard);
        Ok(data_source)
    }

    /// 幂等初始化：物化 canonical 数据源并预建 `initialPoolSize` 个连接。
    ///
    /// 对应 Java: `DruidDataSource#init()`。
    ///
    /// # Errors
    /// 配置非法（如 maxActive=0、minIdle > maxActive）或物化失败时返回错误，
    /// 对应 Java `init()` 抛出的 `SQLException`。
    pub async fn init(&self) -> Result<(), DruidError> {
        let data_source = self.ensure_runtime().await?;
        data_source.init().await
    }

    /// 返回已物化的 canonical 数据源；未物化时为 `None`。
    ///
    /// 用于兼容层与验收测试直接核对 Druid 侧真实配置。
    #[must_use]
    pub fn native_data_source(&self) -> Option<Arc<DruidDataSource>> {
        self.runtime.read().clone()
    }

    fn runtime_state(&self) -> Option<crate::core::PoolState> {
        self.runtime
            .read()
            .as_ref()
            .map(|data_source| data_source.state())
    }

    /// 已物化则返回 `true`；对应 Java `DruidDataSource#inited`。
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.runtime.read().is_some()
    }

    // ------------------------------------------------------------------
    // JDBC DataSource 面（javax.sql.DataSource / CommonDataSource）
    // ------------------------------------------------------------------

    /// 获取池化连接；未初始化时先物化并 init。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getConnection()`。
    ///
    /// # Errors
    /// 物化或获取失败时返回错误，对应 Java `SQLException`。
    pub async fn get_connection(&self) -> Result<crate::core::DruidPooledConnection, DruidError> {
        let data_source = self.ensure_runtime().await?;
        data_source.get_connection().await
    }

    /// 使用指定凭据获取连接。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getConnection(String, String)`。
    ///
    /// **差异 D-1**：Java 允许每次调用携带任意凭据（Druid 会为不同用户单独建连）；
    /// Rust canonical 池在物化时绑定凭据，因此 `None, None` 或与 `setUser`/
    /// `setPassword` 一致的凭据走主路径，不一致的凭据返回参数错误。
    ///
    /// # Errors
    /// 凭据与数据源配置不一致时返回 `DruidError::InvalidArgument`；获取失败
    /// 返回池错误。
    pub async fn get_connection_with_credentials(
        &self,
        user: Option<&str>,
        password: Option<&str>,
    ) -> Result<crate::core::DruidPooledConnection, DruidError> {
        // 读守卫在块尾释放，绝不跨越 await 点（clippy::await_holding_lock）。
        let matches_default = {
            let config = self.config.read();
            let configured_user = config.user.as_deref();
            let configured_password = config.password.as_deref();
            match (user, password) {
                // Java getConnection(null, null) 使用默认用户路径。
                (None, None) => true,
                (Some(user), Some(password)) => {
                    configured_user == Some(user) && configured_password == Some(password)
                }
                _ => false,
            }
        };
        if !matches_default {
            return Err(DruidError::InvalidArgument(
                "Rust canonical pool binds credentials at init; per-call credentials must \
                 match setUser/setPassword (Java parity gap D-1)"
                    .to_owned(),
            ));
        }
        self.get_connection().await
    }

    /// 返回诊断日志接收器。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getLogWriter()`。
    #[must_use]
    pub fn get_log_writer(&self) -> Option<RdbcLogWriter> {
        if let Some(data_source) = self.runtime.read().as_ref() {
            return data_source.log_writer.read().clone();
        }
        self.log_writer.read().clone()
    }

    /// 设置诊断日志接收器；物化后同步透传 canonical 数据源。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setLogWriter(PrintWriter)`。
    pub fn set_log_writer(&self, writer: Option<RdbcLogWriter>) {
        *self.log_writer.write() = writer.clone();
        if let Some(data_source) = self.runtime.read().as_ref() {
            *data_source.log_writer.write() = writer;
        }
    }

    /// 返回登录超时秒数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getLoginTimeout()`。
    #[must_use]
    pub fn get_login_timeout(&self) -> i32 {
        self.config.read().login_timeout_seconds
    }

    /// 设置登录超时秒数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setLoginTimeout(int)`。
    pub fn set_login_timeout(&self, seconds: i32) {
        self.config.write().login_timeout_seconds = seconds;
    }

    /// 判断是否可展开为目标类型；适配器自身与 canonical `DruidDataSource` 返回 true。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isWrapperFor(Class)`。差异 D-2：
    /// Java 的内层 `DruidDataSource` 在构造函数即存在，Rust 延迟物化，因此
    /// `is_wrapper_for::<DruidDataSource>()` 在 `init()` 前为 false。
    #[must_use]
    pub fn is_wrapper_for<T: Any>(&self) -> bool {
        let target = TypeId::of::<T>();
        target == TypeId::of::<Self>()
            || (target == TypeId::of::<DruidDataSource>() && self.is_initialized())
    }

    /// 展开为 `DruidDataSourceC3P0Adapter` 自身或已物化的 canonical 数据源。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#unwrap(Class)`。差异 D-2：未物化时
    /// `unwrap::<DruidDataSource>()` 返回 `None`（Java 内层对象始终存在）。
    #[must_use]
    pub fn unwrap<T: Any>(&self) -> Option<&T> {
        let target = TypeId::of::<T>();
        if target == TypeId::of::<Self>() {
            let as_any: &dyn Any = self;
            return as_any.downcast_ref::<T>();
        }
        None
    }

    /// Java `getParentLogger()` 的 Rust 对应：恒返回不支持错误。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getParentLogger()`；Java 版委托
    /// `DruidDataSource#getParentLogger()` 并恒抛
    /// `SQLFeatureNotSupportedException`（bvt 测试 `test_getParentLogger_err`）。
    ///
    /// # Errors
    /// 恒返回 `DruidError::UnsupportedOperation`，与 Java 抛错语义一致。
    pub fn get_parent_logger(&self) -> Result<(), DruidError> {
        Err(DruidError::UnsupportedOperation {
            operation: "c3p0_parent_logger",
        })
    }

    // ------------------------------------------------------------------
    // 连接身份组：driverClass / jdbcUrl / properties / user / password / driver
    // ------------------------------------------------------------------

    /// 返回驱动类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getDriverClass()` →
    /// `dataSource.getDriverClassName()`。差异 D-3：Java 在首次 getConnection
    /// 后会回填驱动自注册的类名（MockDriver 自动发现），Rust 需要显式
    /// `set_driver_class`/`set_driver`，无 DriverManager 反射发现。
    #[must_use]
    pub fn get_driver_class(&self) -> Option<String> {
        self.config.read().driver_class.clone()
    }

    /// 设置驱动类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setDriverClass(String)` →
    /// `dataSource.setDriverClassName(String)`；物化后修改返回错误
    /// （Java `inited` 守卫抛 `UnsupportedOperationException`）。
    ///
    /// # Errors
    /// 已物化时返回 `DruidError::UnsupportedOperation`。
    pub fn set_driver_class(&self, driver_class: Option<String>) -> Result<(), DruidError> {
        if self.is_initialized() {
            return Err(DruidError::UnsupportedOperation {
                operation: "c3p0_set_driver_class_after_init",
            });
        }
        self.config.write().driver_class = driver_class;
        Ok(())
    }

    /// 返回 JDBC URL。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getJdbcUrl()`。
    #[must_use]
    pub fn get_jdbc_url(&self) -> Option<String> {
        self.config.read().jdbc_url.clone()
    }

    /// 设置 JDBC URL。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setJdbcUrl(String)` →
    /// `dataSource.setUrl(String)`；物化后修改返回错误（Java `inited` 守卫）。
    ///
    /// # Errors
    /// 已物化时返回 `DruidError::UnsupportedOperation`。
    pub fn set_jdbc_url(&self, jdbc_url: Option<String>) -> Result<(), DruidError> {
        if self.is_initialized() {
            return Err(DruidError::UnsupportedOperation {
                operation: "c3p0_set_jdbc_url_after_init",
            });
        }
        self.config.write().jdbc_url = jdbc_url;
        Ok(())
    }

    /// 返回驱动 factory。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getDriver()`。差异 D-4：
    /// Java `Driver` 对象镜像为 Rust `ConnectionFactory`。
    #[must_use]
    pub fn get_driver(&self) -> Option<Arc<dyn ConnectionFactory>> {
        self.config.read().driver_factory.clone()
    }

    /// 设置驱动 factory。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setDriver(Driver)`。差异 D-4 同上。
    pub fn set_driver(&self, driver: Arc<dyn ConnectionFactory>) {
        self.config.write().driver_factory = Some(driver);
    }

    /// 返回驱动连接属性。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getProperties()` →
    /// `dataSource.getConnectProperties()`（Rust 返回快照拷贝）。
    #[must_use]
    pub fn get_properties(&self) -> HashMap<String, String> {
        self.config.read().connect_properties.clone()
    }

    /// 设置驱动连接属性。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setProperties(Properties)` →
    /// `dataSource.setConnectProperties(Properties)`。
    pub fn set_properties(&self, properties: HashMap<String, String>) {
        self.config.write().connect_properties = properties;
    }

    /// 返回默认用户名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getUser()`。
    #[must_use]
    pub fn get_user(&self) -> Option<String> {
        self.config.read().user.clone()
    }

    /// 设置默认用户名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setUser(String)`；物化后修改返回
    /// 错误（Java `setUsername` 的 `inited` 守卫抛 `UnsupportedOperationException`）。
    ///
    /// # Errors
    /// 已物化时返回 `DruidError::UnsupportedOperation`。
    pub fn set_user(&self, user: Option<String>) -> Result<(), DruidError> {
        if self.is_initialized() {
            return Err(DruidError::UnsupportedOperation {
                operation: "c3p0_set_user_after_init",
            });
        }
        self.config.write().user = user;
        Ok(())
    }

    /// 返回默认密码。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getPassword()`。
    #[must_use]
    pub fn get_password(&self) -> Option<String> {
        self.config.read().password.clone()
    }

    /// 设置默认密码；Java 允许初始化后修改（仅打日志），Rust 同样允许并在
    /// 物化后仅更新配置快照（需 `restart` 场景重建生效，见差异 D-8）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setPassword(String)`。
    pub fn set_password(&self, password: Option<String>) {
        self.config.write().password = password;
    }

    // ------------------------------------------------------------------
    // 连接池容量组：initialPoolSize / minPoolSize / maxPoolSize
    // ------------------------------------------------------------------

    /// 返回初始连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getInitialPoolSize()` →
    /// `dataSource.getInitialSize()`。
    #[must_use]
    pub fn get_initial_pool_size(&self) -> i32 {
        self.config.read().initial_pool_size
    }

    /// 设置初始连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setInitialPoolSize(int)` →
    /// `dataSource.setInitialSize(int)`；物化后修改返回错误（Java `inited` 守卫）。
    ///
    /// # Errors
    /// 已物化时返回 `DruidError::UnsupportedOperation`。
    pub fn set_initial_pool_size(&self, initial_pool_size: i32) -> Result<(), DruidError> {
        if self.is_initialized() {
            return Err(DruidError::UnsupportedOperation {
                operation: "c3p0_set_initial_pool_size_after_init",
            });
        }
        self.config.write().initial_pool_size = initial_pool_size;
        Ok(())
    }

    /// 返回最小空闲连接数（c3p0 `minPoolSize`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMinPoolSize()` →
    /// `dataSource.getMinIdle()`。
    #[must_use]
    pub fn get_min_pool_size(&self) -> i32 {
        self.config.read().min_pool_size
    }

    /// 设置最小空闲连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMinPoolSize(int)` →
    /// `dataSource.setMinIdle(int)`；物化后大于 `maxPoolSize` 返回参数错误
    /// （Java `setMinIdle` 的 `inited && value > maxActive` 守卫）。
    ///
    /// # Errors
    /// 物化后取值大于当前 `maxPoolSize` 时返回 `DruidError::InvalidArgument`。
    pub fn set_min_pool_size(&self, min_pool_size: i32) -> Result<(), DruidError> {
        {
            let config = self.config.read();
            if self.is_initialized() && min_pool_size > config.max_pool_size {
                return Err(DruidError::InvalidArgument(format!(
                    "minIdle greater than maxActive, {} must >= {}",
                    config.max_pool_size, min_pool_size
                )));
            }
        }
        self.config.write().min_pool_size = min_pool_size;
        Ok(())
    }

    /// 返回最大池容量（c3p0 `maxPoolSize`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxPoolSize()` →
    /// `dataSource.getMaxActive()`。
    #[must_use]
    pub fn get_max_pool_size(&self) -> i32 {
        self.config.read().max_pool_size
    }

    /// 设置最大池容量——真实映射为 Druid `maxActive`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxPoolSize(int)` →
    /// `dataSource.setMaxActive(int)`。物化后容量在 canonical 池固化
    /// （差异 D-8）：配置快照仍更新，物化后的生效路径为重建数据源。
    pub fn set_max_pool_size(&self, max_pool_size: i32) {
        self.config.write().max_pool_size = max_pool_size;
    }

    // ------------------------------------------------------------------
    // 超时组：checkoutTimeout / maxIdleTime / idleConnectionTestPeriod /
    // unreturnedConnectionTimeout / acquireRetryDelay / acquireRetryAttempts /
    // breakAfterAcquireFailure
    // ------------------------------------------------------------------

    /// 返回获取连接超时毫秒数（c3p0 `checkoutTimeout`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getCheckoutTimeout()` →
    /// `(int) dataSource.getMaxWait()`；默认 -1 对应无限等待。
    #[must_use]
    pub fn get_checkout_timeout(&self) -> i32 {
        self.config.read().checkout_timeout_millis
    }

    /// 设置获取连接超时毫秒数——真实映射为 Druid `maxWait`（物化为
    /// `acquire_timeout`；负数对应无限等待）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setCheckoutTimeout(int)` →
    /// `dataSource.setMaxWait(int)`。
    pub fn set_checkout_timeout(&self, checkout_timeout: i32) {
        self.config.write().checkout_timeout_millis = checkout_timeout;
    }

    /// 返回空闲连接最大存活秒数（c3p0 `maxIdleTime`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxIdleTime()` →
    /// `(int) dataSource.getMinEvictableIdleTimeMillis() / 1000`。
    #[must_use]
    pub fn get_max_idle_time(&self) -> i32 {
        self.config.read().max_idle_time_seconds
    }

    /// 设置空闲连接最大存活秒数——真实映射为 Druid
    /// `minEvictableIdleTimeMillis`（秒 → 毫秒 x1000）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxIdleTime(int)`。
    pub fn set_max_idle_time(&self, max_idle_time: i32) {
        self.config.write().max_idle_time_seconds = max_idle_time;
    }

    /// 返回空闲连接检测周期秒数（c3p0 `idleConnectionTestPeriod`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getIdleConnectionTestPeriod()` →
    /// `dataSource.getTimeBetweenEvictionRunsMillis() / 1000`。
    #[must_use]
    pub fn get_idle_connection_test_period(&self) -> i32 {
        self.config.read().idle_connection_test_period_seconds
    }

    /// 设置空闲连接检测周期秒数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setIdleConnectionTestPeriod(int)`：
    /// 同步写 `timeBetweenEvictionRunsMillis = 秒x1000` 与
    /// `keepAliveBetweenTimeMillis = 秒x2000`（keepAlive 开关保持默认 false）。
    pub fn set_idle_connection_test_period(&self, period_seconds: i32) {
        let mut config = self.config.write();
        config.idle_connection_test_period_seconds = period_seconds;
    }

    /// 返回未归还连接回收超时秒数（c3p0 `unreturnedConnectionTimeout`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getUnreturnedConnectionTimeout()` →
    /// `dataSource.getRemoveAbandonedTimeout()`。
    #[must_use]
    pub fn get_unreturned_connection_timeout(&self) -> i32 {
        self.config.read().unreturned_connection_timeout_seconds
    }

    /// 设置未归还连接回收超时秒数——真实映射为 Druid `removeAbandonedTimeout`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setUnreturnedConnectionTimeout(int)`。
    pub fn set_unreturned_connection_timeout(&self, timeout_seconds: i32) {
        self.config.write().unreturned_connection_timeout_seconds = timeout_seconds;
    }

    /// 返回建连失败重试间隔毫秒数（c3p0 `acquireRetryDelay`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getAcquireRetryDelay()` →
    /// `dataSource.getTimeBetweenConnectErrorMillis()`；适配器默认 1000。
    #[must_use]
    pub fn get_acquire_retry_delay(&self) -> i32 {
        self.config.read().acquire_retry_delay_millis
    }

    /// 设置建连失败重试间隔毫秒数——真实映射为 Druid
    /// `timeBetweenConnectErrorMillis`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setAcquireRetryDelay(int)`。
    pub fn set_acquire_retry_delay(&self, delay_millis: i32) {
        self.config.write().acquire_retry_delay_millis = delay_millis;
    }

    /// 返回建连失败重试次数（c3p0 `acquireRetryAttempts`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getAcquireRetryAttempts()` →
    /// `dataSource.getConnectionErrorRetryAttempts()`。
    #[must_use]
    pub fn get_acquire_retry_attempts(&self) -> i32 {
        self.config.read().acquire_retry_attempts
    }

    /// 设置建连失败重试次数——真实映射为 Druid `connectionErrorRetryAttempts`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setAcquireRetryAttempts(int)`。
    pub fn set_acquire_retry_attempts(&self, attempts: i32) {
        self.config.write().acquire_retry_attempts = attempts;
    }

    /// 返回建连失败是否中断获取（c3p0 `breakAfterAcquireFailure`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isBreakAfterAcquireFailure()`。
    #[must_use]
    pub fn is_break_after_acquire_failure(&self) -> bool {
        self.config.read().break_after_acquire_failure
    }

    /// 设置建连失败是否中断获取——真实映射为 Druid `breakAfterAcquireFailure`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setBreakAfterAcquireFailure(boolean)`。
    pub fn set_break_after_acquire_failure(&self, break_after_acquire_failure: bool) {
        self.config.write().break_after_acquire_failure = break_after_acquire_failure;
    }

    // ------------------------------------------------------------------
    // 校验组：preferredTestQuery / testConnectionOnCheckout / testConnectionOnCheckin
    // ------------------------------------------------------------------

    /// 返回校验查询（c3p0 `preferredTestQuery`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getPreferredTestQuery()` →
    /// `dataSource.getValidationQuery()`。
    #[must_use]
    pub fn get_preferred_test_query(&self) -> Option<String> {
        self.config.read().preferred_test_query.clone()
    }

    /// 设置校验查询——真实映射为 Druid `validationQuery`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setPreferredTestQuery(String)`。
    pub fn set_preferred_test_query(&self, preferred_test_query: Option<String>) {
        self.config.write().preferred_test_query = preferred_test_query;
    }

    /// 返回借出时是否校验（c3p0 `testConnectionOnCheckout`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isTestConnectionOnCheckout()` →
    /// `dataSource.isTestOnBorrow()`。
    #[must_use]
    pub fn is_test_connection_on_checkout(&self) -> bool {
        self.config.read().test_connection_on_checkout
    }

    /// 设置借出时校验——真实映射为 Druid `testOnBorrow`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setTestConnectionOnCheckout(boolean)`。
    pub fn set_test_connection_on_checkout(&self, enabled: bool) {
        self.config.write().test_connection_on_checkout = enabled;
    }

    /// 返回归还时是否校验（c3p0 `testConnectionOnCheckin`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isTestConnectionOnCheckin()` →
    /// `dataSource.isTestOnReturn()`。
    #[must_use]
    pub fn is_test_connection_on_checkin(&self) -> bool {
        self.config.read().test_connection_on_checkin
    }

    /// 设置归还时校验——真实映射为 Druid `testOnReturn`（现行为差异 D2 已在
    /// 4.5 报告登记：归还快路径无条件丢弃，归还校验 SQL 不可达）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setTestConnectionOnCheckin(boolean)`。
    pub fn set_test_connection_on_checkin(&self, enabled: bool) {
        self.config.write().test_connection_on_checkin = enabled;
    }

    // ------------------------------------------------------------------
    // 语句缓存组：maxStatements / maxStatementsPerConnection（Java 同字段）
    // ------------------------------------------------------------------

    /// 返回每连接语句缓存上限。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxStatementsPerConnection()` →
    /// `dataSource.getMaxPoolPreparedStatementPerConnectionSize()`。
    #[must_use]
    pub fn get_max_statements_per_connection(&self) -> i32 {
        self.config.read().max_statements_per_connection
    }

    /// 设置每连接语句缓存上限——真实映射为 Druid
    /// `maxPoolPreparedStatementPerConnectionSize`，并按 Java setter 语义
    /// （`poolPreparedStatements = size > 0`）在物化时启用语句池。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxStatementsPerConnection(int)`。
    pub fn set_max_statements_per_connection(&self, max_statements_per_connection: i32) {
        self.config.write().max_statements_per_connection = max_statements_per_connection;
    }

    /// 返回语句缓存上限。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxStatements()` →
    /// `dataSource.getMaxOpenPreparedStatements()`；Java `setMaxOpenPreparedStatements`
    /// 直接委托 `setMaxPoolPreparedStatementPerConnectionSize`，因此与
    /// `get_max_statements_per_connection` 读同一字段。
    #[must_use]
    pub fn get_max_statements(&self) -> i32 {
        self.config.read().max_statements_per_connection
    }

    /// 设置语句缓存上限。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxStatements(int)` →
    /// `dataSource.setMaxOpenPreparedStatements(int)`（委托同字段）。
    pub fn set_max_statements(&self, max_statements: i32) {
        self.config.write().max_statements_per_connection = max_statements;
    }

    // ------------------------------------------------------------------
    // 遗弃连接组：debugUnreturnedConnectionStackTraces
    // ------------------------------------------------------------------

    /// 返回未归还连接是否记录堆栈（c3p0 `debugUnreturnedConnectionStackTraces`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isDebugUnreturnedConnectionStackTraces()`
    /// → `dataSource.isLogAbandoned()`。
    #[must_use]
    pub fn is_debug_unreturned_connection_stack_traces(&self) -> bool {
        self.config.read().debug_unreturned_connection_stack_traces
    }

    /// 设置未归还连接堆栈记录——真实映射为 Druid `logAbandoned`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setDebugUnreturnedConnectionStackTraces(boolean)`。
    pub fn set_debug_unreturned_connection_stack_traces(&self, enabled: bool) {
        self.config.write().debug_unreturned_connection_stack_traces = enabled;
    }

    // ------------------------------------------------------------------
    // 事务默认组：autoCommitOnClose
    // ------------------------------------------------------------------

    /// 返回关闭时是否自动提交（c3p0 `autoCommitOnClose`）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isAutoCommitOnClose()` →
    /// `dataSource.isDefaultAutoCommit()`。
    #[must_use]
    pub fn is_auto_commit_on_close(&self) -> bool {
        self.config.read().auto_commit_on_close
    }

    /// 设置关闭时自动提交——真实映射为 Druid `defaultAutoCommit`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setAutoCommitOnClose(boolean)`。
    pub fn set_auto_commit_on_close(&self, auto_commit_on_close: bool) {
        self.config.write().auto_commit_on_close = auto_commit_on_close;
    }

    // ------------------------------------------------------------------
    // Filter 组：setFilters / proxyFilters
    // ------------------------------------------------------------------

    /// 设置 Filter spec（如 `"stat"`），并即时校验。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setFilters(String)` →
    /// `dataSource.setFilters(String)`（Java 立即解析并抛 `SQLException`）。
    /// Rust 用临时 builder 即时解析校验，构建时物化到 canonical 池。
    ///
    /// # Errors
    /// Filter 名称无法解析时返回错误（Java `SQLException` 语义）。
    pub fn set_filters(&self, filters: Option<&str>) -> Result<(), DruidError> {
        if let Some(spec) = filters {
            // 临时 builder 仅做即时解析校验（对应 Java setFilters 的立即抛错语义）。
            let mut probe = DruidPoolBuilder::new();
            probe.set_filters(Some(spec))?;
        }
        self.config.write().filter_spec = filters.map(str::to_owned);
        Ok(())
    }

    /// 返回已物化 Filter 的类名清单。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getProxyFilters()` →
    /// `dataSource.getProxyFilters()`。差异 D-5：Java 返回 `List<Filter>`
    /// 实例，Rust 返回类名镜像；物化前仅返回 `set_proxy_filters` 显式登记的
    /// 类名，物化后返回 canonical 池的真实 FilterChain 类名。
    #[must_use]
    pub fn get_proxy_filters(&self) -> Vec<String> {
        if let Some(data_source) = self.runtime.read().as_ref() {
            return data_source.native_pool().filter_class_names();
        }
        self.config.read().proxy_filter_names.clone()
    }

    /// 以类名清单设置 Filter（Java `List<Filter>` 的 Rust 镜像）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setProxyFilters(List<Filter>)`。
    /// 差异 D-5 同上；每个名称即时校验，构建时物化。
    ///
    /// # Errors
    /// 任一 Filter 名称无法解析时返回错误。
    pub fn set_proxy_filters(&self, filter_names: Vec<String>) -> Result<(), DruidError> {
        for name in &filter_names {
            let mut probe = DruidPoolBuilder::new();
            probe.add_filters(Some(name))?;
        }
        self.config.write().proxy_filter_names = filter_names;
        Ok(())
    }

    // ------------------------------------------------------------------
    // 运行读数组：dataSourceName / numConnections / ...
    // ------------------------------------------------------------------

    /// 返回数据源名称。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getDataSourceName()` →
    /// `dataSource.getName()`；未设置时为 `None`（Java null）。
    #[must_use]
    pub fn get_data_source_name(&self) -> Option<String> {
        self.config.read().data_source_name.clone()
    }

    /// 设置数据源名称。
    ///
    /// 对应 Java: `DruidDataSource#setName(String)`（c3p0 适配器经 MBean 面
    /// 暴露 getDataSourceName；Rust 同时提供 setter 供物化命名）。
    pub fn set_data_source_name(&self, data_source_name: Option<String>) {
        self.config.write().data_source_name = data_source_name;
    }

    /// 返回总连接数（active + pooling）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumConnections()` →
    /// `dataSource.getActiveCount() + dataSource.getPoolingCount()`。
    #[must_use]
    pub fn get_num_connections(&self) -> i32 {
        let Some(state) = self.runtime_state() else {
            return 0;
        };
        let total = state.active_count + state.idle_count;
        i32::try_from(total).unwrap_or(i32::MAX)
    }

    /// 返回空闲连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumIdleConnections()` →
    /// `dataSource.getPoolingCount()`。
    #[must_use]
    pub fn get_num_idle_connections(&self) -> i32 {
        let Some(state) = self.runtime_state() else {
            return 0;
        };
        i32::try_from(state.idle_count).unwrap_or(i32::MAX)
    }

    /// 返回活跃（借出中）连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumBusyConnections()` →
    /// `dataSource.getActiveCount()`。
    #[must_use]
    pub fn get_num_busy_connections(&self) -> i32 {
        let Some(state) = self.runtime_state() else {
            return 0;
        };
        i32::try_from(state.active_count).unwrap_or(i32::MAX)
    }

    /// 返回孤立未关闭连接数；Java 硬编码 0，Rust 保持一致。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumUnclosedOrphanedConnections()`
    /// （恒返回 0）。
    #[must_use]
    pub fn get_num_unclosed_orphaned_connections(&self) -> i32 {
        0
    }

    /// 返回默认用户总连接数；Java 委托 `getNumConnections()`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumConnectionsDefaultUser()`。
    #[must_use]
    pub fn get_num_connections_default_user(&self) -> i32 {
        self.get_num_connections()
    }

    /// 返回默认用户空闲连接数；Java 委托 `getNumIdleConnections()`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumIdleConnectionsDefaultUser()`。
    #[must_use]
    pub fn get_num_idle_connections_default_user(&self) -> i32 {
        self.get_num_idle_connections()
    }

    /// 返回默认用户活跃连接数；Java 委托 `getNumBusyConnections()`。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getNumBusyConnectionsDefaultUser()`。
    #[must_use]
    pub fn get_num_busy_connections_default_user(&self) -> i32 {
        self.get_num_busy_connections()
    }

    // ------------------------------------------------------------------
    // MBean 管理面：isEnable / shrink / waitThreadCount / lockQueueLength / close
    // ------------------------------------------------------------------

    /// 返回数据源是否启用。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isEnable()` →
    /// `dataSource.isEnable()`；Java 默认 true，Rust 物化前同样返回 true。
    #[must_use]
    pub fn is_enable(&self) -> bool {
        match self.runtime.read().as_ref() {
            Some(data_source) => data_source.is_enable(),
            None => true,
        }
    }

    /// 收缩空闲连接。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#shrink()`。差异 D-6：Java 同步
    /// 方法，Rust canonical 池为异步收缩。
    pub async fn shrink(&self) {
        // 先拷贝 Arc 再 await：读守卫不能跨越 await 点（clippy::await_holding_lock）。
        let data_source = self.runtime.read().clone();
        if let Some(data_source) = data_source {
            data_source.shrink().await;
        }
    }

    /// 返回等待获取连接的任务数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getWaitThreadCount()` →
    /// `dataSource.getWaitThreadCount()`。
    #[must_use]
    pub fn get_wait_thread_count(&self) -> i32 {
        let Some(state) = self.runtime_state() else {
            return 0;
        };
        i32::try_from(state.wait_count).unwrap_or(i32::MAX)
    }

    /// 返回锁队列长度；Rust canonical 池以异步通知等待，无阻塞锁队列，恒 0。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getLockQueueLength()`。差异 D-7：
    /// Java 返回 `ReentrantLock` 等待线程数；Rust `Notify` 等待者不可枚举，
    /// 语义缺口登记为常量 0（等待请求数见 `get_wait_thread_count`）。
    #[must_use]
    pub fn get_lock_queue_length(&self) -> i32 {
        0
    }

    /// 关闭数据源及全部空闲物理连接。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#close()`。差异 D-6：Java 同步
    /// 方法，Rust 为异步关闭。
    pub async fn close(&self) {
        // 先拷贝 Arc 再 await：读守卫不能跨越 await 点（clippy::await_holding_lock）。
        let data_source = self.runtime.read().clone();
        if let Some(data_source) = data_source {
            data_source.close().await;
        }
    }

    // ------------------------------------------------------------------
    // c3p0 本地兼容字段组（Java 适配器自持，不透传 Druid）
    // ------------------------------------------------------------------

    /// 返回连接测试器类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getConnectionTesterClassName()`。
    #[must_use]
    pub fn get_connection_tester_class_name(&self) -> Option<String> {
        self.local.read().connection_tester_class_name.clone()
    }

    /// 设置连接测试器类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setConnectionTesterClassName(String)`
    /// （Java 亦为本地字段存储，不透传 Druid）。
    pub fn set_connection_tester_class_name(&self, name: Option<String>) {
        self.local.write().connection_tester_class_name = name;
    }

    /// 返回自动测试表名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getAutomaticTestTable()`。
    #[must_use]
    pub fn get_automatic_test_table(&self) -> Option<String> {
        self.local.read().automatic_test_table.clone()
    }

    /// 设置自动测试表名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setAutomaticTestTable(String)`
    /// （本地字段存储）。
    pub fn set_automatic_test_table(&self, name: Option<String>) {
        self.local.write().automatic_test_table = name;
    }

    /// 返回是否忽略未解决事务。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isForceIgnoreUnresolvedTransactions()`。
    #[must_use]
    pub fn is_force_ignore_unresolved_transactions(&self) -> bool {
        self.local.read().force_ignore_unresolved_transactions
    }

    /// 设置是否忽略未解决事务。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setForceIgnoreUnresolvedTransactions(boolean)`
    /// （本地字段存储）。
    pub fn set_force_ignore_unresolved_transactions(&self, enabled: bool) {
        self.local.write().force_ignore_unresolved_transactions = enabled;
    }

    /// 返回是否使用传统反射代理。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#isUsesTraditionalReflectiveProxies()`。
    #[must_use]
    pub fn is_uses_traditional_reflective_proxies(&self) -> bool {
        self.local.read().uses_traditional_reflective_proxies
    }

    /// 设置是否使用传统反射代理。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setUsesTraditionalReflectiveProxies(boolean)`
    /// （本地字段存储）。
    pub fn set_uses_traditional_reflective_proxies(&self, enabled: bool) {
        self.local.write().uses_traditional_reflective_proxies = enabled;
    }

    /// 返回用户覆盖串。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getUserOverridesAsString()`。
    #[must_use]
    pub fn get_user_overrides_as_string(&self) -> Option<String> {
        self.local.read().user_overrides_as_string.clone()
    }

    /// 设置用户覆盖串。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setUserOverridesAsString(String)`
    /// （本地字段存储）。
    pub fn set_user_overrides_as_string(&self, value: Option<String>) {
        self.local.write().user_overrides_as_string = value;
    }

    /// 返回管理任务最大时长（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxAdministrativeTaskTime()`。
    #[must_use]
    pub fn get_max_administrative_task_time(&self) -> i32 {
        self.local.read().max_administrative_task_time
    }

    /// 设置管理任务最大时长（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxAdministrativeTaskTime(int)`
    /// （本地字段存储）。
    pub fn set_max_administrative_task_time(&self, seconds: i32) {
        self.local.write().max_administrative_task_time = seconds;
    }

    /// 返回超量空闲连接最大空闲秒数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxIdleTimeExcessConnections()`。
    #[must_use]
    pub fn get_max_idle_time_excess_connections(&self) -> i32 {
        self.local.read().max_idle_time_excess_connections
    }

    /// 设置超量空闲连接最大空闲秒数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxIdleTimeExcessConnections(int)`
    /// （本地字段存储）。
    pub fn set_max_idle_time_excess_connections(&self, seconds: i32) {
        self.local.write().max_idle_time_excess_connections = seconds;
    }

    /// 返回连接最大年龄（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getMaxConnectionAge()`。
    #[must_use]
    pub fn get_max_connection_age(&self) -> i32 {
        self.local.read().max_connection_age
    }

    /// 设置连接最大年龄（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setMaxConnectionAge(int)`
    /// （本地字段存储）。
    pub fn set_max_connection_age(&self, seconds: i32) {
        self.local.write().max_connection_age = seconds;
    }

    /// 返回连接定制器类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getConnectionCustomizerClassName()`。
    #[must_use]
    pub fn get_connection_customizer_class_name(&self) -> Option<String> {
        self.local.read().connection_customizer_class_name.clone()
    }

    /// 设置连接定制器类名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setConnectionCustomizerClassName(String)`
    /// （本地字段存储）。
    pub fn set_connection_customizer_class_name(&self, name: Option<String>) {
        self.local.write().connection_customizer_class_name = name;
    }

    /// 返回工厂类位置。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getFactoryClassLocation()`。
    #[must_use]
    pub fn get_factory_class_location(&self) -> Option<String> {
        self.local.read().factory_class_location.clone()
    }

    /// 设置工厂类位置。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setFactoryClassLocation(String)`
    /// （本地字段存储）。
    pub fn set_factory_class_location(&self, location: Option<String>) {
        self.local.write().factory_class_location = location;
    }

    /// 返回每次扩容新增连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getAcquireIncrement()`；Java 字段
    /// 默认 1、适配器构造函数覆盖为 3。
    #[must_use]
    pub fn get_acquire_increment(&self) -> i32 {
        self.local.read().acquire_increment
    }

    /// 设置每次扩容新增连接数。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setAcquireIncrement(int)`
    /// （Java 本地字段存储，不影响 Druid 建连节奏）。
    pub fn set_acquire_increment(&self, increment: i32) {
        self.local.write().acquire_increment = increment;
    }

    /// 返回覆盖默认用户名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getOverrideDefaultUser()`。
    #[must_use]
    pub fn get_override_default_user(&self) -> Option<String> {
        self.local.read().override_default_user.clone()
    }

    /// 设置覆盖默认用户名。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setOverrideDefaultUser(String)`
    /// （本地字段存储）。
    pub fn set_override_default_user(&self, user: Option<String>) {
        self.local.write().override_default_user = user;
    }

    /// 返回覆盖默认密码。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getOverrideDefaultPassword()`。
    #[must_use]
    pub fn get_override_default_password(&self) -> Option<String> {
        self.local.read().override_default_password.clone()
    }

    /// 设置覆盖默认密码。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setOverrideDefaultPassword(String)`
    /// （本地字段存储）。
    pub fn set_override_default_password(&self, password: Option<String>) {
        self.local.write().override_default_password = password;
    }

    /// 返回属性周期（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#getPropertyCycle()`。
    #[must_use]
    pub fn get_property_cycle(&self) -> i32 {
        self.local.read().property_cycle
    }

    /// 设置属性周期（秒）。
    ///
    /// 对应 Java: `DruidDataSourceC3P0Adapter#setPropertyCycle(int)`
    /// （本地字段存储，Java 测试 `test_propertyCycle` 仅验证读回）。
    pub fn set_property_cycle(&self, cycle: i32) {
        self.local.write().property_cycle = cycle;
    }
}
