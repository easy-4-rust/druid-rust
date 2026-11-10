//! JDBC Agent 会话内的标准 Statement 实体。
//!
//! 对应 Java: java.sql.Statement。与共享的标准适配 Statement 相比，本类型额外承载
//! JDBC Agent 协议已经原生支持的“列选择生成键”执行通道：Agent 的 `execute` RPC
//! 已经把 `generatedKeys.mode=column_indexes/column_names` 翻译为真实驱动的
//! `Connection#prepareStatement(sql, int[]/String[])`，此前只是被共享适配层的
//! `standard_adapter_generated_keys` 拒绝规则挡在协议之外。
//!
//! 同时保留最近一次查询执行的结果行，使 `Statement#getResultSet` 在真实 Agent
//! 会话中能够取走当前执行的结果视图（Rust 所有权模型下 `execute_query` 已经把
//! 同一批行交给调用方，因此这里交出的是同一批行的独立游标视图）。

use super::jdbc_agent_connection::JdbcAgentConnection;
use crate::standard_adapter_executor::StandardExecutor;
use crate::standard_adapter_result_set::StandardAdapterResultSet;
use crate::standard_adapter_statement::StandardAdapterStatement;
use crate::standard_query_result::StandardQueryResult;
use crate::standard_statement_state::{
    delegate_standard_statement_state_methods, StandardStatementState,
};
use druid_rdbc::error::RdbcError;
use druid_rdbc::result_set::ResultSet;
use druid_rdbc::statement::{
    CurrentResultDisposition, ExecutionResult, GeneratedKeys, Statement, StatementOptions,
};
use druid_rdbc::types::{Row, Value};
use serde_json::{json, Value as JsonValue};
use std::sync::Arc;

/// 最近一次查询执行保留的结果行，供 `Statement#getResultSet` 交出独立游标视图。
struct RetainedResult {
    rows: Vec<Row>,
    labels: Vec<String>,
}

/// JDBC Agent 会话内的标准 Statement。
pub(crate) struct JdbcAgentStatement {
    /// 共享标准 Statement：承担批次与关闭等与 Agent 协议无关的语句状态。
    inner: StandardAdapterStatement,
    executor: Option<Arc<dyn StandardExecutor>>,
    state: StandardStatementState,
    /// 最近一次查询执行保留的结果行；下一次执行或关闭时失效。
    current_result: Option<RetainedResult>,
    closed: bool,
}

impl JdbcAgentStatement {
    /// 建立与已成功创建的 Agent 会话一一对应的逻辑语句所有者。
    pub(crate) fn new(executor: Arc<dyn StandardExecutor>, options: StatementOptions) -> Self {
        Self {
            inner: StandardAdapterStatement::new(Arc::clone(&executor), options),
            executor: Some(executor),
            state: StandardStatementState::new(options),
            current_result: None,
            closed: false,
        }
    }

    fn executor_core(&self) -> Result<&Arc<dyn StandardExecutor>, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        let executor = self
            .executor
            .as_ref()
            .ok_or(RdbcError::ConnectionDiscarded)?;
        executor.ensure_open()?;
        Ok(executor)
    }

    fn cancel_standard(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?.cancel_running()
    }

    /// 判断生成键请求是否为“列选择”形态；只有该形态需要直达 Agent 协议。
    ///
    /// 对应 Java: Statement#execute(String,int[]/String[]) 与
    /// Statement#executeUpdate(String,int[]/String[])。
    fn column_selected_generated_keys(generated_keys: &GeneratedKeys) -> bool {
        matches!(
            generated_keys,
            GeneratedKeys::ColumnIndexes(_) | GeneratedKeys::ColumnNames(_)
        )
    }

    /// 以列选择生成键在真实 Agent 会话中执行一次更新。
    ///
    /// Agent 的 `execute` RPC 会按 `generatedKeys.mode` 选择
    /// `prepareStatement(sql, int[]/String[])`，因此列选择真实抵达 H2 驱动。
    async fn execute_with_selected_keys(
        &mut self,
        sql: &str,
        generated_keys: GeneratedKeys,
    ) -> Result<i64, RdbcError> {
        let executor = Arc::clone(self.executor_core()?);
        let payload = json!({
            "sql": sql,
            "params": [],
            "generatedKeys": JdbcAgentConnection::generated_keys(generated_keys),
        });
        let response = executor.connection_control("execute", payload).await?;
        match response.get("kind").and_then(JsonValue::as_str) {
            Some("update") => {
                let rows_affected = response
                    .get("rowsAffected")
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| {
                        JdbcAgentConnection::protocol_error(
                            "agent update response does not contain rowsAffected",
                        )
                    })?;
                let rows_affected = i64::try_from(rows_affected).map_err(|_| {
                    RdbcError::InvalidArgument("rows affected exceeds canonical i64".to_owned())
                })?;
                self.state.last_generated_key = response.get("lastInsertId").and_then(JsonValue::as_i64);
                self.state.last_update_count = Some(rows_affected);
                Ok(rows_affected)
            }
            Some("result_set") => Err(JdbcAgentConnection::protocol_error(
                "agent update execution returned a result set",
            )),
            _ => Err(JdbcAgentConnection::protocol_error(
                "agent update response does not contain kind",
            )),
        }
    }

    /// 真实执行一次查询并保留结果行；返回交给调用方的游标。
    async fn query_core(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
        let executor = Arc::clone(self.executor_core()?);
        let result = executor.execute_query(sql, Vec::new()).await?;
        let retained = RetainedResult {
            rows: result.rows.clone(),
            labels: result.column_labels.clone(),
        };
        let result_set = StandardAdapterResultSet::new(result, executor);
        self.current_result = Some(retained);
        Ok(Box::new(result_set))
    }
}

