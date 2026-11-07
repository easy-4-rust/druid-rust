//! Toasty 驱动族的静态分发入口。
//!
//! 复用动态路径的同一 `ToastyConnectionFactory` 异步构造与 `create` 调用，
//! 不复制任何执行逻辑；返回 canonical `Box<dyn Connection>`。
//! 对应动态路径：`druid_wrapper::toasty::ToastyConnectionFactory`
//! （`sqlite::memory:` 等真实驱动 URL）。

use crate::toasty::ToastyConnectionFactory;
use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DriverKind, StaticDispatchDriver};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::RdbcError;

/// Toasty 驱动族的静态分发驱动入口。
///
/// 单位结构：URL 解析与 driver 能力校验都在 `ToastyConnectionFactory::new`
/// 中完成；静态分支只按 `DriverKind::Toasty` 直连该工厂。
#[derive(Debug, Clone, Copy, Default)]
pub struct ToastyStaticDispatchDriver;

impl ToastyStaticDispatchDriver {
    /// 创建 Toasty 族静态分发入口。
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl StaticDispatchDriver for ToastyStaticDispatchDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Toasty
    }

    fn name(&self) -> &str {
        // 家族键与规格首批清单一致（toasty-sqlite feature 属于该族）。
        "toasty"
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        // 与动态路径完全同一工厂构造与 create 调用；静态分支只分派，不复制执行逻辑。
        let factory = ToastyConnectionFactory::new(url).await?;
        factory.create().await
    }
}
