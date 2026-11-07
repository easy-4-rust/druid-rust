//! `javax.sql` DataSource 家族的 login timeout 与凭据入口合同。
//!
//! 对应 Java: javax.sql.CommonDataSource#getLoginTimeout / setLoginTimeout、
//! javax.sql.DataSource#getConnection(String, String)、
//! javax.sql.ConnectionPoolDataSource#getPooledConnection /
//! getPooledConnection(String, String)、
//! javax.sql.XADataSource#getXAConnection(String, String)
//!
//! Java 语义要点：login timeout 以秒为单位存放在数据源实现内部，读取返回未配置时的
//! 零值；带凭据的连接入口把用户名与密码原样交给底层驱动。
//! Rust 侧把秒数折叠为 [`Duration`]，用 `None` 表示"实现没有显式配置"；
//! `CommonDataSource::set_login_timeout` 走可失败入口，失败时保留原始错误。

use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    CommonDataSource, ConnectionPoolDataSource, DataSource, PooledConnection, XaConnection,
    XaDataSource,
};
use druid_rdbc::error::RdbcError;
use std::sync::Mutex;
use std::time::Duration;

/// 最小 `Connection` 桩；`Connection` 的全部方法都带默认实现。
struct StubConnection;

druid_rdbc::impl_standard_wrapper!(StubConnection => Connection);

#[async_trait::async_trait]
impl Connection for StubConnection {}

/// 记录 login timeout 读写的 `CommonDataSource` 桩。
#[derive(Default)]
struct TimeoutSource {
    timeout: Mutex<Option<Duration>>,
}

impl CommonDataSource for TimeoutSource {
    fn try_login_timeout(&self) -> Result<Option<Duration>, RdbcError> {
        Ok(*self.timeout.lock().expect("timeout lock"))
    }

    fn set_login_timeout(&mut self, timeout: Duration) -> Result<(), RdbcError> {
        *self.timeout.lock().expect("timeout lock") = Some(timeout);
        Ok(())
    }
}

/// 未覆写 login timeout 入口的 `CommonDataSource` 桩。
struct UnsupportedTimeoutSource;

impl CommonDataSource for UnsupportedTimeoutSource {}

/// 记录凭据透传的 `DataSource` 桩。
#[derive(Default)]
struct CredentialSource {
    ordinary_calls: Mutex<usize>,
    supplied: Mutex<Vec<(String, String)>>,
}

impl CommonDataSource for CredentialSource {}

druid_rdbc::impl_standard_wrapper!(CredentialSource => DataSource);

#[async_trait::async_trait]
impl DataSource for CredentialSource {
    async fn connection(&self) -> Result<Box<dyn Connection>, RdbcError> {
        *self.ordinary_calls.lock().expect("ordinary call lock") += 1;
        Ok(Box::new(StubConnection))
    }

    async fn connection_with_credentials(
        &self,
        user: &str,
        password: &str,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        self.supplied
            .lock()
            .expect("credentials lock")
            .push((user.to_owned(), password.to_owned()));
        Ok(Box::new(StubConnection))
    }
}

/// 未覆写带凭据入口的 `DataSource` 桩。
struct DefaultCredentialSource;

impl CommonDataSource for DefaultCredentialSource {}

druid_rdbc::impl_standard_wrapper!(DefaultCredentialSource => DataSource);

#[async_trait::async_trait]
impl DataSource for DefaultCredentialSource {
    async fn connection(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(StubConnection))
    }
}

/// 最小 `PooledConnection` 桩。
struct StubPooledConnection;

#[async_trait::async_trait]
impl PooledConnection for StubPooledConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(StubConnection))
    }
}

/// 记录 pooled connection 入口的桩。
#[derive(Default)]
struct PooledSource {
    ordinary_calls: Mutex<usize>,
    supplied: Mutex<Vec<(String, String)>>,
}

impl CommonDataSource for PooledSource {}

druid_rdbc::impl_standard_wrapper!(PooledSource => ConnectionPoolDataSource);

#[async_trait::async_trait]
impl ConnectionPoolDataSource for PooledSource {
    async fn pooled_connection(&self) -> Result<Box<dyn PooledConnection>, RdbcError> {
        *self.ordinary_calls.lock().expect("ordinary call lock") += 1;
        Ok(Box::new(StubPooledConnection))
    }

