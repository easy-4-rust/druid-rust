//! SQLx 驱动族的静态分发入口。
//!
//! 复用动态路径的同一 `SqlxConnectionFactory` 构造与 `create` 调用，
//! 不复制任何执行逻辑；返回 canonical `Box<dyn Connection>`。
//! 对应动态路径：`DruidDriverRegistry#builtin` 安装的 `sqlx` provider
//! （`DruidDriverRegistry::from_manifest` 中 `register_factory_provider("sqlx", ...)`）。

use crate::sqlx::SqlxConnectionFactory;
use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DriverKind, StaticDispatchDriver};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::RdbcError;

/// SQLx 驱动族的静态分发驱动入口。
///
/// 单位结构：所有族内状态都在 `SqlxConnectionFactory` 中；静态分支只按
/// `DriverKind::Sqlx` 直连该工厂，跳过产品档案目录解析与 provider 注册表查找。
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxStaticDispatchDriver;

impl SqlxStaticDispatchDriver {
    /// 创建 SQLx 族静态分发入口。
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl StaticDispatchDriver for SqlxStaticDispatchDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlx
    }

    fn name(&self) -> &str {
        // 与动态路径 provider 注册键一致（`register_factory_provider("sqlx", ...)`）。
        "sqlx"
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        // 与动态路径完全同一工厂构造与 create 调用；静态分支只分派，不复制执行逻辑。
        // 动态 provider 同样忽略 properties（SQLx 由 URL query 承载连接参数）。
        SqlxConnectionFactory::new(url).create().await
    }
}
