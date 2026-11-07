//! `java.sql.SQLClientInfoException` 构造重载的 Rust 折叠合同。
//!
//! 对应 Java: java.sql.SQLClientInfoException
//!
//! Java 的 9 个构造重载在 Rust 侧折叠为 [`SqlClientInfoException::new`]——`reason` 与
//! `SQLState` 由内嵌的 [`SqlException`] 承载，`Throwable` 由该 `SqlException` 的 cause
//! 链承载，`failedProperties` 原样保留在 `failed_properties` 中。
//!
//! 本文件覆盖 4 个带 cause 的构造重载：`(reason, SQLState, Map)`、
//! `(reason, SQLState, Map, Throwable)`、`(reason, Map, Throwable)` 与 `(Map, Throwable)`。
//! Java 语义要点：`SQLException(reason, SQLState, 0)` 的 vendor code 恒为 0；
//! `(reason, Map, Throwable)` 与 `(Map, Throwable)` 的 `SQLState` 为 null；
//! `(Map, Throwable)` 的 `reason` 也为 null，因此 `getMessage()` 返回 null。

use druid_rdbc::error::{SqlClientInfoException, SqlException, SqlExceptionCause};
use std::collections::HashMap;

/// 构造 Java `SQLException(reason, SQLState, 0)` 形状的内嵌异常。
///
/// `reason` 与 `sql_state` 均为 `None` 时对应 Java `SQLException(null, null, 0)`。
fn sql_exception(reason: Option<&str>, sql_state: Option<&str>) -> SqlException {
    SqlException::new(0, sql_state.map(str::to_owned), reason.map(str::to_owned))
}

/// 构造 Java `failedProperties` 形状的属性映射。
fn failed_properties(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn sql_client_info_exception_reason_state_map_constructor() {
    // 对应 Java: SQLClientInfoException(String reason, String SQLState, Map failedProperties)
    let properties = failed_properties(&[("ApplicationName", "REASON_VALUE_INVALID")]);

    let exception = SqlClientInfoException::new(
        sql_exception(Some("client info rejected"), Some("01S00")),
        properties.clone(),
    );

    // Java `getMessage()` 返回 reason。
    assert_eq!(exception.exception.message(), Some("client info rejected"));
    // Java `getSQLState()` 返回构造传入的 SQLState。
    assert_eq!(exception.exception.sql_state(), Some("01S00"));
    // Java 该重载的 vendor code 恒为 0。
    assert_eq!(exception.exception.error_code(), 0);
    // Java `getFailedProperties()` 原样返回入参。
    assert_eq!(exception.failed_properties(), &properties);
    assert_eq!(exception.failed_properties().len(), 1);
    // 该重载没有 cause 参数，cause 链为空。
    assert!(exception.exception.causes().is_empty());
}

#[test]
fn sql_client_info_exception_reason_state_map_throwable_constructor() {
    // 对应 Java: SQLClientInfoException(String reason, String SQLState, Map failedProperties,
    // Throwable cause)
    let properties = failed_properties(&[
        ("ClientUser", "REASON_UNKNOWN_PROPERTY"),
        ("ApplicationName", "REASON_VALUE_INVALID"),
    ]);

    let exception = SqlClientInfoException::new(
        sql_exception(Some("client info rejected"), Some("01S00"))
            .with_cause(SqlExceptionCause::ClassName("vendor.RootCause".to_owned())),
        properties.clone(),
    );

    assert_eq!(exception.exception.message(), Some("client info rejected"));
    assert_eq!(exception.exception.sql_state(), Some("01S00"));
    assert_eq!(exception.exception.error_code(), 0);
    assert_eq!(exception.failed_properties(), &properties);
    assert_eq!(exception.failed_properties().len(), 2);
    // Java `getCause()` 对应的根因进入内嵌 SqlException 的 cause 链。
    assert_eq!(
        exception.exception.causes(),
        &[SqlExceptionCause::ClassName("vendor.RootCause".to_owned())]
    );
}

#[test]
fn sql_client_info_exception_reason_map_throwable_constructor() {
    // 对应 Java: SQLClientInfoException(String reason, Map failedProperties, Throwable cause)
    let properties = failed_properties(&[("ClientUser", "REASON_VALUE_INVALID")]);

    let exception = SqlClientInfoException::new(
        // Java 该重载的 SQLState 为 null，只保留 reason。
        sql_exception(Some("client info rejected"), None)
            .with_cause(SqlExceptionCause::ClassName("vendor.RootCause".to_owned())),
        properties.clone(),
    );

    assert_eq!(exception.exception.message(), Some("client info rejected"));
    // Java `SQLException(reason, null, 0, cause)` 的 SQLState 为 null。
    assert_eq!(exception.exception.sql_state(), None);
    assert_eq!(exception.exception.error_code(), 0);
    assert_eq!(exception.failed_properties(), &properties);
    assert_eq!(
        exception.exception.causes(),
        &[SqlExceptionCause::ClassName("vendor.RootCause".to_owned())]
    );
}

#[test]
fn sql_client_info_exception_map_throwable_constructor() {
    // 对应 Java: SQLClientInfoException(Map failedProperties, Throwable cause)
    let properties = failed_properties(&[("ApplicationName", "REASON_VALUE_INVALID")]);

    let exception = SqlClientInfoException::new(
        // Java 该重载既没有 reason 也没有 SQLState，消息为 null。
        sql_exception(None, None)
            .with_cause(SqlExceptionCause::ClassName("vendor.RootCause".to_owned())),
        properties.clone(),
    );

    assert_eq!(exception.exception.message(), None);
    assert_eq!(exception.exception.sql_state(), None);
    assert_eq!(exception.exception.error_code(), 0);
    assert_eq!(exception.failed_properties(), &properties);
    assert_eq!(
        exception.exception.causes(),
        &[SqlExceptionCause::ClassName("vendor.RootCause".to_owned())]
    );
}
