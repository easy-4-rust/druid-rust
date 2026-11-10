use crate::error::RdbcError;
use crate::statement::ParameterIndex;
use crate::wrapper::Wrapper;

/// JDBC parameter mode descriptor。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParameterMode {
    /// 输入参数。
    In,
    /// 输出参数。
    Out,
    /// 输入输出参数。
    InOut,
    /// 驱动无法确定。
    Unknown,
}

/// JDBC parameter nullability descriptor。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParameterNullability {
    /// Parameter 不允许 SQL NULL。
    NoNulls,
    /// Parameter 允许 SQL NULL。
    Nullable,
    /// 驱动无法确定。
    Unknown,
}

impl ParameterMode {
    /// 返回 JDBC parameter mode 常量；无参数，返回 0（未知）、1（输入）、2（输入输出）或 4（输出）。
    ///
    /// 对应 Java: java.sql.ParameterMetaData#parameterModeUnknown（0）、
    /// java.sql.ParameterMetaData#parameterModeIn（1）、
    /// java.sql.ParameterMetaData#parameterModeInOut（2）、
    /// java.sql.ParameterMetaData#parameterModeOut（4）。
    #[must_use]
    pub const fn rdbc_code(self) -> i32 {
        match self {
            Self::Unknown => 0,
            Self::In => 1,
            Self::InOut => 2,
            Self::Out => 4,
        }
    }
}

impl ParameterNullability {
    /// 返回 JDBC parameter nullability 常量；无参数，返回 0（不可空）、1（可空）或 2（未知）。
    ///
    /// 对应 Java: java.sql.ParameterMetaData#parameterNoNulls（0）、
    /// java.sql.ParameterMetaData#parameterNullable（1）、
    /// java.sql.ParameterMetaData#parameterNullableUnknown（2）。
    #[must_use]
    pub const fn rdbc_code(self) -> i32 {
        match self {
            Self::NoNulls => 0,
            Self::Nullable => 1,
            Self::Unknown => 2,
        }
    }
}

/// 一个 immutable prepared parameter snapshot。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterDescriptor {
    type_name: String,
    mode: ParameterMode,
    nullability: ParameterNullability,
    class_name: Option<String>,
    type_code: Option<i32>,
}

impl ParameterDescriptor {
    /// 创建 parameter snapshot。
    pub fn new(
        type_name: impl Into<String>,
        mode: ParameterMode,
        nullability: ParameterNullability,
    ) -> Self {
        Self {
            type_name: type_name.into(),
            mode,
            nullability,
            class_name: None,
            type_code: None,
        }
    }

    /// 附加 Java 参数类的全限定名（对应 `ParameterMetaData#getParameterClassName`）。
    ///
    /// 未提供时保持 `None`，由 [`ParameterMetaData::parameter_class_name`] 返回精确
    /// `UnsupportedOperation`，而不是猜测一个类名。
    #[must_use]
    pub fn with_class_name(mut self, class_name: impl Into<String>) -> Self {
        self.class_name = Some(class_name.into());
        self
    }

    /// 附加 `java.sql.Types` 整数类型码（对应 `ParameterMetaData#getParameterType`）。
    ///
    /// 未提供时保持 `None`，由 [`ParameterMetaData::parameter_type`] 返回精确
    /// `UnsupportedOperation`。
    #[must_use]
    pub const fn with_type_code(mut self, type_code: i32) -> Self {
        self.type_code = Some(type_code);
        self
    }

    /// 返回附加的 Java 参数类全限定名（未提供时为 `None`）。
    pub fn class_name(&self) -> Option<&str> {
        self.class_name.as_deref()
    }

    /// 返回附加的 `java.sql.Types` 整数类型码（未提供时为 `None`）。
    pub const fn type_code(&self) -> Option<i32> {
        self.type_code
    }

    /// 返回驱动 SQL type name。
    pub fn type_name(&self) -> &str {
        &self.type_name
    }

    /// 返回 parameter mode。
    pub const fn mode(&self) -> ParameterMode {
        self.mode
    }

    /// 返回参数是否允许 SQL NULL。
    pub const fn nullability(&self) -> ParameterNullability {
        self.nullability
    }
}

/// JDBC `ParameterMetaData` 的 immutable owned snapshot 标准。
pub trait ParameterMetaData: Wrapper + Send + Sync + 'static {
    /// 返回 parameter 数量。
    fn parameter_count(&self) -> usize;

    /// 返回一个 1-based parameter descriptor。
    fn parameter(
        &self,
        _parameter_index: ParameterIndex,
    ) -> Result<ParameterDescriptor, RdbcError> {
        Err(RdbcError::UnsupportedOperation {
            operation: "parameter_meta_data_parameter",
        })
    }

    /// 返回参数的 Java 类全限定名。对应 Java: `ParameterMetaData#getParameterClassName(int)`
    ///
    /// 默认实现从 [`Self::parameter`] 的 descriptor 读取；descriptor 未携带类名时返回
    /// 精确 `UnsupportedOperation`（`parameter_meta_data_class_name`），不猜测。
    fn parameter_class_name(
        &self,
        parameter_index: ParameterIndex,
    ) -> Result<Option<String>, RdbcError> {
        match self.parameter(parameter_index)?.class_name() {
            Some(class_name) => Ok(Some(class_name.to_owned())),
            None => Err(RdbcError::UnsupportedOperation {
                operation: "parameter_meta_data_class_name",
            }),
        }
    }

    /// 返回参数的 `java.sql.Types` 整数类型码。对应 Java: `ParameterMetaData#getParameterType(int)`
    ///
    /// 默认实现从 [`Self::parameter`] 的 descriptor 读取；descriptor 未携带类型码时返回
    /// 精确 `UnsupportedOperation`（`parameter_meta_data_type`），不根据类型名反猜。
    fn parameter_type(&self, parameter_index: ParameterIndex) -> Result<i32, RdbcError> {
        match self.parameter(parameter_index)?.type_code() {
            Some(type_code) => Ok(type_code),
            None => Err(RdbcError::UnsupportedOperation {
                operation: "parameter_meta_data_type",
            }),
        }
    }
}
