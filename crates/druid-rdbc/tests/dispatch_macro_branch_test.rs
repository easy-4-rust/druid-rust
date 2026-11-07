//! `dispatch!` 统一分发宏合同（migration-completion-roadmap 7.2）。
//!
//! 验证宏生成的静态分支：
//! 1. connect / exec / fetch / metadata 四种调用形式按 `DriverKind` 分派成功；
//! 2. 不支持的操作保留原 feature-not-supported 错误及操作上下文（不变成功、不变通用错误）；
//! 3. 连接失败保留原始驱动错误；
//! 4. 未注册族走 wildcard 分支返回 `KindNotRegistered`（外部驱动动态回退语义）；
//! 5. 一次性入口（exec/fetch/metadata）在主操作结束后释放连接；connect 形式
//!    生命周期由调用方管理。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DispatchError, DriverKind, StaticDispatchDriver, StaticDispatchTable};
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::ExecResult;
use druid_rdbc::types::{Row, Value};

/// 可配置行为的探针连接：逐项记录 exec/fetch/metadata/close。
struct ProbeConnection {
    exec_calls: Arc<AtomicUsize>,
    fetch_calls: Arc<AtomicUsize>,
    metadata_calls: Arc<AtomicUsize>,
    close_calls: Arc<AtomicUsize>,
    /// fetch 成功时返回的行数；0 表示保持默认 unsupported 行为。
    fetch_rows: usize,
}

druid_rdbc::impl_standard_wrapper!(ProbeConnection => Connection);

#[async_trait::async_trait]
impl Connection for ProbeConnection {
    async fn exec(&mut self, _sql: &str, _params: Vec<Value>) -> Result<ExecResult, RdbcError> {
        self.exec_calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExecResult {
            rows_affected: 7,
            last_insert_id: Some(42),
            row_count: None,
        })
    }

    async fn fetch(&mut self, _sql: &str, _params: Vec<Value>) -> Result<Vec<Row>, RdbcError> {
        self.fetch_calls.fetch_add(1, Ordering::SeqCst);
        if self.fetch_rows == 0 {
            // 显式返回 feature-not-supported（JDBC SQLState 0A000），
            // 供"保留原错误及上下文"断言使用。
            return Err(RdbcError::feature_not_supported("connection_fetch"));
        }
        Ok((0..self.fetch_rows)
            .map(|index| Row::new(vec![Value::Int(i64::try_from(index).unwrap())]))
            .collect())
    }

    async fn database_meta_data(
        &mut self,
    ) -> Result<Box<dyn druid_rdbc::metadata::DatabaseMetaData>, RdbcError> {
        self.metadata_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ProbeMetaData))
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.close_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// 空实现 metadata：仅用于验证 metadata 分支返回 owned live object。
struct ProbeMetaData;

druid_rdbc::impl_standard_wrapper!(ProbeMetaData => DatabaseMetaData);

#[async_trait::async_trait]
impl druid_rdbc::metadata::DatabaseMetaData for ProbeMetaData {}

/// 可配置行为的探针驱动。
struct ProbeDriver {
    kind: DriverKind,
    connect_error: Option<RdbcError>,
    fetch_rows: usize,
    counters: ProbeCounters,
}