druid_rdbc::impl_standard_wrapper!(JdbcAgentStatement => Statement);

#[async_trait::async_trait]
impl Statement for JdbcAgentStatement {
    delegate_standard_statement_state_methods!();

    /// Statement 继承入口：真实执行任意查询 SQL 并返回真实结果集。
    /// 对应 Java: java.sql.Statement#executeQuery(String)。
    async fn execute_query(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.executor_core()?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.current_result = None;
        self.query_core(sql).await
    }

    /// Statement 继承入口：真实执行任意更新 SQL 并返回真实更新计数。
    /// 列选择生成键直达 Agent 协议的 `prepareStatement(sql, int[]/String[])`。
    /// 对应 Java: java.sql.Statement#executeUpdate(String,int[]/String[])。
    async fn execute_update(
        &mut self,
        sql: &str,
        generated_keys: GeneratedKeys,
    ) -> Result<i64, RdbcError> {
        self.executor_core()?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.current_result = None;
        if Self::column_selected_generated_keys(&generated_keys) {
            return self.execute_with_selected_keys(sql, generated_keys).await;
        }
        let executor = Arc::clone(self.executor_core()?);
        let result = executor.execute_update_result(sql, Vec::new()).await?;
        let rows_affected = i64::try_from(result.rows_affected).map_err(|_| {
            RdbcError::InvalidArgument("rows affected exceeds canonical i64".to_owned())
        })?;
        self.state.last_generated_key = result.last_insert_id;
        self.state.last_update_count = Some(rows_affected);
        Ok(rows_affected)
    }

    /// Statement 继承入口：真实执行任意 SQL 并保留结果种类。
    /// 列选择生成键在查询形态下按 JDBC 语义忽略列选择（生成键只对写入有意义）。
    /// 对应 Java: java.sql.Statement#execute(String,int[]/String[])。
    async fn execute(
        &mut self,
        sql: &str,
        generated_keys: GeneratedKeys,
    ) -> Result<Vec<ExecutionResult>, RdbcError> {
        self.executor_core()?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.current_result = None;
        let executor = Arc::clone(self.executor_core()?);
        if executor.statement_returns_rows(sql).await? {
            let result_set = self.query_core(sql).await?;
            return Ok(vec![ExecutionResult::ResultSet(result_set)]);
        }
        let rows_affected = self.execute_update(sql, generated_keys).await?;
        Ok(vec![ExecutionResult::UpdateCount(rows_affected)])
    }

    /// 取走最近一次执行保留的结果视图；没有保留结果时返回 None。
    /// 对应 Java: java.sql.Statement#getResultSet。
    async fn get_result_set(&mut self) -> Result<Option<Box<dyn ResultSet>>, RdbcError> {
        self.executor_core()?;
        let Some(retained) = self.current_result.take() else {
            return Ok(None);
        };
        let executor = Arc::clone(self.executor_core()?);
        Ok(Some(Box::new(StandardAdapterResultSet::new(
            StandardQueryResult::with_labels(retained.rows, retained.labels),
            executor,
        ))))
    }

    /// 返回最近一次执行发布的生成键结果集。
    /// 对应 Java: java.sql.Statement#getGeneratedKeys。
    async fn generated_keys(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        let executor = Arc::clone(self.executor_core()?);
        let rows = self
            .state
            .last_generated_key
            .map(|value| vec![Row::new(vec![Value::Int(value)])])
            .unwrap_or_default();
        Ok(Box::new(StandardAdapterResultSet::new(
            StandardQueryResult::with_labels(rows, vec!["GENERATED_KEY".to_owned()]),
            executor,
        )))
    }

    fn get_update_count(&self) -> Result<Option<i64>, RdbcError> {
        self.executor_core()?;
        Ok(self.state.last_update_count)
    }

    /// 推进到下一个执行结果；Agent 协议每次只发布一个结果，因此返回 false。
    /// 对应 Java: java.sql.Statement#getMoreResults()。
    async fn get_more_results(
        &mut self,
        _disposition: CurrentResultDisposition,
    ) -> Result<bool, RdbcError> {
        self.executor_core()?;
        self.state.last_update_count = None;
        Ok(false)
    }

    fn add_batch(&mut self, sql: String) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.inner.add_batch(sql)
    }

    fn clear_batch(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.inner.clear_batch()
    }

    fn batch(&self) -> Result<Vec<String>, RdbcError> {
        self.executor_core()?;
        self.inner.batch()
    }

    async fn execute_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
        self.executor_core()?;
        self.inner.execute_batch().await
    }

    /// 以真实参数执行查询并返回真实结果集。
    /// 对应 Java: java.sql.Statement#executeValues（Rust 扩展入口）。
    async fn execute_values(
        &mut self,
        sql: &str,
        values: Vec<Value>,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.executor_core()?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.current_result = None;
        self.inner.execute_values(sql, values).await
    }

    /// 关闭语句并释放保留的结果视图。
    /// 对应 Java: java.sql.Statement#close。
    async fn close(&mut self) -> Result<(), RdbcError> {
        self.current_result = None;
        self.closed = true;
        self.inner.close().await
    }

    /// 返回语句是否已关闭。
    /// 对应 Java: java.sql.Statement#isClosed。
    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}
