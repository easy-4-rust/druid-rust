//! ADR-CRATE-004 方案 B1 合同测试：druid 侧 Filter trait 与内核泛型实例的
//! 桥接双路驱动。
//!
//! 证明三件事：
//! 1. 旧路径零改动可用：`druid::core` 的 Filter trait 照旧 `impl`、照旧
//!    `Arc<dyn>` 存储、照旧方法调用（兼容合同）；
//! 2. 内核路径可达：运行时存储形态 `Arc<dyn BeforeFilter>`/`dyn BeforeFilter`
//!    经 B1 桥接直接满足 `druid_rdbc::filter::BeforeFilter<DruidPooledConnection>`，
//!    转发语义与旧路径逐点一致（含默认实现降级链）；
//! 3. B1 下沉的纯值对象在 druid 公共路径经重导出保持原样可用。
//!
//! 对应 Java: com.alibaba.druid.filter.Filter（内核侧投影合同）。

use druid::core::{
    AfterFilter, BeforeFilter, DruidError, DruidPooledConnection, ExecContext, ExecOperation,
    ExtendedFilter, ResultSetFilter, ResultSetFilterContext, StatementMutation,
};
use druid_rdbc::filter::{
    AfterFilter as KernelAfterFilter, BatchExecContext, BatchExecKind,
    BeforeFilter as KernelBeforeFilter, ExtendedFilter as KernelExtendedFilter,
    FilterContext as KernelFilterContext, ResultSetFilter as KernelResultSetFilter,
};
use druid_rdbc::statement::{ExecResult, PreparedInputParameter};
use druid_rdbc::types::Value;
use std::sync::{Arc, Mutex, OnceLock};

/// 调用记录器：断言双路驱动的转发一致性。
type Recorder = Arc<Mutex<Vec<String>>>;

fn recorder() -> Recorder {
    Arc::new(Mutex::new(Vec::new()))
}

fn recorded(log: &Recorder) -> Vec<String> {
    log.lock().expect("recorder mutex").clone()
}

/// 双路径样例过滤器：覆写 `before`/`after`/`result_set_open_after`。
struct DualPathFilter {
    log: Recorder,
}

#[async_trait::async_trait]
impl BeforeFilter for DualPathFilter {
    fn name(&self) -> &str {
        "DualPathFilter"
    }

    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), DruidError> {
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
        error: &DruidError,
    ) -> Result<(), DruidError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("before_error:{}:{error}", context.sql));
        Ok(())
    }
}

#[async_trait::async_trait]
impl AfterFilter for DualPathFilter {
    fn name(&self) -> &str {
        "DualPathFilter"
    }

    async fn after(
        &self,
        _context: &ExecContext<'_>,
        result: &Result<ExecResult, DruidError>,
        _elapsed: std::time::Duration,
    ) -> Result<(), DruidError> {
        let marker = match result {
            Ok(exec) => format!("after:ok:{}", exec.rows_affected),
            Err(error) => format!("after:err:{error}"),
        };
        self.log.lock().expect("recorder mutex").push(marker);
        Ok(())
    }
}

#[async_trait::async_trait]
impl ExtendedFilter for DualPathFilter {
    fn is_wrapper_for(&self, type_name: &str) -> bool {
        type_name == "DualPathFilter"
    }
}

