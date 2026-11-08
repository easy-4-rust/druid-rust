//! ADR-CRATE-004 方案 B2 议题 1 合同测试：`FilterChainOps` 装配/调用合同
//! 可被独立（非 druid）上下文实现与驱动。
//!
//! 证明四件事：
//! 1. **装配合同**：三类槽位保持注册顺序，类名登记与大小写敏感去重查询、
//!    三视图联合装配、计数与空判定（对应 Java `FilterManager#loadFilter`）；
//! 2. **顺序语义**（内核默认实现 = 合同的可执行定义）：执行前置按注册顺序、
//!    失败时对已完成前缀**逆序**通知 `before_execute_error`；执行后置按
//!    **逆序**分发、不短路、返回首个错误；批次/事件/SQL 折叠/属性读取同构；
//! 3. **生命周期**：`init`/`configure` 首错中止，`destroy` 不因单个失败中止；
//! 4. **池生命周期四钩子与 Clob/Callable 族**：签名以 `C::Connection`/
//!    `C::Error` 表达，独立上下文（非 `DruidPooledConnection`）可完整实现
//!    与驱动——内核合同不绑定产品运行时。
//!
//! 结果集链级 dispatch（ResultSetFilter）不在 B2 合同内（B1 未桥接该
//! trait），故 `ResultSetObject` 在参考实现中绑定为空槽位占位类型。
//! 签名引用内核 `Connection`/`Statement` trait 对象的方法（连接警告、
//! metadata、LOB 创建、语句批清除/改写/警告族）在参考实现中语义成形但
//! 不被本测试驱动：测试上下文不构造完整 `dyn Connection`/`dyn Statement`
//! 实例，其运行时语义由 `druid` 侧委托实现（`chain_ops.rs`）与既有
//! parity 测试锚定。
//!
//! 对应 Java: com.alibaba.druid.filter.FilterChainImpl（内核侧投影合同）。

use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::{RdbcError, SqlWarning};
use druid_rdbc::filter::{
    AfterFilter, BatchExecContext, BatchExecKind, BeforeFilter, ConnectionEvent,
    ConnectionEventContext, ExecContext, ExecOperation, FilterChainOps, FilterContext,
    StatementEvent, StatementEventContext, StatementPropertyEvent,
};
use druid_rdbc::resource::{RdbcClob, RdbcInputStream, RdbcOutputStream, RdbcReader, RdbcWriter};
use druid_rdbc::statement::ExecResult;
use druid_rdbc::types::{RdbcString, Value};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ───────────────────────── 独立测试上下文 ─────────────────────────

/// 独立测试连接：非 `DruidPooledConnection`，证明合同不绑定产品运行时。
#[derive(Debug)]
struct TestConnection {
    id: u64,
    recycled: bool,
}

/// 独立测试错误类型（Clone 满足 `after_batch` 的方法级 `C::Error: Clone` 上界）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct TestError(String);

impl std::fmt::Display for TestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 独立测试上下文：`Connection`/`Error` 均非 druid 侧类型。
struct TestCtx;

impl FilterContext for TestCtx {
    type Connection = TestConnection;
    type Error = TestError;
}

/// 调用记录器：断言分发顺序与降级路径。
type Recorder = Arc<Mutex<Vec<String>>>;

fn recorder() -> Recorder {
    Arc::new(Mutex::new(Vec::new()))
}

fn recorded(log: &Recorder) -> Vec<String> {
    log.lock().expect("recorder mutex").clone()
}

// ───────────────────────── 探针过滤器 ─────────────────────────

/// 可编程失败点的双视图探针过滤器。
#[derive(Default, Clone)]
struct ProbeSpec {
    fail_before: bool,
    fail_batch: bool,
    fail_property_read: bool,
    fail_init: bool,
    fail_config: bool,
    fail_destroy: bool,
    fail_after: bool,
    fail_after_batch: bool,
}

struct ProbeFilter {
    label: &'static str,
    log: Recorder,
    spec: ProbeSpec,
}

impl ProbeFilter {
    fn new(label: &'static str, log: &Recorder) -> Arc<Self> {
        Arc::new(Self {
            label,
            log: Arc::clone(log),
            spec: ProbeSpec::default(),
        })
    }

    fn with_spec(label: &'static str, log: &Recorder, spec: ProbeSpec) -> Arc<Self> {
        Arc::new(Self {
            label,
            log: Arc::clone(log),
            spec,
        })
    }
}

#[async_trait::async_trait]
impl BeforeFilter<TestCtx> for ProbeFilter {
    fn name(&self) -> &str {
        self.label
    }

