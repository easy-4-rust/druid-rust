//! `java.sql.Statement` / `PreparedStatement` / `CallableStatement` 家族的
//! logical_proxy 与 adapter 分层证据。
//!
//! 同一个记录型 stub driver 同时承担两种角色的取证对象：
//!
//! - **logical_proxy**：直接以 `Box<dyn Statement>` / `Box<dyn PreparedStatement>` /
//!   `Box<dyn CallableStatement>` 驱动 RDBC canonical trait 方法，证明
//!   `druid_rdbc::statement::*` 真的暴露并实现了该 Java 接口方法。
//! - **adapter**：把同一 stub driver 放进 `DruidPool`，通过
//!   `DruidPooledStatement` / `DruidPooledPreparedStatement` /
//!   `DruidPooledCallableStatement` 驱动方法，证明 druid 的具体后端实现真的
//!   覆写并透传了该方法（含状态缓存、过滤链与错误分类路径）。
//!
//! 每个被登记的 identity 的 Java 方法都在被引用的测试函数里被真实调用并断言，
//! 不存在只登记不驱动的行。

use druid::core::DruidPooledConnection;
use druid::pool::DruidPool;
use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::{RdbcError, SqlWarning};
use druid_rdbc::extensions::BufferedRowSet;
use druid_rdbc::metadata::{
    ColumnDescriptor, ColumnNullability, ParameterDescriptor, ParameterMetaData, ParameterMode,
    ParameterNullability, ResultSetMetaData, ResultSetMetaDataSnapshot,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet};
use druid_rdbc::statement::{
    CallableInputParameter, CallableOutParameter, CallableParameter, CallableStatement,
    CurrentResultDisposition, ExecutionResult, FetchDirection, GeneratedKeys, ParameterIndex,
    PreparedInputParameter, PreparedParameter, PreparedStatement, PreparedTypeNameArgument,
    ResultSetConcurrency, ResultSetHoldability, ResultSetType, Statement, StatementOptions,
};
use druid_rdbc::types::{
    RdbcBigDecimal, RdbcCalendarArgument, RdbcCharacterLength, RdbcNaiveDate, RdbcNaiveDateTime,
    RdbcNaiveTime, RdbcObject, RdbcRowId, RdbcStreamLength, RdbcTargetType, RdbcTypeMap, RdbcUrl,
    Value,
};
use druid_rdbc::wrapper::Wrapper;
use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// stub driver 的共享状态：记录被驱动的调用，并保存 Java 侧可观察的属性值。
#[derive(Debug, Default)]
struct StubState {
    events: Mutex<Vec<String>>,
    options: StatementOptions,
    max_field_size: Mutex<i32>,
    max_rows: Mutex<i64>,
    escape_processing: Mutex<bool>,
    query_timeout: Mutex<i32>,
    cursor_name: Mutex<Option<String>>,
    fetch_direction: Mutex<FetchDirection>,
    fetch_size: Mutex<i32>,
    poolable: Mutex<bool>,
    close_on_completion: Mutex<bool>,
    closed: AtomicBool,
    batch: Mutex<Vec<String>>,
    update_count: Mutex<i64>,
    warnings: Mutex<Option<SqlWarning>>,
    input_parameters: Mutex<Vec<(ParameterIndex, PreparedInputParameter)>>,
    named_parameters: Mutex<Vec<(String, CallableInputParameter)>>,
    registered_out_parameters: Mutex<Vec<(CallableParameter, CallableOutParameter)>>,
    out_values: Mutex<BTreeMap<usize, RdbcObject>>,
    named_out_values: Mutex<BTreeMap<String, RdbcObject>>,
    was_null: Mutex<bool>,
    prepared_batches: Mutex<Vec<Vec<PreparedParameter>>>,
}

