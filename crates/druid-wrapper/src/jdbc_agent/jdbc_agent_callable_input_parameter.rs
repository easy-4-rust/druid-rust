//! JDBC Agent callable 丰富 IN 参数到 Agent 协议标量的投影。
//!
//! 对应 Java: `java.sql.CallableStatement#setXxx`、`java.sql.PreparedStatement#setXxx`。
//! Agent 协议只承载一组标量 kind（null/bool/int/float/decimal/date/time/
//! timestamp/string/bytes），因此适配层在此把 JDBC setter 身份投影为协议标量。
//! 协议没有对应通道的重载（LOB、流、Ref、Array、RowId、SQLXML、带类型 NULL、
//! Calendar 时区）必须显式拒绝，不得静默压缩成一个标量值。
//!
//! 对应 Java: io.agentscope 无关；本文件只服务 JDBC Agent callable 适配面。

use bigdecimal::{BigDecimal, RoundingMode};
use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::{CallableInputParameter, PreparedInputParameter};
use druid_rdbc::types::{
    RdbcBigDecimal, RdbcCalendarArgument, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime,
    RdbcObject, Types, Value,
};
use std::str::FromStr;

/// indexed rich setter 描述符投影为 Agent 可绑定的标量。
///
/// 对应 Java: java.sql.PreparedStatement#setXxx(int, ...)。
pub(crate) fn indexed_input_value(
    parameter: &PreparedInputParameter,
) -> Result<Value, RdbcError> {
    match parameter {
        PreparedInputParameter::RustValue(value) => Ok(value.clone()),
        PreparedInputParameter::Null { .. } => Err(unsupported(
            "jdbc_agent_callable_typed_null_input",
        )),
        PreparedInputParameter::Boolean(value) => Ok(Value::Bool(*value)),
        PreparedInputParameter::Byte(value) => Ok(Value::Int(i64::from(*value))),
        PreparedInputParameter::Short(value) => Ok(Value::Int(i64::from(*value))),
        PreparedInputParameter::Int(value) => Ok(Value::Int(i64::from(*value))),
        PreparedInputParameter::Long(value) => Ok(Value::Int(*value)),
        PreparedInputParameter::Float(value) => Ok(Value::Float(f64::from(*value))),
        PreparedInputParameter::Double(value) => Ok(Value::Float(*value)),
        PreparedInputParameter::BigDecimal(value) => {
            Ok(value.clone().map_or(Value::Null, Value::Decimal))
        }
        PreparedInputParameter::String(value) | PreparedInputParameter::NString(value) => {
            Ok(value.clone().map_or(Value::Null, Value::String))
        }
        PreparedInputParameter::Bytes(value) => {
            Ok(value.clone().map_or(Value::Null, Value::Bytes))
        }
        PreparedInputParameter::Date { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Date))
        }
        PreparedInputParameter::Time { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Time))
        }
        PreparedInputParameter::Timestamp { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Timestamp))
        }
        PreparedInputParameter::Object {
            value,
            target_sql_type,
            scale_or_length,
        } => object_value(value.as_ref(), *target_sql_type, *scale_or_length),
        PreparedInputParameter::Url(value) => Ok(value
            .as_ref()
            .map_or(Value::Null, |url| Value::String(url.external_form().to_string()))),
        PreparedInputParameter::AsciiStream { .. }
        | PreparedInputParameter::UnicodeStream { .. }
        | PreparedInputParameter::BinaryStream { .. }
        | PreparedInputParameter::CharacterStream { .. }
        | PreparedInputParameter::NCharacterStream { .. }
        | PreparedInputParameter::Ref(_)
        | PreparedInputParameter::Blob(_)
        | PreparedInputParameter::BlobStream { .. }
        | PreparedInputParameter::Clob(_)
        | PreparedInputParameter::ClobReader { .. }
        | PreparedInputParameter::NClob(_)
        | PreparedInputParameter::NClobReader { .. }
        | PreparedInputParameter::Array(_)
        | PreparedInputParameter::RowId(_)
        | PreparedInputParameter::SqlXml(_) => Err(unsupported(
            "jdbc_agent_callable_rich_indexed_input",
        )),
    }
}

