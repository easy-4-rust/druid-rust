//! ADR-CRATE-004 方案 B1 合同测试：内核泛型 Filter trait 家族可被独立
//! （非 druid）上下文实现与驱动。
//!
//! 证明三件事：
//! 1. 外部生态可只依赖 `druid-rdbc` 实现 `BeforeFilter<C>`/`AfterFilter<C>`/
//!    [`ExtendedFilter`]/[`ResultSetFilter`]（自定义 [`FilterContext`]，
//!    不引入 `DruidPooledConnection`/`DruidError`）；
//! 2. 内核默认实现语义与 `druid` 侧同名默认逐字对应（批次降级为单条、
//!    事件上下文委托、闭包续链、metadata 前后置观察）；
//! 3. 四个内核 trait 均对象安全（`dyn` 可用），含带 `C::Error: Clone` 方法
//!    上界默认实现的 [`AfterFilter`]。
//!
//! 对应 Java: com.alibaba.druid.filter.Filter（内核侧投影合同）。

use druid_rdbc::filter::{
    AfterFilter, BatchExecContext, BatchExecKind, BeforeFilter, ClobEvent, ConnectionEvent,
    ConnectionEventContext, DataSourceEvent, ExecContext, ExecOperation, ExtendedFilter,
    FilterContext, ResultSetFilter, ResultSetFilterContext, ResultSetObjectRead,
    ResultSetRowOperation, StatementEvent, StatementEventContext, StatementMutation,
    StatementPropertyEvent,
};
use druid_rdbc::statement::{ExecResult, PreparedInputParameter};
use druid_rdbc::types::Value;
use std::sync::{Arc, Mutex, OnceLock};

/// 独立测试上下文：模拟"非 druid 产品"的运行时类型。
///
/// 关联 `Connection`/`Error` 均不是 druid 侧类型，证明内核合同不绑定产品
/// 运行时。
pub struct TestConnection;

/// 独立测试错误类型（Clone 满足 `after_batch` 默认实现的方法上界）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestError(pub String);

/// 独立测试上下文。
pub struct TestCtx;

impl FilterContext for TestCtx {
    type Connection = TestConnection;
    type Error = TestError;
}

/// 调用记录器：断言默认实现的委托路径。
type Recorder = Arc<Mutex<Vec<String>>>;

fn recorder() -> Recorder {
    Arc::new(Mutex::new(Vec::new()))
}

fn recorded(log: &Recorder) -> Vec<String> {
    log.lock().expect("recorder mutex").clone()
}

/// 全覆盖覆写的内核过滤器样例。
struct ProbeFilter {
    log: Recorder,
}

#[async_trait::async_trait]
impl BeforeFilter<TestCtx> for ProbeFilter {
    fn name(&self) -> &str {
        "ProbeFilter"
    }

    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "before:{}:{}",
            context.sql,
            context.operation == ExecOperation::Batch
        ));
        Ok(())
    }

    async fn before_execute_error(
        &self,
        context: &ExecContext<'_>,
        error: &TestError,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before_error:{}:{}", context.sql, error.0));
        Ok(())
    }

    async fn on_connection_event(&self, event: &ConnectionEvent) -> Result<(), TestError> {
        self.log.lock().expect("recorder mutex").push(format!(
            "connection_event:{:?}",
            event == &ConnectionEvent::Commit
        ));
        Ok(())
    }
}

#[async_trait::async_trait]
impl AfterFilter<TestCtx> for ProbeFilter {
    fn name(&self) -> &str {
        "ProbeFilter"
    }

    async fn after(
        &self,
        _context: &ExecContext<'_>,
        result: &Result<ExecResult, TestError>,
        _elapsed: std::time::Duration,
    ) -> Result<(), TestError> {
        let marker = match result {
            Ok(exec) => format!("after:ok:{}", exec.rows_affected),
            Err(error) => format!("after:err:{}", error.0),
        };
        self.log.lock().expect("recorder mutex").push(marker);
        Ok(())
    }
}

#[async_trait::async_trait]
impl ExtendedFilter<TestCtx> for ProbeFilter {
    async fn on_clob_event(&self, _event: &ClobEvent) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push("clob_event".to_owned());
        Ok(())
    }
}

