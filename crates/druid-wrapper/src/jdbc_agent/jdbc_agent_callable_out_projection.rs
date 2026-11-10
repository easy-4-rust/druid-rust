//! JDBC Agent callable OUT 值的专用变体投影。
//!
//! 对应 Java: `java.sql.CallableStatement#getBigDecimal/getDate/getTime/getTimestamp/getNString`。
//! Agent 协议把 OUT 值统一编码为标量 kind，适配层在此把标量投影为 canonical
//! 专用变体（`RdbcObject::BigDecimal/Date/Time/Timestamp/NString`），使 typed
//! getter 能给出与 Java 等价的返回值，而不是统一的类型错误。
//!
//! 对应 Java: io.agentscope 无关；本文件只服务 JDBC Agent callable 适配面。

use druid_rdbc::error::RdbcError;
use druid_rdbc::types::{
    RdbcBigDecimal, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime, RdbcObject, Value,
};

/// 投影任意精度小数 OUT 值；SQL NULL 返回 None。
///
/// 对应 Java: java.sql.CallableStatement#getBigDecimal(int|String)。
pub(crate) fn big_decimal(object: &RdbcObject) -> Result<Option<RdbcBigDecimal>, RdbcError> {
    match object {
        RdbcObject::Scalar(Value::Null) => Ok(None),
        RdbcObject::Scalar(Value::Decimal(value)) => Ok(Some(value.clone())),
        RdbcObject::BigDecimal(value) => Ok(Some(value.clone())),
        other => Err(type_error("BigDecimal", other)),
    }
}

/// 投影日期 OUT 值；SQL NULL 返回 None。
///
/// 对应 Java: java.sql.CallableStatement#getDate(int|String[,Calendar])。
pub(crate) fn date(object: &RdbcObject) -> Result<Option<RdbcNaiveDate>, RdbcError> {
    match object {
        RdbcObject::Scalar(Value::Null) => Ok(None),
        RdbcObject::Scalar(Value::Date(value)) => Ok(Some(*value)),
        RdbcObject::Date(value) => Ok(Some(*value)),
        other => Err(type_error("Date", other)),
    }
}

/// 投影时间 OUT 值；SQL NULL 返回 None。
///
/// 对应 Java: java.sql.CallableStatement#getTime(int|String[,Calendar])。
pub(crate) fn time(object: &RdbcObject) -> Result<Option<RdbcNaiveTime>, RdbcError> {
    match object {
        RdbcObject::Scalar(Value::Null) => Ok(None),
        RdbcObject::Scalar(Value::Time(value)) => Ok(Some(*value)),
        RdbcObject::Time(value) => Ok(Some(*value)),
        other => Err(type_error("Time", other)),
    }
}

/// 投影时间戳 OUT 值；SQL NULL 返回 None。
///
/// 对应 Java: java.sql.CallableStatement#getTimestamp(int|String[,Calendar])。
pub(crate) fn timestamp(object: &RdbcObject) -> Result<Option<RdbcNaiveDateTime>, RdbcError> {
    match object {
        RdbcObject::Scalar(Value::Null) => Ok(None),
        RdbcObject::Scalar(Value::Timestamp(value)) => Ok(Some(*value)),
        RdbcObject::Timestamp(value) => Ok(Some(*value)),
        other => Err(type_error("Timestamp", other)),
    }
}

/// 投影 national-character 字符串 OUT 值；SQL NULL 返回 None。
///
/// 对应 Java: java.sql.CallableStatement#getNString(int|String)。
pub(crate) fn n_string(object: &RdbcObject) -> Result<Option<String>, RdbcError> {
    match object {
        RdbcObject::Scalar(Value::Null) => Ok(None),
        RdbcObject::Scalar(Value::String(value)) => Ok(Some(value.clone())),
        RdbcObject::NString(value) | RdbcObject::String(value) => Ok(Some(value.clone())),
        other => Err(type_error("NString", other)),
    }
}

/// OUT 值类型不匹配时的结构化驱动错误。
fn type_error(expected: &str, actual: &RdbcObject) -> RdbcError {
    RdbcError::DriverError(format!(
        "CallableStatement expected {expected} OUT parameter, got {actual}"
    ))
}