impl ResultSetFilter for DualPathFilter {
    fn result_set_open_after(&self, context: &ResultSetFilterContext) -> Result<(), DruidError> {
        self.log
            .lock()
            .expect("recorder mutex")
            .push(format!("open_after:{}", context.result_set_id()));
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

fn batch_context() -> BatchExecContext<'static> {
    // 泄漏静态批次参数以保证 'static 借用；测试进程生命周期内安全。
    static PARAMETER_SETS: OnceLock<Vec<Vec<Value>>> = OnceLock::new();
    let sets = PARAMETER_SETS.get_or_init(|| vec![vec![Value::Int(1)]]);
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

/// 旧路径零改动：druid trait 照旧实现、照旧 dyn 存储、照旧调用。
#[tokio::test]
async fn legacy_path_stays_usable() {
    let log = recorder();
    let stored: Arc<dyn BeforeFilter> = Arc::new(DualPathFilter { log: log.clone() });

    assert_eq!(stored.name(), "DualPathFilter");
    let mut context = exec_context("SELECT 1");
    stored
        .before(&mut context)
        .await
        .expect("legacy before must succeed");

    let after: Arc<dyn AfterFilter> = Arc::new(DualPathFilter { log: log.clone() });
    after
        .after(
            &context,
            &Ok(ExecResult {
                rows_affected: 4,
                last_insert_id: None,
                row_count: None,
            }),
            std::time::Duration::ZERO,
        )
        .await
        .expect("legacy after must succeed");

    let result_set: Arc<dyn ResultSetFilter> = Arc::new(DualPathFilter { log: log.clone() });
    result_set
        .result_set_open_after(
            &ResultSetFilterContext::with_identity_sql_and_execute_elapsed(1, 2, 9, None, None),
        )
        .expect("legacy open_after must succeed");

    assert_eq!(
        recorded(&log),
        vec![
            "before:SELECT 1:false".to_owned(),
            "after:ok:4".to_owned(),
            "open_after:9".to_owned(),
        ]
    );
}

/// 内核路径：`Arc<dyn BeforeFilter>` 经桥接满足内核 `BeforeFilter` 实例，
/// 覆写与默认降级链经转发逐点一致。
#[tokio::test]
async fn kernel_path_reaches_legacy_overrides_and_defaults() {
    let log = recorder();
    let stored: Arc<dyn BeforeFilter> = Arc::new(DualPathFilter { log: log.clone() });
    let after: Arc<dyn AfterFilter> = Arc::new(DualPathFilter { log: log.clone() });

    // 覆写经内核合同可达（全限定调用避免 Arc/dyn 双实现歧义）。
    assert_eq!(
        <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::name(&stored),
        "DualPathFilter"
    );
    let mut context = exec_context("SELECT 2");
    <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::before(
        &stored,
        &mut context,
    )
    .await
    .expect("kernel before must succeed");

    // 内核默认（before_batch → before 降级）经转发抵达旧覆写。
    <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::before_batch(
        &stored,
        &mut batch_context(),
    )
    .await
    .expect("kernel before_batch default must succeed");
    <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::before_batch_error(
        &stored,
        &batch_context(),
        &DruidError::LoginTimeout,
    )
    .await
    .expect("kernel before_batch_error default must succeed");

    // AfterFilter 桥接：覆写与批次合成默认一致（更新计数求和 2+3=5）。
    assert_eq!(
        <Arc<dyn AfterFilter> as KernelAfterFilter<DruidPooledConnection>>::name(&after),
        "DualPathFilter"
    );
    <Arc<dyn AfterFilter> as KernelAfterFilter<DruidPooledConnection>>::after_batch(
        &after,
        &batch_context(),
        &Ok(vec![2, 3]),
        std::time::Duration::ZERO,
    )
    .await
    .expect("kernel after_batch default must succeed");

    assert_eq!(
        recorded(&log),
        vec![
            "before:SELECT 2:false".to_owned(),
            "before:INSERT INTO t VALUES (?):true".to_owned(),
            "before_error:INSERT INTO t VALUES (?):physical connection login timed out".to_owned(),
            "after:ok:5".to_owned(),
        ]
    );
}

/// `dyn BeforeFilter`（无 Arc 包装）同样满足内核合同。
#[tokio::test]
async fn dyn_unwrapped_form_satisfies_kernel_contract() {
    let log = recorder();
    let filter = DualPathFilter { log: log.clone() };
    let dyn_ref: &dyn BeforeFilter = &filter;

    let mut context = exec_context("SELECT 3");
    <dyn BeforeFilter as KernelBeforeFilter<DruidPooledConnection>>::before(dyn_ref, &mut context)
        .await
        .expect("dyn kernel before must succeed");
    assert_eq!(recorded(&log), vec!["before:SELECT 3:false".to_owned()]);
}

/// 产品内置过滤器（FilterAdapter）经内核合同可达，默认语义保持放行。
#[tokio::test]
async fn builtin_filter_adapter_reachable_via_kernel_contract() {
    let adapter = druid::core::FilterAdapter::new();
    let stored: Arc<dyn BeforeFilter> = Arc::new(adapter);
    assert_eq!(
        <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::name(&stored),
        "FilterAdapter"
    );

    let mut context = exec_context("SELECT 4");
    <Arc<dyn BeforeFilter> as KernelBeforeFilter<DruidPooledConnection>>::before(
        &stored,
        &mut context,
    )
    .await
    .expect("adapter before default must succeed");

    let extended: Arc<dyn ExtendedFilter> = Arc::new(adapter);
    assert!(!<Arc<dyn ExtendedFilter> as KernelExtendedFilter<
        DruidPooledConnection,
    >>::is_wrapper_for(&extended, "other"));
    // FilterAdapter 只识别自身完整类型路径（与旧路径语义一致）。
    assert!(<Arc<dyn ExtendedFilter> as KernelExtendedFilter<
        DruidPooledConnection,
    >>::is_wrapper_for(
        &extended,
        std::any::type_name::<druid::core::FilterAdapter>()
    ));

    let result_set: Arc<dyn ResultSetFilter> = Arc::new(adapter);
    <Arc<dyn ResultSetFilter> as KernelResultSetFilter<DruidPooledConnection>>::result_set_open_after(
        &result_set,
        &ResultSetFilterContext::with_identity_sql_and_execute_elapsed(1, 2, 3, None, None),
    )
    .expect("adapter result_set_open_after default must succeed");
}

/// 下沉值对象：druid 公共路径经重导出与内核类型同一，可互换使用。
#[test]
fn sunk_value_objects_are_same_types_across_paths() {
    // 经 druid 路径构造，经内核路径消费（同一类型，非拷贝转换）。
    let mutation = StatementMutation::SetQueryTimeout(30);
    let kernel_mutation: druid_rdbc::filter::StatementMutation = mutation;
    assert_eq!(
        kernel_mutation,
        druid_rdbc::filter::StatementMutation::SetQueryTimeout(30)
    );

    let context = ResultSetFilterContext::new();
    let kernel_context: &druid_rdbc::filter::ResultSetFilterContext = &context;
    assert_eq!(kernel_context.connection_id(), 0);

    // 泛型边界点名内核实例（公共 API 新增面）。
    fn assert_kernel_filter<F: KernelBeforeFilter<DruidPooledConnection>>(_f: &F) {}
    let stored: Arc<dyn BeforeFilter> = Arc::new(DualPathFilter { log: recorder() });
    assert_kernel_filter(&stored);
}

/// `DruidPooledConnection` 关联 `Error = DruidError`：内核错误面即产品错误。
#[test]
fn kernel_error_projection_is_druid_error() {
    fn assert_error<E>(_e: &E)
    where
        DruidPooledConnection: KernelFilterContext<Error = E>,
    {
    }
    assert_error(&DruidError::LoginTimeout);
}
