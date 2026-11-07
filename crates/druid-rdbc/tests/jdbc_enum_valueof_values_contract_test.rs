//! JDBC 枚举常量、`valueOf(String)` 与 `values()` 的 Java 8 对齐合同。
//!
//! 覆盖两类入口：
//!
//! 1. `java.sql.ParameterMetaData` 的 7 个 int 常量（4 个 parameter mode 与 3 个
//!    parameter nullability），Rust 侧由 `ParameterMode::rdbc_code()` 与
//!    `ParameterNullability::rdbc_code()` 承载。
//! 2. `java.sql.RowIdLifetime`、`java.sql.ClientInfoStatus`、
//!    `java.sql.PseudoColumnUsage`、`java.sql.JDBCType` 四个枚举的常量名、
//!    `valueOf(String)` 名称解析与 `values()` 声明顺序。
//!
//! Java 语义：枚举的 `values()` 返回按声明顺序排列的全部常量；`valueOf(String)`
//! 按枚举常量名精确匹配（大小写敏感），未知名抛出 `IllegalArgumentException`。
//! Rust 侧以 `RdbcError::InvalidArgument` 对齐该异常语义，名称解析入口统一命名为
//! `value_of_name`，避免与按类型编号查找的 `value_of(i32)` 冲突。

use druid_rdbc::connection::ClientInfoStatus;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{ParameterMode, ParameterNullability, PseudoColumnUsage, RowIdLifetime};
use druid_rdbc::types::{JdbcType, SqlType};

/// 断言名称解析失败时返回 Java `IllegalArgumentException` 对应的错误类型。
fn assert_invalid_argument<T: std::fmt::Debug>(result: &Result<T, RdbcError>) {
    assert!(
        matches!(result, Err(RdbcError::InvalidArgument(_))),
        "expected RdbcError::InvalidArgument, got {result:?}"
    );
}

#[test]
fn parameter_mode_constants_match_java_int_values() {
    // 对应 Java: java.sql.ParameterMetaData#parameterModeUnknown（0）、
    // java.sql.ParameterMetaData#parameterModeIn（1）、
    // java.sql.ParameterMetaData#parameterModeInOut（2）、
    // java.sql.ParameterMetaData#parameterModeOut（4）。
    assert_eq!(ParameterMode::Unknown.rdbc_code(), 0);
    assert_eq!(ParameterMode::In.rdbc_code(), 1);
    assert_eq!(ParameterMode::InOut.rdbc_code(), 2);
    assert_eq!(ParameterMode::Out.rdbc_code(), 4);

    // 四个 mode 的取值互不相同；parameterModeOut 是 4 而不是 3。
    let codes = [
        ParameterMode::Unknown.rdbc_code(),
        ParameterMode::In.rdbc_code(),
        ParameterMode::InOut.rdbc_code(),
        ParameterMode::Out.rdbc_code(),
    ];
    assert_eq!(codes, [0, 1, 2, 4]);
    assert_ne!(ParameterMode::Out.rdbc_code(), 3);
}

#[test]
fn parameter_nullability_constants_match_java_int_values() {
    // 对应 Java: java.sql.ParameterMetaData#parameterNoNulls（0）、
    // java.sql.ParameterMetaData#parameterNullable（1）、
    // java.sql.ParameterMetaData#parameterNullableUnknown（2）。
    assert_eq!(ParameterNullability::NoNulls.rdbc_code(), 0);
    assert_eq!(ParameterNullability::Nullable.rdbc_code(), 1);
    assert_eq!(ParameterNullability::Unknown.rdbc_code(), 2);

    let codes = [
        ParameterNullability::NoNulls.rdbc_code(),
        ParameterNullability::Nullable.rdbc_code(),
        ParameterNullability::Unknown.rdbc_code(),
    ];
    assert_eq!(codes, [0, 1, 2]);
}

#[test]
fn row_id_lifetime_constants_match_java_names() {
    // 对应 Java: java.sql.RowIdLifetime#ROWID_UNSUPPORTED、
    // #ROWID_VALID_OTHER、#ROWID_VALID_SESSION、#ROWID_VALID_TRANSACTION、
    // #ROWID_VALID_FOREVER。
    assert_eq!(RowIdLifetime::Unsupported.jdbc_name(), "ROWID_UNSUPPORTED");
    assert_eq!(RowIdLifetime::ValidOther.jdbc_name(), "ROWID_VALID_OTHER");
    assert_eq!(RowIdLifetime::Session.jdbc_name(), "ROWID_VALID_SESSION");
    assert_eq!(
        RowIdLifetime::Transaction.jdbc_name(),
        "ROWID_VALID_TRANSACTION"
    );
    assert_eq!(RowIdLifetime::Forever.jdbc_name(), "ROWID_VALID_FOREVER");
}

#[test]
fn row_id_lifetime_value_of_name_resolves_java_constants() {
    // 对应 Java: java.sql.RowIdLifetime#valueOf(java.lang.String)
    for lifetime in RowIdLifetime::values() {
        assert_eq!(
            RowIdLifetime::value_of_name(lifetime.jdbc_name()),
            Ok(*lifetime)
        );
    }

    // Java `valueOf` 对未知名称抛出 IllegalArgumentException，且大小写敏感。
    assert_invalid_argument(&RowIdLifetime::value_of_name("ROWID_NOT_A_JDK_CONSTANT"));
    assert_invalid_argument(&RowIdLifetime::value_of_name("rowid_valid_session"));
    assert_invalid_argument(&RowIdLifetime::value_of_name(""));
}