impl ResultSetFilter<TestCtx> for ProbeFilter {
    fn result_set_open_after(&self, context: &ResultSetFilterContext) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("open_after:{}", context.result_set_id()));
        Ok(())
    }

    fn standard_result_set_meta_data_before(
        &self,
        _context: &ResultSetFilterContext,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push("meta_data_before".to_owned());
        Ok(())
    }

    fn standard_result_set_meta_data_after(
        &self,
        _context: &ResultSetFilterContext,
        _result: &mut Result<Arc<dyn druid_rdbc::metadata::ResultSetMetaData>, TestError>,
    ) -> Result<(), TestError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push("meta_data_after".to_owned());
        Ok(())
    }
}

fn exec_context(sql: &str) -> ExecContext<'static> {
    static EMPTY: &[Value] = &[];
    ExecContext {
        connection_id: 7,
        statement_id: None,
        sql: sql.to_owned(),
        params: EMPTY,
        prepared_parameters: None,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
        operation: ExecOperation::Update,
    }
}

/// 内核 trait 可被非 druid 上下文实现，覆写经内核合同可见。
#[tokio::test]
async fn kernel_traits_implementable_with_independent_context() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let mut context = exec_context("UPDATE t SET a=1");
    <ProbeFilter as BeforeFilter<TestCtx>>::before(&filter, &mut context)
        .await
        .expect("before must succeed");
    <ProbeFilter as AfterFilter<TestCtx>>::after(
        &filter,
        &context,
        &Ok(ExecResult {
            rows_affected: 2,
            last_insert_id: None,
            row_count: None,
        }),
        std::time::Duration::from_millis(1),
    )
    .await
    .expect("after must succeed");
    <ProbeFilter as ExtendedFilter<TestCtx>>::on_clob_event(&filter, &ClobEvent::Free)
        .await
        .expect("clob event must succeed");
    <ProbeFilter as ExtendedFilter<TestCtx>>::on_datasource_event(
        &filter,
        &DataSourceEvent::Log("x".to_owned()),
    )
    .await
    .expect("datasource event default must succeed");
    <ProbeFilter as ResultSetFilter<TestCtx>>::result_set_open_after(&filter, &open_context(42))
        .expect("open after must succeed");

    assert_eq!(
        recorded(&log),
        vec![
            "before:UPDATE t SET a=1:false".to_owned(),
            "after:ok:2".to_owned(),
            "clob_event".to_owned(),
            "open_after:42".to_owned(),
        ]
    );
}

fn open_context(result_set_id: u64) -> ResultSetFilterContext {
    ResultSetFilterContext::with_identity_sql_and_execute_elapsed(
        1,
        2,
        result_set_id,
        Some("SELECT 1".to_owned()),
        None,
    )
}

/// 批次前置默认实现降级为单条 `before`（语义与 druid 侧逐字对应）。
#[tokio::test]
async fn kernel_before_batch_default_delegates_to_before() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let parameter_sets = [vec![Value::Int(1)]];
    let mut batch = BatchExecContext {
        connection_id: 7,
        statement_id: Some(3),
        sql: "INSERT INTO t VALUES (?)",
        statements: &["INSERT INTO t VALUES (?)".to_owned()],
        parameter_sets: &parameter_sets,
        prepared_parameter_sets: None::<&[Vec<PreparedInputParameter>]>,
        kind: BatchExecKind::PreparedStatement,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: Some(99),
        in_transaction: true,
    };
    <ProbeFilter as BeforeFilter<TestCtx>>::before_batch(&filter, &mut batch)
        .await
        .expect("before_batch default must succeed");

    // 默认实现以 ExecOperation::Batch 合成单条上下文并保留身份字段。
    assert_eq!(
        recorded(&log),
        vec!["before:INSERT INTO t VALUES (?):true".to_owned()]
    );
}

/// 批次失败前置默认实现委托 `before_execute_error`。
#[tokio::test]
async fn kernel_before_batch_error_default_delegates_to_before_execute_error() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let parameter_sets = [vec![Value::Int(1)]];
    let batch = BatchExecContext {
        connection_id: 7,
        statement_id: Some(3),
        sql: "INSERT INTO t VALUES (?)",
        statements: &["INSERT INTO t VALUES (?)".to_owned()],
        parameter_sets: &parameter_sets,
        prepared_parameter_sets: None::<&[Vec<PreparedInputParameter>]>,
        kind: BatchExecKind::Statement,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
    };
    <ProbeFilter as BeforeFilter<TestCtx>>::before_batch_error(
        &filter,
        &batch,
        &TestError("boom".to_owned()),
    )
    .await
    .expect("before_batch_error default must succeed");

    assert_eq!(
        recorded(&log),
        vec!["before_error:INSERT INTO t VALUES (?):boom".to_owned()]
    );
}

