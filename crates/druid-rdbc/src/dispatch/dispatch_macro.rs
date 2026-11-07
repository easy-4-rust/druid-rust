//! `dispatch!` 统一分发宏。
//!
//! 宏按 [`DriverKind`](crate::dispatch::DriverKind) 生成静态 `match` 分支；
//! 每个分支只解析该族入口并调用 [`dispatch_operation`](crate::dispatch) 中唯一的
//! 执行序列，**不包含任何按族复制的 SQL 执行逻辑**。`DriverKind` 为
//! `#[non_exhaustive]`，宏自动生成的 wildcard 分支把未注册族映射为
//! [`DispatchError::KindNotRegistered`](crate::dispatch::DispatchError)，保持
//! "外部驱动继续走动态注册与协商路径"的语义。
//!
//! 对应 Java: 无（Rust 静态分发原型新增对象）。

/// 静态驱动统一分发宏：按 `DriverKind` 生成 connect / exec / fetch / metadata 分支。
///
/// # 调用形式
///
/// ```text
/// dispatch!(connect, table, kind, url, properties)          -> Result<Box<dyn Connection>, DispatchError>
/// dispatch!(exec, table, kind, url, properties, sql, params) -> Result<ExecResult, DispatchError>
/// dispatch!(fetch, table, kind, url, properties, sql, params)-> Result<Vec<Row>, DispatchError>
/// dispatch!(metadata, table, kind, url, properties)           -> Result<(Box<dyn DatabaseMetaData>, Box<dyn Connection>), DispatchError>
/// ```
///
/// - `table`：`&StaticDispatchTable`（静态驱动注册表）；
/// - `kind`：`DriverKind` 值或表达式（只求值一次）；
/// - `url` / `properties`：驱动 URL 与有序连接属性（与动态路径同一输入）；
/// - `sql` / `params`：SQL 文本与有序参数快照。
///
/// # 合同
///
/// 1. 宏只生成分派 `match`：分支体调用 crate 内唯一执行序列（解析入口 → 连接 →
///    调用同一 RDBC 标准方法 → 一次性入口释放连接），不在分支里复制执行逻辑；
/// 2. 不支持的操作保留原错误及上下文：`exec` / `fetch` / `metadata` 失败返回
///    `DispatchError::OperationFailed`，typed source 为原始 `RdbcError`
///    （含 feature-not-supported），不因静态分支变成成功或通用错误；
/// 3. 未注册族返回 `DispatchError::KindNotRegistered`，调用方可回退动态协商路径；
/// 4. 一次性入口（`exec` / `fetch`）在主操作结束后 best-effort 关闭连接，关闭失败
///    不掩盖主操作结果；`metadata` 形式返回 `(metadata, connection)` 且**不自动
///    关闭**——metadata 持有连接 actor handle，调用方用完后显式关闭连接（与动态
///    路径生命周期一致）；需要完全自主管理生命周期时使用 `connect` 形式。
///
/// # 示例
///
/// ```
/// use druid_rdbc::connection::Connection;
/// use druid_rdbc::dispatch::{DriverKind, StaticDispatchDriver, StaticDispatchTable};
/// use druid_rdbc::driver::ConnectionProperties;
/// use druid_rdbc::error::RdbcError;
///
/// struct ProbeDriver;
///
/// struct ProbeConnection;
///
/// druid_rdbc::impl_standard_wrapper!(ProbeConnection => Connection);
///
/// #[async_trait::async_trait]
/// impl Connection for ProbeConnection {
///     async fn fetch(&mut self, _sql: &str, _params: Vec<druid_rdbc::types::Value>)
///         -> Result<Vec<druid_rdbc::types::Row>, RdbcError> {
///         Ok(vec![druid_rdbc::types::Row::new(vec![druid_rdbc::types::Value::Int(1)])])
///     }
/// }
///
/// #[async_trait::async_trait]
/// impl StaticDispatchDriver for ProbeDriver {
///     fn kind(&self) -> DriverKind { DriverKind::Sqlx }
///     fn name(&self) -> &str { "probe" }
///     async fn connect(&self, _url: &str, _properties: &ConnectionProperties)
///         -> Result<Box<dyn Connection>, RdbcError> {
///         Ok(Box::new(ProbeConnection))
///     }
/// }
///
/// let mut table = StaticDispatchTable::new();
/// table.register(std::sync::Arc::new(ProbeDriver));
/// let properties = ConnectionProperties::new();
///
/// let rows = tokio::runtime::Runtime::new().unwrap().block_on(async {
///     druid_rdbc::dispatch!(
///         fetch,
///         &table,
///         DriverKind::Sqlx,
///         "probe:",
///         &properties,
///         "SELECT 1",
///         Vec::new()
///     )
/// })
/// .unwrap();
/// assert_eq!(rows.len(), 1);
///
/// // 未注册族走 wildcard 分支，保留动态回退语义。
/// let error = tokio::runtime::Runtime::new().unwrap().block_on(async {
///     druid_rdbc::dispatch!(
///         fetch,
///         &table,
///         DriverKind::JdbcAgent,
///         "probe:",
///         &properties,
///         "SELECT 1",
///         Vec::new()
///     )
/// })
/// .unwrap_err();
/// assert!(matches!(
///     error,
///     druid_rdbc::dispatch::DispatchError::KindNotRegistered { .. }
/// ));
/// ```
#[macro_export]
macro_rules! dispatch {
    // 统一 connect 分支：返回连接句柄，生命周期由调用方管理。
    (connect, $table:expr, $kind:expr, $url:expr, $properties:expr $(,)?) => {{
        let __dispatch_kind = $kind;
        let __dispatch_outcome = match __dispatch_kind {
            $crate::dispatch::DriverKind::Sqlx => $crate::dispatch::dispatch_connect(
                $table, $crate::dispatch::DriverKind::Sqlx, $url, $properties,
            )
            .await,
            $crate::dispatch::DriverKind::Toasty => $crate::dispatch::dispatch_connect(
                $table, $crate::dispatch::DriverKind::Toasty, $url, $properties,
            )
            .await,
            $crate::dispatch::DriverKind::JdbcAgent => $crate::dispatch::dispatch_connect(
                $table, $crate::dispatch::DriverKind::JdbcAgent, $url, $properties,
            )
            .await,
            // DriverKind 为 #[non_exhaustive]：未来内置族与外部驱动族都不进入静态分支，
            // wildcard 固定保留"未注册 → 动态协商路径"的回退语义。
            #[allow(unreachable_patterns)]
            __dispatch_unregistered => std::result::Result::Err(
                $crate::dispatch::DispatchError::KindNotRegistered {
                    kind: __dispatch_unregistered,
                },
            ),
        };
        __dispatch_outcome
    }};
    // 统一 exec 分支：一次性入口，连接用后即关（best-effort）。
    (exec, $table:expr, $kind:expr, $url:expr, $properties:expr, $sql:expr, $params:expr $(,)?) => {{
        let __dispatch_kind = $kind;
        let __dispatch_outcome = match __dispatch_kind {
            $crate::dispatch::DriverKind::Sqlx => $crate::dispatch::dispatch_exec(
                $table, $crate::dispatch::DriverKind::Sqlx, $url, $properties, $sql, $params,
            )
            .await,
            $crate::dispatch::DriverKind::Toasty => $crate::dispatch::dispatch_exec(
                $table, $crate::dispatch::DriverKind::Toasty, $url, $properties, $sql, $params,
            )
            .await,
            $crate::dispatch::DriverKind::JdbcAgent => $crate::dispatch::dispatch_exec(
                $table, $crate::dispatch::DriverKind::JdbcAgent, $url, $properties, $sql, $params,
            )
            .await,
            #[allow(unreachable_patterns)]
            __dispatch_unregistered => std::result::Result::Err(
                $crate::dispatch::DispatchError::KindNotRegistered {
                    kind: __dispatch_unregistered,
                },
            ),
        };
        __dispatch_outcome
    }};
    // 统一 fetch 分支：一次性入口，返回 owned 行值，连接用后即关（best-effort）。
    (fetch, $table:expr, $kind:expr, $url:expr, $properties:expr, $sql:expr, $params:expr $(,)?) => {{
        let __dispatch_kind = $kind;
        let __dispatch_outcome = match __dispatch_kind {
            $crate::dispatch::DriverKind::Sqlx => $crate::dispatch::dispatch_fetch(
                $table, $crate::dispatch::DriverKind::Sqlx, $url, $properties, $sql, $params,
            )
            .await,
            $crate::dispatch::DriverKind::Toasty => $crate::dispatch::dispatch_fetch(
                $table, $crate::dispatch::DriverKind::Toasty, $url, $properties, $sql, $params,
            )
            .await,
            $crate::dispatch::DriverKind::JdbcAgent => $crate::dispatch::dispatch_fetch(
                $table, $crate::dispatch::DriverKind::JdbcAgent, $url, $properties, $sql, $params,
            )
            .await,
            #[allow(unreachable_patterns)]
            __dispatch_unregistered => std::result::Result::Err(
                $crate::dispatch::DispatchError::KindNotRegistered {
                    kind: __dispatch_unregistered,
                },
            ),
        };
        __dispatch_outcome
    }};
    // 统一 metadata 分支：返回 (metadata, connection)，连接由调用方关闭（生命周期与动态路径一致）。
    (metadata, $table:expr, $kind:expr, $url:expr, $properties:expr $(,)?) => {{
        let __dispatch_kind = $kind;
        let __dispatch_outcome = match __dispatch_kind {
            $crate::dispatch::DriverKind::Sqlx => $crate::dispatch::dispatch_metadata(
                $table, $crate::dispatch::DriverKind::Sqlx, $url, $properties,
            )
            .await,
            $crate::dispatch::DriverKind::Toasty => $crate::dispatch::dispatch_metadata(
                $table, $crate::dispatch::DriverKind::Toasty, $url, $properties,
            )
            .await,
            $crate::dispatch::DriverKind::JdbcAgent => $crate::dispatch::dispatch_metadata(
                $table, $crate::dispatch::DriverKind::JdbcAgent, $url, $properties,
            )
            .await,
            #[allow(unreachable_patterns)]
            __dispatch_unregistered => std::result::Result::Err(
                $crate::dispatch::DispatchError::KindNotRegistered {
                    kind: __dispatch_unregistered,
                },
            ),
        };
        __dispatch_outcome
    }};
}
