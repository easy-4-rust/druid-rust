//! `SQLWarning` 继承 `SQLException` 成员的契约测试。
//!
//! 对应 Java：`java.sql.SQLWarning` 继承 `java.sql.SQLException`，因此
//! `SQLWarning` 自身携带 cause 链与 `nextException` 链：
//! - `java.sql.SQLWarning#iterator()`：遍历 cause 链；
//! - `java.sql.SQLWarning#getNextException()`：返回 `nextException` 链的链首；
//! - `java.sql.SQLWarning#setNextException(java.sql.SQLException)`：把下一条
//!   SQL 异常追加进 `nextException` 链。
//!
//! Rust 侧不复制 Java 的类继承树：`druid_rdbc::error::SqlWarning` 直接承载
//! 这两类链，cause 链元素使用 `SqlExceptionCause`，`nextException` 链元素
//! 使用 `SqlException`，与 `druid_rdbc::error::SqlException` 的同名成员
//! 保持完全一致的观察语义。
//!
//! 三个用例分别覆盖：链首读取、链尾追加语义、cause 链遍历。

use druid_rdbc::error::{SqlException, SqlExceptionCause, SqlWarning};

/// Java `java.sql.SQLException` 的规范类名。
const SQL_EXCEPTION_CLASS: &str = "java.sql.SQLException";
/// Java cause 的运行时类名。
const CAUSE_CLASS: &str = "java.lang.IllegalStateException";
/// Java cause 的消息。
const CAUSE_MESSAGE: &str = "underlying driver failure";
/// 通用 SQLState，用于构造可判定的通用 SQL 异常。
const GENERIC_SQL_STATE: &str = "HY000";

/// Java `Throwable` 在 Rust 侧的等价 cause 表示：保留 cause 的运行时类名。
fn java_cause(class_name: &str) -> SqlExceptionCause {
    SqlExceptionCause::ClassName(class_name.to_owned())
}

/// 构造一条通用 SQL 异常，用作 `nextException` 链节点。
fn next_exception(error_code: i32, message: &str) -> SqlException {
    SqlException::new(
        error_code,
        Some(GENERIC_SQL_STATE.to_owned()),
        Some(message.to_owned()),
    )
    .with_class_name(SQL_EXCEPTION_CLASS)
}

/// `nextException` 链首读取必须与 Java `getNextException` 语义一致。
///
/// Java `SQLWarning#getNextException()` 继承自 `SQLException`，返回链首
/// 异常；没有后继异常时返回 null，Rust 侧对应 `None`。
#[test]
fn sql_warning_next_exception_chain_round_trips() {
    let mut warning = SqlWarning::new("data truncated", Some("01000".to_owned()), 7);
    assert!(
        warning.next_exception().is_none(),
        "新建警告没有 nextException 链节点"
    );

    let first = next_exception(20001, CAUSE_MESSAGE);
    warning.set_next_exception(first.clone());
    let chained = warning
        .next_exception()
        .expect("setNextException 之后必须能读回链首");
    assert_eq!(chained.error_code(), 20001);
    assert_eq!(chained.sql_state(), Some(GENERIC_SQL_STATE));
    assert_eq!(chained.message(), Some(CAUSE_MESSAGE));
    assert_eq!(chained.class_name(), SQL_EXCEPTION_CLASS);

    // 读回的是同一个异常值对象内容，而不是副本的副本。
    assert_eq!(warning.next_exception(), Some(&first));
}

/// `setNextException` 必须把下一条异常追加进链，而不是替换链首。
///
/// Java `SQLException#setNextException` 的语义是追加到链尾，链首保持不变；
/// Rust 侧 `SqlWarning::set_next_exception` 采用同样的追加语义。
#[test]
fn sql_warning_set_next_exception_appends_chain() {
    let mut warning = SqlWarning::new("data truncated", Some("01000".to_owned()), 0);
    let first = next_exception(20002, "first chained exception");
    let second = next_exception(20003, "second chained exception");

    warning.set_next_exception(first.clone());
    warning.set_next_exception(second.clone());

    // 追加而不是替换：链首仍是第一条追加的异常。
    assert_eq!(warning.next_exception(), Some(&first));
    assert_eq!(
        warning.next_exceptions(),
        &[first.clone(), second.clone()],
        "nextException 链必须按插入顺序保留全部节点"
    );
    assert_eq!(warning.next_exceptions().len(), 2);

    // 警告自身的 message / sqlState / errorCode 不受链追加影响。
    assert_eq!(warning.message(), "data truncated");
    assert_eq!(warning.sql_state(), Some("01000"));
    assert_eq!(warning.error_code(), 0);
}

/// `SQLWarning#iterator()` 遍历的 cause 链必须完整暴露。
///
/// Java `iterator()` 随 `SQLException` 继承而来，遍历从直接 cause 到根 cause
/// 的 cause 链；Rust 侧 `SqlWarning::causes` 与 `SqlException::causes`
/// 使用同一约定。
#[test]
fn sql_warning_iterator_exposes_cause_chain() {
    let warning = SqlWarning::new("data truncated", Some("01000".to_owned()), 7);
    assert!(warning.causes().is_empty(), "新建警告没有 cause 链节点");

    let direct = java_cause(CAUSE_CLASS);
    let root = SqlExceptionCause::SocketTimeout;
    let warning = warning.with_cause(direct.clone()).with_cause(root.clone());

    assert_eq!(
        warning.causes(),
        &[direct, root],
        "cause 链必须按直接 cause 到根 cause 的顺序保留"
    );
    assert_eq!(warning.causes().len(), 2);
    assert!(matches!(
        warning.causes()[1],
        SqlExceptionCause::SocketTimeout
    ));

    // cause 链与 nextException 链相互独立：写 cause 不影响异常链。
    assert!(warning.next_exception().is_none());
    assert!(warning.next_exceptions().is_empty());

    // 警告链仍然独立保存。
    assert!(warning.next_warning().is_none());
}