    async fn pooled_connection_with_credentials(
        &self,
        user: &str,
        password: &str,
    ) -> Result<Box<dyn PooledConnection>, RdbcError> {
        self.supplied
            .lock()
            .expect("credentials lock")
            .push((user.to_owned(), password.to_owned()));
        Ok(Box::new(StubPooledConnection))
    }
}

/// 未覆写带凭据入口的 `ConnectionPoolDataSource` 桩。
struct DefaultPooledSource;

impl CommonDataSource for DefaultPooledSource {}

druid_rdbc::impl_standard_wrapper!(DefaultPooledSource => ConnectionPoolDataSource);

#[async_trait::async_trait]
impl ConnectionPoolDataSource for DefaultPooledSource {
    async fn pooled_connection(&self) -> Result<Box<dyn PooledConnection>, RdbcError> {
        Ok(Box::new(StubPooledConnection))
    }
}

/// 最小 `XaConnection` 桩。
struct StubXaConnection;

#[async_trait::async_trait]
impl PooledConnection for StubXaConnection {
    async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(StubConnection))
    }
}

impl XaConnection for StubXaConnection {
    fn xa_resource_name(&self) -> &str {
        "stub-xa-resource"
    }
}

/// 记录 XA 连接入口的桩。
#[derive(Default)]
struct XaSource {
    ordinary_calls: Mutex<usize>,
    supplied: Mutex<Vec<(String, String)>>,
}

impl CommonDataSource for XaSource {}

druid_rdbc::impl_standard_wrapper!(XaSource => XaDataSource);

#[async_trait::async_trait]
impl XaDataSource for XaSource {
    async fn xa_connection(&self) -> Result<Box<dyn XaConnection>, RdbcError> {
        *self.ordinary_calls.lock().expect("ordinary call lock") += 1;
        Ok(Box::new(StubXaConnection))
    }

    async fn xa_connection_with_credentials(
        &self,
        user: &str,
        password: &str,
    ) -> Result<Box<dyn XaConnection>, RdbcError> {
        self.supplied
            .lock()
            .expect("credentials lock")
            .push((user.to_owned(), password.to_owned()));
        Ok(Box::new(StubXaConnection))
    }
}

/// 未覆写带凭据入口的 `XaDataSource` 桩。
struct DefaultXaSource;

impl CommonDataSource for DefaultXaSource {}

druid_rdbc::impl_standard_wrapper!(DefaultXaSource => XaDataSource);

#[async_trait::async_trait]
impl XaDataSource for DefaultXaSource {
    async fn xa_connection(&self) -> Result<Box<dyn XaConnection>, RdbcError> {
        Ok(Box::new(StubXaConnection))
    }
}

#[test]
fn common_data_source_login_timeout_round_trips() {
    // 对应 Java: javax.sql.CommonDataSource#getLoginTimeout / setLoginTimeout，
    // 以及 javax.sql.DataSource / ConnectionPoolDataSource / XADataSource 继承自
    // CommonDataSource 的同名入口。
    let mut source = TimeoutSource::default();

    // 未显式配置时读取返回 None，对应 Java 实现未配置时的零值语义。
    assert_eq!(source.try_login_timeout().expect("default read"), None);

    // 写入后必须原样读回，形成读写回环。
    source
        .set_login_timeout(Duration::from_secs(30))
        .expect("set login timeout");
    assert_eq!(
        source.try_login_timeout().expect("read back"),
        Some(Duration::from_secs(30))
    );

    // 无限等待用 Duration::ZERO 表达。
    source
        .set_login_timeout(Duration::ZERO)
        .expect("set zero login timeout");
    assert_eq!(
        source.try_login_timeout().expect("read zero"),
        Some(Duration::ZERO)
    );

    // 通过 trait object 调度同样成立，说明入口落在标准 trait 上。
    let view: &mut dyn CommonDataSource = &mut source;
    view.set_login_timeout(Duration::from_secs(7))
        .expect("set through trait object");
    assert_eq!(
        view.try_login_timeout().expect("read through trait object"),
        Some(Duration::from_secs(7))
    );

    // 未覆写入口的实现必须明确报告不支持，不能静默吞掉写入。
    let mut unsupported = UnsupportedTimeoutSource;
    let error = unsupported
        .set_login_timeout(Duration::from_secs(5))
        .expect_err("default setter must report unsupported");
    assert!(matches!(
        error,
        RdbcError::UnsupportedOperation { operation } if operation == "common_data_source_set_login_timeout"
    ));
    assert_eq!(unsupported.try_login_timeout().expect("default read"), None);
}

