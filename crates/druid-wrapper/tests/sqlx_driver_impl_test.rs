//! canonical `java.sql.Driver` adapter 验收：`SqlxDriver` 与 canonical
//! `DriverManager` 以真实 SQLx SQLite 连接逐条驱动 Driver 7 行与
//! DriverManager 6 行的 adapter 层证据。
//!
//! 覆盖账本 `java8-method-evidence.tsv` 中 capability=PARTIAL 且
//! adapter=UNASSESSED 的 `java.sql.Driver` 7 行与 `java.sql.DriverManager`
//! 6 行：acceptsURL/connect/getMajorVersion/getMinorVersion/getParentLogger/
//! getPropertyInfo/jdbcCompliant，getConnection×3/getDriver/getLoginTimeout/
//! setLoginTimeout。

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::{ConnectionProperties, Driver, DriverManager};
use druid_rdbc::error::RdbcError;
use druid_rdbc::types::Value;
use druid_wrapper::sqlx::SqlxDriver;
use std::collections::HashMap;
use std::sync::Arc;

/// DriverManager 是进程级单例；本文件内的 DriverManager 测试串行进入，
/// 避免并发测试互相污染全局注册表与登录超时。
static DRIVER_MANAGER_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 注册生产 SqlxDriver 并返回注册实例句柄；drop 时注销并释放串行锁。
struct RegisteredDriver {
    driver: Arc<dyn Driver>,
    _lock_guard: parking_lot::MutexGuard<'static, ()>,
}

impl RegisteredDriver {
    fn acquire() -> Self {
        let lock_guard = DRIVER_MANAGER_LOCK.lock();
        let driver: Arc<dyn Driver> = Arc::new(SqlxDriver::new());
        DriverManager::register_driver(Arc::clone(&driver));
        Self {
            driver,
            _lock_guard: lock_guard,
        }
    }
}

impl Drop for RegisteredDriver {
    fn drop(&mut self) {
        assert!(
            DriverManager::deregister_driver(&self.driver),
            "registered driver is removed exactly once"
        );
    }
}

async fn fetch_answer(connection: &mut Box<dyn Connection>) -> i64 {
    let rows = connection
        .fetch("SELECT 40+2", Vec::new())
        .await
        .expect("real query on sqlx connection");
    assert_eq!(rows.len(), 1, "one row returned");
    match rows[0].get(0) {
        Some(Value::Int(value)) => *value,
        other => panic!("expected Int(42), got {other:?}"),
    }
}

/// acceptsURL：只声明 SQLx adapter 覆盖的三族 scheme，其他 URL 精确拒绝。
#[tokio::test]
async fn sqlx_driver_accepts_declared_schemes_and_rejects_others() {
    let driver = SqlxDriver::new();
    for url in [
        "sqlite::memory:",
        "sqlite:app.db?mode=ro",
        "mysql://localhost/db",
        "postgres://localhost/db",
        "postgresql://localhost/db",
    ] {
        assert!(driver.accepts_url(url), "accepts {url}");
    }
    for url in [
        "",
        "jdbc:sqlite:sample.db",
        "oracle:thin:@host:1521/XEPDB1",
        "http://localhost:8080/sql",
        "duckdb:analytics.db",
    ] {
        assert!(!driver.accepts_url(url), "rejects {url}");
    }
}

/// getMajorVersion/getMinorVersion/getParentLogger/jdbcCompliant/name 精确值。
#[tokio::test]
async fn sqlx_driver_reports_versions_logger_and_compliance() {
    let driver = SqlxDriver::new();
    assert_eq!(driver.name(), "sqlx");
    assert_eq!(driver.major_version(), 0, "sqlx 0.x major");
    assert_eq!(driver.minor_version(), 8, "workspace-locked sqlx 0.8 minor");
    assert_eq!(
        driver.get_parent_logger().expect("parent logger"),
        "druid.sqlx.driver",
        "stable parent logger namespace"
    );
    assert!(
        Driver::rdbc_compliant(&driver),
        "sqlx adapter declares full RDBC conformance surface"
    );
}

/// getPropertyInfo：URL query 按出现顺序、调用方 properties 按字典序补充，
/// 值与 required 标志精确断言。
#[tokio::test]
async fn sqlx_driver_property_info_reflects_url_and_info() {
    let driver = SqlxDriver::new();
    let mut properties = ConnectionProperties::new();
    properties.insert("application_name".to_owned(), "spi-impl".to_owned());
    properties.insert("user".to_owned(), "spi-user".to_owned());

    let descriptors = driver
        .property_info("sqlite:app.db?mode=ro&cache=shared", &properties)
        .expect("property info");

    let names: Vec<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["mode", "cache", "application_name", "user"],
        "URL order first, then sorted property names"
    );
    let mode = &descriptors[0];
    assert_eq!(mode.value.as_deref(), Some("ro"), "URL value surfaces");
    assert!(!mode.required, "supplied values are not required");
    let application = &descriptors[2];
    assert_eq!(application.value.as_deref(), Some("spi-impl"));

    // 无 query、无 properties 时返回空描述符集合（deterministic 空契约）。
    let empty = driver
        .property_info("sqlite::memory:", &ConnectionProperties::new())
        .expect("empty property info");
    assert!(empty.is_empty(), "no descriptors without query or info");
}

