//! JDBC Agent 会话内的标准 CallableStatement 实体。

use super::jdbc_agent_callable_cancellation::JdbcAgentCallableCancellation;
use super::jdbc_agent_callable_input_parameter::{indexed_input_value, named_input_value};
use super::jdbc_agent_callable_out_projection as out_projection;
use super::jdbc_agent_cancellation_context::JdbcAgentCancellationContext;
use super::jdbc_agent_cancellation_slot::JdbcAgentCancellationSlot;
use super::jdbc_agent_cursor_guard::JdbcAgentCursorGuard;
use super::AgentValue;
use crate::prepared_parameter_meta_data_snapshot::PreparedParameterMetaDataSnapshot;
use crate::standard_adapter_executor::StandardExecutor;
use crate::standard_adapter_result_set::StandardAdapterResultSet;
use crate::standard_query_result::StandardQueryResult;
use crate::standard_result_rows::StandardResultRows;
use crate::standard_statement_state::{
    delegate_standard_statement_state_methods, StandardStatementState,
};
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{ParameterMetaData, ResultSetMetaData};
use druid_rdbc::result_set::ResultSet;
use druid_rdbc::statement::{
    CallableInputParameter, CallableOutParameter, CallableParameter, CallableStatement,
    CurrentResultDisposition, ExecutionResult, GeneratedKeys, ParameterIndex,
    PreparedInputParameter, PreparedParameter, PreparedStatement, Statement, StatementCancellation,
    StatementOptions,
};
use druid_rdbc::types::{RdbcBigDecimal, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime, RdbcObject, Row, Value};
use serde_json::{json, Value as JsonValue};
use std::cell::Cell;
use std::sync::Arc;

/// Agent execute RPC 的驱动结果种类。
///
/// 对应 Java: java.sql.Statement#execute 的结果种类。
enum CallableStatementExecution {
    /// 真实更新计数与可选生成键。
    Update {
        /// 受影响行数。
        rows_affected: i64,
        /// 驱动发布的生成键；驱动未返回时保持 `None`。
        last_insert_id: Option<i64>,
    },
    /// 真实结果集首屏载荷。
    ResultSet(JsonValue),
}

/// 持有单个 Agent statementId，所有请求经创建连接的共享 executor 串行进入同一 session。
/// 对应 Java: java.sql.CallableStatement。
pub(crate) struct JdbcAgentCallableStatement {
    sql: String,
    statement_id: String,
    executor: Option<Arc<dyn StandardExecutor>>,
    cancellation: Option<(
        Arc<JdbcAgentCancellationContext>,
        Arc<JdbcAgentCancellationSlot>,
    )>,
    state: StandardStatementState,
    inputs: Vec<(CallableParameter, Value)>,
    outputs: Vec<(CallableParameter, CallableOutParameter)>,
    out_values: Vec<(CallableParameter, Value)>,
    was_null: Cell<bool>,
    /// Statement 字符串批次；对应 Java: java.sql.Statement#addBatch(String)。
    parameter_batch: Vec<Vec<(CallableParameter, Value)>>,
    /// 最近一次执行发布的真实结果集元数据；对应 Java: java.sql.Statement#getMetaData。
    last_result_meta_data: Option<Arc<dyn ResultSetMetaData>>,
    /// 真实语句的参数宽度；对应 Java: java.sql.PreparedStatement#getParameterMetaData。
    parameter_count: Option<usize>,
}

impl JdbcAgentCallableStatement {
    /// 建立与已成功创建的远程句柄一一对应的逻辑所有者。
    pub(crate) fn new(
        sql: String,
        statement_id: String,
        options: StatementOptions,
        executor: Arc<dyn StandardExecutor>,
        cancellation: Option<(
            Arc<JdbcAgentCancellationContext>,
            Arc<JdbcAgentCancellationSlot>,
        )>,
        parameter_count: Option<usize>,
    ) -> Self {
        Self {
            sql,
            statement_id,
            executor: Some(executor),
            cancellation,
            state: StandardStatementState::new(options),
            inputs: Vec::new(),
            outputs: Vec::new(),
            out_values: Vec::new(),
            was_null: Cell::new(false),
            parameter_batch: Vec::new(),
            last_result_meta_data: None,
            parameter_count,
        }
    }