#[tokio::test]
async fn data_source_connection_with_credentials_delegates() {
    // 对应 Java: javax.sql.DataSource#getConnection(String user, String password)
    // 以及 javax.sql.DataSource#getConnection() 无凭据入口。
    let source = CredentialSource::default();
    let view: &dyn DataSource = &source;

    // 未覆写时默认实现必须报告 0A000（feature not supported）。
    let default_source = DefaultCredentialSource;
    let default_view: &dyn DataSource = &default_source;
    let error = default_view
        .connection_with_credentials("alice", "secret")
        .await
        .err()
        .expect("default credentials entry must be unsupported");
    assert_eq!(
        error
            .sql_exception()
            .and_then(|exception| exception.sql_state()),
        Some("0A000")
    );

    // 无凭据入口可用。
    view.connection().await.expect("credential-free entry");
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );

    // 带凭据入口必须把用户名与密码原样透传给底层实现。
    view.connection_with_credentials("alice", "secret")
        .await
        .expect("credential entry");
    view.connection_with_credentials("", "")
        .await
        .expect("empty credential entry");
    assert_eq!(
        *source.supplied.lock().expect("credentials lock"),
        vec![
            ("alice".to_owned(), "secret".to_owned()),
            (String::new(), String::new())
        ]
    );
    // 无凭据入口不会被凭据入口顶替。
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );
}

#[tokio::test]
async fn connection_pool_data_source_pooled_connection_entry_points() {
    // 对应 Java: javax.sql.ConnectionPoolDataSource#getPooledConnection() 与
    // javax.sql.ConnectionPoolDataSource#getPooledConnection(String, String)。
    let source = PooledSource::default();
    let view: &dyn ConnectionPoolDataSource = &source;

    // 未覆写时默认实现必须报告 0A000。
    let default_source = DefaultPooledSource;
    let default_view: &dyn ConnectionPoolDataSource = &default_source;
    let error = default_view
        .pooled_connection_with_credentials("alice", "secret")
        .await
        .err()
        .expect("default pooled credentials entry must be unsupported");
    assert_eq!(
        error
            .sql_exception()
            .and_then(|exception| exception.sql_state()),
        Some("0A000")
    );

    // 无凭据入口可用。
    view.pooled_connection().await.expect("pooled entry");
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );

    // 带凭据入口必须把用户名与密码原样透传。
    view.pooled_connection_with_credentials("alice", "secret")
        .await
        .expect("pooled credential entry");
    assert_eq!(
        *source.supplied.lock().expect("credentials lock"),
        vec![("alice".to_owned(), "secret".to_owned())]
    );
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );
}

#[tokio::test]
async fn xa_data_source_xa_connection_with_credentials_entry_point() {
    // 对应 Java: javax.sql.XADataSource#getXAConnection(String, String)
    // 以及 javax.sql.XADataSource#getXAConnection() 无凭据入口。
    let source = XaSource::default();
    let view: &dyn XaDataSource = &source;

    // 未覆写时默认实现必须报告 0A000。
    let default_source = DefaultXaSource;
    let default_view: &dyn XaDataSource = &default_source;
    let error = default_view
        .xa_connection_with_credentials("alice", "secret")
        .await
        .err()
        .expect("default xa credentials entry must be unsupported");
    assert_eq!(
        error
            .sql_exception()
            .and_then(|exception| exception.sql_state()),
        Some("0A000")
    );

    // 无凭据入口可用。
    view.xa_connection().await.expect("xa entry");
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );

    // 带凭据入口必须把用户名与密码原样透传。
    view.xa_connection_with_credentials("alice", "secret")
        .await
        .expect("xa credential entry");
    assert_eq!(
        *source.supplied.lock().expect("credentials lock"),
        vec![("alice".to_owned(), "secret".to_owned())]
    );
    assert_eq!(
        *source.ordinary_calls.lock().expect("ordinary call lock"),
        1
    );
}
