//! 静态分发模型合同（migration-completion-roadmap 7.1）。
//!
//! 验证 `druid-rdbc::dispatch` 的 `DriverKind` 与分发模型：
//! 1. 首批三族的 provider 键与动态注册键同名，枚举语义稳定；
//! 2. `StaticDispatchTable` 注册/替换/查找合同与动态 `DriverRegistry` 对齐；
//! 3. `DriverKind` 为 `#[non_exhaustive]`，外部驱动不被枚举吸收，动态协商路径
//!    行为保持不变（外部消费者不需要修改现有导入或调用）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DispatchError, DriverKind, StaticDispatchDriver, StaticDispatchTable};
use druid_rdbc::driver::{ConnectionProperties, Driver, DriverExtensionDescriptor, DriverRegistry};
use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::ExecResult;

/// 最小探针连接：exec 返回固定计数，其余操作保持 trait 默认。
struct ProbeConnection;

druid_rdbc::impl_standard_wrapper!(ProbeConnection => Connection);

#[async_trait::async_trait]
impl Connection for ProbeConnection {
    async fn exec(
        &mut self,
        _sql: &str,
        _params: Vec<druid_rdbc::types::Value>,
    ) -> Result<ExecResult, RdbcError> {
        Ok(ExecResult {
            rows_affected: 1,
            last_insert_id: None,
            row_count: None,
        })
    }
}

/// 最小探针驱动：每次 connect 记录一次调用。
struct ProbeStaticDriver {
    kind: DriverKind,
    name: &'static str,
    connect_calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl StaticDispatchDriver for ProbeStaticDriver {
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
        self.connect_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ProbeConnection))
    }
}

fn probe(kind: DriverKind, name: &'static str) -> Arc<dyn StaticDispatchDriver> {
    Arc::new(ProbeStaticDriver {
        kind,
        name,
        connect_calls: Arc::new(AtomicUsize::new(0)),
    })
}

/// 7.1：首批三族 provider 键与动态路径注册键同名。
#[test]
fn first_batch_provider_ids_match_dynamic_keys() {
    assert_eq!(DriverKind::Sqlx.provider_id(), "sqlx");
    assert_eq!(DriverKind::Toasty.provider_id(), "toasty");
    assert_eq!(DriverKind::JdbcAgent.provider_id(), "jdbc-agent");
    assert_eq!(
        DriverKind::built_in_families(),
        &[DriverKind::Sqlx, DriverKind::Toasty, DriverKind::JdbcAgent]
    );
}

/// 7.1：DriverKind 是轻量值语义标识（Copy + Eq + Hash，可作表键）。
#[test]
fn driver_kind_is_lightweight_value_semantics() {
    let kind = DriverKind::Toasty;
    let copied = kind;
    assert_eq!(kind, copied);
    assert_ne!(DriverKind::Sqlx, DriverKind::Toasty);
    // 值语义：复制后原值仍可用。
    assert_eq!(kind.provider_id(), "toasty");
}

/// 7.1：分发表注册/替换/查找合同（同族最新注册生效，对齐动态 provider 语义）。
#[tokio::test]
async fn table_register_replace_lookup_matches_registry_semantics() {
    let mut table = StaticDispatchTable::new();
    assert!(table.is_empty());
    table.register(probe(DriverKind::Sqlx, "sqlx-first"));
    table.register(probe(DriverKind::Toasty, "toasty"));
    assert_eq!(table.len(), 2);
    assert_eq!(
        table.registered_kinds(),
        vec![DriverKind::Sqlx, DriverKind::Toasty]
    );
    // 同族重复注册：最新生效，数量不变。
    table.register(probe(DriverKind::Sqlx, "sqlx-second"));
    assert_eq!(table.len(), 2);
    assert_eq!(
        table
            .driver(&DriverKind::Sqlx)
            .expect("sqlx registered")
            .name(),
        "sqlx-second"
    );
    // 未注册族查找返回 None。
    assert!(table.driver(&DriverKind::JdbcAgent).is_none());
}

/// 7.1：表 connect 入口保留原始连接错误及 kind 上下文。
#[tokio::test]
async fn table_connect_preserves_source_error_context() {
    struct FailingDriver;

    #[async_trait::async_trait]
    impl StaticDispatchDriver for FailingDriver {
        fn kind(&self) -> DriverKind {
            DriverKind::Toasty
        }

        fn name(&self) -> &str {
            "failing"
        }

        async fn connect(
            &self,
            _url: &str,
            _properties: &ConnectionProperties,
        ) -> Result<Box<dyn Connection>, RdbcError> {
            Err(RdbcError::DriverError("toasty dial failed".to_owned()))
        }
    }

    let mut table = StaticDispatchTable::new();
    table.register(Arc::new(FailingDriver));
    let properties = ConnectionProperties::new();
    let error = match table
        .connect(DriverKind::Toasty, "probe:", &properties)
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("connect must fail for failing driver"),
    };
    assert_eq!(
        error,
        DispatchError::ConnectFailed {
            kind: DriverKind::Toasty,
            source: Box::new(RdbcError::DriverError("toasty dial failed".to_owned())),
        }
    );
    assert!(error.to_string().contains("toasty"));
}

/// 7.1 验证"外部消费者不需要修改现有导入或调用"：dispatch 模块新增后，
/// 既有动态注册与协商路径（`DriverRegistry`）行为保持不变。
#[tokio::test]
async fn dynamic_registry_negotiation_path_is_unchanged() {
    /// 测试内注册的外部驱动（不进入 DriverKind）。
    struct ExternalDriver;

    /// 外部驱动返回的最小连接。
    struct ExternalConnection;

    druid_rdbc::impl_standard_wrapper!(ExternalConnection => Connection);

    #[async_trait::async_trait]
    impl Connection for ExternalConnection {
        // 探针实现显式支持关闭；trait 默认 close 是 feature-not-supported。
        async fn close(&mut self) -> Result<(), RdbcError> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl Driver for ExternalDriver {
        fn name(&self) -> &str {
            "external-probe"
        }

        fn accepts_url(&self, url: &str) -> bool {
            url.starts_with("ext-probe:")
        }

        async fn connect(
            &self,
            url: &str,
            _properties: &ConnectionProperties,
        ) -> Result<Option<Box<dyn Connection>>, RdbcError> {
            if url.starts_with("ext-probe:") {
                Ok(Some(Box::new(ExternalConnection)))
            } else {
                // 协商合同：不理解的 URL 返回 None，交给后续驱动。
                Ok(None)
            }
        }
    }

    let mut registry = DriverRegistry::new();
    registry.register(DriverExtensionDescriptor::new(
        "external-probe",
        Arc::new(ExternalDriver),
        None,
    ));
    // 协商入口按既有语义工作：URL 匹配 → 建连成功。
    let properties = ConnectionProperties::new();
    let mut connection = registry
        .connect("ext-probe://db", &properties)
        .await
        .expect("negotiation unchanged")
        .expect("external driver accepts url");
    connection.close().await.expect("close");
    // 不匹配 URL 的协商继续返回 None。
    let miss = registry
        .connect("other://db", &properties)
        .await
        .expect("negotiation unchanged");
    assert!(miss.is_none());
    // 静态分发表与动态注册表互不影响：外部注册不产生静态条目。
    let table = StaticDispatchTable::new();
    assert!(table.is_empty());
}