    async fn before(&self, _context: &mut ExecContext<'_>) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before:{}", self.label));
        self.spec
            .fail_before
            .then(|| Err(TestError(format!("before:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    async fn before_execute_error(
        &self,
        _context: &ExecContext<'_>,
        _error: &TestError,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before_error:{}", self.label));
        Ok(())
    }

    async fn before_batch(&self, _context: &mut BatchExecContext<'_>) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before_batch:{}", self.label));
        self.spec
            .fail_batch
            .then(|| Err(TestError(format!("before_batch:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    async fn before_batch_error(
        &self,
        _context: &BatchExecContext<'_>,
        _error: &TestError,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before_batch_error:{}", self.label));
        Ok(())
    }

    fn standard_statement_property_read(
        &self,
        _event: &StatementPropertyEvent,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("property_read:{}", self.label));
        self.spec
            .fail_property_read
            .then(|| Err(TestError(format!("property_read:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    fn prepare_statement_sql(&self, sql: &str) -> Result<String, TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("prepare:{}", self.label));
        Ok(format!("{sql}|{}", self.label))
    }

    fn statement_add_batch_sql(&self, sql: &str) -> Result<String, TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("add_batch:{}", self.label));
        Ok(format!("{sql}|{}", self.label))
    }

    async fn on_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
    ) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "conn_event:{}:{}",
            self.label, context.connection_id
        ));
        Ok(())
    }

    async fn on_statement_event_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "stmt_event:{}:{}:{}",
            self.label, context.connection_id, context.statement_id
        ));
        Ok(())
    }

    fn on_statement_close_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "stmt_close:{}:{}:{}",
            self.label, context.connection_id, context.statement_id
        ));
        Ok(())
    }

    async fn init(&self) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("init:{}", self.label));
        self.spec
            .fail_init
            .then(|| Err(TestError(format!("init:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    fn config_from_properties(
        &self,
        _properties: &HashMap<String, String>,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("config:{}", self.label));
        self.spec
            .fail_config
            .then(|| Err(TestError(format!("config:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    async fn destroy(&self) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("destroy:{}", self.label));
        self.spec
            .fail_destroy
            .then(|| Err(TestError(format!("destroy:{}", self.label))))
            .unwrap_or(Ok(()))
    }
}

#[async_trait::async_trait]
impl AfterFilter<TestCtx> for ProbeFilter {
    fn name(&self) -> &str {
        self.label
    }

    async fn after(
        &self,
        _context: &ExecContext<'_>,
        _result: &Result<ExecResult, TestError>,
        _elapsed: Duration,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("after:{}", self.label));
        self.spec
            .fail_after
            .then(|| Err(TestError(format!("after:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    async fn after_batch(
        &self,
        _context: &BatchExecContext<'_>,
        _result: &Result<Vec<i32>, TestError>,
        _elapsed: Duration,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("after_batch:{}", self.label));
        self.spec
            .fail_after_batch
            .then(|| Err(TestError(format!("after_batch:{}", self.label))))
            .unwrap_or(Ok(()))
    }

    async fn after_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
        _elapsed: Duration,
    ) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "after_conn_event:{}:{}",
            self.label, context.connection_id
        ));
        Ok(())
    }
}

// ───────────────────────── 结果集槽位占位 ─────────────────────────

/// 结果集槽位占位：B2 合同不含结果集链级 dispatch（见模块注释）。
struct NoResultSet;

// ───────────────────────── 池/Clob 终端 ─────────────────────────

/// 独立数据源直取终端。
struct TestDataSourceTerminal {
    log: Recorder,
    next_id: u64,
}

impl TestDataSourceTerminal {
    async fn get_connection_direct(&self, max_wait: Duration) -> Result<TestConnection, TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("terminal_get_connection:{max_wait:?}"));
        Ok(TestConnection {
            id: self.next_id,
            recycled: false,
        })
    }
}

/// 探针驱动工厂：记录收到的属性，永不产出真实连接（错误路径可驱动）。
#[derive(Default)]
struct ProbeFactory {
    seen_properties: Mutex<Vec<HashMap<String, String>>>,
}

#[async_trait::async_trait]
impl ConnectionFactory for ProbeFactory {
    async fn create(&self) -> Result<Box<dyn druid_rdbc::connection::Connection>, RdbcError> {
        Err(RdbcError::DriverError(
            "probe factory has no connection".into(),
        ))
    }

    async fn create_with_properties(
        &self,
        properties: &HashMap<String, String>,
    ) -> Result<Box<dyn druid_rdbc::connection::Connection>, RdbcError> {
        self.seen_properties
            .lock()
            .expect("probe factory mutex")
            .push(properties.clone());
        Err(RdbcError::DriverError(
            "probe factory has no connection".into(),
        ))
    }

    fn name(&self) -> &str {
        "ProbeFactory"
    }
}

/// 独立 Clob 终端：记录操作序列并返回罐头值。
struct TestClobTerminal {
    log: Recorder,
}

impl TestClobTerminal {
    fn mark(&self, op: &str) {
        self.log.lock().expect("recorder mutex").push(op.to_owned());
    }
}

/// 独立资源治理束（LobGovernance 绑定占位）。
#[allow(dead_code)]
struct TestGovernance(u8);

/// 独立建链产物（Opened 绑定）。
#[allow(dead_code)]
#[derive(Debug)]
struct TestOpened(u64);

/// 独立字符写入器：满足 `RdbcWriter::new` 的 `CharacterWriter` 上界。
#[derive(Debug)]
struct TestWriter;

impl druid_rdbc::extensions::CharacterWriter for TestWriter {
    fn write_utf16(&mut self, _code_units: &[u16]) -> Result<usize, RdbcError> {
        Ok(0)
    }

    fn flush(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }
}

// ───────────────────────── 留驻钩子分发 ─────────────────────────

/// 留驻面（池生命周期/Clob/Callable）的测试钩子：内核 [`BeforeFilter`] 不含
/// 这些成员（签名引用产品运行时调用链），参考实现经本 trait 演示合同语义
/// ——注册顺序分发、可短路、末端耗尽放行。
#[async_trait::async_trait]
trait RetainedHook: Send + Sync {
    /// 钩子标识；参考实现仅记录用途，合同分发不依赖。
    #[allow(dead_code)]
    fn label(&self) -> &'static str;

    async fn data_source_get_connection(
        &self,
        chain: &mut GetConnectionChain<'_>,
        _max_wait: Duration,
    ) -> Result<TestConnection, TestError> {
        chain.next().await
    }

    async fn data_source_release_connection(
        &self,
        chain: &mut ReleaseChain<'_>,
    ) -> Result<(), TestError> {
        chain.next().await
    }

    async fn connection_open(&self, chain: &mut OpenChain<'_>) -> Result<TestOpened, TestError> {
        chain.next().await
    }

    async fn callable_was_null(&self, chain: &mut WasNullChain<'_>) -> Result<bool, TestError> {
        chain.next().await
    }

    async fn clob_length(&self, chain: &mut ClobChain<'_>) -> Result<i64, TestError> {
        chain.next().await
    }
}

struct RecordingHook {
    label: &'static str,
    log: Recorder,
    short_circuit_get: bool,
    short_circuit_was_null: bool,
    wrap_clob: bool,
    mutate_open_properties: bool,
}

#[async_trait::async_trait]
impl RetainedHook for RecordingHook {
    fn label(&self) -> &'static str {
        self.label
    }

    async fn data_source_get_connection(
        &self,
        chain: &mut GetConnectionChain<'_>,
        _max_wait: Duration,
    ) -> Result<TestConnection, TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("hook_pre:{}", self.label));
        let result = if self.short_circuit_get {
            Ok(TestConnection {
                id: 99,
                recycled: false,
            })
        } else {
            chain.next().await
        };
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("hook_post:{}", self.label));
        result
    }

    async fn connection_open(&self, chain: &mut OpenChain<'_>) -> Result<TestOpened, TestError> {
        if self.mutate_open_properties {
            chain
                .properties
                .insert("hook_touched".to_owned(), self.label.to_owned());
        }
        chain.next().await
    }

    async fn callable_was_null(&self, chain: &mut WasNullChain<'_>) -> Result<bool, TestError> {
        if self.short_circuit_was_null {
            return Ok(true);
        }
        chain.next().await
    }

    async fn clob_length(&self, chain: &mut ClobChain<'_>) -> Result<i64, TestError> {
        if !self.wrap_clob {
            return chain.next().await;
        }
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("clob_pre:{}", self.label));
        let value = chain.next().await;
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("clob_post:{}", self.label));
        value
    }
}

