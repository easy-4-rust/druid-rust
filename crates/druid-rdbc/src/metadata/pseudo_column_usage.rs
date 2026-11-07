use crate::error::RdbcError;

/// 数据库伪列或隐藏列允许使用的位置。对应 Java: `java.sql.PseudoColumnUsage`。
///
/// 表达 `DatabaseMetaData#getPseudoColumns` 返回的四种使用限制。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoColumnUsage {
    /// 仅能出现在 SELECT 选择列表，对应 `SELECT_LIST_ONLY`。
    SelectListOnly,
    /// 仅能出现在 WHERE 条件，对应 `WHERE_CLAUSE_ONLY`。
    WhereClauseOnly,
    /// 没有使用位置限制，对应 `NO_USAGE_RESTRICTIONS`。
    NoUsageRestrictions,
    /// 驱动无法确定使用限制，对应 `USAGE_UNKNOWN`。
    UsageUnknown,
}

impl PseudoColumnUsage {
    /// 返回 Java 8 枚举常量名；无参数，返回该使用限制在 JDK 8 中的常量名文本。
    ///
    /// 对应 Java: java.sql.PseudoColumnUsage#SELECT_LIST_ONLY、
    /// java.sql.PseudoColumnUsage#WHERE_CLAUSE_ONLY、
    /// java.sql.PseudoColumnUsage#NO_USAGE_RESTRICTIONS、
    /// java.sql.PseudoColumnUsage#USAGE_UNKNOWN。
    #[must_use]
    pub const fn jdbc_name(self) -> &'static str {
        match self {
            Self::SelectListOnly => "SELECT_LIST_ONLY",
            Self::WhereClauseOnly => "WHERE_CLAUSE_ONLY",
            Self::NoUsageRestrictions => "NO_USAGE_RESTRICTIONS",
            Self::UsageUnknown => "USAGE_UNKNOWN",
        }
    }

    /// 返回全部使用限制常量；顺序与 JDK 8 枚举的声明顺序一致。
    ///
    /// 对应 Java: java.sql.PseudoColumnUsage#values()；JDK 8 的声明顺序为
    /// SELECT_LIST_ONLY、WHERE_CLAUSE_ONLY、NO_USAGE_RESTRICTIONS、USAGE_UNKNOWN。
    #[must_use]
    pub const fn values() -> &'static [Self] {
        &[
            Self::SelectListOnly,
            Self::WhereClauseOnly,
            Self::NoUsageRestrictions,
            Self::UsageUnknown,
        ]
    }

    /// 按 Java 枚举常量名解析使用限制；名称大小写敏感，未知名返回
    /// `RdbcError::InvalidArgument`，映射 Java 的 `IllegalArgumentException`。
    ///
    /// 对应 Java: java.sql.PseudoColumnUsage#valueOf(java.lang.String)。
    pub fn value_of_name(name: &str) -> Result<Self, RdbcError> {
        Self::values()
            .iter()
            .copied()
            .find(|usage| usage.jdbc_name() == name)
            .ok_or_else(|| {
                RdbcError::InvalidArgument(format!("unknown JDBC PseudoColumnUsage: {name}"))
            })
    }
}