/// 批次后置默认实现把批次结果合成为单条执行结果；错误按 `Clone` 传播。
#[tokio::test]
async fn kernel_after_batch_default_synthesizes_exec_result_and_clones_error() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let parameter_sets = [
        vec![Value::Int(1)],
        vec![Value::Int(2)],
        vec![Value::Int(3)],
    ];
    let batch = BatchExecContext {
        connection_id: 7,
        statement_id: Some(3),
        sql: "INSERT INTO t VALUES (?)",
        statements: &["INSERT INTO t VALUES (?)".to_owned()],
        parameter_sets: &parameter_sets,
        prepared_parameter_sets: None::<&[Vec<PreparedInputParameter>]>,
        kind: BatchExecKind::PreparedStatement,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
    };
    <ProbeFilter as AfterFilter<TestCtx>>::after_batch(
        &filter,
        &batch,
        &Ok(vec![1, 2, 3]),
        std::time::Duration::from_millis(2),
    )
    .await
    .expect("after_batch ok path must succeed");
    <ProbeFilter as AfterFilter<TestCtx>>::after_batch(
        &filter,
        &batch,
        &Err(TestError("batch failed".to_owned())),
        std::time::Duration::from_millis(2),
    )
    .await
    .expect("after_batch err path must succeed");

    // 更新计数求和（1+2+3=6，与 druid 侧默认语义一致）；错误经 Clone 完整传播。
    assert_eq!(
        recorded(&log),
        vec!["after:ok:6".to_owned(), "after:err:batch failed".to_owned()]
    );
}

/// 连接事件上下文默认委托 `on_connection_event`。
#[tokio::test]
async fn kernel_connection_event_context_default_delegates() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let event = ConnectionEvent::Commit;
    let context = ConnectionEventContext {
        connection_id: 7,
        event: &event,
    };
    <ProbeFilter as BeforeFilter<TestCtx>>::on_connection_event_context(&filter, &context)
        .await
        .expect("event context default must succeed");

    assert_eq!(recorded(&log), vec!["connection_event:true".to_owned()]);
}

/// 语句事件上下文默认委托且可覆写；语句关闭上下文默认放行。
#[tokio::test]
async fn kernel_statement_event_defaults() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let event = StatementEvent::PrepareStatement("SELECT 1".to_owned());
    let context = StatementEventContext {
        connection_id: 7,
        statement_id: 3,
        event: &event,
    };
    // on_statement_event 默认无操作：调用后无记录。
    <ProbeFilter as BeforeFilter<TestCtx>>::on_statement_event(&filter, &event)
        .await
        .expect("statement event default must succeed");
    <ProbeFilter as BeforeFilter<TestCtx>>::on_statement_close_context(&filter, &context)
        .expect("statement close default must succeed");
    assert!(recorded(&log).is_empty());
}

/// metadata around 默认保留前后置观察顺序。
#[tokio::test]
async fn kernel_result_set_metadata_default_keeps_before_after_order() {
    let log = recorder();
    let filter = ProbeFilter { log: log.clone() };

    let context = open_context(1);
    // next 闭包返回错误路径：前后置观察仍按序执行。
    let outcome = <ProbeFilter as ResultSetFilter<TestCtx>>::standard_result_set_metadata(
        &filter,
        &context,
        &mut || Err(TestError("metadata unavailable".to_owned())),
    );
    assert_eq!(
        outcome.expect_err("metadata error must propagate").0,
        "metadata unavailable"
    );
    assert_eq!(
        recorded(&log),
        vec!["meta_data_before".to_owned(), "meta_data_after".to_owned()]
    );
}