/// 获取连接分发链（注册顺序，末端为数据源直取）。
struct GetConnectionChain<'a> {
    hooks: &'a [Arc<dyn RetainedHook>],
    position: usize,
    terminal: &'a TestDataSourceTerminal,
}

impl GetConnectionChain<'_> {
    async fn next(&mut self) -> Result<TestConnection, TestError> {
        if let Some(hook) = self.hooks.get(self.position) {
            self.position += 1;
            hook.data_source_get_connection(self, Duration::from_millis(25))
                .await
        } else {
            self.terminal
                .get_connection_direct(Duration::from_millis(25))
                .await
        }
    }
}

/// 归还连接分发链（末端为连接自身回收入口）。
struct ReleaseChain<'a> {
    hooks: &'a [Arc<dyn RetainedHook>],
    position: usize,
    connection: &'a mut TestConnection,
}

impl ReleaseChain<'_> {
    async fn next(&mut self) -> Result<(), TestError> {
        if let Some(hook) = self.hooks.get(self.position) {
            self.position += 1;
            hook.data_source_release_connection(self).await
        } else {
            self.connection.recycled = true;
            Ok(())
        }
    }
}

/// 建立连接分发链（末端为工厂 + 登录超时 + ID 分配）。
struct OpenChain<'a> {
    hooks: &'a [Arc<dyn RetainedHook>],
    position: usize,
    factory: &'a dyn ConnectionFactory,
    properties: &'a mut HashMap<String, String>,
    login_timeout_seconds: i32,
    next_connection_id: &'a mut (dyn FnMut() -> u64 + Send),
}

impl OpenChain<'_> {
    async fn next(&mut self) -> Result<TestOpened, TestError> {
        if let Some(hook) = self.hooks.get(self.position) {
            self.position += 1;
            return hook.connection_open(self).await;
        }
        let connection_id = (self.next_connection_id)();
        let _ = self.login_timeout_seconds;
        match self.factory.create_with_properties(self.properties).await {
            // 测试工厂永不产出真实连接：成功分支需产品 `dyn Connection`
            // 实例，内核合同测试不构造（见模块注释）。
            Ok(_) => Err(TestError("probe factory never yields a connection".into())),
            Err(error) => {
                let _ = connection_id;
                Err(TestError(format!("driver:{error}")))
            }
        }
    }
}

/// Callable NULL 读取分发链（末端为惰性驱动读取，仅在最末层调用一次）。
struct WasNullChain<'a> {
    hooks: &'a [Arc<dyn RetainedHook>],
    position: usize,
    terminal: &'a mut (dyn FnMut() -> Result<bool, TestError> + Send),
}

impl WasNullChain<'_> {
    async fn next(&mut self) -> Result<bool, TestError> {
        if let Some(hook) = self.hooks.get(self.position) {
            self.position += 1;
            hook.callable_was_null(self).await
        } else {
            (self.terminal)()
        }
    }
}

/// Clob 分发链（注册顺序，末端为 [`TestClobTerminal`] 原生操作）。
struct ClobChain<'a> {
    hooks: &'a [Arc<dyn RetainedHook>],
    position: usize,
    terminal: &'a TestClobTerminal,
}

impl ClobChain<'_> {
    async fn next(&mut self) -> Result<i64, TestError> {
        if let Some(hook) = self.hooks.get(self.position) {
            self.position += 1;
            return hook.clob_length(self).await;
        }
        self.terminal.mark("terminal_clob_length");
        Ok(42)
    }
}

// ───────────────────────── 参考链实现 ─────────────────────────

/// 内核合同的参考实现：三类槽位 + 类名登记 + 留驻钩子列表。
struct VecChain {
    before: Vec<Arc<dyn BeforeFilter<TestCtx>>>,
    after: Vec<Arc<dyn AfterFilter<TestCtx>>>,
    result_set: Vec<Arc<NoResultSet>>,
    class_names: Vec<String>,
    retained: Vec<Arc<dyn RetainedHook>>,
}