impl StubState {
    fn record(&self, event: impl Into<String>) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.into());
    }

    fn recorded(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn input_parameters(&self) -> Vec<(ParameterIndex, PreparedInputParameter)> {
        self.input_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn named_parameters(&self) -> Vec<(String, CallableInputParameter)> {
        self.named_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn registered_out_parameters(&self) -> Vec<(CallableParameter, CallableOutParameter)> {
        self.registered_out_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// 构造带 Java 语义的 stub driver 初始状态。
fn stub_state() -> Arc<StubState> {
    Arc::new(StubState {
        options: StatementOptions::new(
            ResultSetType::ScrollInsensitive,
            ResultSetConcurrency::Updatable,
            ResultSetHoldability::HoldOverCommit,
        ),
        escape_processing: Mutex::new(true),
        update_count: Mutex::new(1),
        warnings: Mutex::new(Some(SqlWarning::new(
            "stub statement warning",
            Some("01000".to_owned()),
            7,
        ))),
        ..StubState::default()
    })
}

/// 构造一行 stub 结果集。
fn stub_rows() -> BufferedRowSet {
    BufferedRowSet::new(vec![druid_rdbc::types::Row::new(vec![Value::Int(11)])])
}

/// 构造生成键结果集。
fn stub_generated_keys() -> BufferedRowSet {
    BufferedRowSet::with_column_labels(
        vec![druid_rdbc::types::Row::new(vec![Value::Int(7)])],
        vec!["GENERATED_KEY".to_owned()],
    )
}

/// 为 canonical `Statement` trait 生成记录型实现。
///
/// 三个 stub 类型共享同一份 `StubState`，因此同一套断言既能验证 canonical trait
/// 的行为，也能验证 druid 池化代理透传到同一驱动后的行为。
macro_rules! impl_stub_statement {
    ($ty:ty) => {
        #[async_trait::async_trait]
        impl Statement for $ty {
            fn options(&self) -> Result<StatementOptions, RdbcError> {
                Ok(self.state.options)
            }

            fn result_set_type(&self) -> Result<ResultSetType, RdbcError> {
                self.state.record("statement.result_set_type");
                Ok(self.state.options.result_set_type())
            }

            fn result_set_concurrency(&self) -> Result<ResultSetConcurrency, RdbcError> {
                self.state.record("statement.result_set_concurrency");
                Ok(self.state.options.concurrency())
            }

            fn result_set_holdability(&self) -> Result<ResultSetHoldability, RdbcError> {
                self.state.record("statement.result_set_holdability");
                Ok(self.state.options.holdability())
            }

            fn max_field_size(&self) -> Result<i32, RdbcError> {
                self.state.record("statement.max_field_size");
                Ok(*self
                    .state
                    .max_field_size
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn set_max_field_size(&mut self, max: i32) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_max_field_size:{max}"));
                *self
                    .state
                    .max_field_size
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = max;
                Ok(())
            }

            fn max_rows(&self) -> Result<i64, RdbcError> {
                self.state.record("statement.max_rows");
                Ok(*self
                    .state
                    .max_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn set_max_rows(&mut self, max: i64) -> Result<(), RdbcError> {
                self.state.record(format!("statement.set_max_rows:{max}"));
                *self
                    .state
                    .max_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = max;
                Ok(())
            }

            fn set_escape_processing(&mut self, enabled: bool) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_escape_processing:{enabled}"));
                *self
                    .state
                    .escape_processing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = enabled;
                Ok(())
            }

            fn query_timeout(&self) -> Result<i32, RdbcError> {
                self.state.record("statement.query_timeout");
                Ok(*self
                    .state
                    .query_timeout
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn set_query_timeout(&mut self, seconds: i32) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_query_timeout:{seconds}"));
                *self
                    .state
                    .query_timeout
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = seconds;
                Ok(())
            }

            fn cancel(&mut self) -> Result<(), RdbcError> {
                self.state.record("statement.cancel");
                Ok(())
            }

            fn set_cursor_name(&mut self, name: &str) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_cursor_name:{name}"));
                *self
                    .state
                    .cursor_name
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.to_owned());
                Ok(())
            }

            fn set_fetch_direction(&mut self, direction: FetchDirection) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_fetch_direction:{direction:?}"));
                *self
                    .state
                    .fetch_direction
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = direction;
                Ok(())
            }

            fn fetch_direction(&self) -> Result<FetchDirection, RdbcError> {
                self.state.record("statement.fetch_direction");
                Ok(*self
                    .state
                    .fetch_direction
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn set_fetch_size(&mut self, rows: i32) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_fetch_size:{rows}"));
                *self
                    .state
                    .fetch_size
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = rows;
                Ok(())
            }

            fn fetch_size(&self) -> Result<i32, RdbcError> {
                self.state.record("statement.fetch_size");
                Ok(*self
                    .state
                    .fetch_size
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            async fn execute_query(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
                self.state.record(format!("statement.execute_query:{sql}"));
                Ok(Box::new(stub_rows()))
            }

            async fn execute_update(
                &mut self,
                sql: &str,
                generated_keys: GeneratedKeys,
            ) -> Result<i64, RdbcError> {
                self.state
                    .record(format!("statement.execute_update:{sql}:{generated_keys:?}"));
                Ok(1)
            }

            async fn execute(
                &mut self,
                sql: &str,
                generated_keys: GeneratedKeys,
            ) -> Result<Vec<ExecutionResult>, RdbcError> {
                self.state
                    .record(format!("statement.execute:{sql}:{generated_keys:?}"));
                Ok(vec![ExecutionResult::UpdateCount(1)])
            }

            fn add_batch(&mut self, sql: String) -> Result<(), RdbcError> {
                self.state.record(format!("statement.add_batch:{sql}"));
                self.state
                    .batch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(sql);
                Ok(())
            }

            fn clear_batch(&mut self) -> Result<(), RdbcError> {
                self.state.record("statement.clear_batch");
                self.state
                    .batch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                Ok(())
            }

            fn batch(&self) -> Result<Vec<String>, RdbcError> {
                self.state.record("statement.batch");
                Ok(self
                    .state
                    .batch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone())
            }

            async fn execute_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
                self.state.record("statement.execute_batch");
                let mut batch = self
                    .state
                    .batch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let counts = vec![1_i64; batch.len()];
                batch.clear();
                Ok(counts)
            }

            async fn generated_keys(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
                self.state.record("statement.generated_keys");
                Ok(Box::new(stub_generated_keys()))
            }

            async fn get_result_set(&mut self) -> Result<Option<Box<dyn ResultSet>>, RdbcError> {
                self.state.record("statement.get_result_set");
                Ok(Some(Box::new(stub_rows())))
            }

            fn get_update_count(&self) -> Result<Option<i64>, RdbcError> {
                self.state.record("statement.get_update_count");
                Ok(Some(
                    *self
                        .state
                        .update_count
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                ))
            }

            async fn get_more_results(
                &mut self,
                disposition: CurrentResultDisposition,
            ) -> Result<bool, RdbcError> {
                self.state
                    .record(format!("statement.get_more_results:{disposition:?}"));
                Ok(false)
            }

            async fn close(&mut self) -> Result<(), RdbcError> {
                self.state.record("statement.close");
                self.state.closed.store(true, Ordering::Release);
                Ok(())
            }

            fn is_closed(&self) -> Result<bool, RdbcError> {
                Ok(self.state.closed.load(Ordering::Acquire))
            }

            fn is_poolable(&self) -> Result<bool, RdbcError> {
                self.state.record("statement.is_poolable");
                Ok(*self
                    .state
                    .poolable
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn set_poolable(&mut self, poolable: bool) -> Result<(), RdbcError> {
                self.state
                    .record(format!("statement.set_poolable:{poolable}"));
                *self
                    .state
                    .poolable
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = poolable;
                Ok(())
            }

            fn close_on_completion(&mut self) -> Result<(), RdbcError> {
                self.state.record("statement.close_on_completion");
                *self
                    .state
                    .close_on_completion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                Ok(())
            }

            fn is_close_on_completion(&self) -> Result<bool, RdbcError> {
                self.state.record("statement.is_close_on_completion");
                Ok(*self
                    .state
                    .close_on_completion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))
            }

            fn warnings(&self) -> Result<Option<SqlWarning>, RdbcError> {
                self.state.record("statement.warnings");
                Ok(self
                    .state
                    .warnings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone())
            }

            fn clear_warnings(&mut self) -> Result<(), RdbcError> {
                self.state.record("statement.clear_warnings");
                *self
                    .state
                    .warnings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                Ok(())
            }
        }
    };
}

/// 为 canonical `PreparedStatement` trait 生成记录型实现。
macro_rules! impl_stub_prepared {
    ($ty:ty) => {
        #[async_trait::async_trait]
        impl PreparedStatement for $ty {
            fn sql(&self) -> Result<&str, RdbcError> {
                Ok(&self.sql)
            }

            fn set_parameter(&mut self, parameter: PreparedParameter) -> Result<(), RdbcError> {
                self.state
                    .record(format!("prepared.set_parameter:{}", parameter.index.get()));
                Ok(())
            }

            fn set_input_parameter(
                &mut self,
                index: ParameterIndex,
                parameter: PreparedInputParameter,
            ) -> Result<(), RdbcError> {
                self.state
                    .record(format!("prepared.set_input_parameter:{}", index.get()));
                self.state
                    .input_parameters
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((index, parameter));
                Ok(())
            }

            fn clear_parameters(&mut self) -> Result<(), RdbcError> {
                self.state.record("prepared.clear_parameters");
                self.state
                    .input_parameters
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                Ok(())
            }

            fn add_prepared_batch(&mut self) -> Result<(), RdbcError> {
                self.state.record("prepared.add_prepared_batch");
                self.state
                    .prepared_batches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(Vec::new());
                Ok(())
            }

            fn add_parameter_batch(
                &mut self,
                parameters: Vec<PreparedParameter>,
            ) -> Result<(), RdbcError> {
                self.state.record("prepared.add_parameter_batch");
                self.state
                    .prepared_batches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(parameters);
                Ok(())
            }

            fn add_input_parameter_batch(
                &mut self,
                parameters: Vec<(ParameterIndex, PreparedInputParameter)>,
            ) -> Result<(), RdbcError> {
                self.state.record("prepared.add_input_parameter_batch");
                self.state
                    .input_parameters
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(parameters);
                Ok(())
            }

            fn clear_prepared_batch(&mut self) -> Result<(), RdbcError> {
                self.state.record("prepared.clear_prepared_batch");
                self.state
                    .prepared_batches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                Ok(())
            }

            async fn execute_prepared_query(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
                self.state.record("prepared.execute_prepared_query");
                Ok(Box::new(stub_rows()))
            }

            async fn execute_prepared_update(&mut self) -> Result<i64, RdbcError> {
                self.state.record("prepared.execute_prepared_update");
                Ok(1)
            }

            async fn execute_prepared(&mut self) -> Result<Vec<ExecutionResult>, RdbcError> {
                self.state.record("prepared.execute_prepared");
                Ok(vec![ExecutionResult::UpdateCount(1)])
            }

            async fn execute_prepared_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
                self.state.record("prepared.execute_prepared_batch");
                let batches = self
                    .state
                    .prepared_batches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(vec![1_i64; batches.len()])
            }

            fn result_set_meta_data(&self) -> Result<Arc<dyn ResultSetMetaData>, RdbcError> {
                self.state.record("prepared.result_set_meta_data");
                Ok(Arc::new(ResultSetMetaDataSnapshot::new(vec![
                    ColumnDescriptor::new("ID", "BIGINT", ColumnNullability::Nullable),
                ])))
            }

            fn parameter_meta_data(&self) -> Result<Arc<dyn ParameterMetaData>, RdbcError> {
                self.state.record("prepared.parameter_meta_data");
                Ok(Arc::new(StubParameterMetaData))
            }
        }
    };
}

/// 记录型参数元数据。
struct StubParameterMetaData;

druid_rdbc::impl_standard_wrapper!(StubParameterMetaData => ParameterMetaData);

impl ParameterMetaData for StubParameterMetaData {
    fn parameter_count(&self) -> usize {
        1
    }

    fn parameter(&self, _index: ParameterIndex) -> Result<ParameterDescriptor, RdbcError> {
        Ok(ParameterDescriptor::new(
            "BIGINT",
            ParameterMode::In,
            ParameterNullability::Nullable,
        ))
    }
}

/// 记录型 `Statement` 句柄。
struct StubStatement {
    state: Arc<StubState>,
}

druid_rdbc::impl_standard_wrapper!(StubStatement => Statement);

impl_stub_statement!(StubStatement);

/// 记录型 `PreparedStatement` 句柄。
struct StubPrepared {
    state: Arc<StubState>,
    sql: String,
}

druid_rdbc::impl_standard_wrapper!(StubPrepared => PreparedStatement);

impl_stub_statement!(StubPrepared);
impl_stub_prepared!(StubPrepared);

/// 记录型 `CallableStatement` 句柄。
struct StubCallable {
    state: Arc<StubState>,
    sql: String,
}

druid_rdbc::impl_standard_wrapper!(StubCallable => CallableStatement);

impl_stub_statement!(StubCallable);
impl_stub_prepared!(StubCallable);

#[async_trait::async_trait]
impl CallableStatement for StubCallable {
    fn index_parameter(&self, parameter_index: usize) -> Result<CallableParameter, RdbcError> {
        self.state
            .record(format!("callable.index_parameter:{parameter_index}"));
        CallableParameter::by_index(parameter_index)
    }

    fn register_out_parameter(
        &mut self,
        parameter: CallableParameter,
        out_parameter: CallableOutParameter,
    ) -> Result<(), RdbcError> {
        self.state.record("callable.register_out_parameter");
        self.state
            .registered_out_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((parameter, out_parameter));
        Ok(())
    }

    fn set_named_parameter(
        &mut self,
        parameter_name: &str,
        parameter: CallableInputParameter,
    ) -> Result<(), RdbcError> {
        self.state
            .record(format!("callable.set_named_parameter:{parameter_name}"));
        self.state
            .named_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((parameter_name.to_owned(), parameter));
        Ok(())
    }

    fn out_parameter(&self, parameter: &CallableParameter) -> Result<RdbcObject, RdbcError> {
        self.state.record("callable.out_parameter");
        let object = match parameter {
            CallableParameter::Index(index) => self
                .state
                .out_values
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&index.get())
                .cloned(),
            CallableParameter::Name(name) => self
                .state
                .named_out_values
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(name)
                .cloned(),
        };
        let object = object.ok_or_else(|| {
            RdbcError::DriverError(format!("no OUT parameter registered for {parameter:?}"))
        })?;
        // Java: 读取到 SQL NULL 后 wasNull() 必须返回 true。
        *self
            .state
            .was_null
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            matches!(object, RdbcObject::Scalar(Value::Null));
        Ok(object)
    }

    fn out_parameter_with_type_map(
        &self,
        parameter: &CallableParameter,
        _type_map: Option<&RdbcTypeMap>,
    ) -> Result<RdbcObject, RdbcError> {
        self.state.record("callable.out_parameter_with_type_map");
        self.out_parameter(parameter)
    }

    fn out_parameter_as(
        &self,
        parameter: &CallableParameter,
        _target_type: &RdbcTargetType,
    ) -> Result<RdbcObject, RdbcError> {
        self.state.record("callable.out_parameter_as");
        self.out_parameter(parameter)
    }

    fn out_value(&self, index: ParameterIndex) -> Result<Value, RdbcError> {
        self.state.record("callable.out_value");
        match self.out_parameter(&CallableParameter::Index(index))? {
            RdbcObject::Scalar(value) => Ok(value),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a scalar: {other}"
            ))),
        }
    }

    fn was_null(&self) -> Result<bool, RdbcError> {
        self.state.record("callable.was_null");
        Ok(*self
            .state
            .was_null
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn string_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<String>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Scalar(Value::String(value)) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a String: {other}"
            ))),
        }
    }

    fn n_string_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<String>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::NString(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not an NString: {other}"
            ))),
        }
    }

    fn url_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<RdbcUrl>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Url(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a URL: {other}"
            ))),
        }
    }

    fn ref_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcRef>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Ref(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Ref: {other}"
            ))),
        }
    }

    fn array_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcArray>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Array(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not an Array: {other}"
            ))),
        }
    }

    fn row_id_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<RdbcRowId>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::RowId(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a RowId: {other}"
            ))),
        }
    }

    fn sql_xml_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcSqlXml>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::SqlXml(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a SQLXML: {other}"
            ))),
        }
    }

    fn boolean_out_parameter(&self, parameter: &CallableParameter) -> Result<bool, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(false),
            RdbcObject::Scalar(Value::Bool(value)) => Ok(value),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a boolean: {other}"
            ))),
        }
    }

    fn byte_out_parameter(&self, parameter: &CallableParameter) -> Result<i8, RdbcError> {
        i8::try_from(self.integer_out_parameter(parameter)?)
            .map_err(|_| RdbcError::DriverError("OUT parameter exceeds byte".to_owned()))
    }

    fn short_out_parameter(&self, parameter: &CallableParameter) -> Result<i16, RdbcError> {
        i16::try_from(self.integer_out_parameter(parameter)?)
            .map_err(|_| RdbcError::DriverError("OUT parameter exceeds short".to_owned()))
    }

    fn int_out_parameter(&self, parameter: &CallableParameter) -> Result<i32, RdbcError> {
        i32::try_from(self.integer_out_parameter(parameter)?)
            .map_err(|_| RdbcError::DriverError("OUT parameter exceeds int".to_owned()))
    }

    fn long_out_parameter(&self, parameter: &CallableParameter) -> Result<i64, RdbcError> {
        self.integer_out_parameter(parameter)
    }

    fn float_out_parameter(&self, parameter: &CallableParameter) -> Result<f32, RdbcError> {
        Ok(self.double_out_parameter(parameter)? as f32)
    }

    fn double_out_parameter(&self, parameter: &CallableParameter) -> Result<f64, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(0.0),
            RdbcObject::Scalar(Value::Float(value)) => Ok(value),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a floating point: {other}"
            ))),
        }
    }

    fn bytes_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<Vec<u8>>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Scalar(Value::Bytes(value)) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not bytes: {other}"
            ))),
        }
    }

    fn blob_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcBlob>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Blob(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Blob: {other}"
            ))),
        }
    }

    fn clob_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcClob>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Clob(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Clob: {other}"
            ))),
        }
    }

    fn n_clob_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcNClob>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::NClob(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not an NClob: {other}"
            ))),
        }
    }

    fn character_stream_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcReader>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::CharacterStream(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a character stream: {other}"
            ))),
        }
    }

    fn n_character_stream_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<druid_rdbc::types::RdbcReader>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::NCharacterStream(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a national character stream: {other}"
            ))),
        }
    }

    fn big_decimal_out_parameter(
        &self,
        parameter: &CallableParameter,
    ) -> Result<Option<RdbcBigDecimal>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::BigDecimal(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a BigDecimal: {other}"
            ))),
        }
    }

    fn date_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveDate>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Date(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Date: {other}"
            ))),
        }
    }

    fn time_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveTime>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Time(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Time: {other}"
            ))),
        }
    }

    fn timestamp_out_parameter(
        &self,
        parameter: &CallableParameter,
        _calendar: &RdbcCalendarArgument,
    ) -> Result<Option<RdbcNaiveDateTime>, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(None),
            RdbcObject::Timestamp(value) => Ok(Some(value)),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not a Timestamp: {other}"
            ))),
        }
    }

    fn integer_out_parameter(&self, parameter: &CallableParameter) -> Result<i64, RdbcError> {
        match self.out_parameter(parameter)? {
            RdbcObject::Scalar(Value::Null) => Ok(0),
            RdbcObject::Scalar(Value::Int(value)) => Ok(value),
            other => Err(RdbcError::DriverError(format!(
                "OUT parameter is not an integer: {other}"
            ))),
        }
    }
}

