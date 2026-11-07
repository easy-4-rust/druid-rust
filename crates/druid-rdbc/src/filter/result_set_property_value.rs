use crate::error::RdbcError;
use crate::result_set::ColumnIndex;
use crate::statement::{FetchDirection, ResultSetConcurrency, ResultSetHoldability, ResultSetType};

/// 保留标准属性的原类型；Filter 不得以不兼容类型替代返回值。
/// 对应 Java: java.sql.ResultSet 属性方法的返回类型。
///
/// ADR-CRATE-004 方案 B1：由 `druid` 侧
/// `core/result_set_property_value.rs` 下沉为本内核值对象；
/// `druid` 侧保留同名模块 re-export，公共路径不变。提取辅助方法随类型
/// 一并迁移，可见性从 `pub(crate)` 放宽为 `pub`：`druid` 侧结果集代理经
/// 重导出类型继续按原路径调用，属公共 API 新增而非破坏。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultSetPropertyValue {
    /// 布尔状态。
    Boolean(bool),
    /// 有符号整数属性。
    Integer(i32),
    /// 标准提取方向。
    FetchDirection(FetchDirection),
    /// 标准结果集类型。
    ResultSetType(ResultSetType),
    /// 标准并发模式。
    Concurrency(ResultSetConcurrency),
    /// 标准提交保留模式。
    Holdability(ResultSetHoldability),
    /// 可空字符串属性。
    String(Option<String>),
    /// 1-based 标准列下标。
    Column(ColumnIndex),
    /// 无返回值的 setter 完成。
    Unit,
}

impl ResultSetPropertyValue {
    /// 提取Boolean属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_boolean(self) -> Result<bool, RdbcError> {
        match self {
            Self::Boolean(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取Integer属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_integer(self) -> Result<i32, RdbcError> {
        match self {
            Self::Integer(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取FetchDirection属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_direction(self) -> Result<FetchDirection, RdbcError> {
        match self {
            Self::FetchDirection(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取ResultSetType属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_result_set_type(self) -> Result<ResultSetType, RdbcError> {
        match self {
            Self::ResultSetType(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取Concurrency属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_concurrency(self) -> Result<ResultSetConcurrency, RdbcError> {
        match self {
            Self::Concurrency(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取Holdability属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_holdability(self) -> Result<ResultSetHoldability, RdbcError> {
        match self {
            Self::Holdability(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取String属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_string(self) -> Result<Option<String>, RdbcError> {
        match self {
            Self::String(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取Column属性；无参数，类型不匹配时返回标准参数错误。
    pub fn into_column(self) -> Result<ColumnIndex, RdbcError> {
        match self {
            Self::Column(value) => Ok(value),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
    /// 提取 setter 完成状态；无参数，拒绝不兼容的 Filter 返回类型。
    pub fn into_unit(self) -> Result<(), RdbcError> {
        match self {
            Self::Unit => Ok(()),
            _ => Err(RdbcError::InvalidArgument(
                "incompatible result set property filter value".to_owned(),
            )),
        }
    }
}