impl VecChain {
    fn new() -> Self {
        Self {
            before: Vec::new(),
            after: Vec::new(),
            result_set: Vec::new(),
            class_names: Vec::new(),
            retained: Vec::new(),
        }
    }
}

#[async_trait::async_trait]
impl FilterChainOps<TestCtx> for VecChain {
    type BeforeObject = dyn BeforeFilter<TestCtx>;
    type AfterObject = dyn AfterFilter<TestCtx>;
    type ResultSetObject = NoResultSet;
    type DataSourceTerminal = TestDataSourceTerminal;
    type ClobTerminal = TestClobTerminal;
    type LobGovernance = TestGovernance;
    type RegisteredBlob = String;
    type RegisteredClob = String;
    type RegisteredNClob = String;
    type Opened = TestOpened;

    fn chain_is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty() && self.result_set.is_empty()
    }

    fn chain_before_count(&self) -> usize {
        self.before.len()
    }

    fn chain_after_count(&self) -> usize {
        self.after.len()
    }

    fn chain_result_set_count(&self) -> usize {
        self.result_set.len()
    }

    fn chain_filter_class_names(&self) -> &[String] {
        &self.class_names
    }

    fn chain_contains_filter_class_name(&self, class_name: &str) -> bool {
        self.class_names
            .iter()
            .any(|existing| existing == class_name)
    }

    fn chain_before_filters(&self) -> &[Arc<Self::BeforeObject>] {
        &self.before
    }

    fn chain_after_filters(&self) -> &[Arc<Self::AfterObject>] {
        &self.after
    }

    fn chain_result_set_filters(&self) -> &[Arc<Self::ResultSetObject>] {
        &self.result_set
    }

    fn chain_add_before(&mut self, filter: Arc<Self::BeforeObject>) {
        self.before.push(filter);
    }

    fn chain_add_after(&mut self, filter: Arc<Self::AfterObject>) {
        self.after.push(filter);
    }

    fn chain_add_result_set(&mut self, filter: Arc<Self::ResultSetObject>) {
        self.result_set.push(filter);
    }

    fn chain_add_registered_filter(
        &mut self,
        class_name: String,
        before: Arc<Self::BeforeObject>,
        after: Arc<Self::AfterObject>,
        result_set: Arc<Self::ResultSetObject>,
    ) {
        self.class_names.push(class_name);
        self.before.push(before);
        self.after.push(after);
        self.result_set.push(result_set);
    }

    async fn chain_init_filters(&self) -> Result<(), TestError> {
        for filter in &self.before {
            filter.init().await?;
        }
        Ok(())
    }

    async fn chain_configure_filters(
        &self,
        properties: &HashMap<String, String>,
        system_properties: &HashMap<String, String>,
    ) -> Result<(), TestError> {
        for filter in &self.before {
            filter.config_from_properties(properties)?;
            filter.config_from_system_properties(system_properties)?;
        }
        Ok(())
    }

    async fn chain_destroy_filters(&self) {
        for filter in &self.before {
            if let Err(error) = filter.destroy().await {
                // 合同：单个过滤器销毁失败不中止，逐个记录后继续。
                self.log_destroy_failure(&error);
            }
        }
    }

    // ───────── 池生命周期四钩子（C::Connection = TestConnection） ─────────

    async fn chain_data_source_get_connection(
        &self,
        terminal: &TestDataSourceTerminal,
        _max_wait: Duration,
    ) -> Result<TestConnection, TestError> {
        let mut chain = GetConnectionChain {
            hooks: &self.retained,
            position: 0,
            terminal,
        };
        chain.next().await
    }

    async fn chain_data_source_release_connection(
        &self,
        connection: &mut TestConnection,
    ) -> Result<(), TestError> {
        let mut chain = ReleaseChain {
            hooks: &self.retained,
            position: 0,
            connection,
        };
        chain.next().await
    }

    async fn chain_connection_open(
        &self,
        factory: &dyn ConnectionFactory,
        properties: &mut HashMap<String, String>,
        login_timeout_seconds: i32,
        next_connection_id: &mut (dyn FnMut() -> u64 + Send),
    ) -> Result<TestOpened, TestError> {
        let mut chain = OpenChain {
            hooks: &self.retained,
            position: 0,
            factory,
            properties,
            login_timeout_seconds,
            next_connection_id,
        };
        chain.next().await
    }

    async fn chain_connection_close(
        &self,
        _factory: &dyn ConnectionFactory,
        _physical: &mut Box<dyn druid_rdbc::connection::Connection>,
        _connection_id: u64,
        _connection_age: Duration,
    ) -> Result<(), TestError> {
        // 语义成形但本测试不驱动：不构造 `dyn Connection` 实例（模块注释）。
        Err(TestError(
            "connection_close terminal is product-side".into(),
        ))
    }

    async fn chain_connection_get_warnings(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
    ) -> Result<Option<SqlWarning>, TestError> {
        Err(TestError(
            "connection_get_warnings terminal is product-side".into(),
        ))
    }

    async fn chain_connection_clear_warnings(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
    ) -> Result<(), TestError> {
        Err(TestError(
            "connection_clear_warnings terminal is product-side".into(),
        ))
    }

    async fn chain_standard_connection_get_meta_data(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
        _connection_id: u64,
    ) -> Result<Box<dyn druid_rdbc::metadata::DatabaseMetaData>, TestError> {
        Err(TestError("get_meta_data terminal is product-side".into()))
    }

    async fn chain_connection_create_blob(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
        _governance: &TestGovernance,
    ) -> Result<String, TestError> {
        Err(TestError("create_blob terminal is product-side".into()))
    }

    async fn chain_connection_create_clob(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
        _governance: &TestGovernance,
    ) -> Result<String, TestError> {
        Err(TestError("create_clob terminal is product-side".into()))
    }

    async fn chain_connection_create_n_clob(
        &self,
        _connection: &mut dyn druid_rdbc::connection::Connection,
        _governance: &TestGovernance,
    ) -> Result<String, TestError> {
        Err(TestError("create_n_clob terminal is product-side".into()))
    }

    // ───────── 标准语句/Callable 族 ─────────

    async fn chain_standard_statement_clear_batch(
        &self,
        _statement: &mut dyn druid_rdbc::statement::Statement,
    ) -> Result<(), TestError> {
        Err(TestError("statement terminal is product-side".into()))
    }

    async fn chain_standard_statement_mutation(
        &self,
        _statement: &mut dyn druid_rdbc::statement::Statement,
        mutation: druid_rdbc::filter::StatementMutation,
    ) -> Result<druid_rdbc::filter::StatementMutation, TestError> {
        // 测试上下文无 `dyn Statement` 实例：空钩子语义下原样放行。
        Ok(mutation)
    }

    async fn chain_standard_callable_was_null(
        &self,
        terminal: &mut (dyn FnMut() -> Result<bool, TestError> + Send),
    ) -> Result<bool, TestError> {
        let mut chain = WasNullChain {
            hooks: &self.retained,
            position: 0,
            terminal,
        };
        chain.next().await
    }

    async fn chain_standard_statement_get_warnings(
        &self,
        _statement: &mut dyn druid_rdbc::statement::Statement,
    ) -> Result<Option<SqlWarning>, TestError> {
        Err(TestError("statement terminal is product-side".into()))
    }

    async fn chain_standard_statement_clear_warnings(
        &self,
        _statement: &mut dyn druid_rdbc::statement::Statement,
    ) -> Result<(), TestError> {
        Err(TestError("statement terminal is product-side".into()))
    }

    // ───────── Clob 族（终端为 TestClobTerminal，可完整驱动） ─────────

    async fn chain_clob_length(&self, wrapper: &TestClobTerminal) -> Result<i64, TestError> {
        let mut chain = ClobChain {
            hooks: &self.retained,
            position: 0,
            terminal: wrapper,
        };
        chain.next().await
    }

    async fn chain_clob_get_sub_string(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
        _length: i32,
    ) -> Result<RdbcString, TestError> {
        wrapper.mark("terminal_clob_get_sub_string");
        Ok(RdbcString::from_rust_str("abc"))
    }

    async fn chain_clob_get_character_stream(
        &self,
        wrapper: &TestClobTerminal,
    ) -> Result<RdbcReader, TestError> {
        wrapper.mark("terminal_clob_get_character_stream");
        Ok(RdbcReader::from_string("reader"))
    }

    async fn chain_clob_get_ascii_stream(
        &self,
        wrapper: &TestClobTerminal,
    ) -> Result<RdbcInputStream, TestError> {
        wrapper.mark("terminal_clob_get_ascii_stream");
        Ok(RdbcInputStream::from_bytes(b"ascii"))
    }

    async fn chain_clob_get_character_stream_range(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
        _length: i64,
    ) -> Result<RdbcReader, TestError> {
        wrapper.mark("terminal_clob_get_character_stream_range");
        Ok(RdbcReader::from_string("range"))
    }

    async fn chain_clob_position_string(
        &self,
        wrapper: &TestClobTerminal,
        _pattern: &RdbcString,
        _start: i64,
    ) -> Result<Option<i64>, TestError> {
        wrapper.mark("terminal_clob_position_string");
        Ok(Some(3))
    }

    async fn chain_clob_position_clob(
        &self,
        _wrapper: &TestClobTerminal,
        _pattern: &RdbcClob,
        _start: i64,
    ) -> Result<Option<i64>, TestError> {
        // 语义成形但本测试不驱动：测试上下文不构造 `RdbcClob`（模块注释）。
        Err(TestError("position_clob terminal is product-side".into()))
    }

    async fn chain_clob_set_string(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
        _value: &RdbcString,
    ) -> Result<i32, TestError> {
        wrapper.mark("terminal_clob_set_string");
        Ok(3)
    }

    async fn chain_clob_set_string_range(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
        _value: &RdbcString,
        _offset: i32,
        _length: i32,
    ) -> Result<i32, TestError> {
        wrapper.mark("terminal_clob_set_string_range");
        Ok(4)
    }

    async fn chain_clob_set_ascii_stream(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
    ) -> Result<RdbcOutputStream, TestError> {
        wrapper.mark("terminal_clob_set_ascii_stream");
        Ok(RdbcOutputStream::new(Cursor::new(Vec::new())))
    }

    async fn chain_clob_set_character_stream(
        &self,
        wrapper: &TestClobTerminal,
        _position: i64,
    ) -> Result<RdbcWriter, TestError> {
        wrapper.mark("terminal_clob_set_character_stream");
        Ok(RdbcWriter::new(TestWriter))
    }

    async fn chain_clob_truncate(
        &self,
        wrapper: &TestClobTerminal,
        _length: i64,
    ) -> Result<(), TestError> {
        wrapper.mark("terminal_clob_truncate");
        Ok(())
    }

    async fn chain_clob_free(&self, wrapper: &TestClobTerminal) -> Result<(), TestError> {
        wrapper.mark("terminal_clob_free");
        Ok(())
    }
}