    fn executor_core(&self) -> Result<&Arc<dyn StandardExecutor>, RdbcError> {
        let executor = self
            .executor
            .as_ref()
            .ok_or(RdbcError::ConnectionDiscarded)?;
        executor.ensure_open()?;
        Ok(executor)
    }

    fn cancel_standard(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?;
        Err(RdbcError::feature_not_supported(
            "jdbc_agent_callable_sync_cancel_use_cancellation_control",
        ))
    }

    fn replace_input(&mut self, selector: CallableParameter, value: Value) {
        if let Some((_, prior)) = self.inputs.iter_mut().find(|(key, _)| *key == selector) {
            *prior = value;
        } else {
            self.inputs.push((selector, value));
        }
    }

    fn selector_json(selector: &CallableParameter) -> JsonValue {
        match selector {
            CallableParameter::Index(index) => json!({"index": index.get()}),
            CallableParameter::Name(name) => json!({"name": name}),
        }
    }

    fn protocol_error(message: impl Into<String>) -> RdbcError {
        super::JdbcAgentConnection::protocol_error(message)
    }

    /// generated keys 的列选择形态没有 Agent 通道，必须显式拒绝。
    fn generated_keys_core(generated_keys: &GeneratedKeys) -> Result<(), RdbcError> {
        if matches!(
            generated_keys,
            GeneratedKeys::ColumnIndexes(_) | GeneratedKeys::ColumnNames(_)
        ) {
            Err(RdbcError::UnsupportedOperation {
                operation: "jdbc_agent_callable_generated_keys",
            })
        } else {
            Ok(())
        }
    }

    /// 生成键请求的 Agent 协议载荷。
    fn generated_keys_payload(generated_keys: &GeneratedKeys) -> JsonValue {
        match generated_keys {
            GeneratedKeys::None => json!({"mode": "none"}),
            GeneratedKeys::ReturnGeneratedKeys => json!({"mode": "auto", "value": 1}),
            GeneratedKeys::ColumnIndexes(indexes) => json!({
                "mode": "column_indexes",
                "value": indexes.iter().map(|index| index.get()).collect::<Vec<_>>(),
            }),
            GeneratedKeys::ColumnNames(names) => json!({"mode": "column_names", "value": names}),
            _ => json!({"mode": "none"}),
        }
    }