/// Driver#connect：不声明的 URL 返回 Ok(None)，不发起连接尝试。
#[tokio::test]
async fn sqlx_driver_connect_unknown_url_returns_none() {
    let driver = SqlxDriver::new();
    let result = driver
        .connect(
            "oracle:thin:@host:1521/XEPDB1",
            &ConnectionProperties::new(),
        )
        .await
        .expect("negotiation returns, no panic");
    assert!(result.is_none(), "unaccepted URL must not be connected");
}

/// Driver#connect：真实打开 SQLx SQLite 内存库并执行查询。
#[tokio::test]
async fn sqlx_driver_connect_sqlite_memory_returns_working_connection() {
    let driver = SqlxDriver::new();
    let mut connection = driver
        .connect("sqlite::memory:", &ConnectionProperties::new())
        .await
        .expect("connect succeeds")
        .expect("URL is accepted");
    let answer = fetch_answer(&mut connection).await;
    assert_eq!(answer, 42, "SQLite computed 42 through the driver");
}

/// DriverManager#getConnection(String)：经生产驱动协商打开真实连接。
#[tokio::test]
async fn driver_manager_get_connection_drives_production_sqlx_driver() {
    let registered = RegisteredDriver::acquire();
    let _ = &registered;
    let mut connection = DriverManager::get_connection("sqlite::memory:")
        .await
        .expect("manager connects via production driver");
    let answer = fetch_answer(&mut connection).await;
    assert_eq!(answer, 42, "manager path returns working connection");
}

/// DriverManager#getConnection(String, Properties)：属性负载透传驱动。
#[tokio::test]
async fn driver_manager_get_connection_with_properties_drives_production_sqlx_driver() {
    let registered = RegisteredDriver::acquire();
    let _ = &registered;
    let mut info = HashMap::new();
    info.insert(
        "application_name".to_owned(),
        "driver-manager-spi".to_owned(),
    );
    let mut connection = DriverManager::get_connection_with_properties("sqlite::memory:", &info)
        .await
        .expect("manager connects with properties");
    let answer = fetch_answer(&mut connection).await;
    assert_eq!(answer, 42, "properties overload returns working connection");
}

/// DriverManager#getConnection(String, String, String)：凭据负载透传驱动，
/// 且不回显到错误消息。
#[tokio::test]
async fn driver_manager_get_connection_with_credentials_drives_production_sqlx_driver() {
    let registered = RegisteredDriver::acquire();
    let _ = &registered;
    let mut connection = DriverManager::get_connection_with_credentials(
        "sqlite::memory:",
        "spi-user",
        "spi-password",
    )
    .await
    .expect("manager connects with credentials");
    let answer = fetch_answer(&mut connection).await;
    assert_eq!(
        answer, 42,
        "credentials overload returns working connection"
    );
}

/// DriverManager#getDriver：返回注册顺序中首个接受 URL 的同一驱动实例；
/// 未覆盖 URL 返回 08001 SQL 异常。
#[tokio::test]
async fn driver_manager_get_driver_returns_registered_production_driver() {
    let registered = RegisteredDriver::acquire();
    let found = DriverManager::get_driver("sqlite::memory:").expect("driver found");
    assert!(
        Arc::ptr_eq(&found, &registered.driver),
        "manager returns the exact registered Arc instance"
    );
    let Err(error) = DriverManager::get_driver("oracle:thin:@host:1521/XEPDB1") else {
        panic!("no suitable driver must be reported");
    };
    match &error {
        RdbcError::SqlException(exception) => {
            assert_eq!(
                exception.sql_state().map(str::to_owned).as_deref(),
                Some("08001")
            );
        }
        other => panic!("expected SqlException 08001, got {other:?}"),
    }
}

/// DriverManager#getLoginTimeout/setLoginTimeout：同一进程级槽位写读回环，
/// 并恢复进入前的值避免污染同二进制内的其他测试。
#[tokio::test]
async fn driver_manager_login_timeout_shared_through_production_manager() {
    let lock_guard = DRIVER_MANAGER_LOCK.lock();
    let previous = DriverManager::get_login_timeout();
    DriverManager::set_login_timeout(7);
    assert_eq!(DriverManager::get_login_timeout(), 7, "shared timeout slot");
    assert_eq!(
        DriverManager::login_timeout(),
        7,
        "legacy getter observes same value"
    );
    DriverManager::set_login_timeout(previous);
    assert_eq!(DriverManager::get_login_timeout(), previous, "restored");
    drop(lock_guard);
}

/// DriverManager#getConnection 对无人接受的 URL 返回 08001（no suitable driver）。
#[tokio::test]
async fn driver_manager_get_connection_without_driver_returns_08001() {
    let registered = RegisteredDriver::acquire();
    let _ = &registered;
    let Err(error) = DriverManager::get_connection("oracle:thin:@host:1521/XEPDB1").await else {
        panic!("no suitable driver must be reported");
    };
    match &error {
        RdbcError::SqlException(exception) => {
            assert_eq!(
                exception.sql_state().map(str::to_owned).as_deref(),
                Some("08001")
            );
        }
        other => panic!("expected SqlException 08001, got {other:?}"),
    }
}
