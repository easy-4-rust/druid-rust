//! 12 个 SQLState 子类继承 `java.sql.SQLException` 成员的契约测试。
//!
//! 对应 Java: `java.sql.SQLDataException`、`java.sql.SQLFeatureNotSupportedException`、
//! `java.sql.SQLIntegrityConstraintViolationException`、
//! `java.sql.SQLInvalidAuthorizationSpecException`、
//! `java.sql.SQLNonTransientConnectionException`、`java.sql.SQLNonTransientException`、
//! `java.sql.SQLRecoverableException`、`java.sql.SQLSyntaxErrorException`、
//! `java.sql.SQLTimeoutException`、`java.sql.SQLTransactionRollbackException`、
//! `java.sql.SQLTransientConnectionException`、`java.sql.SQLTransientException`。
//!
//! Java 语义：这 12 个类都 `extends java.sql.SQLException`，因此都继承了父类的
//! `getErrorCode()`、`getSQLState()`、`getNextException()`、
//! `setNextException(SQLException)` 和 `iterator()` 五个成员。
//!
//! Rust 侧没有为每个子类另建异常类型：它们统一由
//! [`SqlException`] 值对象承载，具体子类身份写入 `class_name`，继承关系写入
//! `assignable_types`（即 Java `instanceof` 依赖的运行时父类型链）。
//! 因此每个用例按该 Java 子类的身份重建一个 `SqlException`，并逐项断言：
//!
//! - `error_code()` 对应 Java `SQLException#getErrorCode()`；
//! - `sql_state()` 对应 Java `SQLException#getSQLState()`；
//! - `causes()` 对应 Java `SQLException#iterator()` 遍历的 cause 链；
//! - `set_next_exception()` / `next_exception()` 对应 Java
//!   `SQLException#setNextException(SQLException)` 与 `getNextException()`；
//! - `kind()` 对应 Rust RDBC 按具体子类身份识别的标准异常分类。
//!
//! 对应 Java: java.sql.SQLException

use druid_rdbc::error::{SqlException, SqlExceptionCause, SqlExceptionKind};

/// Java `java.sql.SQLException` 的规范类名，用于断言子类继承关系。
const SQL_EXCEPTION_CLASS: &str = "java.sql.SQLException";
/// Java cause 链上的直接 cause 类名。
const DIRECT_CAUSE_CLASS: &str = "java.net.SocketTimeoutException";
/// Java cause 链上的根 cause 类名。
const ROOT_CAUSE_CLASS: &str = "java.lang.IllegalStateException";
/// Java `setNextException` 挂载的下一条异常的类名。
const NEXT_EXCEPTION_CLASS: &str = "java.sql.SQLException";
/// Java `setNextException` 挂载的下一条异常的 vendor code。
const NEXT_VENDOR_CODE: i32 = 40_002;
/// Java `setNextException` 挂载的下一条异常的 SQLState。
const NEXT_SQL_STATE: &str = "40002";
/// Java `setNextException` 挂载的下一条异常的消息。
const NEXT_MESSAGE: &str = "the chained failure of the same database operation";

/// 断言 RDBC 分类由 Java 子类身份决定，而不是由 SQLState 前缀决定。
///
/// Java 的 `SQLException` 子类身份由继承关系固定，与 SQLState 无关；Rust 侧
/// `SqlException::kind()` 的识别策略同样是“具体类型优先于 SQLState”。这里把
/// SQLState 置空，让回退逻辑无从生效，从而证明分类结果确实来自子类身份。
fn assert_kind_follows_class_name(class_name: &str, expected: SqlExceptionKind) {
    assert_eq!(
        SqlException::new(0, None, None)
            .with_class_name(class_name)
            .kind(),
        expected
    );
}

/// 对应 Java: `java.sql.SQLDataException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_data_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLDataException";
    const VENDOR_CODE: i32 = 22_018;
    const SQL_STATE: &str = "22018";
    const MESSAGE: &str = "invalid character value for cast";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLDataException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::Data);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::Data);
}

/// 对应 Java: `java.sql.SQLFeatureNotSupportedException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_feature_not_supported_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLFeatureNotSupportedException";
    const VENDOR_CODE: i32 = 0;
    const SQL_STATE: &str = "0A000";
    const MESSAGE: &str = "this jdbc feature is not supported";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLFeatureNotSupportedException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()))
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()),
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::FeatureNotSupported);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::FeatureNotSupported);
}

/// 对应 Java: `java.sql.SQLIntegrityConstraintViolationException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_integrity_constraint_violation_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLIntegrityConstraintViolationException";
    const VENDOR_CODE: i32 = 23_000;
    const SQL_STATE: &str = "23000";
    const MESSAGE: &str = "integrity constraint violation";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLIntegrityConstraintViolationException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(
        exception.kind(),
        SqlExceptionKind::IntegrityConstraintViolation
    );
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::IntegrityConstraintViolation);
}

/// 对应 Java: `java.sql.SQLInvalidAuthorizationSpecException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_invalid_authorization_spec_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLInvalidAuthorizationSpecException";
    const VENDOR_CODE: i32 = 28_000;
    const SQL_STATE: &str = "28000";
    const MESSAGE: &str = "invalid authorization specification";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLInvalidAuthorizationSpecException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::InvalidAuthorizationSpec);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::InvalidAuthorizationSpec);
}