impl VecChain {
    /// 合同允许实现方自选销毁失败记录通道；参考实现写入其日志。
    fn log_destroy_failure(&self, error: &TestError) {
        // 参考实现的记录通道即过滤器日志自身；仅用于表明失败被吞掉后继续。
        let _ = error;
    }
}

// ───────────────────────── 构造辅助 ─────────────────────────

fn exec_context(params: &[Value]) -> ExecContext<'_> {
    ExecContext {
        connection_id: 1,
        statement_id: Some(2),
        sql: "select 1".to_owned(),
        params,
        prepared_parameters: None,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
        operation: ExecOperation::Execute,
    }
}

fn batch_context(parameter_sets: &[Vec<Value>]) -> BatchExecContext<'_> {
    BatchExecContext {
        connection_id: 1,
        statement_id: Some(2),
        sql: "batch",
        statements: &[],
        parameter_sets,
        prepared_parameter_sets: None,
        kind: BatchExecKind::Statement,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
    }
}

// ───────────────────────── 合同断言 ─────────────────────────

#[tokio::test]
async fn assembly_registration_order_and_dedup_query() {
    let log = recorder();
    let mut chain = VecChain::new();
    assert!(chain.chain_is_empty());

    chain.chain_add_registered_filter(
        "com.test.StatFilter".to_owned(),
        ProbeFilter::new("stat", &log),
        ProbeFilter::new("stat", &log),
        Arc::new(NoResultSet),
    );
    chain.chain_add_before(ProbeFilter::new("extra", &log));
    chain.chain_add_after(ProbeFilter::new("extra", &log));

    assert!(!chain.chain_is_empty());
    assert_eq!(chain.chain_before_count(), 2);
    assert_eq!(chain.chain_after_count(), 2);
    assert_eq!(chain.chain_result_set_count(), 1);
    assert_eq!(
        chain.chain_filter_class_names(),
        ["com.test.StatFilter".to_owned()]
    );
    assert!(chain.chain_contains_filter_class_name("com.test.StatFilter"));
    // Java FilterManager#existsFilter 语义：区分大小写。
    assert!(!chain.chain_contains_filter_class_name("com.test.statfilter"));

    let before_labels: Vec<&str> = chain
        .chain_before_filters()
        .iter()
        .map(|filter| filter.name())
        .collect();
    assert_eq!(before_labels, ["stat", "extra"]);
    let after_labels: Vec<&str> = chain
        .chain_after_filters()
        .iter()
        .map(|filter| filter.name())
        .collect();
    assert_eq!(after_labels, ["stat", "extra"]);
}

