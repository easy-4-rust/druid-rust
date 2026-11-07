//! RDBC `SQLWarning` 的平台值对象。
//!
//! 对应 Java：`java.sql.SQLWarning`。警告不是普通字符串：必须保留
//! SQLState、vendor code 和 warning 链。
//!
//! Java 的 `SQLWarning` 继承 `SQLException`，因此除自身携带的警告链
//! （`setNextWarning`）之外，还随继承获得 `SQLException` 的两类链：
//! cause 链（`iterator()`）与 `nextException` 链（`getNextException()` /
//! `setNextException(SQLException)`）。Rust 侧不复制 Java 的类继承树，
//! 而是把这两类链直接承载在同一个 `SqlWarning` 值对象上，链内节点使用
//! [`SqlException`] 表达，因此 `SQLWarning` 与 `SQLException` 对 cause 链和
//! `nextException` 链的观察语义完全一致。

use super::{SqlException, SqlExceptionCause};

/// 数据库操作产生的非致命警告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlWarning {
    message: String,
    sql_state: Option<String>,
    error_code: i32,
    next_warning: Option<Box<SqlWarning>>,
    causes: Vec<SqlExceptionCause>,
    next_exceptions: Vec<SqlException>,
}

impl SqlWarning {
    /// 创建警告。对应 Java：`SQLWarning(String, String, int)`。
    pub fn new(message: impl Into<String>, sql_state: Option<String>, error_code: i32) -> Self {
        Self {
            message: message.into(),
            sql_state,
            error_code,
            next_warning: None,
            causes: Vec::new(),
            next_exceptions: Vec::new(),
        }
    }

    /// 返回警告消息。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 返回可空 `SQLState`。
    pub fn sql_state(&self) -> Option<&str> {
        self.sql_state.as_deref()
    }

    /// 返回驱动 vendor code。
    pub fn error_code(&self) -> i32 {
        self.error_code
    }

    /// 返回下一条警告。
    pub fn next_warning(&self) -> Option<&SqlWarning> {
        self.next_warning.as_deref()
    }

    /// 设置下一条警告。对应 Java：`SQLWarning#setNextWarning`。
    pub fn set_next_warning(&mut self, next_warning: SqlWarning) {
        self.next_warning = Some(Box::new(next_warning));
    }

    /// 追加一层 cause；顺序必须从直接 cause 到根 cause。
    ///
    /// 对应 Java: java.sql.SQLWarning(Throwable cause) 的 cause 继承语义。
    /// 参数 cause 为要追加的 cause 运行时描述；返回追加后的警告自身。
    #[must_use]
    pub fn with_cause(mut self, cause: SqlExceptionCause) -> Self {
        self.causes.push(cause);
        self
    }

    /// 返回从直接 cause 开始的 cause 链。
    ///
    /// 对应 Java: java.sql.SQLWarning#iterator()（继承自 java.sql.SQLException）。
    /// 该链与警告链（`next_warning`）以及 `nextException` 链相互独立。
    pub fn causes(&self) -> &[SqlExceptionCause] {
        &self.causes
    }

    /// 追加同一数据库操作产生的下一条 SQL 异常。
    ///
    /// 对应 Java: java.sql.SQLWarning#setNextException(java.sql.SQLException)
    /// （继承自 java.sql.SQLException）。语义是追加到链尾，不是替换链首；
    /// 链首由 [`SqlWarning::next_exception`] 返回。
    ///
    /// 参数 exception 为要追加的下一条 SQL 异常。
    pub fn set_next_exception(&mut self, exception: SqlException) {
        self.next_exceptions.push(exception);
    }

    /// 返回异常链中的下一条 SQL 异常；没有后继异常时返回 `None`。
    ///
    /// 对应 Java: java.sql.SQLWarning#getNextException()
    /// （继承自 java.sql.SQLException）。
    pub fn next_exception(&self) -> Option<&SqlException> {
        self.next_exceptions.first()
    }

    /// 返回按插入顺序保存的完整 SQL 异常链。
    ///
    /// 对应 Java: java.sql.SQLWarning#getNextException()
    /// 反复调用形成的异常链视图。
    pub fn next_exceptions(&self) -> &[SqlException] {
        &self.next_exceptions
    }
}