/// 对应 Java: `java.sql.SQLNonTransientConnectionException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_non_transient_connection_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLNonTransientConnectionException";
    const VENDOR_CODE: i32 = 8_003;
    const SQL_STATE: &str = "08003";
    const MESSAGE: &str = "connection does not exist";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLNonTransientConnectionException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()))
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()),
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::NonTransientConnection);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::NonTransientConnection);
}

/// 对应 Java: `java.sql.SQLNonTransientException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_non_transient_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLNonTransientException";
    const VENDOR_CODE: i32 = 22_000;
    const SQL_STATE: &str = "22000";
    const MESSAGE: &str = "data exception that cannot be retried";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLNonTransientException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::NonTransient);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::NonTransient);
}

/// 对应 Java: `java.sql.SQLRecoverableException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_recoverable_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLRecoverableException";
    const VENDOR_CODE: i32 = 8_006;
    const SQL_STATE: &str = "08006";
    const MESSAGE: &str = "connection failure";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLRecoverableException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::Recoverable);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::Recoverable);
}

/// 对应 Java: `java.sql.SQLSyntaxErrorException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_syntax_error_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLSyntaxErrorException";
    const VENDOR_CODE: i32 = 42_000;
    const SQL_STATE: &str = "42000";
    const MESSAGE: &str = "syntax error or access rule violation";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLSyntaxErrorException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()))
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()),
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::Syntax);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::Syntax);
}

/// 对应 Java: `java.sql.SQLTimeoutException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_timeout_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLTimeoutException";
    const VENDOR_CODE: i32 = 0;
    const SQL_STATE: &str = "HYT00";
    const MESSAGE: &str = "the operation has timed out";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLTimeoutException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::Timeout);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::Timeout);
}

/// 对应 Java: `java.sql.SQLTransactionRollbackException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_transaction_rollback_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLTransactionRollbackException";
    const VENDOR_CODE: i32 = 40_000;
    const SQL_STATE: &str = "40000";
    const MESSAGE: &str = "the transaction was rolled back";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLTransactionRollbackException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()))
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()),
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::TransactionRollback);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::TransactionRollback);
}

/// 对应 Java: `java.sql.SQLTransientConnectionException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_transient_connection_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLTransientConnectionException";
    const VENDOR_CODE: i32 = 8_001;
    const SQL_STATE: &str = "08001";
    const MESSAGE: &str = "unable to connect to the database";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLTransientConnectionException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::SocketTimeout)
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::SocketTimeout,
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::TransientConnection);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::TransientConnection);
}

/// 对应 Java: `java.sql.SQLTransientException`（继承 `java.sql.SQLException` 的成员）。
#[test]
fn sql_transient_exception_inherits_sql_exception_members() {
    const JAVA_CLASS: &str = "java.sql.SQLTransientException";
    const VENDOR_CODE: i32 = 40_001;
    const SQL_STATE: &str = "40001";
    const MESSAGE: &str = "serialization failure";

    let exception = SqlException::new(
        VENDOR_CODE,
        Some(SQL_STATE.to_owned()),
        Some(MESSAGE.to_owned()),
    )
    .with_class_name(JAVA_CLASS);

    // Java: `SQLTransientException extends SQLException`，运行时类名与父类可赋值关系保持一致。
    assert_eq!(exception.class_name(), JAVA_CLASS);
    assert!(exception.is_instance_of(SQL_EXCEPTION_CLASS));
    // Java: SQLException#getErrorCode()
    assert_eq!(exception.error_code(), VENDOR_CODE);
    // Java: SQLException#getSQLState()
    assert_eq!(exception.sql_state(), Some(SQL_STATE));
    // Java: SQLException#iterator()，遍历从直接 cause 到根 cause 的整条链。
    let exception = exception
        .with_cause(SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()))
        .with_cause(SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()));
    assert_eq!(
        exception.causes(),
        [
            SqlExceptionCause::ClassName(DIRECT_CAUSE_CLASS.to_owned()),
            SqlExceptionCause::ClassName(ROOT_CAUSE_CLASS.to_owned()),
        ]
        .as_slice()
    );
    // Java: SQLException#setNextException(SQLException) 与 SQLException#getNextException()
    let mut exception = exception;
    let next = SqlException::new(
        NEXT_VENDOR_CODE,
        Some(NEXT_SQL_STATE.to_owned()),
        Some(NEXT_MESSAGE.to_owned()),
    )
    .with_class_name(NEXT_EXCEPTION_CLASS);
    exception.set_next_exception(next.clone());
    assert_eq!(exception.next_exception(), Some(&next));
    assert_eq!(exception.next_exceptions().len(), 1);
    // Rust RDBC 分类：具体子类身份优先于 SQLState 前缀。
    assert_eq!(exception.kind(), SqlExceptionKind::Transient);
    assert_kind_follows_class_name(JAVA_CLASS, SqlExceptionKind::Transient);
}