#[tokio::test]
async fn init_and_configure_abort_on_first_error_in_registration_order() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_init = ProbeSpec {
        fail_init: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_before(ProbeFilter::with_spec("b", &log, fail_init));
    chain.chain_add_before(ProbeFilter::new("c", &log));

    let error = chain
        .chain_init_filters()
        .await
        .expect_err("init should abort");
    assert_eq!(error, TestError("init:b".into()));
    assert_eq!(recorded(&log), ["init:a".to_owned(), "init:b".to_owned()]);

    let log2 = recorder();
    let mut chain2 = VecChain::new();
    let fail_config = ProbeSpec {
        fail_config: true,
        ..ProbeSpec::default()
    };
    chain2.chain_add_before(ProbeFilter::new("a", &log2));
    chain2.chain_add_before(ProbeFilter::with_spec("b", &log2, fail_config));
    chain2.chain_add_before(ProbeFilter::new("c", &log2));
    let error = chain2
        .chain_configure_filters(&HashMap::new(), &HashMap::new())
        .await
        .expect_err("configure should abort");
    assert_eq!(error, TestError("config:b".into()));
    assert_eq!(
        recorded(&log2),
        ["config:a".to_owned(), "config:b".to_owned()]
    );
}

#[tokio::test]
async fn destroy_continues_after_individual_failures() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_destroy = ProbeSpec {
        fail_destroy: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_before(ProbeFilter::with_spec("a", &log, fail_destroy.clone()));
    chain.chain_add_before(ProbeFilter::new("b", &log));
    chain.chain_add_before(ProbeFilter::with_spec("c", &log, fail_destroy));

    chain.chain_destroy_filters().await;
    assert_eq!(
        recorded(&log),
        [
            "destroy:a".to_owned(),
            "destroy:b".to_owned(),
            "destroy:c".to_owned()
        ]
    );
}

#[tokio::test]
async fn before_execute_follows_registration_order_with_reverse_unwind() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_before = ProbeSpec {
        fail_before: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_before(ProbeFilter::new("b", &log));
    chain.chain_add_before(ProbeFilter::with_spec("c", &log, fail_before));
    chain.chain_add_before(ProbeFilter::new("d", &log));

    let params: Vec<Value> = Vec::new();
    let mut context = exec_context(&params);
    let error = chain
        .chain_before_execute(&mut context)
        .await
        .expect_err("c fails");
    assert_eq!(error, TestError("before:c".into()));
    assert_eq!(
        recorded(&log),
        [
            "before:a".to_owned(),
            "before:b".to_owned(),
            "before:c".to_owned(),
            "before_error:b".to_owned(),
            "before_error:a".to_owned(),
        ]
    );
}

#[tokio::test]
async fn after_execute_runs_in_reverse_without_short_circuit() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_after = ProbeSpec {
        fail_after: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_after(ProbeFilter::new("a", &log));
    chain.chain_add_after(ProbeFilter::with_spec("b", &log, fail_after));
    chain.chain_add_after(ProbeFilter::new("c", &log));

    let context = exec_context(&[]);
    let result: Result<ExecResult, TestError> = Ok(ExecResult {
        rows_affected: 1,
        last_insert_id: None,
        row_count: None,
    });
    let error = chain
        .chain_after_execute(&context, &result, Duration::from_millis(1))
        .await
        .expect_err("b fails; first error returned");
    assert_eq!(error, TestError("after:b".into()));
    // 全部执行（不短路），逆序分发。
    assert_eq!(
        recorded(&log),
        [
            "after:c".to_owned(),
            "after:b".to_owned(),
            "after:a".to_owned(),
        ]
    );
}