    /// 经 Agent 的 execute RPC 真实执行任意 SQL，并保留驱动结果种类与生成键。
    ///
    /// Agent 的 execute RPC 直接对应 `java.sql.Statement#execute`：查询返回结果集页，
    /// 更新返回真实更新计数与真实生成键。
    async fn execute_statement(
        executor: &Arc<dyn StandardExecutor>,
        sql: &str,
        generated_keys: &GeneratedKeys,
    ) -> Result<CallableStatementExecution, RdbcError> {
        let response = executor
            .connection_control(
                "execute",
                json!({
                    "sql": sql,
                    "params": [],
                    "generatedKeys": Self::generated_keys_payload(generated_keys),
                }),
            )
            .await?;
        match response.get("kind").and_then(JsonValue::as_str) {
            Some("update") => Ok(CallableStatementExecution::Update {
                rows_affected: response
                    .get("rowsAffected")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| Self::protocol_error("execute response has no rowsAffected"))?,
                last_insert_id: response.get("lastInsertId").and_then(JsonValue::as_i64),
            }),
            Some("result_set") => Ok(CallableStatementExecution::ResultSet(response)),
            Some(kind) => Err(Self::protocol_error(format!(
                "unsupported execute result kind '{kind}'"
            ))),
            None => Err(Self::protocol_error(
                "execute response does not contain kind",
            )),
        }
    }

    /// 记录最近一次发布的真实结果集元数据。
    fn publish_result_meta_data(&mut self, result_set: &StandardAdapterResultSet) {
        self.last_result_meta_data = result_set.meta_data().ok();
    }

    async fn collect_rows(
        executor: &Arc<dyn StandardExecutor>,
        payload: JsonValue,
        remaining_budget: &mut u64,
    ) -> Result<(Vec<String>, StandardResultRows, JdbcAgentCursorGuard), RdbcError> {
        let cursor_id = payload
            .get("cursorId")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let mut guard = JdbcAgentCursorGuard::new(Arc::clone(executor), cursor_id);
        let result = Self::collect_rows_inner(executor, payload, remaining_budget).await;
        if result.is_err() {
            // 保留原始错误；清理失败不可掩盖协议或驱动错误。
            let _ = guard.close_now().await;
        }
        result.map(|(labels, rows)| (labels, rows, guard))
    }

    async fn collect_rows_inner(
        executor: &Arc<dyn StandardExecutor>,
        mut payload: JsonValue,
        remaining_budget: &mut u64,
    ) -> Result<(Vec<String>, StandardResultRows), RdbcError> {
        let labels = payload
            .get("columns")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| Self::protocol_error("callable result has no columns"))?
            .iter()
            .map(|column| {
                column
                    .get("label")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| Self::protocol_error("callable column has no label"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut rows = StandardResultRows::new_spool()?;
        loop {
            let page: Vec<Vec<AgentValue>> = serde_json::from_value(
                payload
                    .get("rows")
                    .cloned()
                    .ok_or_else(|| Self::protocol_error("callable page has no rows"))?,
            )
            .map_err(|error| Self::protocol_error(error.to_string()))?;
            for values in page {
                // 保持执行期解码错误的优先级，避免返回的游标在读取时才暴露损坏值。
                for value in &values {
                    value.clone().into_druid()?;
                }
                rows.push_agent_row(values, remaining_budget)?;
            }
            if !payload
                .get("hasMore")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false)
            {
                break;
            }
            let cursor_id = payload
                .get("cursorId")
                .and_then(JsonValue::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Self::protocol_error("callable page hasMore without cursorId"))?;
            payload = executor
                .connection_control(
                    "fetch_page",
                    json!({
                        "cursorId": cursor_id, "pageSize": 500,
                    }),
                )
                .await?;
        }
        Ok((labels, rows))
    }
}

druid_rdbc::impl_standard_wrapper!(JdbcAgentCallableStatement => CallableStatement);

#[async_trait::async_trait]
impl Statement for JdbcAgentCallableStatement {
    delegate_standard_statement_state_methods!();

    fn cancellation_control(&self) -> Result<Arc<dyn StatementCancellation>, RdbcError> {
        self.executor_core()?;
        let (context, slot) = self
            .cancellation
            .as_ref()
            .ok_or_else(|| RdbcError::feature_not_supported("jdbc_agent_callable_cancellation"))?;
        let generation = slot
            .control_generation()
            .ok_or(RdbcError::ConnectionDiscarded)?;
        Ok(Arc::new(JdbcAgentCallableCancellation::new(
            Arc::clone(context),
            Arc::clone(slot),
            generation,
        )))
    }

    fn get_update_count(&self) -> Result<Option<i64>, RdbcError> {
        self.executor_core()?;
        Ok(self.state.last_update_count)
    }

    /// Statement 继承入口：真实执行任意 SQL 并返回驱动结果集。
    /// 对应 Java: java.sql.CallableStatement#executeQuery(String)（继承自 Statement）。
    async fn execute_query(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.executor_core()?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.last_result_meta_data = None;
        let executor = Arc::clone(self.executor_core()?);
        let result = executor.execute_query(sql, Vec::new()).await?;
        let result_set = StandardAdapterResultSet::new(result, executor);
        self.publish_result_meta_data(&result_set);
        Ok(Box::new(result_set))
    }