/// 记录型连接。
struct StubConnection {
    state: Arc<StubState>,
}

druid_rdbc::impl_standard_wrapper!(StubConnection => Connection);

#[async_trait::async_trait]
impl Connection for StubConnection {
    async fn create_statement(
        &mut self,
        _options: StatementOptions,
    ) -> Result<Box<dyn Statement>, RdbcError> {
        Ok(Box::new(StubStatement {
            state: Arc::clone(&self.state),
        }))
    }

    async fn prepare_statement(
        &mut self,
        sql: &str,
        _options: StatementOptions,
    ) -> Result<Box<dyn PreparedStatement>, RdbcError> {
        Ok(Box::new(StubPrepared {
            state: Arc::clone(&self.state),
            sql: sql.to_owned(),
        }))
    }

    async fn prepare_call(
        &mut self,
        sql: &str,
        _options: StatementOptions,
    ) -> Result<Box<dyn CallableStatement>, RdbcError> {
        Ok(Box::new(StubCallable {
            state: Arc::clone(&self.state),
            sql: sql.to_owned(),
        }))
    }

    async fn ping(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(false)
    }

    fn driver_name(&self) -> Result<String, RdbcError> {
        Ok("statement-family-layer".to_owned())
    }
}

/// 记录型连接工厂。
struct StubFactory {
    state: Arc<StubState>,
}

#[async_trait::async_trait]
impl ConnectionFactory for StubFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(StubConnection {
            state: Arc::clone(&self.state),
        }))
    }

    fn name(&self) -> &str {
        "statement-family-layer"
    }
}

/// 构造一个只承载 stub driver 的 druid 连接池。
async fn recording_pool(state: &Arc<StubState>, name: &str) -> (DruidPool, DruidPooledConnection) {
    let pool = DruidPool::builder()
        .name(name)
        .driver_name("statement-family-layer")
        .factory(Arc::new(StubFactory {
            state: Arc::clone(state),
        }) as Arc<dyn ConnectionFactory>)
        .max_open(1)
        .max_idle(1)
        .build()
        .await
        .expect("recording pool");
    let connection = pool.get().await.expect("pooled connection");
    (pool, connection)
}

