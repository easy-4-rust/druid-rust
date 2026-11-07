//! Filter 链上下文与事件值对象（自 `druid::core::filter` 原样下沉，ADR-CRATE-003 P3.3b 前置）。
//!
//! 这些类型只依赖标准库与本 crate 的 `Value`/`PreparedInputParameter`，
//! 不含池运行时或产品错误，因此可以安全成为 Filter 参数的内核归属。

use crate::statement::PreparedInputParameter;
use crate::types::Value;
use std::time::{Duration, Instant};

/// SQL 执行上下文，贯穿 Druid 过滤器链。
#[derive(Debug)]
pub struct ExecContext<'a> {
    pub connection_id: u64,
    pub statement_id: Option<u64>,
    pub sql: String,
    pub params: &'a [Value],
    pub prepared_parameters: Option<&'a [PreparedInputParameter]>,
    pub data_source: &'a str,
    pub start: Instant,
    pub fingerprint: Option<u64>,
    pub in_transaction: bool,
    pub operation: ExecOperation,
}

/// 批处理执行上下文，贯穿 Druid 过滤器链。
#[derive(Debug)]
pub struct BatchExecContext<'a> {
    pub connection_id: u64,
    pub statement_id: Option<u64>,
    pub sql: &'a str,
    pub statements: &'a [String],
    pub parameter_sets: &'a [Vec<Value>],
    pub prepared_parameter_sets: Option<&'a [Vec<PreparedInputParameter>]>,
    pub kind: BatchExecKind,
    pub data_source: &'a str,
    pub start: Instant,
    pub fingerprint: Option<u64>,
    pub in_transaction: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchExecKind {
    Statement,
    PreparedStatement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecOperation {
    Execute,
    Query,
    Update,
    Batch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionEvent {
    Connect,
    Close,
    SetAutoCommit(bool),
    GetAutoCommit,
    Commit,
    Rollback,
    SetReadOnly(bool),
    GetReadOnly,
    SetCatalog(String),
    GetCatalog,
    SetTransactionIsolation(u8),
    GetTransactionIsolation,
    ClearWarnings,
    SetSchema(String),
    GetSchema,
    Abort,
    IsValid,
    NativeSQL(String),
    SetNetworkTimeout(Duration),
    GetNetworkTimeout,
}

#[derive(Debug, Clone, Copy)]
pub struct ConnectionEventContext<'a> {
    pub connection_id: u64,
    pub event: &'a ConnectionEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatementEvent {
    CreateStatement,
    PrepareStatement(String),
    PrepareCall(String),
    Execute(String),
    ExecuteQuery(String),
    ExecuteUpdate(String),
    Close,
    ExecuteBatch,
}

#[derive(Debug, Clone, Copy)]
pub struct StatementEventContext<'a> {
    pub connection_id: u64,
    pub statement_id: u64,
    pub event: &'a StatementEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultSetEvent {
    Next,
    Close,
    GetString,
    GetBoolean,
    GetInt,
    First,
    Last,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatementPropertyEvent {
    SetQueryTimeout(i32),
    GetQueryTimeout,
    GetUpdateCount,
    SetMaxRows(i32),
    GetMaxRows,
    SetMaxFieldSize(i32),
    GetMaxFieldSize,
    SetFetchDirection(i32),
    GetFetchDirection,
    SetFetchSize(i32),
    GetFetchSize,
    IsPoolable,
    IsClosed,
    GetMoreResults,
    /// 对应 Java: Statement#getResultSet；读取当前游标，不执行 SQL。
    GetResultSet,
    GetResultSetConcurrency,
    GetResultSetType,
    GetResultSetHoldability,
    GetGeneratedKeys,
    ClearWarnings,
    SetCursorName(String),
    AddBatch(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClobEvent {
    Length,
    GetSubString(i64, i32),
    SetString(i64, String),
    Truncate(i64),
    Free,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataSourceEvent {
    GetConnection,
    GetConnectionWithAuth(String, String),
    ReleaseConnection,
    Log(String),
}
