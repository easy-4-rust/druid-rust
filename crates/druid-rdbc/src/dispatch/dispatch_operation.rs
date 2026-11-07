//! 静态分发统一入口的唯一执行序列。
//!
//! 这些函数是 `dispatch!` 宏各分支与 [`StaticDispatchTable`] 共用的实现：
//! 序列只包含"解析族入口 → 建立 canonical connection → 调用同一 RDBC 标准方法 →
//! 释放连接"，不包含任何按族复制的 SQL 执行逻辑。标记 `#[doc(hidden)]` 仅为
//! 服务跨 crate 的宏展开（宏在下游 crate 展开时需要可见的稳定路径），
//! 不是面向消费者的公共 API。
//!
//! 对应 Java: 无（Rust 静态分发原型新增对象）。

use crate::connection::Connection;
use crate::dispatch::{DispatchError, DriverKind, StaticDispatchTable};
use crate::driver::ConnectionProperties;
use crate::metadata::DatabaseMetaData;
use crate::statement::ExecResult;
use crate::types::{Row, Value};

/// 统一 `connect` 分支：解析族入口并建立 canonical connection。
///
/// 未注册族返回 [`DispatchError::KindNotRegistered`]；连接失败保留原始驱动错误。
#[doc(hidden)]
pub async fn dispatch_connect(
    table: &StaticDispatchTable,
    kind: DriverKind,
    url: &str,
    properties: &ConnectionProperties,
) -> Result<Box<dyn Connection>, DispatchError> {
    table.connect(kind, url, properties).await
}

/// 统一 `exec` 分支：建立连接、执行 update 类 SQL，随后 best-effort 关闭连接。
///
/// 操作失败保留原始 `RdbcError` 及上下文
/// （[`DispatchError::OperationFailed`]，`operation = "exec"`）；一次性入口的
/// 关闭失败不掩盖主操作结果（对应 Java try-with-resources 的 suppressed 语义）。
#[doc(hidden)]
pub async fn dispatch_exec(
    table: &StaticDispatchTable,
    kind: DriverKind,
    url: &str,
    properties: &ConnectionProperties,
    sql: &str,
    params: Vec<Value>,
) -> Result<ExecResult, DispatchError> {
    let mut connection = dispatch_connect(table, kind, url, properties).await?;
    let outcome = connection.exec(sql, params).await;
    release_after_one_shot(&mut connection).await;
    outcome.map_err(|source| DispatchError::OperationFailed {
        kind,
        operation: "exec",
        source: Box::new(source),
    })
}

/// 统一 `fetch` 分支：建立连接、执行 query 并返回 eager 行值，随后 best-effort
/// 关闭连接。行值为 owned snapshot，不依赖连接存活；操作失败保留原始
/// `RdbcError` 及上下文（`operation = "fetch"`）。
#[doc(hidden)]
pub async fn dispatch_fetch(
    table: &StaticDispatchTable,
    kind: DriverKind,
    url: &str,
    properties: &ConnectionProperties,
    sql: &str,
    params: Vec<Value>,
) -> Result<Vec<Row>, DispatchError> {
    let mut connection = dispatch_connect(table, kind, url, properties).await?;
    let outcome = connection.fetch(sql, params).await;
    release_after_one_shot(&mut connection).await;
    outcome.map_err(|source| DispatchError::OperationFailed {
        kind,
        operation: "fetch",
        source: Box::new(source),
    })
}

/// 统一 `metadata` 分支：建立连接并获取 owned live metadata object。
///
/// 返回 `(metadata, connection)` 且**不自动关闭连接**：canonical
/// `DatabaseMetaData` 持有连接的 actor/native handle，适配器实现可能要求连接
/// 保持存活（如 SQLx actor 关闭后 metadata 请求返回 `ConnectionDiscarded`）。
/// 调用方按动态路径同一生命周期合同：用完 metadata 后显式关闭连接。
/// 操作失败保留原始 `RdbcError` 及上下文（`operation = "metadata"`）。
#[doc(hidden)]
pub async fn dispatch_metadata(
    table: &StaticDispatchTable,
    kind: DriverKind,
    url: &str,
    properties: &ConnectionProperties,
) -> Result<(Box<dyn DatabaseMetaData>, Box<dyn Connection>), DispatchError> {
    let mut connection = dispatch_connect(table, kind, url, properties).await?;
    let outcome = connection.database_meta_data().await;
    outcome
        .map(|metadata| (metadata, connection))
        .map_err(|source| DispatchError::OperationFailed {
            kind,
            operation: "metadata",
            source: Box::new(source),
        })
}