    /// Statement 继承入口：真实执行任意更新 SQL 并返回驱动更新计数。
    /// 对应 Java: java.sql.CallableStatement#executeUpdate(String)（继承自 Statement）。
    async fn execute_update(
        &mut self,
        sql: &str,
        generated_keys: GeneratedKeys,
    ) -> Result<i64, RdbcError> {
        self.executor_core()?;
        Self::generated_keys_core(&generated_keys)?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.last_result_meta_data = None;
        let executor = Arc::clone(self.executor_core()?);
        match Self::execute_statement(&executor, sql, &generated_keys).await? {
            CallableStatementExecution::Update {
                rows_affected,
                last_insert_id,
            } => {
                self.state.last_generated_key = last_insert_id;
                self.state.last_update_count = Some(rows_affected);
                Ok(rows_affected)
            }
            CallableStatementExecution::ResultSet(payload) => {
                // 查询结果不能当作更新计数；先释放远端游标再返回协议错误。
                let mut guard = JdbcAgentCursorGuard::new(
                    Arc::clone(self.executor_core()?),
                    payload
                        .get("cursorId")
                        .and_then(JsonValue::as_str)
                        .map(str::to_owned),
                );
                guard.close_now().await?;
                Err(Self::protocol_error(
                    "executeUpdate received a result set instead of an update count",
                ))
            }
        }
    }

    /// Statement 继承入口：真实执行任意 SQL 并保留结果种类。
    /// 对应 Java: java.sql.CallableStatement#execute(String)（继承自 Statement）。
    async fn execute(
        &mut self,
        sql: &str,
        generated_keys: GeneratedKeys,
    ) -> Result<Vec<ExecutionResult>, RdbcError> {
        self.executor_core()?;
        Self::generated_keys_core(&generated_keys)?;
        self.state.last_generated_key = None;
        self.state.last_update_count = None;
        self.last_result_meta_data = None;
        let executor = Arc::clone(self.executor_core()?);
        match Self::execute_statement(&executor, sql, &generated_keys).await? {
            CallableStatementExecution::Update {
                rows_affected,
                last_insert_id,
            } => {
                self.state.last_generated_key = last_insert_id;
                self.state.last_update_count = Some(rows_affected);
                Ok(vec![ExecutionResult::UpdateCount(rows_affected)])
            }
            CallableStatementExecution::ResultSet(payload) => {
                let mut remaining_spool_budget = 1024_u64 * 1024 * 1024;
                let (labels, rows, mut guard) =
                    Self::collect_rows(&executor, payload, &mut remaining_spool_budget).await?;
                guard.disarm();
                let result_set = StandardAdapterResultSet::new_spooled(labels, rows, executor);
                self.publish_result_meta_data(&result_set);
                Ok(vec![ExecutionResult::ResultSet(Box::new(result_set))])
            }
        }
    }