/// named rich setter 描述符投影为 Agent 可绑定的标量。
///
/// 对应 Java: java.sql.CallableStatement#setXxx(String, ...)。
pub(crate) fn named_input_value(parameter: &CallableInputParameter) -> Result<Value, RdbcError> {
    match parameter {
        CallableInputParameter::Null { .. } => Err(unsupported(
            "jdbc_agent_callable_typed_null_input",
        )),
        CallableInputParameter::Boolean(value) => Ok(Value::Bool(*value)),
        CallableInputParameter::Byte(value) => Ok(Value::Int(i64::from(*value))),
        CallableInputParameter::Short(value) => Ok(Value::Int(i64::from(*value))),
        CallableInputParameter::Int(value) => Ok(Value::Int(i64::from(*value))),
        CallableInputParameter::Long(value) => Ok(Value::Int(*value)),
        CallableInputParameter::Float(value) => Ok(Value::Float(f64::from(*value))),
        CallableInputParameter::Double(value) => Ok(Value::Float(*value)),
        CallableInputParameter::String(value) | CallableInputParameter::NString(value) => {
            Ok(value.clone().map_or(Value::Null, Value::String))
        }
        CallableInputParameter::Bytes(value) => {
            Ok(value.clone().map_or(Value::Null, Value::Bytes))
        }
        CallableInputParameter::BigDecimal(value) => {
            Ok(value.clone().map_or(Value::Null, Value::Decimal))
        }
        CallableInputParameter::Date { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Date))
        }
        CallableInputParameter::Time { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Time))
        }
        CallableInputParameter::Timestamp { value, calendar } => {
            calendar_value(calendar)?;
            Ok(value.map_or(Value::Null, Value::Timestamp))
        }
        CallableInputParameter::Object {
            value,
            target_sql_type,
            scale,
        } => match target_sql_type {
            Some(target_sql_type) => {
                convert_to_sql_type(&scalar_object(value), *target_sql_type, *scale)
            }
            None => Ok(value.clone()),
        },
        CallableInputParameter::Url(value) => Ok(value
            .as_ref()
            .map_or(Value::Null, |url| Value::String(url.external_form().to_string()))),
        CallableInputParameter::AsciiStream { .. }
        | CallableInputParameter::BinaryStream { .. }
        | CallableInputParameter::BlobStream { .. }
        | CallableInputParameter::ClobReader { .. }
        | CallableInputParameter::NClobReader { .. }
        | CallableInputParameter::CharacterStream { .. }
        | CallableInputParameter::NCharacterStream { .. }
        | CallableInputParameter::RowId(_)
        | CallableInputParameter::SqlXml(_)
        | CallableInputParameter::Blob(_)
        | CallableInputParameter::Clob(_)
        | CallableInputParameter::NClob(_) => Err(unsupported(
            "jdbc_agent_callable_rich_named_input",
        )),
    }
}

/// setObject 的值投影：无 target SQL type 时保留对象自然标量，带 target 时按 JDBC 语义转换。
fn object_value(
    value: Option<&RdbcObject>,
    target_sql_type: Option<i32>,
    scale_or_length: Option<i32>,
) -> Result<Value, RdbcError> {
    match (value, target_sql_type) {
        (None, None) => Ok(Value::Null),
        (None, Some(_)) => Err(unsupported("jdbc_agent_callable_typed_null_input")),
        (Some(object), None) => natural_value(object),
        (Some(object), Some(target_sql_type)) => {
            convert_to_sql_type(object, target_sql_type, scale_or_length)
        }
    }
}