#[tokio::test]
async fn batch_unwind_and_after_batch_reverse_match_exec_semantics() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_batch = ProbeSpec {
        fail_batch: true,
        ..ProbeSpec::default()
    };
    let fail_after_batch = ProbeSpec {
        fail_after_batch: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_before(ProbeFilter::with_spec("b", &log, fail_batch));
    chain.chain_add_after(ProbeFilter::new("a", &log));
    chain.chain_add_after(ProbeFilter::with_spec("b", &log, fail_after_batch));

    let parameter_sets: Vec<Vec<Value>> = vec![Vec::new()];
    let mut context = batch_context(&parameter_sets);
    let error = chain
        .chain_before_batch(&mut context)
        .await
        .expect_err("b fails");
    assert_eq!(error, TestError("before_batch:b".into()));
    assert_eq!(
        recorded(&log),
        [
            "before_batch:a".to_owned(),
            "before_batch:b".to_owned(),
            "before_batch_error:a".to_owned(),
        ]
    );

    let result: Result<Vec<i32>, TestError> = Ok(vec![1, 1]);
    let error = chain
        .chain_after_batch(&context, &result, Duration::from_millis(1))
        .await
        .expect_err("after_batch reverse reports first (reverse-order) error");
    assert_eq!(error, TestError("after_batch:b".into()));
}

#[tokio::test]
async fn sql_folds_run_in_registration_order() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_before(ProbeFilter::new("b", &log));

    let prepared = chain
        .chain_prepare_statement_sql("s")
        .await
        .expect("fold ok");
    assert_eq!(prepared, "s|a|b");
    let batch_sql = chain
        .chain_statement_add_batch_sql("s")
        .await
        .expect("fold ok");
    assert_eq!(batch_sql, "s|a|b");
    assert_eq!(
        recorded(&log),
        [
            "prepare:a".to_owned(),
            "prepare:b".to_owned(),
            "add_batch:a".to_owned(),
            "add_batch:b".to_owned(),
        ]
    );
}

#[tokio::test]
async fn property_read_aborts_on_first_error() {
    let log = recorder();
    let mut chain = VecChain::new();
    let fail_property = ProbeSpec {
        fail_property_read: true,
        ..ProbeSpec::default()
    };
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_before(ProbeFilter::with_spec("b", &log, fail_property));
    chain.chain_add_before(ProbeFilter::new("c", &log));

    let event = StatementPropertyEvent::GetMaxRows;
    let error = chain
        .chain_standard_statement_property_read(&event)
        .await
        .expect_err("b fails");
    assert_eq!(error, TestError("property_read:b".into()));
    assert_eq!(
        recorded(&log),
        ["property_read:a".to_owned(), "property_read:b".to_owned()]
    );
}

#[tokio::test]
async fn connection_and_statement_events_carry_identity() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.chain_add_before(ProbeFilter::new("a", &log));
    chain.chain_add_after(ProbeFilter::new("a", &log));

    chain
        .chain_before_connection_event_with_identity(9, &ConnectionEvent::Commit)
        .await
        .expect("before event ok");
    chain
        .chain_after_connection_event_with_identity(9, &ConnectionEvent::Commit, Duration::ZERO)
        .await
        .expect("after event ok");
    chain
        .chain_after_statement_event_with_identity(9, 4, &StatementEvent::Close)
        .await
        .expect("statement event ok");
    chain
        .chain_after_statement_close_with_identity(9, 4)
        .expect("statement close ok");
    assert_eq!(
        recorded(&log),
        [
            "conn_event:a:9".to_owned(),
            "after_conn_event:a:9".to_owned(),
            "stmt_event:a:9:4".to_owned(),
            "stmt_close:a:9:4".to_owned(),
        ]
    );
}

#[tokio::test]
async fn pool_get_connection_dispatches_hooks_then_terminal() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.retained.push(Arc::new(RecordingHook {
        label: "h1",
        log: Arc::clone(&log),
        short_circuit_get: false,
        short_circuit_was_null: false,
        wrap_clob: false,
        mutate_open_properties: false,
    }));
    chain.retained.push(Arc::new(RecordingHook {
        label: "h2",
        log: Arc::clone(&log),
        short_circuit_get: false,
        short_circuit_was_null: false,
        wrap_clob: false,
        mutate_open_properties: false,
    }));
    let terminal = TestDataSourceTerminal {
        log: Arc::clone(&log),
        next_id: 7,
    };

    let connection = chain
        .chain_data_source_get_connection(&terminal, Duration::from_millis(25))
        .await
        .expect("terminal yields");
    assert_eq!(connection.id, 7);
    assert!(!connection.recycled);
    assert_eq!(
        recorded(&log),
        [
            "hook_pre:h1".to_owned(),
            "hook_pre:h2".to_owned(),
            "terminal_get_connection:25ms".to_owned(),
            "hook_post:h2".to_owned(),
            "hook_post:h1".to_owned(),
        ]
    );
}

#[tokio::test]
async fn pool_get_connection_hook_short_circuit_skips_terminal() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.retained.push(Arc::new(RecordingHook {
        label: "short",
        log: Arc::clone(&log),
        short_circuit_get: true,
        short_circuit_was_null: false,
        wrap_clob: false,
        mutate_open_properties: false,
    }));
    let terminal = TestDataSourceTerminal {
        log: Arc::clone(&log),
        next_id: 7,
    };

    let connection = chain
        .chain_data_source_get_connection(&terminal, Duration::from_millis(25))
        .await
        .expect("hook yields");
    assert_eq!(connection.id, 99);
    // 终端未被调用：日志不含 terminal_get_connection。
    assert!(!recorded(&log)
        .iter()
        .any(|entry| entry.starts_with("terminal_get_connection")));
}