    /// Statement 继承入口：把 SQL 加入字符串批次。
    /// 对应 Java: java.sql.CallableStatement#addBatch(String)（继承自 Statement）。
    fn add_batch(&mut self, sql: String) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.state.statement_batch.push(sql);
        Ok(())
    }

    /// Statement 继承入口：清空字符串批次与参数集批次。
    /// 对应 Java: java.sql.CallableStatement#clearBatch()（继承自 Statement）。
    fn clear_batch(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.state.statement_batch.clear();
        self.parameter_batch.clear();
        Ok(())
    }

    /// Statement 继承入口：返回当前字符串批次快照。
    /// 对应 Java: java.sql.Statement#batch()。
    fn batch(&self) -> Result<Vec<String>, RdbcError> {
        self.executor_core()?;
        Ok(self.state.statement_batch.clone())
    }

    /// Statement 继承入口：真实执行参数集批次与字符串批次。
    ///
    /// Java 的 `CallableStatement#executeBatch()` 解析为 `PreparedStatement#executeBatch()`，
    /// 因此参数集批次优先执行；随后再执行 Statement 字符串批次。
    /// 对应 Java: java.sql.CallableStatement#executeBatch()（继承自 Statement）。
    async fn execute_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
        self.executor_core()?;
        let mut counts = self.execute_prepared_batch().await?;
        let executor = Arc::clone(self.executor_core()?);
        let statement_batch = std::mem::take(&mut self.state.statement_batch);
        for sql in &statement_batch {
            match executor.execute_update(sql, Vec::new()).await {
                Ok(count) => counts.push(count),
                Err(cause) => {
                    return Err(RdbcError::BatchUpdateException {
                        update_counts: counts.into(),
                        cause: Box::new(cause),
                    })
                }
            }
        }
        Ok(counts)
    }

    /// Statement 继承入口：返回最近一次执行产生的生成键结果集。
    /// 对应 Java: java.sql.CallableStatement#getGeneratedKeys()（继承自 Statement）。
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

    /// Statement 继承入口：向真实 Agent 语句推进到下一个结果。
    /// 对应 Java: java.sql.CallableStatement#getMoreResults()（继承自 Statement）。
    async fn get_more_results(
        &mut self,
        _disposition: CurrentResultDisposition,
    ) -> Result<bool, RdbcError> {
        self.executor_core()?;
        let executor = Arc::clone(self.executor_core()?);
        let payload = executor
            .connection_control(
                "next_callable_result",
                json!({"statementId": self.statement_id}),
            )
            .await?;
        self.state.last_update_count = None;
        let kind = payload.get("kind").and_then(JsonValue::as_str);
        if kind == Some("result_set") {
            // 推进得到的新游标不属于调用方，必须立即释放远端资源。
            let mut guard = JdbcAgentCursorGuard::new(
                Arc::clone(&executor),
                payload
                    .get("cursorId")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            );
            guard.close_now().await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        if self.executor.is_none() {
            return Ok(());
        }
        let executor = Arc::clone(self.executor_core()?);
        executor
            .connection_control(
                "close_statement",
                json!({
                    "statementId": self.statement_id,
                }),
            )
            .await?;
        self.out_values.clear();
        self.inputs.clear();
        self.outputs.clear();
        self.parameter_batch.clear();
        self.state.statement_batch.clear();
        self.last_result_meta_data = None;
        self.executor.take();
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.executor.is_none()
            || self
                .executor
                .as_ref()
                .is_some_and(|executor| executor.is_closed()))
    }
}

#[async_trait::async_trait]
impl PreparedStatement for JdbcAgentCallableStatement {
    fn sql(&self) -> Result<&str, RdbcError> {
        self.executor_core()?;
        Ok(&self.sql)
    }