/// named setObject 的标量包装：协议标量已经是 Value，只需保留 target 转换入口。
fn scalar_object(value: &Value) -> RdbcObject {
    RdbcObject::Scalar(value.clone())
}

/// 无 target SQL type 时的自然标量投影。
fn natural_value(object: &RdbcObject) -> Result<Value, RdbcError> {
    match object {
        RdbcObject::Scalar(value) => Ok(value.clone()),
        RdbcObject::String(value) | RdbcObject::NString(value) => Ok(Value::String(value.clone())),
        RdbcObject::Boolean(value) => Ok(Value::Bool(*value)),
        RdbcObject::Byte(value) => Ok(Value::Int(i64::from(*value))),
        RdbcObject::Short(value) => Ok(Value::Int(i64::from(*value))),
        RdbcObject::Integer(value) => Ok(Value::Int(i64::from(*value))),
        RdbcObject::Long(value) => Ok(Value::Int(*value)),
        RdbcObject::Float(value) => Ok(Value::Float(f64::from(*value))),
        RdbcObject::Double(value) => Ok(Value::Float(*value)),
        RdbcObject::Bytes(value) => Ok(Value::Bytes(value.clone())),
        RdbcObject::BigDecimal(value) => Ok(Value::Decimal(value.clone())),
        RdbcObject::Date(value) => Ok(Value::Date(*value)),
        RdbcObject::Time(value) => Ok(Value::Time(*value)),
        RdbcObject::Timestamp(value) => Ok(Value::Timestamp(*value)),
        RdbcObject::Url(value) => Ok(Value::String(value.external_form().to_string())),
        RdbcObject::Ref(_)
        | RdbcObject::Struct(_)
        | RdbcObject::Array(_)
        | RdbcObject::RowId(_)
        | RdbcObject::SqlXml(_)
        | RdbcObject::Blob(_)
        | RdbcObject::Clob(_)
        | RdbcObject::NClob(_)
        | RdbcObject::CharacterStream(_)
        | RdbcObject::NCharacterStream(_)
        | RdbcObject::Custom(_) => Err(unsupported("jdbc_agent_callable_rich_indexed_input")),
    }
}

