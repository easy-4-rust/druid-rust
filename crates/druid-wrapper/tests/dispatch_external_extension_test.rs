//! 外部扩展点保留动态注册能力（migration-completion-roadmap 7.4）。
//!
//! 验证非内置驱动的动态注册、协商和生命周期仍工作，且静态分发原型不影响它们：
//! 1. 第三方驱动在 `DriverRegistry`（既有公开 API）注册后按既有规则协商与建连；
//! 2. 外部驱动不出现在 `DriverKind` 静态分支中，`StaticDispatchTable` 无对应条目；
//! 3. 静态表注册前后，动态路径行为不变（无枚举修改、无产品重编译要求）；
//! 4. 内置静态入口与外部动态驱动可共存于同一进程。
//!
//! 对应规格 `static-driver-dispatch`：外部扩展点保留动态注册能力。

use std::sync::Arc;

use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::DriverKind;
use druid_rdbc::driver::{ConnectionProperties, Driver, DriverExtensionDescriptor, DriverRegistry};
use druid_rdbc::error::RdbcError;
use druid_wrapper::dispatch::builtin_static_dispatch_table;
use druid_wrapper::driver::DatabaseConnectionConfig;
use druid_wrapper::driver::DruidDriverRegistry;

/// 测试内定义的外部驱动（只使用公开 API；不修改 `DriverKind`，不重编译产品）。
struct VendorDriver;

/// 外部驱动的最小连接：支持 exec/fetch/close/is_valid。
struct VendorConnection {
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(VendorConnection => Connection);

#[async_trait::async_trait]
impl Connection for VendorConnection {
    async fn exec(
        &mut self,
        _sql: &str,
        _params: Vec<druid_rdbc::types::Value>,
    ) -> Result<druid_rdbc::statement::ExecResult, RdbcError> {
        Ok(druid_rdbc::statement::ExecResult {
            rows_affected: 5,
            last_insert_id: None,
            row_count: None,
        })
    }