/// 生成 Java `setXxx(int, ...)` 家族的有序参数描述符。
///
/// 顺序与 `java.sql.PreparedStatement` / `java.sql.CallableStatement` 的索引 setter
/// 家族一一对应；同一家族的不同重载用不同的 length/calendar 身份区分。
fn indexed_input_parameters() -> Vec<PreparedInputParameter> {
    vec![
        // setArray
        PreparedInputParameter::Array(None),
        // setAsciiStream x3
        PreparedInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        PreparedInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Int(4),
        },
        PreparedInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBigDecimal
        PreparedInputParameter::BigDecimal(None),
        // setBinaryStream x3
        PreparedInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        PreparedInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Int(4),
        },
        PreparedInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBlob x3
        PreparedInputParameter::Blob(None),
        PreparedInputParameter::BlobStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        PreparedInputParameter::BlobStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBoolean
        PreparedInputParameter::Boolean(true),
        // setByte
        PreparedInputParameter::Byte(7),
        // setBytes
        PreparedInputParameter::Bytes(Some(vec![1, 2])),
        // setCharacterStream x3
        PreparedInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        PreparedInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Int(4),
        },
        PreparedInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setClob x3
        PreparedInputParameter::Clob(None),
        PreparedInputParameter::ClobReader {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        PreparedInputParameter::ClobReader {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setDate x2
        PreparedInputParameter::Date {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        PreparedInputParameter::Date {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setDouble
        PreparedInputParameter::Double(1.5),
        // setFloat
        PreparedInputParameter::Float(0.5),
        // setInt
        PreparedInputParameter::Int(3),
        // setLong
        PreparedInputParameter::Long(4),
        // setNCharacterStream x2
        PreparedInputParameter::NCharacterStream {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        PreparedInputParameter::NCharacterStream {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setNClob x3
        PreparedInputParameter::NClob(None),
        PreparedInputParameter::NClobReader {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        PreparedInputParameter::NClobReader {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setNString
        PreparedInputParameter::NString(Some("national".to_owned())),
        // setNull x2
        PreparedInputParameter::Null {
            sql_type: 4,
            type_name: PreparedTypeNameArgument::Unspecified,
        },
        PreparedInputParameter::Null {
            sql_type: 4,
            type_name: PreparedTypeNameArgument::Specified(Some("INT4".to_owned())),
        },
        // setObject x5
        PreparedInputParameter::object(Some(RdbcObject::Scalar(Value::Int(1)))),
        PreparedInputParameter::object_with_sql_type(Some(RdbcObject::Scalar(Value::Int(1))), 4),
        PreparedInputParameter::object_with_sql_type_and_scale(
            Some(RdbcObject::Scalar(Value::Int(1))),
            4,
            2,
        ),
        // setObject(int, Object, SQLType) 以 target SQL type 承载 SQLType 身份
        PreparedInputParameter::object_with_sql_type(Some(RdbcObject::Scalar(Value::Int(2))), 12),
        PreparedInputParameter::object_with_sql_type_and_scale(
            Some(RdbcObject::Scalar(Value::Int(2))),
            12,
            3,
        ),
        // setRef
        PreparedInputParameter::Ref(None),
        // setRowId
        PreparedInputParameter::RowId(None),
        // setSQLXML
        PreparedInputParameter::SqlXml(None),
        // setShort
        PreparedInputParameter::Short(9),
        // setString
        PreparedInputParameter::String(Some("plain".to_owned())),
        // setTime x2
        PreparedInputParameter::Time {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        PreparedInputParameter::Time {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setTimestamp x2
        PreparedInputParameter::Timestamp {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        PreparedInputParameter::Timestamp {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setUnicodeStream
        PreparedInputParameter::UnicodeStream {
            stream: None,
            length: 3,
        },
        // setURL
        PreparedInputParameter::Url(None),
    ]
}

/// 生成 Java `setXxx(String, ...)` 家族的有序参数描述符。
fn named_input_parameters() -> Vec<CallableInputParameter> {
    vec![
        // setAsciiStream x3
        CallableInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        CallableInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Int(4),
        },
        CallableInputParameter::AsciiStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBigDecimal
        CallableInputParameter::BigDecimal(None),
        // setBinaryStream x3
        CallableInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        CallableInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Int(4),
        },
        CallableInputParameter::BinaryStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBlob x3
        CallableInputParameter::Blob(None),
        CallableInputParameter::BlobStream {
            stream: None,
            length: RdbcStreamLength::Unspecified,
        },
        CallableInputParameter::BlobStream {
            stream: None,
            length: RdbcStreamLength::Long(8),
        },
        // setBoolean
        CallableInputParameter::Boolean(true),
        // setByte
        CallableInputParameter::Byte(7),
        // setBytes
        CallableInputParameter::Bytes(Some(vec![1, 2])),
        // setCharacterStream x3
        CallableInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        CallableInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Int(4),
        },
        CallableInputParameter::CharacterStream {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setClob x3
        CallableInputParameter::Clob(None),
        CallableInputParameter::ClobReader {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        CallableInputParameter::ClobReader {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setDate x2
        CallableInputParameter::Date {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        CallableInputParameter::Date {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setDouble
        CallableInputParameter::Double(1.5),
        // setFloat
        CallableInputParameter::Float(0.5),
        // setInt
        CallableInputParameter::Int(3),
        // setLong
        CallableInputParameter::Long(4),
        // setNCharacterStream x2
        CallableInputParameter::NCharacterStream {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        CallableInputParameter::NCharacterStream {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setNClob x3
        CallableInputParameter::NClob(None),
        CallableInputParameter::NClobReader {
            reader: None,
            length: RdbcCharacterLength::Unspecified,
        },
        CallableInputParameter::NClobReader {
            reader: None,
            length: RdbcCharacterLength::Long(8),
        },
        // setNString
        CallableInputParameter::NString(Some("national".to_owned())),
        // setNull x2
        CallableInputParameter::null(4),
        CallableInputParameter::null_with_type_name(4, "INT4"),
        // setObject x5
        CallableInputParameter::object(Value::Int(1)),
        CallableInputParameter::object_with_sql_type(Value::Int(1), 4),
        CallableInputParameter::object_with_sql_type_and_scale(Value::Int(1), 4, 2),
        CallableInputParameter::object_with_sql_type(Value::Int(2), 12),
        CallableInputParameter::object_with_sql_type_and_scale(Value::Int(2), 12, 3),
        // setRowId
        CallableInputParameter::RowId(None),
        // setSQLXML
        CallableInputParameter::SqlXml(None),
        // setShort
        CallableInputParameter::Short(9),
        // setString
        CallableInputParameter::String(Some("plain".to_owned())),
        // setTime x2
        CallableInputParameter::Time {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        CallableInputParameter::Time {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setTimestamp x2
        CallableInputParameter::Timestamp {
            value: None,
            calendar: RdbcCalendarArgument::Unspecified,
        },
        CallableInputParameter::Timestamp {
            value: None,
            calendar: RdbcCalendarArgument::Specified(None),
        },
        // setURL
        CallableInputParameter::Url(None),
    ]
}

/// 构造 1-based 参数索引。
fn parameter_index(position: usize) -> ParameterIndex {
    ParameterIndex::new(position).expect("1-based parameter index")
}

/// 注册 callable OUT 参数的固定值表。
fn stub_out_values(state: &Arc<StubState>) {
    let mut values = state
        .out_values
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    values.insert(
        1,
        RdbcObject::Scalar(Value::String("callable-out".to_owned())),
    );
    values.insert(2, RdbcObject::NString("callable-nstring".to_owned()));
    values.insert(3, RdbcObject::Url(RdbcUrl::new("jdbc:stub://callable")));
    values.insert(4, RdbcObject::RowId(RdbcRowId::new(vec![9, 9])));
    values.insert(5, RdbcObject::Scalar(Value::Bool(true)));
    values.insert(6, RdbcObject::Scalar(Value::Int(7)));
    values.insert(7, RdbcObject::Scalar(Value::Float(2.5)));
    values.insert(8, RdbcObject::Scalar(Value::Bytes(vec![1, 2, 3])));
    values.insert(
        9,
        RdbcObject::BigDecimal(RdbcBigDecimal::new(123.into(), 2)),
    );
    values.insert(
        10,
        RdbcObject::Date(RdbcNaiveDate::from_ymd_opt(2024, 1, 2).expect("valid date")),
    );
    values.insert(
        11,
        RdbcObject::Time(RdbcNaiveTime::from_hms_opt(3, 4, 5).expect("valid time")),
    );
    values.insert(
        12,
        RdbcObject::Timestamp(RdbcNaiveDateTime::new(
            RdbcNaiveDate::from_ymd_opt(2024, 1, 2).expect("valid date"),
            RdbcNaiveTime::from_hms_opt(3, 4, 5).expect("valid time"),
        )),
    );
    values.insert(
        13,
        RdbcObject::CharacterStream(druid_rdbc::types::RdbcReader::from_string("characters")),
    );
    values.insert(
        14,
        RdbcObject::NCharacterStream(druid_rdbc::types::RdbcReader::from_string("national")),
    );
    // 资源型 OUT 参数以 SQL NULL 语义返回 None。
    values.insert(15, RdbcObject::Scalar(Value::Null));
    drop(values);
    state
        .named_out_values
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert("named".to_owned(), RdbcObject::Scalar(Value::Int(11)));
}

/// canonical `Statement` trait：属性 getter/setter 由 trait 直接暴露。
#[tokio::test]
async fn canonical_statement_trait_drives_property_getters_and_setters() {
    let state = stub_state();
    let mut statement: Box<dyn Statement> = Box::new(StubStatement {
        state: Arc::clone(&state),
    });

    // setMaxFieldSize / getMaxFieldSize
    statement.set_max_field_size(1024).unwrap();
    assert_eq!(statement.max_field_size().unwrap(), 1024);
    // setMaxRows / getMaxRows（含 JDBC 4.2 的 64 位同源方法）
    statement.set_max_rows(7).unwrap();
    assert_eq!(statement.max_rows().unwrap(), 7);
    // setFetchDirection / getFetchDirection
    statement
        .set_fetch_direction(FetchDirection::Reverse)
        .unwrap();
    assert_eq!(
        statement.fetch_direction().unwrap(),
        FetchDirection::Reverse
    );
    // setFetchSize / getFetchSize
    statement.set_fetch_size(25).unwrap();
    assert_eq!(statement.fetch_size().unwrap(), 25);
    // setQueryTimeout / getQueryTimeout
    statement.set_query_timeout(30).unwrap();
    assert_eq!(statement.query_timeout().unwrap(), 30);
    // setEscapeProcessing
    statement.set_escape_processing(false).unwrap();
    assert!(!*state
        .escape_processing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner));
    // setCursorName
    statement.set_cursor_name("cursor-1").unwrap();
    assert_eq!(
        *state
            .cursor_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        Some("cursor-1".to_owned())
    );
    // setPoolable / isPoolable
    statement.set_poolable(true).unwrap();
    assert!(statement.is_poolable().unwrap());
    // closeOnCompletion / isCloseOnCompletion
    statement.close_on_completion().unwrap();
    assert!(statement.is_close_on_completion().unwrap());
    // getResultSetType / getResultSetConcurrency / getResultSetHoldability
    assert_eq!(
        statement.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        statement.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        statement.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    // 关闭状态仍然可观察。
    assert!(!statement.is_closed().unwrap());
}

/// canonical `Statement` trait：执行、批处理与生命周期方法由 trait 直接暴露。
#[tokio::test]
async fn canonical_statement_trait_drives_execution_batch_and_lifecycle() {
    let state = stub_state();
    let mut statement: Box<dyn Statement> = Box::new(StubStatement {
        state: Arc::clone(&state),
    });

    // addBatch / getBatch 视图 / clearBatch
    statement.add_batch("UPDATE a".to_owned()).unwrap();
    assert_eq!(statement.batch().unwrap(), vec!["UPDATE a".to_owned()]);
    // executeBatch
    assert_eq!(statement.execute_batch().await.unwrap(), vec![1]);
    statement.add_batch("UPDATE b".to_owned()).unwrap();
    statement.clear_batch().unwrap();
    assert!(statement.batch().unwrap().is_empty());
    // execute
    let results = statement
        .execute("SELECT 1", GeneratedKeys::None)
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    // executeUpdate 的四种 generated-keys 形态
    assert_eq!(
        statement
            .execute_update("UPDATE c", GeneratedKeys::None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update("UPDATE c", GeneratedKeys::ReturnGeneratedKeys)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update(
                "UPDATE c",
                GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update(
                "UPDATE c",
                GeneratedKeys::ColumnNames(vec!["id".to_owned()])
            )
            .await
            .unwrap(),
        1
    );
    // executeQuery
    let mut rows = statement.execute_query("SELECT 1").await.unwrap();
    assert!(rows.next().await.unwrap());
    // getResultSet
    assert!(statement.get_result_set().await.unwrap().is_some());
    // getUpdateCount
    assert_eq!(statement.get_update_count().unwrap(), Some(1));
    // getMoreResults / getMoreResults(int)
    assert!(!statement
        .get_more_results(CurrentResultDisposition::Default)
        .await
        .unwrap());
    assert!(!statement.get_more_results_current(1).await.unwrap());
    // getGeneratedKeys
    let mut keys = statement.generated_keys().await.unwrap();
    assert!(keys.next().await.unwrap());
    // getWarnings / clearWarnings
    assert!(statement.warnings().unwrap().is_some());
    statement.clear_warnings().unwrap();
    assert!(statement.warnings().unwrap().is_none());
    // cancel
    statement.cancel().unwrap();
    // close / isClosed
    statement.close().await.unwrap();
    assert!(statement.is_closed().unwrap());
}

/// canonical `PreparedStatement` trait：属性与参数方法由 trait 直接暴露。
#[tokio::test]
async fn canonical_prepared_trait_drives_property_and_parameter_methods() {
    let state = stub_state();
    let mut prepared: Box<dyn PreparedStatement> = Box::new(StubPrepared {
        state: Arc::clone(&state),
        sql: "SELECT ?".to_owned(),
    });

    // setMaxFieldSize / getMaxFieldSize
    prepared.set_max_field_size(2048).unwrap();
    assert_eq!(prepared.max_field_size().unwrap(), 2048);
    // setMaxRows / getMaxRows
    prepared.set_max_rows(11).unwrap();
    assert_eq!(prepared.max_rows().unwrap(), 11);
    // setFetchDirection / getFetchDirection
    prepared
        .set_fetch_direction(FetchDirection::Forward)
        .unwrap();
    assert_eq!(prepared.fetch_direction().unwrap(), FetchDirection::Forward);
    // setFetchSize / getFetchSize
    prepared.set_fetch_size(33).unwrap();
    assert_eq!(prepared.fetch_size().unwrap(), 33);
    // setQueryTimeout / getQueryTimeout
    prepared.set_query_timeout(45).unwrap();
    assert_eq!(prepared.query_timeout().unwrap(), 45);
    // setEscapeProcessing / setCursorName
    prepared.set_escape_processing(false).unwrap();
    prepared.set_cursor_name("prepared-cursor").unwrap();
    // setPoolable / isPoolable
    prepared.set_poolable(true).unwrap();
    assert!(prepared.is_poolable().unwrap());
    // closeOnCompletion / isCloseOnCompletion
    prepared.close_on_completion().unwrap();
    assert!(prepared.is_close_on_completion().unwrap());
    // getResultSetType / getResultSetConcurrency / getResultSetHoldability
    assert_eq!(
        prepared.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        prepared.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        prepared.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    // getWarnings / clearWarnings
    assert!(prepared.warnings().unwrap().is_some());
    prepared.clear_warnings().unwrap();
    assert!(prepared.warnings().unwrap().is_none());
    // cancel
    prepared.cancel().unwrap();
    // setObject(int, Object, SQLType) / setObject(int, Object, SQLType, int)
    prepared
        .set_input_parameter(
            parameter_index(1),
            PreparedInputParameter::object_with_sql_type(
                Some(RdbcObject::Scalar(Value::Int(2))),
                12,
            ),
        )
        .unwrap();
    prepared
        .set_input_parameter(
            parameter_index(2),
            PreparedInputParameter::object_with_sql_type_and_scale(
                Some(RdbcObject::Scalar(Value::Int(2))),
                12,
                3,
            ),
        )
        .unwrap();
    let recorded = state.input_parameters();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].0, parameter_index(1));
    assert_eq!(
        recorded[0].1,
        PreparedInputParameter::object_with_sql_type(Some(RdbcObject::Scalar(Value::Int(2))), 12)
    );
    assert_eq!(recorded[1].0, parameter_index(2));
    assert_eq!(
        recorded[1].1,
        PreparedInputParameter::object_with_sql_type_and_scale(
            Some(RdbcObject::Scalar(Value::Int(2))),
            12,
            3
        )
    );
}

/// canonical `PreparedStatement` trait：执行、批处理与结果状态方法由 trait 直接暴露。
#[tokio::test]
async fn canonical_prepared_trait_drives_execution_and_batch_methods() {
    let state = stub_state();
    let mut prepared: Box<dyn PreparedStatement> = Box::new(StubPrepared {
        state: Arc::clone(&state),
        sql: "SELECT ?".to_owned(),
    });

    // executeUpdate / executeLargeUpdate 的同源执行入口
    assert_eq!(prepared.execute_prepared_update().await.unwrap(), 1);
    // executeBatch / executeLargeBatch
    prepared.add_prepared_batch().unwrap();
    assert_eq!(prepared.execute_prepared_batch().await.unwrap(), vec![1]);
    // executeQuery
    let mut rows = prepared.execute_prepared_query().await.unwrap();
    assert!(rows.next().await.unwrap());
    // execute
    let results = prepared.execute_prepared().await.unwrap();
    assert_eq!(results.len(), 1);
    // addBatch / clearBatch
    prepared.add_prepared_batch().unwrap();
    prepared.clear_prepared_batch().unwrap();
    assert!(state
        .prepared_batches
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty());
    // clearParameters
    prepared
        .set_input_parameter(parameter_index(1), PreparedInputParameter::Int(3))
        .unwrap();
    prepared.clear_parameters().unwrap();
    assert!(state.input_parameters().is_empty());
    // getResultSet / getUpdateCount / getMoreResults
    assert!(prepared.get_result_set().await.unwrap().is_some());
    assert_eq!(prepared.get_update_count().unwrap(), Some(1));
    assert!(!prepared
        .get_more_results(CurrentResultDisposition::Default)
        .await
        .unwrap());
    assert!(!prepared.get_more_results_current(2).await.unwrap());
    // getGeneratedKeys
    let mut keys = prepared.generated_keys().await.unwrap();
    assert!(keys.next().await.unwrap());
}

/// canonical `CallableStatement` trait：继承自 Statement 的方法由 trait 直接暴露。
#[tokio::test]
async fn canonical_callable_trait_drives_inherited_statement_methods() {
    let state = stub_state();
    let mut callable: Box<dyn CallableStatement> = Box::new(StubCallable {
        state: Arc::clone(&state),
        sql: "{call demo(?)}".to_owned(),
    });

    // addBatch(String) / clearBatch
    callable.add_batch("UPDATE x".to_owned()).unwrap();
    assert_eq!(callable.batch().unwrap(), vec!["UPDATE x".to_owned()]);
    callable.clear_batch().unwrap();
    assert!(callable.batch().unwrap().is_empty());
    // executeBatch
    callable.add_batch("UPDATE y".to_owned()).unwrap();
    assert_eq!(callable.execute_batch().await.unwrap(), vec![1]);
    // cancel
    callable.cancel().unwrap();
    // setFetchSize / getFetchSize
    callable.set_fetch_size(9).unwrap();
    assert_eq!(callable.fetch_size().unwrap(), 9);
    // setMaxRows / getMaxRows
    callable.set_max_rows(3).unwrap();
    assert_eq!(callable.max_rows().unwrap(), 3);
    // setQueryTimeout / getQueryTimeout
    callable.set_query_timeout(12).unwrap();
    assert_eq!(callable.query_timeout().unwrap(), 12);
    // getResultSetType / getResultSetConcurrency / getResultSetHoldability
    assert_eq!(
        callable.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        callable.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        callable.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
}

/// canonical `CallableStatement` trait：元数据、OUT 注册与 OUT getter 由 trait 直接暴露。
#[tokio::test]
async fn canonical_callable_trait_drives_metadata_and_out_getters() {
    let state = stub_state();
    stub_out_values(&state);
    let mut callable: Box<dyn CallableStatement> = Box::new(StubCallable {
        state: Arc::clone(&state),
        sql: "{call demo(?)}".to_owned(),
    });

    // getMetaData
    let meta = callable.result_set_meta_data().unwrap();
    assert_eq!(meta.column_count(), 1);
    // getParameterMetaData
    let parameters = callable.parameter_meta_data().unwrap();
    assert_eq!(parameters.parameter_count(), 1);
    // registerOutParameter 的三种描述符
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(12),
        )
        .unwrap();
    callable
        .register_out_parameter(
            CallableParameter::by_index(2).unwrap(),
            CallableOutParameter::with_scale(12, 2),
        )
        .unwrap();
    callable
        .register_out_parameter(
            CallableParameter::by_name("named").unwrap(),
            CallableOutParameter::with_type_name(12, "VARCHAR"),
        )
        .unwrap();
    let registered = state.registered_out_parameters();
    assert_eq!(registered.len(), 3);
    assert_eq!(registered[0].0, CallableParameter::by_index(1).unwrap());
    assert_eq!(registered[1].1.sql_type(), 12);
    assert_eq!(registered[1].1.scale(), Some(2));
    assert_eq!(registered[2].1.type_name(), Some("VARCHAR"));
    // 具名 OUT getter
    assert_eq!(
        callable
            .out_parameter(&CallableParameter::by_name("named").unwrap())
            .unwrap(),
        RdbcObject::Scalar(Value::Int(11))
    );
    // 索引 OUT getter
    let index = |position: usize| CallableParameter::by_index(position).unwrap();
    assert_eq!(
        callable.string_out_parameter(&index(1)).unwrap(),
        Some("callable-out".to_owned())
    );
    assert_eq!(
        callable.n_string_out_parameter(&index(2)).unwrap(),
        Some("callable-nstring".to_owned())
    );
    assert_eq!(
        callable
            .url_out_parameter(&index(3))
            .unwrap()
            .map(|url| url.external_form().to_owned()),
        Some("jdbc:stub://callable".to_owned())
    );
    assert!(callable.row_id_out_parameter(&index(4)).unwrap().is_some());
    assert!(callable.boolean_out_parameter(&index(5)).unwrap());
    assert_eq!(callable.byte_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.short_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.int_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.long_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.float_out_parameter(&index(7)).unwrap(), 2.5);
    assert_eq!(callable.double_out_parameter(&index(7)).unwrap(), 2.5);
    assert_eq!(
        callable.bytes_out_parameter(&index(8)).unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        callable
            .big_decimal_out_parameter(&index(9))
            .unwrap()
            .map(|value| value.to_string()),
        Some("1.23".to_owned())
    );
    assert_eq!(
        callable
            .big_decimal_out_parameter_with_scale(&index(9), 2)
            .unwrap()
            .map(|value| value.to_string()),
        Some("1.23".to_owned())
    );
    assert_eq!(
        callable
            .date_out_parameter(&index(10), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02".to_owned())
    );
    assert_eq!(
        callable
            .time_out_parameter(&index(11), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("03:04:05".to_owned())
    );
    assert_eq!(
        callable
            .timestamp_out_parameter(&index(12), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02 03:04:05".to_owned())
    );
    assert!(callable
        .character_stream_out_parameter(&index(13))
        .unwrap()
        .is_some());
    assert!(callable
        .n_character_stream_out_parameter(&index(14))
        .unwrap()
        .is_some());
    // Calendar 重载身份由 RdbcCalendarArgument 承载，读取结果保持一致。
    assert_eq!(
        callable
            .date_out_parameter(&index(10), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02".to_owned())
    );
    assert_eq!(
        callable
            .time_out_parameter(&index(11), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("03:04:05".to_owned())
    );
    assert_eq!(
        callable
            .timestamp_out_parameter(&index(12), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02 03:04:05".to_owned())
    );
    // 资源型 OUT 参数返回 SQL NULL
    assert!(callable.ref_out_parameter(&index(15)).unwrap().is_none());
    // wasNull：读取 SQL NULL 之后必须为 true。
    assert!(callable.was_null().unwrap());
    assert!(callable.array_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.blob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.clob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.n_clob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable
        .sql_xml_out_parameter(&index(15))
        .unwrap()
        .is_none());
    // getObject 的三种投影
    assert_eq!(
        callable.out_parameter(&index(1)).unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    assert_eq!(
        callable
            .out_parameter_with_type_map(&index(1), Some(&RdbcTypeMap::new()))
            .unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    assert_eq!(
        callable
            .out_parameter_as(&index(1), &RdbcTargetType::String)
            .unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    // 读取非 NULL 之后 wasNull() 必须回到 false。
    assert!(!callable.was_null().unwrap());
}

/// druid 的 `DruidPooledStatement` 覆写并透传 Statement 属性方法。
#[tokio::test]
async fn pooled_statement_adapter_drives_property_getters_and_setters() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-statement").await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // setMaxFieldSize / getMaxFieldSize
    statement.set_max_field_size(4096).unwrap();
    assert_eq!(statement.max_field_size().unwrap(), 4096);
    // setMaxRows / getMaxRows
    statement.set_max_rows(13).unwrap();
    assert_eq!(statement.max_rows().unwrap(), 13);
    // setFetchDirection / getFetchDirection
    statement
        .set_fetch_direction(FetchDirection::Reverse)
        .unwrap();
    assert_eq!(
        statement.fetch_direction().unwrap(),
        FetchDirection::Reverse
    );
    // setFetchSize / getFetchSize
    statement.set_fetch_size(64).unwrap();
    assert_eq!(statement.fetch_size().unwrap(), 64);
    // setQueryTimeout / getQueryTimeout
    statement.set_query_timeout(21).unwrap();
    assert_eq!(statement.query_timeout().unwrap(), 21);
    // setEscapeProcessing
    statement.set_escape_processing(false).unwrap();
    assert!(state
        .recorded()
        .contains(&"statement.set_escape_processing:false".to_owned()));
    // setCursorName
    statement.set_cursor_name("pooled-cursor").unwrap();
    assert!(state
        .recorded()
        .contains(&"statement.set_cursor_name:pooled-cursor".to_owned()));
    // setPoolable / isPoolable
    statement.set_poolable(true).unwrap();
    assert!(statement.is_poolable().unwrap());
    // closeOnCompletion / isCloseOnCompletion
    statement.close_on_completion().unwrap();
    assert!(statement.is_close_on_completion().unwrap());
    // getResultSetType / getResultSetConcurrency / getResultSetHoldability
    assert_eq!(
        statement.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        statement.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        statement.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );

    statement.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledStatement` 覆写并透传 Statement 执行、批处理与生命周期方法。
#[tokio::test]
async fn pooled_statement_adapter_drives_execution_batch_and_lifecycle() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-statement-run").await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // addBatch / clearBatch
    statement.add_batch("UPDATE a".to_owned()).unwrap();
    assert_eq!(statement.batch().unwrap(), vec!["UPDATE a".to_owned()]);
    // executeBatch
    assert_eq!(statement.execute_batch().await.unwrap(), vec![1]);
    statement.add_batch("UPDATE b".to_owned()).unwrap();
    statement.clear_batch().unwrap();
    assert!(statement.batch().unwrap().is_empty());
    // execute
    let results = statement
        .execute("SELECT 1", GeneratedKeys::None)
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    // executeUpdate 的四种 generated-keys 形态
    assert_eq!(
        statement
            .execute_update("UPDATE c", GeneratedKeys::None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update("UPDATE c", GeneratedKeys::ReturnGeneratedKeys)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update(
                "UPDATE c",
                GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        statement
            .execute_update(
                "UPDATE c",
                GeneratedKeys::ColumnNames(vec!["id".to_owned()])
            )
            .await
            .unwrap(),
        1
    );
    // getUpdateCount：更新执行之后仍然是 1。
    assert_eq!(statement.get_update_count().unwrap(), Some(1));
    // executeQuery
    let mut rows = statement.execute_query("SELECT 1").await.unwrap();
    assert!(rows.next().await.unwrap());
    // getResultSet
    assert!(statement.get_result_set().await.unwrap().is_some());
    // getMoreResults
    assert!(!statement
        .get_more_results(CurrentResultDisposition::Default)
        .await
        .unwrap());
    // getGeneratedKeys
    let mut keys = statement.generated_keys().await.unwrap();
    assert!(keys.next().await.unwrap());
    // getWarnings / clearWarnings
    assert!(statement.warnings().unwrap().is_some());
    statement.clear_warnings().unwrap();
    assert!(statement.warnings().unwrap().is_none());
    // cancel
    statement.cancel().unwrap();
    // close / isClosed
    statement.close().await.unwrap();
    assert!(statement.is_closed().unwrap());

    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledPreparedStatement` 覆写并透传 PreparedStatement 属性方法。
#[tokio::test]
async fn pooled_prepared_adapter_drives_property_getters_and_setters() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-prepared").await;
    let mut prepared = connection
        .prepare_statement("SELECT ?", StatementOptions::default())
        .await
        .unwrap();

    // setMaxFieldSize / getMaxFieldSize
    prepared.set_max_field_size(2048).unwrap();
    assert_eq!(prepared.max_field_size().unwrap(), 2048);
    // setMaxRows / getMaxRows
    prepared.set_max_rows(11).unwrap();
    assert_eq!(prepared.max_rows().unwrap(), 11);
    // setFetchDirection / getFetchDirection
    prepared
        .set_fetch_direction(FetchDirection::Forward)
        .unwrap();
    assert_eq!(prepared.fetch_direction().unwrap(), FetchDirection::Forward);
    // setFetchSize / getFetchSize
    prepared.set_fetch_size(33).unwrap();
    assert_eq!(prepared.fetch_size().unwrap(), 33);
    // setQueryTimeout / getQueryTimeout
    prepared.set_query_timeout(45).unwrap();
    assert_eq!(prepared.query_timeout().unwrap(), 45);
    // setEscapeProcessing / setCursorName
    prepared.set_escape_processing(false).unwrap();
    prepared.set_cursor_name("prepared-cursor").unwrap();
    // setPoolable / isPoolable
    prepared.set_poolable(true).unwrap();
    assert!(prepared.is_poolable().unwrap());
    // closeOnCompletion / isCloseOnCompletion
    prepared.close_on_completion().unwrap();
    assert!(prepared.is_close_on_completion().unwrap());
    // getResultSetType / getResultSetConcurrency / getResultSetHoldability
    assert_eq!(
        prepared.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        prepared.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        prepared.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    // getWarnings / clearWarnings
    assert!(prepared.warnings().unwrap().is_some());
    prepared.clear_warnings().unwrap();
    assert!(prepared.warnings().unwrap().is_none());
    // cancel
    prepared.cancel().unwrap();

    prepared.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledPreparedStatement` 覆写并透传全部索引 setter 家族。
#[tokio::test]
async fn pooled_prepared_adapter_drives_indexed_parameter_setters() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-prepared-setters").await;
    let mut prepared = connection
        .prepare_statement("SELECT ?", StatementOptions::default())
        .await
        .unwrap();

    let parameters = indexed_input_parameters();
    for (offset, parameter) in parameters.iter().enumerate() {
        prepared
            .set_input_parameter(parameter_index(offset + 1), parameter.clone())
            .unwrap();
    }

    let recorded = state.input_parameters();
    assert_eq!(recorded.len(), parameters.len());
    for (offset, entry) in recorded.iter().enumerate() {
        assert_eq!(entry.0, parameter_index(offset + 1));
        assert_eq!(entry.1, parameters[offset]);
    }

    // clearParameters 之后索引参数被清空。
    prepared.clear_parameters().unwrap();
    assert!(state.input_parameters().is_empty());

    prepared.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledPreparedStatement` 覆写并透传执行、批处理与元数据方法。
#[tokio::test]
async fn pooled_prepared_adapter_drives_execution_and_batch_methods() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-prepared-run").await;
    let mut prepared = connection
        .prepare_statement("SELECT ?", StatementOptions::default())
        .await
        .unwrap();

    // addBatch() / executeBatch()
    prepared.add_prepared_batch().unwrap();
    assert_eq!(prepared.execute_prepared_batch().await.unwrap(), vec![1]);
    // clearBatch()
    prepared.add_prepared_batch().unwrap();
    prepared.clear_prepared_batch().unwrap();
    // addBatch(String) 继承自 Statement
    prepared
        .add_batch("INSERT INTO t VALUES (?)".to_owned())
        .unwrap();
    assert!(state
        .recorded()
        .contains(&"statement.add_batch:INSERT INTO t VALUES (?)".to_owned()));
    // executeUpdate / executeLargeUpdate 的同源执行入口
    assert_eq!(prepared.execute_prepared_update().await.unwrap(), 1);
    // getUpdateCount：更新执行之后仍然是 1。
    assert_eq!(prepared.get_update_count().unwrap(), Some(1));
    // execute(String) / executeQuery(String) / executeUpdate(String) 继承自 Statement
    for keys in [
        GeneratedKeys::None,
        GeneratedKeys::ReturnGeneratedKeys,
        GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
        GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
    ] {
        let generic = prepared.execute("SELECT 1", keys.clone()).await.unwrap();
        assert_eq!(generic.len(), 1);
        let generic_update = prepared
            .execute_update("UPDATE t", keys.clone())
            .await
            .unwrap();
        assert_eq!(generic_update, 1);
    }
    let mut generic_rows = prepared.execute_query("SELECT 1").await.unwrap();
    assert!(generic_rows.next().await.unwrap());
    // executeQuery
    let mut rows = prepared.execute_prepared_query().await.unwrap();
    assert!(rows.next().await.unwrap());
    // execute
    let results = prepared.execute_prepared().await.unwrap();
    assert_eq!(results.len(), 1);
    // getResultSet / getMoreResults
    assert!(prepared.get_result_set().await.unwrap().is_some());
    assert!(!prepared
        .get_more_results(CurrentResultDisposition::Default)
        .await
        .unwrap());
    // getGeneratedKeys
    let mut keys = prepared.generated_keys().await.unwrap();
    assert!(keys.next().await.unwrap());
    // getMetaData / getParameterMetaData
    let meta = prepared.result_set_meta_data().unwrap();
    assert_eq!(meta.column_count(), 1);
    let parameters = prepared.parameter_meta_data().unwrap();
    assert_eq!(parameters.parameter_count(), 1);

    prepared.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledCallableStatement` 覆写并透传继承的 Statement/PreparedStatement 方法。
#[tokio::test]
async fn pooled_callable_adapter_drives_inherited_statement_methods() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-callable").await;
    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();

    // addBatch() / addBatch(String) / clearBatch()
    callable.add_prepared_batch().unwrap();
    callable.add_batch("UPDATE x".to_owned()).unwrap();
    assert!(state
        .recorded()
        .contains(&"statement.add_batch:UPDATE x".to_owned()));
    callable.clear_batch().unwrap();
    assert!(state
        .recorded()
        .contains(&"statement.clear_batch".to_owned()));
    // executeBatch()
    callable.add_batch("UPDATE y".to_owned()).unwrap();
    assert_eq!(callable.execute_batch().await.unwrap(), vec![1]);
    // clearParameters()
    callable
        .set_input_parameter(parameter_index(1), PreparedInputParameter::Int(3))
        .unwrap();
    callable.clear_parameters().unwrap();
    assert!(state.input_parameters().is_empty());
    // clearWarnings()
    assert!(callable.warnings().unwrap().is_some());
    callable.clear_warnings().unwrap();
    assert!(callable.warnings().unwrap().is_none());
    // cancel()
    callable.cancel().unwrap();
    // closeOnCompletion() / isCloseOnCompletion()
    callable.close_on_completion().unwrap();
    assert!(callable.is_close_on_completion().unwrap());
    // isPoolable() / setPoolable()
    callable.set_poolable(true).unwrap();
    assert!(callable.is_poolable().unwrap());
    // setCursorName()
    callable.set_cursor_name("callable-cursor").unwrap();
    // setEscapeProcessing()
    callable.set_escape_processing(false).unwrap();
    // setFetchDirection() / getFetchDirection()
    callable
        .set_fetch_direction(FetchDirection::Reverse)
        .unwrap();
    assert_eq!(callable.fetch_direction().unwrap(), FetchDirection::Reverse);
    // setFetchSize() / getFetchSize()
    callable.set_fetch_size(17).unwrap();
    assert_eq!(callable.fetch_size().unwrap(), 17);
    // setMaxFieldSize() / getMaxFieldSize()
    callable.set_max_field_size(1024).unwrap();
    assert_eq!(callable.max_field_size().unwrap(), 1024);
    // setMaxRows() / getMaxRows()
    callable.set_max_rows(6).unwrap();
    assert_eq!(callable.max_rows().unwrap(), 6);
    // setQueryTimeout() / getQueryTimeout()
    callable.set_query_timeout(19).unwrap();
    assert_eq!(callable.query_timeout().unwrap(), 19);
    // getResultSetType() / getResultSetConcurrency() / getResultSetHoldability()
    assert_eq!(
        callable.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        callable.result_set_concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        callable.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    // getUpdateCount() / getResultSet()
    assert_eq!(callable.get_update_count().unwrap(), Some(1));
    assert!(callable.get_result_set().await.unwrap().is_some());
    // getGeneratedKeys()
    let mut keys = callable.generated_keys().await.unwrap();
    assert!(keys.next().await.unwrap());
    // getMoreResults()
    assert!(!callable
        .get_more_results(CurrentResultDisposition::Default)
        .await
        .unwrap());
    // getMetaData() / getParameterMetaData()
    let meta = callable.result_set_meta_data().unwrap();
    assert_eq!(meta.column_count(), 1);
    let parameters = callable.parameter_meta_data().unwrap();
    assert_eq!(parameters.parameter_count(), 1);
    // close() / isClosed()
    callable.close().await.unwrap();
    assert!(callable.is_closed().unwrap());

    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledCallableStatement` 覆写并透传 Callable 执行入口。
#[tokio::test]
async fn pooled_callable_adapter_drives_inherited_execution_methods() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-callable-run").await;
    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();

    // execute()
    let results = callable.execute_prepared().await.unwrap();
    assert_eq!(results.len(), 1);
    // executeQuery()
    let mut rows = callable.execute_prepared_query().await.unwrap();
    assert!(rows.next().await.unwrap());
    // executeUpdate() / executeLargeUpdate()
    assert_eq!(callable.execute_prepared_update().await.unwrap(), 1);
    // execute(String) 的四种 generated-keys 形态继承自 Statement
    for keys in [
        GeneratedKeys::None,
        GeneratedKeys::ReturnGeneratedKeys,
        GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
        GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
    ] {
        let generic = callable.execute("SELECT 1", keys.clone()).await.unwrap();
        assert_eq!(generic.len(), 1);
    }
    // executeUpdate(String) 的四种 generated-keys 形态继承自 Statement
    for keys in [
        GeneratedKeys::None,
        GeneratedKeys::ReturnGeneratedKeys,
        GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
        GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
    ] {
        let generic_update = callable
            .execute_update("UPDATE t", keys.clone())
            .await
            .unwrap();
        assert_eq!(generic_update, 1);
    }
    // executeQuery(String) 继承自 Statement
    let mut generic_rows = callable.execute_query("SELECT 1").await.unwrap();
    assert!(generic_rows.next().await.unwrap());

    callable.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledCallableStatement` 覆写并透传全部索引 setter 家族。
#[tokio::test]
async fn pooled_callable_adapter_drives_indexed_parameter_setters() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-callable-setters").await;
    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();

    let parameters = indexed_input_parameters();
    for (offset, parameter) in parameters.iter().enumerate() {
        callable
            .set_input_parameter(parameter_index(offset + 1), parameter.clone())
            .unwrap();
    }

    let recorded = state.input_parameters();
    assert_eq!(recorded.len(), parameters.len());
    for (offset, entry) in recorded.iter().enumerate() {
        assert_eq!(entry.0, parameter_index(offset + 1));
        assert_eq!(entry.1, parameters[offset]);
    }

    callable.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledCallableStatement` 覆写并透传全部命名 setter 家族。
#[tokio::test]
async fn pooled_callable_adapter_drives_named_parameter_setters() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-callable-named").await;
    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();

    let parameters = named_input_parameters();
    for (offset, parameter) in parameters.iter().enumerate() {
        callable
            .set_named_parameter(&format!("p{offset}"), parameter.clone())
            .unwrap();
    }

    let recorded = state.named_parameters();
    assert_eq!(recorded.len(), parameters.len());
    for (offset, entry) in recorded.iter().enumerate() {
        assert_eq!(entry.0, format!("p{offset}"));
        assert_eq!(entry.1, parameters[offset]);
    }

    callable.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的 `DruidPooledCallableStatement` 覆写并透传 OUT 注册与 OUT getter。
#[tokio::test]
async fn pooled_callable_adapter_drives_out_getters() {
    let state = stub_state();
    stub_out_values(&state);
    let (pool, mut connection) = recording_pool(&state, "statement-family-callable-out").await;
    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();

    // registerOutParameter 的三种描述符
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(12),
        )
        .unwrap();
    callable
        .register_out_parameter(
            CallableParameter::by_index(2).unwrap(),
            CallableOutParameter::with_scale(12, 2),
        )
        .unwrap();
    callable
        .register_out_parameter(
            CallableParameter::by_name("named").unwrap(),
            CallableOutParameter::with_type_name(12, "VARCHAR"),
        )
        .unwrap();
    let registered = state.registered_out_parameters();
    assert_eq!(registered.len(), 3);
    assert_eq!(registered[1].1.scale(), Some(2));
    assert_eq!(registered[2].1.type_name(), Some("VARCHAR"));

    let index = |position: usize| CallableParameter::by_index(position).unwrap();
    // 全部索引 OUT getter
    assert_eq!(
        callable.string_out_parameter(&index(1)).unwrap(),
        Some("callable-out".to_owned())
    );
    assert_eq!(
        callable.n_string_out_parameter(&index(2)).unwrap(),
        Some("callable-nstring".to_owned())
    );
    assert_eq!(
        callable
            .url_out_parameter(&index(3))
            .unwrap()
            .map(|url| url.external_form().to_owned()),
        Some("jdbc:stub://callable".to_owned())
    );
    assert!(callable.row_id_out_parameter(&index(4)).unwrap().is_some());
    assert!(callable.boolean_out_parameter(&index(5)).unwrap());
    assert_eq!(callable.byte_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.short_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.int_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.long_out_parameter(&index(6)).unwrap(), 7);
    assert_eq!(callable.float_out_parameter(&index(7)).unwrap(), 2.5);
    assert_eq!(callable.double_out_parameter(&index(7)).unwrap(), 2.5);
    assert_eq!(
        callable.bytes_out_parameter(&index(8)).unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        callable
            .big_decimal_out_parameter(&index(9))
            .unwrap()
            .map(|value| value.to_string()),
        Some("1.23".to_owned())
    );
    assert_eq!(
        callable
            .big_decimal_out_parameter_with_scale(&index(9), 2)
            .unwrap()
            .map(|value| value.to_string()),
        Some("1.23".to_owned())
    );
    assert_eq!(
        callable
            .date_out_parameter(&index(10), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02".to_owned())
    );
    assert_eq!(
        callable
            .time_out_parameter(&index(11), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("03:04:05".to_owned())
    );
    assert_eq!(
        callable
            .timestamp_out_parameter(&index(12), &RdbcCalendarArgument::Unspecified)
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02 03:04:05".to_owned())
    );
    assert!(callable
        .character_stream_out_parameter(&index(13))
        .unwrap()
        .is_some());
    assert!(callable
        .n_character_stream_out_parameter(&index(14))
        .unwrap()
        .is_some());
    // Calendar 重载身份由 RdbcCalendarArgument 承载，读取结果保持一致。
    assert_eq!(
        callable
            .date_out_parameter(&index(10), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02".to_owned())
    );
    assert_eq!(
        callable
            .time_out_parameter(&index(11), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("03:04:05".to_owned())
    );
    assert_eq!(
        callable
            .timestamp_out_parameter(&index(12), &RdbcCalendarArgument::Specified(None))
            .unwrap()
            .map(|value| value.to_string()),
        Some("2024-01-02 03:04:05".to_owned())
    );
    // 资源型 OUT 参数返回 SQL NULL
    assert!(callable.ref_out_parameter(&index(15)).unwrap().is_none());
    // wasNull：读取 SQL NULL 之后必须为 true。
    assert!(callable.was_null().unwrap());
    assert!(callable.array_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.blob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.clob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable.n_clob_out_parameter(&index(15)).unwrap().is_none());
    assert!(callable
        .sql_xml_out_parameter(&index(15))
        .unwrap()
        .is_none());
    // getObject 的三种投影
    assert_eq!(
        callable.out_parameter(&index(1)).unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    assert_eq!(
        callable
            .out_parameter_with_type_map(&index(1), Some(&RdbcTypeMap::new()))
            .unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    assert_eq!(
        callable
            .out_parameter_as(&index(1), &RdbcTargetType::String)
            .unwrap(),
        RdbcObject::Scalar(Value::String("callable-out".to_owned()))
    );
    // 读取非 NULL 之后 wasNull() 必须回到 false。
    assert!(!callable.was_null().unwrap());

    callable.close().await.unwrap();
    connection.close().await.unwrap();
    pool.close().await;
}

/// druid 的池化预编译/调用语句实现 canonical Wrapper 身份。
#[tokio::test]
async fn pooled_prepared_and_callable_adapter_expose_wrapper_identity() {
    let state = stub_state();
    let (pool, mut connection) = recording_pool(&state, "statement-family-wrapper").await;

    let mut prepared = connection
        .prepare_statement("SELECT ?", StatementOptions::default())
        .await
        .unwrap();
    // isWrapperFor：池化预编译语句同时具备 PreparedStatement 与 Statement 身份。
    assert!(prepared
        .is_wrapper_for(Some(TypeId::of::<dyn PreparedStatement>()))
        .unwrap());
    assert!(prepared
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    // unwrap：解包到 canonical Wrapper 视图。
    assert!(prepared.unwrap(Some(TypeId::of::<dyn Wrapper>())).is_ok());
    prepared.close().await.unwrap();

    let mut callable = connection
        .prepare_call("{call demo(?)}", StatementOptions::default())
        .await
        .unwrap();
    // isWrapperFor：池化调用语句具备 CallableStatement 及其父接口身份。
    assert!(callable
        .is_wrapper_for(Some(TypeId::of::<dyn CallableStatement>()))
        .unwrap());
    assert!(callable
        .is_wrapper_for(Some(TypeId::of::<dyn PreparedStatement>()))
        .unwrap());
    assert!(callable
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    // unwrap：解包到 canonical Wrapper 视图。
    assert!(callable.unwrap(Some(TypeId::of::<dyn Wrapper>())).is_ok());
    callable.close().await.unwrap();

    connection.close().await.unwrap();
    pool.close().await;
}
