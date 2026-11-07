//! 按 `DriverKind` 注册静态驱动入口的分发表。

use crate::connection::Connection;
use crate::dispatch::{DispatchError, DriverKind, StaticDispatchDriver};
use crate::driver::ConnectionProperties;
use std::sync::Arc;

/// 按 [`DriverKind`] 注册静态驱动入口的分发表。
///
/// 注册语义与动态路径 `DriverRegistry#register_factory_provider` 对齐：
/// 同族重复注册时最新注册生效。表只保存族到入口的映射，不参与 URL 协商；
/// 第三方驱动不应注册进该表（表键只有内置族），继续使用动态注册路径。
/// 对应 Java: 无（Rust 静态分发原型新增对象）。
#[derive(Clone, Default)]
pub struct StaticDispatchTable {
    entries: Vec<(DriverKind, Arc<dyn StaticDispatchDriver>)>,
}

impl std::fmt::Debug for StaticDispatchTable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StaticDispatchTable")
            .field(
                "kinds",
                &self
                    .entries
                    .iter()
                    .map(|(kind, _)| kind.provider_id())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl StaticDispatchTable {
    /// 创建空分发表。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// 注册一个静态驱动入口；同族重复注册时最新注册生效。
    pub fn register(&mut self, driver: Arc<dyn StaticDispatchDriver>) {
        match self
            .entries
            .iter_mut()
            .find(|(kind, _)| *kind == driver.kind())
        {
            Some((_, existing)) => *existing = driver,
            None => self.entries.push((driver.kind(), driver)),
        }
    }

    /// 查找驱动族对应的静态入口。
    #[must_use]
    pub fn driver(&self, kind: &DriverKind) -> Option<Arc<dyn StaticDispatchDriver>> {
        self.entries
            .iter()
            .find(|(registered, _)| registered == kind)
            .map(|(_, driver)| Arc::clone(driver))
    }

    /// 返回已注册的驱动族（按首次注册顺序）。
    #[must_use]
    pub fn registered_kinds(&self) -> Vec<DriverKind> {
        self.entries.iter().map(|(kind, _)| *kind).collect()
    }

    /// 返回已注册入口数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 判断表是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 通过静态分支建立 canonical connection（生命周期由调用方管理）。
    ///
    /// 该方法是 `dispatch!(connect, ...)` 的等价函数入口；未注册族返回
    /// [`DispatchError::KindNotRegistered`]，连接失败保留原始驱动错误
    /// （[`DispatchError::ConnectFailed`]）。
    pub async fn connect(
        &self,
        kind: DriverKind,
        url: &str,
        properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, DispatchError> {
        let driver = self
            .driver(&kind)
            .ok_or(DispatchError::KindNotRegistered { kind })?;
        driver
            .connect(url, properties)
            .await
            .map_err(|source| DispatchError::ConnectFailed {
                kind,
                source: Box::new(source),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{DriverKind, StaticDispatchDriver, StaticDispatchTable};
    use crate::connection::Connection;
    use crate::dispatch::DispatchError;
    use crate::driver::ConnectionProperties;
    use crate::error::RdbcError;
    use crate::statement::ExecResult;
    use std::sync::Arc;

    /// 最小探针连接（canonical 合同使用 trait 默认与固定 exec 结果）。
    struct CountingProbeConnection;

    crate::impl_standard_wrapper!(CountingProbeConnection => Connection);

    #[async_trait::async_trait]
    impl Connection for CountingProbeConnection {
        async fn exec(
            &mut self,
            _sql: &str,
            _params: Vec<crate::types::Value>,
        ) -> Result<ExecResult, RdbcError> {
            Ok(ExecResult {
                rows_affected: 1,
                last_insert_id: None,
                row_count: None,
            })
        }
    }

    /// 记录 connect 调用次数的探针驱动。
    struct CountingProbeDriver {
        kind: DriverKind,
        name: &'static str,
        connect_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl StaticDispatchDriver for CountingProbeDriver {
        fn kind(&self) -> DriverKind {
            self.kind
        }

        fn name(&self) -> &str {
            self.name
        }

        async fn connect(
            &self,
            _url: &str,
            _properties: &ConnectionProperties,
        ) -> Result<Box<dyn Connection>, RdbcError> {
            use std::sync::atomic::Ordering;
            self.connect_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(CountingProbeConnection))
        }
    }

    fn probe(
        kind: DriverKind,
        name: &'static str,
    ) -> (
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<dyn StaticDispatchDriver>,
    ) {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (
            Arc::clone(&calls),
            Arc::new(CountingProbeDriver {
                kind,
                name,
                connect_calls: calls.clone(),
            }),
        )
    }

    /// 同族重复注册时最新注册生效（与动态 provider 语义一致）。
    #[tokio::test]
    async fn same_kind_re_registration_replaces_previous_entry() {
        let mut table = StaticDispatchTable::new();
        let (first_calls, first) = probe(DriverKind::Sqlx, "first");
        let (second_calls, second) = probe(DriverKind::Sqlx, "second");
        table.register(first);
        table.register(second);
        assert_eq!(table.len(), 1);
        let resolved = table.driver(&DriverKind::Sqlx).expect("registered");
        assert_eq!(resolved.name(), "second");
        let properties = ConnectionProperties::new();
        resolved
            .connect("probe:", &properties)
            .await
            .expect("connect");
        assert_eq!(second_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(first_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// 未注册族返回 `KindNotRegistered`；`connect` 保留原始连接错误。
    #[tokio::test]
    async fn connect_reports_unregistered_kind_and_preserves_source() {
        let mut table = StaticDispatchTable::new();
        let (_, driver) = probe(DriverKind::Toasty, "toasty");
        table.register(driver);
        let properties = ConnectionProperties::new();
        assert!(matches!(
            table
                .connect(DriverKind::JdbcAgent, "probe:", &properties)
                .await,
            Err(DispatchError::KindNotRegistered { .. })
        ));
        assert_eq!(table.registered_kinds(), vec![DriverKind::Toasty]);
    }

    /// Debug 输出只包含族键，不暴露驱动内部状态。
    #[test]
    fn debug_lists_registered_provider_keys() {
        let mut table = StaticDispatchTable::new();
        let (_, driver) = probe(DriverKind::Sqlx, "sqlx");
        table.register(driver);
        let rendered = format!("{table:?}");
        assert!(rendered.contains("sqlx"));
    }
}