    async fn fetch(
        &mut self,
        _sql: &str,
        _params: Vec<druid_rdbc::types::Value>,
    ) -> Result<Vec<druid_rdbc::types::Row>, RdbcError> {
        Ok(vec![druid_rdbc::types::Row::new(vec![
            druid_rdbc::types::Value::String("vendor-row".to_owned()),
        ])])
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

#[async_trait::async_trait]
impl Driver for VendorDriver {
    fn name(&self) -> &str {
        "vendor-protocol"
    }

    fn accepts_url(&self, url: &str) -> bool {
        url.starts_with("vendor:")
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Option<Box<dyn Connection>>, RdbcError> {
        if !url.starts_with("vendor:") {
            // 协商合同：不理解的 URL 返回 None。
            return Ok(None);
        }
        Ok(Some(Box::new(VendorConnection { closed: false })))
    }

    fn major_version(&self) -> u32 {
        1
    }

    fn rdbc_compliant(&self) -> bool {
        // 声明不改变内置目录支持状态（verified/certified 仍需真实证据）。
        true
    }
}

/// 7.4：外部驱动注册 → 协商 → 建连 → 生命周期，全部走既有公开 API。
#[tokio::test]
async fn external_driver_registration_negotiation_and_lifecycle_work() {
    let mut registry = DriverRegistry::new();
    registry.register(DriverExtensionDescriptor::new(
        "vendor-protocol",
        Arc::new(VendorDriver),
        None,
    ));

    let properties = ConnectionProperties::new();
    // 协商：按注册顺序首个接受 URL 的驱动建连。
    let mut connection = registry
        .connect("vendor://db", &properties)
        .await
        .expect("negotiation")
        .expect("vendor driver accepts vendor url");

    // 生命周期：exec / fetch / close / is_closed 按标准合同工作。
    let result = connection
        .exec("VENDOR UPSERT", Vec::new())
        .await
        .expect("exec");
    assert_eq!(result.rows_affected, 5);
    let rows = connection
        .fetch("VENDOR SELECT", Vec::new())
        .await
        .expect("fetch");
    assert_eq!(rows.len(), 1);
    assert!(!connection.is_closed().expect("is_closed"));
    connection.close().await.expect("close");
    assert!(connection.is_closed().expect("is_closed"));

    // 协商回退：无驱动接受时返回 None；行为与静态分发引入前一致。
    let miss = registry
        .connect("unknown://db", &properties)
        .await
        .expect("negotiation");
    assert!(miss.is_none());
}

/// 7.4：外部驱动不需要修改内置枚举——`DriverKind` 与静态表都没有它的位置，
/// 注册前后静态表内容不变。
#[test]
fn external_driver_never_enters_static_enum_or_table() {
    let table_before = builtin_static_dispatch_table();
    let kinds_before = table_before.registered_kinds();

    // 注册外部驱动只影响 DriverRegistry，不产生任何静态条目。
    let mut registry = DriverRegistry::new();
    registry.register(DriverExtensionDescriptor::new(
        "vendor-protocol",
        Arc::new(VendorDriver),
        None,
    ));
    assert_eq!(registry.descriptors().len(), 1);

    let table_after = builtin_static_dispatch_table();
    assert_eq!(table_after.registered_kinds(), kinds_before);
    // 静态表只包含当前 feature 启用的内置族；vendor-protocol 不在其中。
    for kind in table_after.registered_kinds() {
        assert_ne!(kind.provider_id(), "vendor-protocol");
    }
    // 内置族键与产品目录 provider 键一一对应，未为外部驱动新增变体。
    for kind in DriverKind::built_in_families() {
        assert!(
            matches!(
                kind,
                DriverKind::Sqlx | DriverKind::Toasty | DriverKind::JdbcAgent
            ),
            "DriverKind 只声明首批三族"
        );
    }
}

/// 7.4：内置静态入口与外部动态驱动共存；`first_accepted_driver` 协商语义不变。
#[tokio::test]
async fn built_in_static_entry_and_external_dynamic_driver_coexist() {
    // 内置静态表照常工作（sqlx/sqlite 真实驱动）。
    let static_table = builtin_static_dispatch_table();
    let properties = ConnectionProperties::new();
    let mut builtin_connection = druid_rdbc::dispatch!(
        connect,
        &static_table,
        DriverKind::Sqlx,
        "sqlite::memory:",
        &properties
    )
    .expect("builtin static connect");
    let rows = builtin_connection
        .fetch("SELECT 7", Vec::new())
        .await
        .expect("builtin static fetch");
    assert_eq!(rows[0].get(0), Some(&druid_rdbc::types::Value::Int(7)));
    builtin_connection.close().await.expect("close builtin");

    // 同一进程中注册外部驱动并协商成功，静态表不受影响。
    let mut registry = DriverRegistry::new();
    registry.register(DriverExtensionDescriptor::new(
        "vendor-protocol",
        Arc::new(VendorDriver),
        None,
    ));
    let driver = registry
        .first_accepted_driver("vendor://db")
        .expect("first accepted driver unchanged");
    assert_eq!(driver.name(), "vendor-protocol");
    let mut external = registry
        .connect("vendor://db", &properties)
        .await
        .expect("negotiation")
        .expect("external connect");
    external.close().await.expect("close external");

    // 静态入口在动态注册后仍然可用。
    let again = druid_rdbc::dispatch!(
        connect,
        &static_table,
        DriverKind::Sqlx,
        "sqlite::memory:",
        &properties
    );
    assert!(again.is_ok(), "动态注册不影响静态入口");
    drop(again);
}

/// 7.4：产品级注册中心（DruidDriverRegistry）解析行为不因静态分发改变。
#[tokio::test]
async fn product_registry_resolution_unchanged_by_static_dispatch() {
    let registry = DruidDriverRegistry::builtin().expect("product catalog");
    let config = DatabaseConnectionConfig::new("sqlite", "sqlite::memory:").expect("config");
    let resolved = registry.resolve(&config).expect("resolution unchanged");
    assert_eq!(resolved.factory().name(), "sqlx");
    let mut connection = resolved.factory().create().await.expect("product connect");
    connection.close().await.expect("close");
}