/// 按 JDBC target SQL type 转换对象；对应 Java: PreparedStatement#setObject(int,Object,int[,int])。
fn convert_to_sql_type(
    object: &RdbcObject,
    target_sql_type: i32,
    scale_or_length: Option<i32>,
) -> Result<Value, RdbcError> {
    match target_sql_type {
        Types::CHAR | Types::VARCHAR | Types::LONGVARCHAR | Types::NCHAR | Types::NVARCHAR
        | Types::LONGNVARCHAR => Ok(Value::String(apply_text_length(
            as_text(object)?,
            scale_or_length,
        ))),
        Types::TINYINT | Types::SMALLINT | Types::INTEGER | Types::BIGINT => {
            Ok(Value::Int(as_integer(object)?))
        }
        Types::FLOAT | Types::REAL | Types::DOUBLE => Ok(Value::Float(as_float(object)?)),
        Types::NUMERIC | Types::DECIMAL => Ok(Value::Decimal(as_decimal(
            object,
            scale_or_length,
        )?)),
        Types::BOOLEAN | Types::BIT => Ok(Value::Bool(as_boolean(object)?)),
        Types::DATE => Ok(Value::Date(as_date(object)?)),
        Types::TIME => Ok(Value::Time(as_time(object)?)),
        Types::TIMESTAMP => Ok(Value::Timestamp(as_timestamp(object)?)),
        Types::BINARY | Types::VARBINARY | Types::LONGVARBINARY => Ok(Value::Bytes(
            apply_byte_length(as_bytes(object)?, scale_or_length),
        )),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 文本化投影；对应 Java: Object#toString 语义的 setObject 字符串转换。
fn as_text(object: &RdbcObject) -> Result<String, RdbcError> {
    match object {
        RdbcObject::String(value) | RdbcObject::NString(value) => Ok(value.clone()),
        RdbcObject::Boolean(value) => Ok(value.to_string()),
        RdbcObject::Byte(value) => Ok(value.to_string()),
        RdbcObject::Short(value) => Ok(value.to_string()),
        RdbcObject::Integer(value) => Ok(value.to_string()),
        RdbcObject::Long(value) => Ok(value.to_string()),
        RdbcObject::Float(value) => Ok(value.to_string()),
        RdbcObject::Double(value) => Ok(value.to_string()),
        RdbcObject::BigDecimal(value) => Ok(value.to_string()),
        RdbcObject::Url(value) => Ok(value.external_form().to_string()),
        RdbcObject::Scalar(value) => Ok(match value {
            Value::Null => "null".to_owned(),
            Value::Bool(value) => value.to_string(),
            Value::Int(value) => value.to_string(),
            Value::Float(value) => value.to_string(),
            Value::Decimal(value) => value.to_string(),
            Value::Date(value) => value.to_string(),
            Value::Time(value) => value.to_string(),
            Value::Timestamp(value) => value.to_string(),
            Value::String(value) => value.clone(),
            Value::Bytes(value) => value.iter().map(|byte| format!("{byte:02X}")).collect(),
        }),
        _ => Err(unsupported("jdbc_agent_callable_object_target_sql_type")),
    }
}

/// 整型投影；对应 Java: setObject 的整数目标类型转换。
fn as_integer(object: &RdbcObject) -> Result<i64, RdbcError> {
    match object {
        RdbcObject::Byte(value) => Ok(i64::from(*value)),
        RdbcObject::Short(value) => Ok(i64::from(*value)),
        RdbcObject::Integer(value) => Ok(i64::from(*value)),
        RdbcObject::Long(value) => Ok(*value),
        RdbcObject::Scalar(Value::Int(value)) => Ok(*value),
        other => match as_text(other) {
            Ok(text) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| unsupported("jdbc_agent_callable_object_target_sql_type")),
            Err(error) => Err(error),
        },
    }
}

/// 浮点投影；对应 Java: setObject 的浮点目标类型转换。
fn as_float(object: &RdbcObject) -> Result<f64, RdbcError> {
    match object {
        RdbcObject::Float(value) => Ok(f64::from(*value)),
        RdbcObject::Double(value) => Ok(*value),
        RdbcObject::Byte(value) => Ok(f64::from(*value)),
        RdbcObject::Short(value) => Ok(f64::from(*value)),
        RdbcObject::Integer(value) => Ok(f64::from(*value)),
        RdbcObject::Long(value) => Ok(*value as f64),
        RdbcObject::Scalar(Value::Int(value)) => Ok(*value as f64),
        RdbcObject::Scalar(Value::Float(value)) => Ok(*value),
        other => match as_text(other) {
            Ok(text) => text
                .trim()
                .parse::<f64>()
                .map_err(|_| unsupported("jdbc_agent_callable_object_target_sql_type")),
            Err(error) => Err(error),
        },
    }
}

/// Decimal 投影；scale 语义对应 Java: setObject 的 DECIMAL scale 参数。
fn as_decimal(object: &RdbcObject, scale: Option<i32>) -> Result<RdbcBigDecimal, RdbcError> {
    let decimal = match object {
        RdbcObject::BigDecimal(value) => value.clone(),
        RdbcObject::Scalar(Value::Decimal(value)) => value.clone(),
        RdbcObject::Byte(value) => BigDecimal::from(i64::from(*value)),
        RdbcObject::Short(value) => BigDecimal::from(i64::from(*value)),
        RdbcObject::Integer(value) => BigDecimal::from(i64::from(*value)),
        RdbcObject::Long(value) => BigDecimal::from(*value),
        RdbcObject::Scalar(Value::Int(value)) => BigDecimal::from(*value),
        other => match as_text(other) {
            Ok(text) => BigDecimal::from_str(text.trim())
                .map_err(|_| unsupported("jdbc_agent_callable_object_target_sql_type"))?,
            Err(error) => return Err(error),
        },
    };
    Ok(match scale {
        // Java 的 BigDecimal#setScale(int) 默认 HALF_UP；协议没有 scale 通道，
        // 适配层必须在此完成 scale 投影，不能把 scaleOrLength 静默丢弃。
        Some(scale) => decimal.with_scale_round(i64::from(scale), RoundingMode::HalfUp),
        None => decimal,
    })
}

/// 布尔投影；对应 Java: Boolean#valueOf 语义的 setObject 布尔转换。
fn as_boolean(object: &RdbcObject) -> Result<bool, RdbcError> {
    match object {
        RdbcObject::Boolean(value) => Ok(*value),
        RdbcObject::Scalar(Value::Bool(value)) => Ok(*value),
        RdbcObject::Scalar(Value::String(value)) => Ok(value.eq_ignore_ascii_case("true")),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 日期投影；对应 Java: setObject 的 DATE 目标类型转换。
fn as_date(object: &RdbcObject) -> Result<RdbcNaiveDate, RdbcError> {
    match object {
        RdbcObject::Date(value) => Ok(*value),
        RdbcObject::Scalar(Value::Date(value)) => Ok(*value),
        RdbcObject::Scalar(Value::Timestamp(value)) => Ok(value.date()),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 时间投影；对应 Java: setObject 的 TIME 目标类型转换。
fn as_time(object: &RdbcObject) -> Result<RdbcNaiveTime, RdbcError> {
    match object {
        RdbcObject::Time(value) => Ok(*value),
        RdbcObject::Scalar(Value::Time(value)) => Ok(*value),
        RdbcObject::Scalar(Value::Timestamp(value)) => Ok(value.time()),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 时间戳投影；对应 Java: setObject 的 TIMESTAMP 目标类型转换。
fn as_timestamp(object: &RdbcObject) -> Result<RdbcNaiveDateTime, RdbcError> {
    match object {
        RdbcObject::Timestamp(value) => Ok(*value),
        RdbcObject::Scalar(Value::Timestamp(value)) => Ok(*value),
        RdbcObject::Scalar(Value::Date(value)) => Ok(value.and_time(RdbcNaiveTime::default())),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 二进制投影；对应 Java: setObject 的二进制目标类型转换。
fn as_bytes(object: &RdbcObject) -> Result<Vec<u8>, RdbcError> {
    match object {
        RdbcObject::Bytes(value) => Ok(value.clone()),
        RdbcObject::Scalar(Value::Bytes(value)) => Ok(value.clone()),
        _ => Err(unsupported(
            "jdbc_agent_callable_object_target_sql_type",
        )),
    }
}

/// 文本长度截断；对应 Java: setObject 的 CHAR/VARCHAR 长度参数。
fn apply_text_length(text: String, length: Option<i32>) -> String {
    match length {
        Some(length) if length >= 0 => text.chars().take(length as usize).collect(),
        _ => text,
    }
}

/// 二进制长度截断；对应 Java: setObject 的 BINARY 长度参数。
fn apply_byte_length(bytes: Vec<u8>, length: Option<i32>) -> Vec<u8> {
    match length {
        Some(length) if length >= 0 => bytes.into_iter().take(length as usize).collect(),
        _ => bytes,
    }
}

/// Calendar 重载没有协议通道时必须显式拒绝。
fn calendar_value(calendar: &RdbcCalendarArgument) -> Result<(), RdbcError> {
    match calendar {
        RdbcCalendarArgument::Unspecified => Ok(()),
        RdbcCalendarArgument::Specified(_) => Err(unsupported(
            "jdbc_agent_callable_calendar_input",
        )),
    }
}

/// Agent 协议没有对应通道时的显式拒绝。
fn unsupported(operation: &'static str) -> RdbcError {
    RdbcError::feature_not_supported(operation)
}