/// 一次性入口的连接释放：主操作结束后 best-effort 关闭，关闭错误不传播。
///
/// 该语义与 Java try-with-resources 的 suppressed exception 一致——主操作
/// 结果优先；调用方需要感知清理失败时应使用 `dispatch!(connect, ...)` 自主
/// 管理生命周期。
async fn release_after_one_shot(connection: &mut Box<dyn Connection>) {
    let _ = connection.close().await;
}

#[cfg(test)]
mod tests {
    use super::{DriverKind, StaticDispatchTable};
    use crate::connection::Connection;
    use crate::dispatch::{DispatchError, StaticDispatchDriver};
    use crate::driver::ConnectionProperties;
    use crate::error::RdbcError;
    use crate::statement::ExecResult;
    use crate::types::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 记录 exec/fetch 调用与 close 的探针连接。
    struct ProbeConnection {
        calls: Arc<AtomicUsize>,
    }

    crate::impl_standard_wrapper!(ProbeConnection => Connection);

    #[async_trait::async_trait]
    impl Connection for ProbeConnection {
        async fn exec(&mut self, _sql: &str, _params: Vec<Value>) -> Result<ExecResult, RdbcError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ExecResult {
                rows_affected: 3,
                last_insert_id: None,
                row_count: None,
            })
        }

        async fn close(&mut self) -> Result<(), RdbcError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        // fetch 保持 trait 默认实现 => UnsupportedOperation { operation: "connection_fetch" }。
    }

    struct ProbeDriver(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl StaticDispatchDriver for ProbeDriver {
        fn kind(&self) -> DriverKind {
            DriverKind::Sqlx
        }

        fn name(&self) -> &str {
            "probe"
        }

        async fn connect(
            &self,
            _url: &str,
            _properties: &ConnectionProperties,
        ) -> Result<Box<dyn Connection>, RdbcError> {
            Ok(Box::new(ProbeConnection {
                calls: Arc::clone(&self.0),
            }))
        }
    }

    /// exec 成功后一次性入口自动关闭连接（清理合同）。
    #[tokio::test]
    async fn exec_one_shot_closes_connection_after_success() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut table = StaticDispatchTable::new();
        table.register(Arc::new(ProbeDriver(Arc::clone(&calls))));
        let properties = ConnectionProperties::new();
        let result = super::dispatch_exec(
            &table,
            DriverKind::Sqlx,
            "probe:",
            &properties,
            "UPDATE t SET v = 1",
            Vec::new(),
        )
        .await
        .expect("dispatch exec");
        assert_eq!(result.rows_affected, 3);
        // exec + close 各一次。
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// fetch 未实现时保留原始 UnsupportedOperation 及操作上下文。
    #[tokio::test]
    async fn fetch_preserves_original_unsupported_operation() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut table = StaticDispatchTable::new();
        table.register(Arc::new(ProbeDriver(Arc::clone(&calls))));
        let properties = ConnectionProperties::new();
        let error = super::dispatch_fetch(
            &table,
            DriverKind::Sqlx,
            "probe:",
            &properties,
            "SELECT 1",
            Vec::new(),
        )
        .await
        .expect_err("fetch stays unsupported");
        assert_eq!(
            error,
            DispatchError::OperationFailed {
                kind: DriverKind::Sqlx,
                operation: "fetch",
                source: Box::new(RdbcError::UnsupportedOperation {
                    operation: "connection_fetch",
                }),
            }
        );
        // 失败路径仍触发 close 清理（fetch 未调用 exec，计数只含 close）。
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