    fn set_parameter(&mut self, parameter: PreparedParameter) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.replace_input(CallableParameter::Index(parameter.index), parameter.value);
        Ok(())
    }

    /// 按 1-based index 绑定 rich JDBC setter 描述符。
    ///
    /// Agent 协议只承载标量 kind，因此适配层在此把 setter 身份投影为协议标量；
    /// 协议没有通道的重载（LOB、流、Ref、Array、RowId、SQLXML、带类型 NULL、
    /// Calendar）保持显式拒绝，绝不静默压缩。
    /// 对应 Java: java.sql.CallableStatement#setXxx(int, ...)。
    fn set_input_parameter(
        &mut self,
        index: ParameterIndex,
        parameter: PreparedInputParameter,
    ) -> Result<(), RdbcError> {
        self.executor_core()?;
        let value = indexed_input_value(&parameter)?;
        self.replace_input(CallableParameter::Index(index), value);
        Ok(())
    }

    fn clear_parameters(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.inputs.clear();
        Ok(())
    }

    /// PreparedStatement 继承入口：把当前参数快照加入参数集批次。
    /// 对应 Java: java.sql.CallableStatement#addBatch()（继承自 PreparedStatement）。
    fn add_prepared_batch(&mut self) -> Result<(), RdbcError> {
        self.executor_core()?;
        self.parameter_batch.push(self.inputs.clone());
        Ok(())
    }

    /// PreparedStatement 继承入口：真实执行参数集批次。
    /// 对应 Java: java.sql.PreparedStatement#executeBatch()。
    async fn execute_prepared_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
        self.executor_core()?;
        let parameter_batch = std::mem::take(&mut self.parameter_batch);
        let mut counts = Vec::with_capacity(parameter_batch.len());
        for inputs in parameter_batch {
            self.inputs = inputs;
            match self.execute_prepared_update().await {
                Ok(count) => counts.push(count),
                Err(cause) => {
                    return Err(RdbcError::BatchUpdateException {
                        update_counts: counts.into(),
                        cause: Box::new(cause),
                    })
                }
            }
        }
        Ok(counts)
    }

    /// PreparedStatement 继承入口：返回最近一次发布的真实结果集元数据。
    /// 对应 Java: java.sql.CallableStatement#getMetaData()（继承自 PreparedStatement）。
    fn result_set_meta_data(&self) -> Result<Arc<dyn ResultSetMetaData>, RdbcError> {
        self.executor_core()?;
        self.last_result_meta_data.clone().ok_or(RdbcError::UnsupportedOperation {
            operation: "prepared_statement_result_set_meta_data",
        })
    }

    /// PreparedStatement 继承入口：返回真实语句的参数元数据快照。
    /// 对应 Java: java.sql.CallableStatement#getParameterMetaData()（继承自 PreparedStatement）。
    fn parameter_meta_data(&self) -> Result<Arc<dyn ParameterMetaData>, RdbcError> {
        self.executor_core()?;
        self.parameter_count
            .map(|count| {
                Arc::new(PreparedParameterMetaDataSnapshot::unknown_inputs(count))
                    as Arc<dyn ParameterMetaData>
            })
            .ok_or(RdbcError::UnsupportedOperation {
                operation: "standard_adapter_parameter_metadata",
            })
    }

    async fn execute_prepared(&mut self) -> Result<Vec<ExecutionResult>, RdbcError> {
        let executor = Arc::clone(self.executor_core()?);
        let _execution_guard = self
            .cancellation
            .as_ref()
            .map(|(_, slot)| slot.begin_execution());
        self.out_values.clear();
        self.was_null.set(false);
        self.state.last_update_count = None;
        let inputs = self
            .inputs
            .iter()
            .map(|(selector, value)| {
                let mut item = Self::selector_json(selector);
                item["value"] = serde_json::to_value(AgentValue::from_druid(value.clone())?)
                    .map_err(|error| Self::protocol_error(error.to_string()))?;
                Ok(item)
            })
            .collect::<Result<Vec<_>, RdbcError>>()?;
        let outputs = self
            .outputs
            .iter()
            .map(|(selector, descriptor)| {
                let mut item = Self::selector_json(selector);
                item["sqlType"] = json!(descriptor.sql_type());
                if let Some(scale) = descriptor.scale() {
                    item["scale"] = json!(scale);
                }
                if let Some(type_name) = descriptor.type_name() {
                    item["typeName"] = json!(type_name);
                }
                item
            })
            .collect::<Vec<_>>();
        let payload = executor
            .connection_control(
                "execute_callable",
                json!({
                    "statementId": self.statement_id,
                    "inParameters": inputs,
                    "outParameters": outputs,
                    "queryTimeoutSeconds": self.state.query_timeout,
                    "maxRows": self.state.max_rows,
                }),
            )
            .await?;
        let mut initial_cursor_guard = JdbcAgentCursorGuard::new(
            Arc::clone(&executor),
            payload
                .get("cursorId")
                .and_then(JsonValue::as_str)
                .map(str::to_owned),
        );
        let response_values = payload
            .get("outValues")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| Self::protocol_error("callable response has no outValues"))?;
        if response_values.len() != self.outputs.len() {
            return Err(Self::protocol_error("callable OUT count mismatch"));
        }
        let mut values = Vec::with_capacity(response_values.len());
        for (descriptor, (selector, _)) in response_values.iter().zip(&self.outputs) {
            let observed = match selector {
                CallableParameter::Index(index) => {
                    descriptor.get("index") == Some(&json!(index.get()))
                }
                CallableParameter::Name(name) => descriptor.get("name") == Some(&json!(name)),
            };
            if !observed {
                return Err(Self::protocol_error("callable OUT selector mismatch"));
            }
            let encoded: AgentValue = serde_json::from_value(
                descriptor
                    .get("value")
                    .cloned()
                    .ok_or_else(|| Self::protocol_error("callable OUT has no value"))?,
            )
            .map_err(|error| Self::protocol_error(error.to_string()))?;
            let value = encoded.into_druid()?;
            let was_null = descriptor
                .get("wasNull")
                .and_then(JsonValue::as_bool)
                .ok_or_else(|| Self::protocol_error("callable OUT has no wasNull"))?;
            if was_null != matches!(value, Value::Null) {
                return Err(Self::protocol_error("callable OUT null status mismatch"));
            }
            values.push((selector.clone(), value));
        }
        let mut results = Vec::new();
        let mut first_update_count = None;
        // 一次执行的所有结果集共享磁盘预算，避免多个小结果绕过单结果限制。
        let mut remaining_spool_budget = 1024_u64 * 1024 * 1024;
        let mut current_payload = payload;
        loop {
            let mut cursor_guard = None;
            match current_payload.get("kind").and_then(JsonValue::as_str) {
                Some("done") => break,
                Some("none") => {}
                Some("update") => {
                    let count = current_payload
                        .get("rowsAffected")
                        .and_then(JsonValue::as_i64)
                        .ok_or_else(|| {
                            Self::protocol_error("callable update has no rowsAffected")
                        })?;
                    if results.is_empty() {
                        first_update_count = Some(count);
                    }
                    results.push(ExecutionResult::UpdateCount(count));
                }
                Some("result_set") => {
                    // 首次响应在 OUT 校验阶段也受守卫保护；分页接手前没有异步悬空窗口。
                    initial_cursor_guard.disarm();
                    let (labels, rows, guard) =
                        Self::collect_rows(&executor, current_payload, &mut remaining_spool_budget)
                            .await?;
                    cursor_guard = Some(guard);
                    let result_set = StandardAdapterResultSet::new_spooled(labels, rows, Arc::clone(&executor));
                    self.publish_result_meta_data(&result_set);
                    results.push(ExecutionResult::ResultSet(Box::new(result_set)));
                }
                _ => {
                    return Err(Self::protocol_error(
                        "callable response has no supported kind",
                    ))
                }
            }
            current_payload = executor
                .connection_control(
                    "next_callable_result",
                    json!({"statementId": self.statement_id}),
                )
                .await?;
            // Java getMoreResults 已关闭上一游标；清理守卫只覆盖推进前取消窗口。
            if let Some(mut guard) = cursor_guard {
                guard.disarm();
            }
        }
        self.state.last_update_count = first_update_count;
        self.out_values = values;
        Ok(results)
    }

    async fn execute_prepared_update(&mut self) -> Result<i64, RdbcError> {
        let results = self.execute_prepared().await?;
        match results.as_slice() {
            [ExecutionResult::UpdateCount(count)] => Ok(*count),
            _ => Err(Self::protocol_error(
                "callable update returned a mixed or non-update result sequence",
            )),
        }
    }

    async fn execute_prepared_query(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        let mut results = self.execute_prepared().await?;
        if results.len() != 1 {
            return Err(Self::protocol_error(
                "callable query returned a mixed or multiple result sequence",
            ));
        }
        match results.pop() {
            Some(ExecutionResult::ResultSet(result)) => Ok(result),
            _ => Err(Self::protocol_error("callable query returned update count")),
        }
    }
}