#[test]
fn row_id_lifetime_values_matches_java_declaration_order() {
    // 对应 Java: java.sql.RowIdLifetime#values()
    let values = RowIdLifetime::values();
    assert_eq!(values.len(), 5);

    let names: Vec<&str> = values.iter().map(|value| value.jdbc_name()).collect();
    assert_eq!(
        names,
        [
            "ROWID_UNSUPPORTED",
            "ROWID_VALID_OTHER",
            "ROWID_VALID_SESSION",
            "ROWID_VALID_TRANSACTION",
            "ROWID_VALID_FOREVER",
        ]
    );
}

#[test]
fn client_info_status_value_of_name_resolves_java_constants() {
    // 对应 Java: java.sql.ClientInfoStatus#valueOf(java.lang.String)
    for status in ClientInfoStatus::values() {
        assert_eq!(
            ClientInfoStatus::value_of_name(status.jdbc_name()),
            Ok(*status)
        );
    }

    // Java `valueOf` 对未知名称抛出 IllegalArgumentException，且大小写敏感。
    assert_invalid_argument(&ClientInfoStatus::value_of_name(
        "REASON_NOT_A_JDK_CONSTANT",
    ));
    assert_invalid_argument(&ClientInfoStatus::value_of_name("reason_unknown"));
    assert_invalid_argument(&ClientInfoStatus::value_of_name(""));
}

#[test]
fn client_info_status_values_matches_java_declaration_order() {
    // 对应 Java: java.sql.ClientInfoStatus#values()
    let values = ClientInfoStatus::values();
    assert_eq!(values.len(), 4);

    let names: Vec<&str> = values.iter().map(|value| value.jdbc_name()).collect();
    assert_eq!(
        names,
        [
            "REASON_UNKNOWN",
            "REASON_UNKNOWN_PROPERTY",
            "REASON_VALUE_INVALID",
            "REASON_VALUE_TRUNCATED",
        ]
    );
}

#[test]
fn pseudo_column_usage_value_of_name_resolves_java_constants() {
    // 对应 Java: java.sql.PseudoColumnUsage#valueOf(java.lang.String)
    for usage in PseudoColumnUsage::values() {
        assert_eq!(
            PseudoColumnUsage::value_of_name(usage.jdbc_name()),
            Ok(*usage)
        );
    }

    // Java `valueOf` 对未知名称抛出 IllegalArgumentException，且大小写敏感。
    assert_invalid_argument(&PseudoColumnUsage::value_of_name(
        "USAGE_NOT_A_JDK_CONSTANT",
    ));
    assert_invalid_argument(&PseudoColumnUsage::value_of_name("select_list_only"));
    assert_invalid_argument(&PseudoColumnUsage::value_of_name(""));
}

#[test]
fn pseudo_column_usage_values_matches_java_declaration_order() {
    // 对应 Java: java.sql.PseudoColumnUsage#values()
    let values = PseudoColumnUsage::values();
    assert_eq!(values.len(), 4);

    let names: Vec<&str> = values.iter().map(|value| value.jdbc_name()).collect();
    assert_eq!(
        names,
        [
            "SELECT_LIST_ONLY",
            "WHERE_CLAUSE_ONLY",
            "NO_USAGE_RESTRICTIONS",
            "USAGE_UNKNOWN",
        ]
    );
}

#[test]
fn jdbc_type_value_of_name_resolves_java_constants() {
    // 对应 Java: java.sql.JDBCType#valueOf(java.lang.String)
    for jdbc_type in JdbcType::values() {
        assert_eq!(JdbcType::value_of_name(jdbc_type.name()), Ok(*jdbc_type));
    }

    // 抽查几个 Java 常量名到 Rust 变体的直接绑定。
    assert_eq!(JdbcType::value_of_name("BIT"), Ok(JdbcType::Bit));
    assert_eq!(JdbcType::value_of_name("VARCHAR"), Ok(JdbcType::VarChar));
    assert_eq!(
        JdbcType::value_of_name("TIMESTAMP"),
        Ok(JdbcType::Timestamp)
    );
    assert_eq!(
        JdbcType::value_of_name("TIMESTAMP_WITH_TIMEZONE"),
        Ok(JdbcType::TimestampWithTimezone)
    );

    // Java `valueOf` 对未知名称抛出 IllegalArgumentException，且大小写敏感。
    assert_invalid_argument(&JdbcType::value_of_name("NOT_A_JDK_TYPE"));
    assert_invalid_argument(&JdbcType::value_of_name("varchar"));
    assert_invalid_argument(&JdbcType::value_of_name(""));
}

#[test]
fn jdbc_type_values_matches_declaration_order() {
    // 对应 Java: java.sql.JDBCType#values()
    let values = JdbcType::values();
    assert_eq!(values.len(), 39);

    let names: Vec<&str> = values.iter().map(|value| value.name()).collect();
    assert_eq!(
        names,
        [
            "BIT",
            "TINYINT",
            "SMALLINT",
            "INTEGER",
            "BIGINT",
            "FLOAT",
            "REAL",
            "DOUBLE",
            "NUMERIC",
            "DECIMAL",
            "CHAR",
            "VARCHAR",
            "LONGVARCHAR",
            "DATE",
            "TIME",
            "TIMESTAMP",
            "BINARY",
            "VARBINARY",
            "LONGVARBINARY",
            "NULL",
            "OTHER",
            "JAVA_OBJECT",
            "DISTINCT",
            "STRUCT",
            "ARRAY",
            "BLOB",
            "CLOB",
            "REF",
            "DATALINK",
            "BOOLEAN",
            "ROWID",
            "NCHAR",
            "NVARCHAR",
            "LONGNVARCHAR",
            "NCLOB",
            "SQLXML",
            "REF_CURSOR",
            "TIME_WITH_TIMEZONE",
            "TIMESTAMP_WITH_TIMEZONE",
        ]
    );
}