#[tokio::test]
async fn pool_release_connection_reaches_recycle_terminal() {
    let log = recorder();
    let chain = VecChain::new();
    let mut connection = TestConnection {
        id: 7,
        recycled: false,
    };
    chain
        .chain_data_source_release_connection(&mut connection)
        .await
        .expect("recycle ok");
    assert!(connection.recycled);
    let _ = log;
}

#[tokio::test]
async fn pool_open_passes_mutated_properties_and_allocates_identity() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.retained.push(Arc::new(RecordingHook {
        label: "opener",
        log: Arc::clone(&log),
        short_circuit_get: false,
        short_circuit_was_null: false,
        wrap_clob: false,
        mutate_open_properties: true,
    }));

    let factory = Arc::new(ProbeFactory::default());
    let mut properties = HashMap::new();
    properties.insert("user".to_owned(), "scott".to_owned());
    let allocations = Arc::new(std::sync::atomic::AtomicU32::new(0));
    {
        let counter = Arc::clone(&allocations);
        let mut next_connection_id =
            move || -> u64 { counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) as u64 + 1 };
        let error = chain
            .chain_connection_open(&*factory, &mut properties, 0, &mut next_connection_id)
            .await
            .expect_err("probe factory never yields");
        assert!(error.0.starts_with("driver:"));
    }
    // 钩子改写对终端可见；ID 分配在末端发生一次。
    let seen = factory.seen_properties.lock().expect("probe factory mutex");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].get("user").map(String::as_str), Some("scott"));
    assert_eq!(
        seen[0].get("hook_touched").map(String::as_str),
        Some("opener")
    );
    assert_eq!(
        allocations.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "connection id allocated exactly once at terminal"
    );
}

#[tokio::test]
async fn callable_was_null_terminal_is_lazy_and_single_call() {
    let log = recorder();
    let chain = VecChain::new();
    // 计数放进原子量以满足 `+ Send` 终端约束。
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = Arc::clone(&calls);
    let mut terminal = move || -> Result<bool, TestError> {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(true)
    };
    let was_null = chain
        .chain_standard_callable_was_null(&mut terminal)
        .await
        .expect("terminal yields");
    assert!(was_null);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "terminal must be invoked exactly once"
    );
    let _ = log;
}

#[tokio::test]
async fn callable_was_null_hook_short_circuit_skips_terminal() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.retained.push(Arc::new(RecordingHook {
        label: "wasnull",
        log: Arc::clone(&log),
        short_circuit_get: false,
        short_circuit_was_null: true,
        wrap_clob: false,
        mutate_open_properties: false,
    }));
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = Arc::clone(&calls);
    let mut terminal = move || -> Result<bool, TestError> {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(false)
    };
    let was_null = chain
        .chain_standard_callable_was_null(&mut terminal)
        .await
        .expect("hook yields");
    assert!(was_null);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn clob_family_terminal_semantics_are_reachable() {
    let log = recorder();
    let chain = VecChain::new();
    let terminal = TestClobTerminal { log: recorder() };

    assert_eq!(
        chain.chain_clob_length(&terminal).await.expect("length"),
        42
    );
    assert_eq!(
        chain
            .chain_clob_get_sub_string(&terminal, 1, 2)
            .await
            .expect("substring")
            .to_rust_string()
            .expect("utf8"),
        "abc"
    );
    assert!(chain
        .chain_clob_get_character_stream(&terminal)
        .await
        .is_ok());
    assert!(chain.chain_clob_get_ascii_stream(&terminal).await.is_ok());
    assert!(chain
        .chain_clob_get_character_stream_range(&terminal, 1, 1)
        .await
        .is_ok());
    assert_eq!(
        chain
            .chain_clob_position_string(&terminal, &RdbcString::from_rust_str("b"), 1)
            .await
            .expect("position"),
        Some(3)
    );
    assert_eq!(
        chain
            .chain_clob_set_string(&terminal, 1, &RdbcString::from_rust_str("x"))
            .await
            .expect("set"),
        3
    );
    assert_eq!(
        chain
            .chain_clob_set_string_range(&terminal, 1, &RdbcString::from_rust_str("x"), 0, 1)
            .await
            .expect("set range"),
        4
    );
    assert!(chain
        .chain_clob_set_ascii_stream(&terminal, 1)
        .await
        .is_ok());
    assert!(chain
        .chain_clob_set_character_stream(&terminal, 1)
        .await
        .is_ok());
    assert!(chain.chain_clob_truncate(&terminal, 1).await.is_ok());
    assert!(chain.chain_clob_free(&terminal).await.is_ok());

    let ops = recorded(&terminal.log);
    assert!(ops.contains(&"terminal_clob_length".to_owned()));
    assert!(ops.contains(&"terminal_clob_get_sub_string".to_owned()));
    assert!(ops.contains(&"terminal_clob_set_string_range".to_owned()));
    assert!(ops.contains(&"terminal_clob_free".to_owned()));
    let _ = log;
}

#[tokio::test]
async fn clob_length_hook_wraps_terminal_in_registration_order() {
    let log = recorder();
    let mut chain = VecChain::new();
    chain.retained.push(Arc::new(RecordingHook {
        label: "clobhook",
        log: Arc::clone(&log),
        short_circuit_get: false,
        short_circuit_was_null: false,
        wrap_clob: true,
        mutate_open_properties: false,
    }));
    let terminal = TestClobTerminal { log: recorder() };
    assert_eq!(
        chain.chain_clob_length(&terminal).await.expect("length"),
        42
    );
    assert_eq!(
        recorded(&log),
        [
            "clob_pre:clobhook".to_owned(),
            "clob_post:clobhook".to_owned()
        ]
    );
    assert_eq!(recorded(&terminal.log), ["terminal_clob_length".to_owned()]);
}
