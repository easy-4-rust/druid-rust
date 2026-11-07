//! 静态分发驱动入口合同。

use crate::connection::Connection;
use crate::dispatch::DriverKind;
use crate::driver::ConnectionProperties;
use crate::error::RdbcError;

/// 静态分发驱动入口合同：每个内置驱动族提供一个实现。
///
/// 合同要求（对应规格 `static-driver-dispatch`）：
/// 1. 实现必须复用该族动态路径的同一连接来源（同一 `ConnectionFactory` 适配代码），
///    不得在静态路径复制第二套执行逻辑；
/// 2. 返回值仍是 canonical `Box<dyn Connection>` —— 所有驱动实现同一 RDBC standard，
///    静态分发不引入第二套驱动 trait tree；
/// 3. 不支持的操作通过 [`Connection`] 的默认/原生错误传播（feature-not-supported
///    或驱动错误），由分发边界保留上下文，不因静态分支变成成功或通用错误。
///
/// 对应 Java: 无（Rust 静态分发原型新增对象；动态路径仍由
/// `crate::driver::Driver` + `crate::driver::ConnectionFactoryProvider` 承载）。
#[async_trait::async_trait]
pub trait StaticDispatchDriver: Send + Sync + 'static {
    /// 返回该实现服务的驱动族标识。
    fn kind(&self) -> DriverKind;

    /// 返回家族稳定名称；与动态路径 provider 注册键一致（如 `sqlx`）。
    fn name(&self) -> &str;

    /// 使用驱动 URL 与有序连接属性建立 canonical connection。
    ///
    /// 参数 `url` 为该族驱动 URL（已按产品档案归一化的 driver URL，如
    /// `sqlite::memory:`）；`properties` 为一次性连接属性。连接失败保留原始
    /// 驱动错误。对应动态路径：`ConnectionFactory#create`。
    async fn connect(
        &self,
        url: &str,
        properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError>;
}

#[cfg(test)]
mod tests {
    use super::{DriverKind, StaticDispatchDriver};
    use crate::connection::Connection;
    use crate::driver::ConnectionProperties;
    use crate::error::RdbcError;
    use std::sync::Arc;

    /// 最小探针驱动：连接始终成功。
    struct ProbeDriver;

    /// 最小探针连接（canonical 合同全部使用 trait 默认行为）。
    struct ProbeConnection;

    crate::impl_standard_wrapper!(ProbeConnection => Connection);

    #[async_trait::async_trait]
    impl Connection for ProbeConnection {}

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
            Ok(Box::new(ProbeConnection))
        }
    }

    /// trait 为 object-safe，可放入 `Arc<dyn StaticDispatchDriver>` 分发表。
    #[test]
    fn static_dispatch_driver_is_object_safe() {
        let driver: Arc<dyn StaticDispatchDriver> = Arc::new(ProbeDriver);
        assert_eq!(driver.kind(), DriverKind::Sqlx);
        assert_eq!(driver.name(), "probe");
    }
}