#[derive(Clone, Default)]
struct ProbeCounters {
    exec: Arc<AtomicUsize>,
    fetch: Arc<AtomicUsize>,
    metadata: Arc<AtomicUsize>,
    close: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl StaticDispatchDriver for ProbeDriver {
    fn kind(&self) -> DriverKind {
        self.kind
    }

    fn name(&self) -> &str {
        "probe"
    }

    async fn connect(
        &self,
        _url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        if let Some(error) = &self.connect_error {
            return Err(error.clone());
        }
        Ok(Box::new(ProbeConnection {
            exec_calls: Arc::clone(&self.counters.exec),
            fetch_calls: Arc::clone(&self.counters.fetch),
            metadata_calls: Arc::clone(&self.counters.metadata),
            close_calls: Arc::clone(&self.counters.close),
            fetch_rows: self.fetch_rows,
        }))
    }
}

fn probe_table(kind: DriverKind, fetch_rows: usize) -> (StaticDispatchTable, ProbeCounters) {
    let mut table = StaticDispatchTable::new();
    let counters = ProbeCounters::default();
    table.register(Arc::new(ProbeDriver {
        kind,
        connect_error: None,
        fetch_rows,
        counters: counters.clone(),
    }));
    (table, counters)
}

/// 7.2：exec 分支按 kind 分派并返回统一 ExecResult；一次性入口自动释放连接。
#[tokio::test]
async fn exec_branch_dispatches_and_releases_connection() {
    for kind in [DriverKind::Sqlx, DriverKind::Toasty, DriverKind::JdbcAgent] {
        let (table, counters) = probe_table(kind, 0);
        let properties = ConnectionProperties::new();
        let result = druid_rdbc::dispatch!(
            exec,
            &table,
            kind,
            "probe:",
            &properties,
            "UPDATE t SET v = 1",
            Vec::new()
        )
        .expect("exec branch dispatches");
        assert_eq!(result.rows_affected, 7);
        assert_eq!(result.last_insert_id, Some(42));
        // 主操作 + 释放各一次。
        assert_eq!(counters.exec.load(Ordering::SeqCst), 1);
        assert_eq!(counters.close.load(Ordering::SeqCst), 1);
    }
}

/// 7.2：fetch 分支返回 owned 行值；连接随后释放。
#[tokio::test]
async fn fetch_branch_returns_rows_and_releases_connection() {
    let (table, counters) = probe_table(DriverKind::Sqlx, 3);
    let properties = ConnectionProperties::new();
    let rows = druid_rdbc::dispatch!(
        fetch,
        &table,
        DriverKind::Sqlx,
        "probe:",
        &properties,
        "SELECT n FROM seq",
        Vec::new()
    )
    .expect("fetch branch dispatches");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2], Row::new(vec![Value::Int(2)]));
    assert_eq!(counters.fetch.load(Ordering::SeqCst), 1);
    assert_eq!(counters.close.load(Ordering::SeqCst), 1);
}

/// 7.2：metadata 分支返回 owned live object 与保持存活的连接（生命周期与动态
/// 路径一致）；调用方用完后显式关闭连接。
#[tokio::test]
async fn metadata_branch_returns_metadata_and_caller_owned_connection() {
    let (table, counters) = probe_table(DriverKind::Toasty, 0);
    let properties = ConnectionProperties::new();
    let (mut metadata, mut dispatched_connection) =
        druid_rdbc::dispatch!(metadata, &table, DriverKind::Toasty, "probe:", &properties)
            .expect("metadata branch dispatches");
    // 分发后连接未被自动关闭（metadata 持有连接 handle，生命周期由调用方管理）。
    assert_eq!(counters.close.load(Ordering::SeqCst), 0);
    // owned live object 可继续发起 metadata 请求（此处走默认 unsupported 语义）。
    let request = druid_rdbc::metadata::DatabaseMetaDataRequest::new(
        druid_rdbc::metadata::DatabaseMetaDataOperation::GetDatabaseProductName,
        Vec::new(),
    );
    let _probe_error = metadata
        .metadata_string(request)
        .await
        .expect_err("probe metadata request uses default unsupported semantics");
    assert_eq!(counters.metadata.load(Ordering::SeqCst), 1);
    // 调用方显式释放。
    dispatched_connection.close().await.expect("caller close");
    assert_eq!(counters.close.load(Ordering::SeqCst), 1);
}

/// 7.2 规格：不支持操作保留原 feature-not-supported 错误及上下文。
#[tokio::test]
async fn unsupported_operation_preserves_original_error_and_context() {
    // fetch_rows = 0 => 探针连接返回默认 UnsupportedOperation { operation: "connection_fetch" }。
    let (table, _counters) = probe_table(DriverKind::Sqlx, 0);
    let properties = ConnectionProperties::new();
    let error = druid_rdbc::dispatch!(
        fetch,
        &table,
        DriverKind::Sqlx,
        "probe:",
        &properties,
        "SELECT 1",
        Vec::new()
    )
    .expect_err("fetch stays unsupported");
    match &error {
        DispatchError::OperationFailed {
            kind,
            operation,
            source,
        } => {
            assert_eq!(*kind, DriverKind::Sqlx);
            assert_eq!(*operation, "fetch");
            // 原错误完整保留：不是通用错误，也不是成功。
            assert_eq!(
                **source,
                RdbcError::feature_not_supported("connection_fetch")
            );
        }
        other => panic!("expected OperationFailed, got {other:?}"),
    }
    // kind 与 source 可从错误对象直接读回（上下文可观测）。
    assert_eq!(error.kind(), DriverKind::Sqlx);
    assert_eq!(
        error.source_error(),
        Some(&RdbcError::feature_not_supported("connection_fetch"))
    );
}

