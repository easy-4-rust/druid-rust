//! `DruidDataSource` 的标准 JDBC SPI adapter 实现。
//!
//! 对应 Java: `com.alibaba.druid.pool.DruidAbstractDataSource` 同时实现
//! `javax.sql.ConnectionPoolDataSource`/`javax.sql.DataSource`，但 Druid 官方
//! `DruidDataSource` 不实现 `javax.sql.XADataSource`（XA 需要独立资源管理器）。
//! 本文件把 [`crate::pool::DruidDataSource`] 接入 canonical RDBC SPI：
//! - pooled connection 入口委托 native pool 的标准 owner（[`crate::core::DruidPooledConnectionOwner`]），
//!   不复制池化逻辑；
//! - XA 入口精确报告 `SQLFeatureNotSupportedException`（SQLState `0A000`），
//!   Druid pool 不是 XA 资源管理器，不得用普通连接冒充 XA 能力。

use crate::core::{DruidPooledConnectionOwner, RdbcError};
use druid_rdbc::data_source::{
    ConnectionPoolDataSource, PooledConnection, XaConnection, XaDataSource,
};

/// CPDS 凭据重载的精确拒绝标识；错误消息只含操作名，不回显凭据。
const POOLED_CONNECTION_CREDENTIALS_OPERATION: &str =
    "druid_data_source_pooled_connection_with_credentials";
/// XA 入口的精确拒绝标识；Druid pool 不提供 XA 资源管理器能力。
const XA_CONNECTION_OPERATION: &str = "druid_data_source_xa_connection";

/// 把池化 owner 升级为 canonical [`PooledConnection`]。
///
/// 参数 `owner` 是 native pool 发放的标准 owner；只做 trait object 装箱，
/// 不二次包装，保证事件来源与池内对象同一。
fn pooled_connection_from_owner(owner: DruidPooledConnectionOwner) -> Box<dyn PooledConnection> {
    Box::new(owner)
}

/// Druid 池不支持 per-call credentials：池的建连凭据在构建期由 factory 固定。
///
/// 返回 SQLState `0A000` 的 [`RdbcError::SqlException`]，与 trait 默认语义一致，
/// 但使用 Druid 专属操作名，便于从日志回溯到本 adapter。
fn credentials_unsupported() -> RdbcError {
    RdbcError::feature_not_supported(POOLED_CONNECTION_CREDENTIALS_OPERATION)
}

/// Druid pool 不是 XA 资源管理器：XA 入口精确拒绝。
///
/// 返回 SQLState `0A000` 的 [`RdbcError::SqlException`]；该拒绝是能力边界的
/// 精确声明，不是 XA 支持。
fn xa_unsupported() -> RdbcError {
    RdbcError::feature_not_supported(XA_CONNECTION_OPERATION)
}

#[async_trait::async_trait]
impl ConnectionPoolDataSource for crate::pool::DruidDataSource {
    /// 从 native pool 获取一个标准 pooled owner 并装箱。
    ///
    /// 对应 Java: `ConnectionPoolDataSource#getPooledConnection()`。池耗尽、
    /// 建连失败与数据源禁用错误保留原 SQL 语义。
    async fn pooled_connection(&self) -> Result<Box<dyn PooledConnection>, RdbcError> {
        let owner = crate::pool::DruidDataSource::get_pooled_connection_owner(self)
            .await
            .map_err(RdbcError::from)?;
        Ok(pooled_connection_from_owner(owner))
    }

    /// 带凭据入口：Druid pool 构建后凭据固定，per-call credentials 精确拒绝。
    ///
    /// 对应 Java: `ConnectionPoolDataSource#getPooledConnection(String, String)`。
    async fn pooled_connection_with_credentials(
        &self,
        _user: &str,
        _password: &str,
    ) -> Result<Box<dyn PooledConnection>, RdbcError> {
        Err(credentials_unsupported())
    }
}

#[async_trait::async_trait]
impl XaDataSource for crate::pool::DruidDataSource {
    /// Druid pool 不是 XA 资源管理器，XA connection 入口精确拒绝。
    ///
    /// 对应 Java: `XADataSource#getXAConnection()`；Druid 官方实现同样不提供
    /// 该能力，这里保持等价的精确错误而不是冒充 XA。
    async fn xa_connection(&self) -> Result<Box<dyn XaConnection>, RdbcError> {
        Err(xa_unsupported())
    }

    /// 带凭据 XA 入口：同 [`XaDataSource::xa_connection`] 的精确拒绝。
    ///
    /// 对应 Java: `XADataSource#getXAConnection(String, String)`。
    async fn xa_connection_with_credentials(
        &self,
        _user: &str,
        _password: &str,
    ) -> Result<Box<dyn XaConnection>, RdbcError> {
        Err(xa_unsupported())
    }
}