#[async_trait::async_trait]
impl CallableStatement for JdbcAgentCallableStatement {
    fn register_out_parameter(
        &mut self,
        selector: CallableParameter,
        descriptor: CallableOutParameter,
    ) -> Result<(), RdbcError> {
        self.executor_core()?;
        if let Some((_, old)) = self.outputs.iter_mut().find(|(key, _)| *key == selector) {
            *old = descriptor;
        } else {
            self.outputs.push((selector, descriptor));
        }
        Ok(())
    }

    /// 设置命名 IN 参数。
    ///
    /// 对应 Java: java.sql.CallableStatement#setXxx(String, ...)。
    fn set_named_parameter(
        &mut self,
        name: &str,
        parameter: CallableInputParameter,
    ) -> Result<(), RdbcError> {
        self.executor_core()?;
        let selector = CallableParameter::by_name(name)?;
        let value = named_input_value(&parameter)?;
        self.replace_input(selector, value);
        Ok(())
    }

    fn out_parameter(&self, selector: &CallableParameter) -> Result<RdbcObject, RdbcError> {
        self.executor_core()?;
        let value = self
            .out_values
            .iter()
            .find(|(key, _)| key == selector)
            .map(|(_, value)| value)
            .ok_or_else(|| {
                RdbcError::InvalidArgument("OUT parameter has no current value".to_owned())
            })?;
        self.was_null.set(matches!(value, Value::Null));
        Ok(RdbcObject::Scalar(value.clone()))
    }