/// 结果集闭包续链默认实现：警告/行操作/标量读取全部惰性委托 next。
#[tokio::test]
async fn kernel_result_set_closure_defaults_delegate_to_next() {
    let filter = ProbeFilter { log: recorder() };
    let context = open_context(5);

    let warnings = <ProbeFilter as ResultSetFilter<TestCtx>>::standard_result_set_get_warnings(
        &filter,
        &context,
        &mut || Ok(None),
    )
    .expect("get warnings default must succeed");
    assert_eq!(warnings, None);

    let mut row_called = false;
    <ProbeFilter as ResultSetFilter<TestCtx>>::standard_result_set_row_operation(
        &filter,
        &context,
        ResultSetRowOperation::UpdateRow,
        &mut {
            || {
                row_called = true;
                Ok(())
            }
        },
    )
    .expect("row operation default must succeed");
    assert!(row_called);

    let column = druid_rdbc::result_set::ColumnIndex::new(1).expect("1-based index is valid");
    let read = <ProbeFilter as ResultSetFilter<TestCtx>>::standard_result_set_read(
        &filter,
        &context,
        Some(column),
        None,
        &druid_rdbc::result_set::ResultSetRead::String,
        &mut || Ok(Value::Int(9)),
    )
    .expect("scalar read default must succeed");
    assert_eq!(read, Value::Int(9));

    // 对象读取重载描述符经内核值对象表达。
    let object = <ProbeFilter as ResultSetFilter<TestCtx>>::standard_result_set_object(
        &filter,
        &context,
        None,
        None,
        &ResultSetObjectRead::Ordinary,
        &mut || Ok(druid_rdbc::types::RdbcObject::String("v".to_owned())),
    )
    .expect("object read default must succeed");
    assert_eq!(
        object,
        druid_rdbc::types::RdbcObject::String("v".to_owned())
    );
}

/// 四个内核 trait 均对象安全：经 `dyn` 存储与分发可达。
#[tokio::test]
async fn kernel_traits_are_object_safe() {
    let log = recorder();
    let filter = Arc::new(ProbeFilter { log: log.clone() });

    let before: Arc<dyn BeforeFilter<TestCtx>> = filter.clone();
    let after: Arc<dyn AfterFilter<TestCtx>> = filter.clone();
    let extended: Arc<dyn ExtendedFilter<TestCtx>> = filter.clone();
    let result_set: Arc<dyn ResultSetFilter<TestCtx>> = filter.clone();

    assert_eq!(<dyn BeforeFilter<TestCtx>>::name(&*before), "ProbeFilter");
    let mut context = exec_context("SELECT 1");
    <dyn BeforeFilter<TestCtx>>::before(&*before, &mut context)
        .await
        .expect("dyn before must succeed");
    <dyn AfterFilter<TestCtx>>::after_batch(
        &*after,
        &batch_context(),
        &Ok(vec![7]),
        std::time::Duration::ZERO,
    )
    .await
    .expect("dyn after_batch must succeed");
    assert!(!<dyn ExtendedFilter<TestCtx>>::is_wrapper_for(
        &*extended, "other"
    ));
    <dyn ResultSetFilter<TestCtx>>::result_set_open_after(&*result_set, &open_context(8))
        .expect("dyn result_set_open_after must succeed");

    let events = recorded(&log);
    assert_eq!(events[0], "before:SELECT 1:false");
    assert_eq!(events[1], "after:ok:7");
    assert_eq!(events[2], "open_after:8");
}

fn batch_context() -> BatchExecContext<'static> {
    // 泄漏静态批次参数以保证 'static 借用；测试进程生命周期内安全。
    static PARAMETER_SETS: OnceLock<Vec<Vec<Value>>> = OnceLock::new();
    let sets = PARAMETER_SETS.get_or_init(|| vec![vec![Value::Int(7)]]);
    static STATEMENTS: OnceLock<Vec<String>> = OnceLock::new();
    let statements = STATEMENTS.get_or_init(|| vec!["INSERT INTO t VALUES (?)".to_owned()]);
    BatchExecContext {
        connection_id: 7,
        statement_id: Some(3),
        sql: "INSERT INTO t VALUES (?)",
        statements,
        parameter_sets: sets,
        prepared_parameter_sets: None::<&[Vec<PreparedInputParameter>]>,
        kind: BatchExecKind::Statement,
        data_source: "test-ds",
        start: std::time::Instant::now(),
        fingerprint: None,
        in_transaction: false,
    }
}

/// 下沉的内核值对象在内核路径可用（语句变更、结果集上下文计数）。
#[test]
fn kernel_value_objects_usable_from_kernel_paths() {
    let mutation = StatementMutation::SetMaxRows(10);
    assert_eq!(mutation, StatementMutation::SetMaxRows(10));

    let context = ResultSetFilterContext::new();
    context.record_fetch_row_count(5);
    context.increment_close_count();
    assert_eq!(context.fetch_row_count(), 5);
    assert_eq!(context.close_count(), 1);

    let property_event = StatementPropertyEvent::SetMaxRows(10);
    assert_eq!(
        <ProbeFilter as BeforeFilter<TestCtx>>::standard_statement_property_read(
            &ProbeFilter { log: recorder() },
            &property_event,
        ),
        Ok(())
    );
}