/// 7.2：连接失败保留原始驱动错误（ConnectFailed）。
#[tokio::test]
async fn connect_failure_preserves_source_error() {
    let mut table = StaticDispatchTable::new();
    let counters = ProbeCounters::default();
    table.register(Arc::new(ProbeDriver {
        kind: DriverKind::JdbcAgent,
        connect_error: Some(RdbcError::DriverError("agent jvm unreachable".to_owned())),
        fetch_rows: 0,
        counters: counters.clone(),
    }));
    let properties = ConnectionProperties::new();
    let error = druid_rdbc::dispatch!(
        exec,
        &table,
        DriverKind::JdbcAgent,
        "probe:",
        &properties,
        "UPDATE t SET v = 1",
        Vec::new()
    )
    .expect_err("connect fails");
    match &error {
        DispatchError::ConnectFailed { kind, source } => {
            assert_eq!(*kind, DriverKind::JdbcAgent);
            assert!(
                matches!(source.as_ref(), RdbcError::DriverError(message) if message.contains("agent jvm"))
            );
        }
        other => panic!("expected ConnectFailed, got {other:?}"),
    }
}

/// 7.2：未注册族走 wildcard 分支，保留动态回退语义。
#[tokio::test]
async fn unregistered_kind_falls_through_wildcard_branch() {
    let (table, counters) = probe_table(DriverKind::Sqlx, 1);
    let properties = ConnectionProperties::new();
    let error = druid_rdbc::dispatch!(
        fetch,
        &table,
        DriverKind::Toasty,
        "probe:",
        &properties,
        "SELECT 1",
        Vec::new()
    )
    .expect_err("toasty is not registered here");
    assert_eq!(
        error,
        DispatchError::KindNotRegistered {
            kind: DriverKind::Toasty,
        }
    );
    // wildcard 分支不触碰已注册族的探针状态。
    assert_eq!(counters.fetch.load(Ordering::SeqCst), 0);
    assert_eq!(counters.close.load(Ordering::SeqCst), 0);
    // metadata / connect 形式同样走 wildcard。
    let metadata_error = druid_rdbc::dispatch!(
        metadata,
        &table,
        DriverKind::JdbcAgent,
        "probe:",
        &properties
    );
    assert!(matches!(
        metadata_error,
        Err(DispatchError::KindNotRegistered { .. })
    ));
    let connect_error = druid_rdbc::dispatch!(
        connect,
        &table,
        DriverKind::JdbcAgent,
        "probe:",
        &properties
    );
    assert!(matches!(
        connect_error,
        Err(DispatchError::KindNotRegistered { .. })
    ));
}

/// 7.2：connect 形式返回连接句柄，生命周期由调用方管理（不自动 close）。
#[tokio::test]
async fn connect_form_leaves_lifecycle_to_caller() {
    let (table, counters) = probe_table(DriverKind::Sqlx, 0);
    let properties = ConnectionProperties::new();
    let mut connection =
        druid_rdbc::dispatch!(connect, &table, DriverKind::Sqlx, "probe:", &properties)
            .expect("connect form dispatches");
    // 调用方未释放前 close 不发生。
    assert_eq!(counters.close.load(Ordering::SeqCst), 0);
    // 调用方按动态路径同一合同显式操作与释放。
    let result = connection
        .exec("UPDATE t SET v = 1", Vec::new())
        .await
        .expect("caller-driven exec");
    assert_eq!(result.rows_affected, 7);
    connection.close().await.expect("caller-driven close");
    assert_eq!(counters.close.load(Ordering::SeqCst), 1);
}