    fn out_value(&self, index: ParameterIndex) -> Result<Value, RdbcError> {
        let object = self.out_parameter(&CallableParameter::Index(index))?;
        match object {
            RdbcObject::Scalar(value) => Ok(value),
            _ => Err(Self::protocol_error("callable OUT was not scalar")),
        }
    }

    fn was_null(&self) -> Result<bool, RdbcError> {
        self.executor_core()?;
        Ok(self.was_null.get())
    }

    /// 任意精度小数 OUT getter；Agent 协议以 decimal 标量发布，此处投影为专用变体。
    /// 对应 Java: java.sql.CallableStatement#getBigDecimal(int)。
    fn big_decimal_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<RdbcBigDecimal>, RdbcError> {
        out_projection::big_decimal(&self.out_parameter(parameter)?)
    }

    /// 日期 OUT getter；Agent 协议以 date 标量发布，此处投影为专用变体。
    /// 对应 Java: java.sql.CallableStatement#getDate(int[,Calendar])。
    fn date_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &druid_rdbc::types::RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveDate>, RdbcError> {
        out_projection::date(&self.out_parameter(parameter)?)
    }

    /// 时间 OUT getter；Agent 协议以 time 标量发布，此处投影为专用变体。
    /// 对应 Java: java.sql.CallableStatement#getTime(int[,Calendar])。
    fn time_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &druid_rdbc::types::RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveTime>, RdbcError> {
        out_projection::time(&self.out_parameter(parameter)?)
    }

    /// 时间戳 OUT getter；Agent 协议以 timestamp 标量发布，此处投影为专用变体。
    /// 对应 Java: java.sql.CallableStatement#getTimestamp(int[,Calendar])。
    fn timestamp_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &druid_rdbc::types::RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveDateTime>, RdbcError> {
        out_projection::timestamp(&self.out_parameter(parameter)?)
    }

    /// national-character 字符串 OUT getter；Agent 协议以 string 标量发布。
    /// 对应 Java: java.sql.CallableStatement#getNString(int)。
    fn n_string_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<String>, RdbcError> {
        out_projection::n_string(&self.out_parameter(parameter)?)
    }
}
