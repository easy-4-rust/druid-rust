use crate::error::RdbcError;

/// 设置连接客户端信息属性失败的标准原因，供每个失败属性保留独立状态。
///
/// 对应 Java: java.sql.ClientInfoStatus；由 SQLClientInfoException 报告，
/// 区分未知原因、未知属性、非法属性值和存储或传输时的值截断。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientInfoStatus {
    /// 无法确定属性设置失败的原因。
    ReasonUnknown,
    /// 数据源无法识别该客户端信息属性名。
    ReasonUnknownProperty,
    /// 客户端信息属性值无效。
    ReasonValueInvalid,
    /// 属性值在存储或传输时被截断。
    ReasonValueTruncated,
}

impl ClientInfoStatus {
    /// 返回 Java 8 枚举常量名；无参数，返回该失败原因在 JDK 8 中的常量名文本。
    ///
    /// 对应 Java: java.sql.ClientInfoStatus#REASON_UNKNOWN、
    /// java.sql.ClientInfoStatus#REASON_UNKNOWN_PROPERTY、
    /// java.sql.ClientInfoStatus#REASON_VALUE_INVALID、
    /// java.sql.ClientInfoStatus#REASON_VALUE_TRUNCATED。
    #[must_use]
    pub const fn jdbc_name(self) -> &'static str {
        match self {
            Self::ReasonUnknown => "REASON_UNKNOWN",
            Self::ReasonUnknownProperty => "REASON_UNKNOWN_PROPERTY",
            Self::ReasonValueInvalid => "REASON_VALUE_INVALID",
            Self::ReasonValueTruncated => "REASON_VALUE_TRUNCATED",
        }
    }

    /// 返回全部失败原因常量；顺序与 JDK 8 枚举的声明顺序一致。
    ///
    /// 对应 Java: java.sql.ClientInfoStatus#values()；JDK 8 的声明顺序为
    /// REASON_UNKNOWN、REASON_UNKNOWN_PROPERTY、REASON_VALUE_INVALID、
    /// REASON_VALUE_TRUNCATED。
    #[must_use]
    pub const fn values() -> &'static [Self] {
        &[
            Self::ReasonUnknown,
            Self::ReasonUnknownProperty,
            Self::ReasonValueInvalid,
            Self::ReasonValueTruncated,
        ]
    }

    /// 按 Java 枚举常量名解析失败原因；名称大小写敏感，未知名返回
    /// `RdbcError::InvalidArgument`，映射 Java 的 `IllegalArgumentException`。
    ///
    /// 对应 Java: java.sql.ClientInfoStatus#valueOf(java.lang.String)。
    pub fn value_of_name(name: &str) -> Result<Self, RdbcError> {
        Self::values()
            .iter()
            .copied()
            .find(|status| status.jdbc_name() == name)
            .ok_or_else(|| {
                RdbcError::InvalidArgument(format!("unknown JDBC ClientInfoStatus: {name}"))
            })
    }
}
