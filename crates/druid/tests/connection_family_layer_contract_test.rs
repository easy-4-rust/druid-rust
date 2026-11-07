//! `java.sql.Connection` 家族的 logical_proxy 与 adapter 分层证据。
//!
//! 分层语义严格按 OpenSpec `rdbc-jdbc-method-conformance` 的事实源：
//!
//! - **logical_proxy**：Java 方法由 canonical trait `druid_rdbc::connection::Connection`
//!   代理暴露。本文件把记录型 stub 后端装进 `Box<dyn Connection>` trait object，
//!   经 trait object 真实调用方法并断言返回值与状态，证明 canonical trait 真的
//!   暴露了该 Java 接口方法。
//! - **adapter**：同一方法在 druid 的**具体后端** `DruidPooledConnection`
//!   （对应 Java: `com.alibaba.druid.pool.DruidPooledConnection`）上真实实现并被驱动。
//!   通过 `DruidPool` 取出池化连接后驱动同一方法，断言池化层把调用透传到同一份
//!   stub 后端状态（含事件、过滤链与错误分类路径）。
//!
//! 每个被登记的 identity 的 Java 方法都在被引用的测试函数里被真实调用并断言；
//! 未在测试里真实驱动的层不会被登记为 PASS。

use druid::core::DruidPooledConnection;
use druid::pool::DruidPool;
use druid_rdbc::connection::{Connection, TransactionIsolation};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::{RdbcError, SqlWarning};
use druid_rdbc::extensions::BufferedRowSet;
use druid_rdbc::metadata::{DatabaseMetaData, DatabaseMetaDataOperation, DatabaseMetaDataRequest};
use druid_rdbc::resource::{
    Array, Blob, BlobPattern, Clob, ClobPattern, NClob, RdbcInputStream, RdbcOutputStream,
    RdbcReader, RdbcWriter, RdbcXmlRepresentationType, RdbcXmlResult, RdbcXmlSource,
    ResourceOperations, SqlXml, Struct,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet};
use druid_rdbc::statement::{
    CallableStatement, GeneratedKeys, PreparedStatement, ResultSetConcurrency,
    ResultSetHoldability, ResultSetType, Statement, StatementOptions,
};
use druid_rdbc::types::{
    RdbcObject, RdbcString, RdbcTargetType, RdbcTypeMap, Row, Savepoint, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// stub 后端的共享状态：记录被驱动的调用，并保存 Java 侧可观察的连接属性。
#[derive(Debug)]
struct ConnState {
    events: Mutex<Vec<String>>,
    closed: AtomicBool,
    savepoint_seed: AtomicU64,
    rolled_back_to: Mutex<Vec<u64>>,
    released_savepoints: Mutex<Vec<u64>>,
    auto_commit: Mutex<bool>,
    read_only: Mutex<bool>,
    catalog: Mutex<Option<String>>,
    schema: Mutex<Option<String>>,
    isolation: Mutex<TransactionIsolation>,
    holdability: Mutex<ResultSetHoldability>,
    client_info: Mutex<BTreeMap<String, String>>,
    network_timeout: Mutex<Duration>,
    type_map: Mutex<Option<RdbcTypeMap>>,
    warnings: Mutex<Option<SqlWarning>>,
    created_statements: Mutex<Vec<StatementOptions>>,
    prepared_statements: Mutex<Vec<(String, StatementOptions)>>,
    generated_key_requests: Mutex<Vec<(String, &'static str)>>,
    callable_requests: Mutex<Vec<(String, StatementOptions)>>,
    native_sqls: Mutex<Vec<String>>,
    array_base_types: Mutex<Vec<String>>,
    struct_type_names: Mutex<Vec<String>>,
}

impl ConnState {
    fn record(&self, event: impl Into<String>) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.into());
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// 构造带 Java 语义的 stub 后端初始状态。
fn conn_state() -> Arc<ConnState> {
    Arc::new(ConnState {
        events: Mutex::new(Vec::new()),
        closed: AtomicBool::new(false),
        savepoint_seed: AtomicU64::new(1),
        rolled_back_to: Mutex::new(Vec::new()),
        released_savepoints: Mutex::new(Vec::new()),
        auto_commit: Mutex::new(true),
        read_only: Mutex::new(false),
        catalog: Mutex::new(None),
        schema: Mutex::new(None),
        isolation: Mutex::new(TransactionIsolation::READ_COMMITTED),
        holdability: Mutex::new(ResultSetHoldability::CloseAtCommit),
        client_info: Mutex::new(BTreeMap::new()),
        network_timeout: Mutex::new(Duration::ZERO),
        type_map: Mutex::new(None),
        warnings: Mutex::new(Some(SqlWarning::new(
            "stub connection warning",
            Some("01000".to_owned()),
            7,
        ))),
        created_statements: Mutex::new(Vec::new()),
        prepared_statements: Mutex::new(Vec::new()),
        generated_key_requests: Mutex::new(Vec::new()),
        callable_requests: Mutex::new(Vec::new()),
        native_sqls: Mutex::new(Vec::new()),
        array_base_types: Mutex::new(Vec::new()),
        struct_type_names: Mutex::new(Vec::new()),
    })
}

/// 三种语句工厂的重载形态使用的固定结果集选项组合。
///
/// Java 重载 `createStatement()` / `(int,int)` / `(int,int,int)` 与
/// `prepareStatement` / `prepareCall` 的对应重载共用这三个身份。
fn default_options() -> StatementOptions {
    StatementOptions::default()
}

/// Java `(int,int)` 重载：结果集类型 + 并发模式，holdability 取默认 CloseAtCommit。
fn type_concurrency_options() -> StatementOptions {
    StatementOptions::new(
        ResultSetType::ScrollInsensitive,
        ResultSetConcurrency::Updatable,
        ResultSetHoldability::CloseAtCommit,
    )
}

/// Java `(int,int,int)` 重载：结果集类型 + 并发模式 + holdability。
fn full_options() -> StatementOptions {
    StatementOptions::new(
        ResultSetType::ScrollInsensitive,
        ResultSetConcurrency::Updatable,
        ResultSetHoldability::HoldOverCommit,
    )
}

/// stub 后端的语句句柄：语句家族的证据由 statement 家族测试承载，这里只要求
/// 语句对象真实存在并可被池化层包装。
struct FamilyStatement;

druid_rdbc::impl_standard_wrapper!(FamilyStatement => Statement);

#[async_trait::async_trait]
impl Statement for FamilyStatement {}

/// stub 后端的预编译语句句柄。
struct FamilyPrepared;

druid_rdbc::impl_standard_wrapper!(FamilyPrepared => PreparedStatement);

#[async_trait::async_trait]
impl Statement for FamilyPrepared {}

#[async_trait::async_trait]
impl PreparedStatement for FamilyPrepared {}

/// stub 后端的可调用语句句柄。
struct FamilyCallable;

druid_rdbc::impl_standard_wrapper!(FamilyCallable => CallableStatement);

#[async_trait::async_trait]
impl Statement for FamilyCallable {}

#[async_trait::async_trait]
impl PreparedStatement for FamilyCallable {}

#[async_trait::async_trait]
impl CallableStatement for FamilyCallable {}

/// stub 后端的数据库元数据对象：只真实回答数据库产品名。
struct FamilyDatabaseMetaData;

druid_rdbc::impl_standard_wrapper!(FamilyDatabaseMetaData => DatabaseMetaData);

#[async_trait::async_trait]
impl DatabaseMetaData for FamilyDatabaseMetaData {
    async fn metadata_string(
        &mut self,
        request: DatabaseMetaDataRequest,
    ) -> Result<Option<String>, RdbcError> {
        match request.operation() {
            DatabaseMetaDataOperation::GetDatabaseProductName => {
                Ok(Some("connection-family-layer".to_owned()))
            }
            operation => Err(RdbcError::UnsupportedOperation {
                operation: operation.as_str(),
            }),
        }
    }
}

/// 内存 Blob：真实实现 READ/WRITE/TRUNCATE/RANGE/FREE 五类操作。
#[derive(Debug)]
struct MemoryBlob {
    data: Mutex<Vec<u8>>,
    freed: AtomicBool,
}

impl MemoryBlob {
    fn new(initial: Vec<u8>) -> Self {
        Self {
            data: Mutex::new(initial),
            freed: AtomicBool::new(false),
        }
    }

    fn ensure_open(&self) -> Result<(), RdbcError> {
        if self.freed.load(Ordering::Acquire) {
            Err(RdbcError::feature_not_supported(
                "Blob operations after free",
            ))
        } else {
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl Blob for MemoryBlob {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            | ResourceOperations::WRITE
            | ResourceOperations::TRUNCATE
            | ResourceOperations::RANGE
            | ResourceOperations::FREE
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        self.ensure_open()?;
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        i64::try_from(data.len())
            .map_err(|_| RdbcError::InvalidArgument("blob length exceeds i64".to_owned()))
    }

    async fn get_bytes(&mut self, position: i64, length: i32) -> Result<Vec<u8>, RdbcError> {
        self.ensure_open()?;
        if position < 1 || length < 0 {
            return Err(RdbcError::InvalidArgument(format!(
                "invalid Blob#getBytes range: position={position}, length={length}"
            )));
        }
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = usize::try_from(position - 1).unwrap_or(data.len());
        let end = start
            .checked_add(usize::try_from(length).unwrap_or(usize::MAX))
            .unwrap_or(data.len());
        Ok(data.get(start..end.min(data.len())).unwrap_or(&[]).to_vec())
    }

    async fn get_binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#getBinaryStream",
        ))
    }

    async fn position_bytes(
        &mut self,
        _pattern: &[u8],
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#position(byte[],long)",
        ))
    }

    async fn position_blob(
        &mut self,
        _pattern: BlobPattern<'_>,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#position(Blob,long)",
        ))
    }

    async fn set_bytes(&mut self, position: i64, bytes: &[u8]) -> Result<i32, RdbcError> {
        self.ensure_open()?;
        if position < 1 {
            return Err(RdbcError::InvalidArgument(format!(
                "invalid Blob#setBytes position: {position}"
            )));
        }
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = usize::try_from(position - 1).unwrap_or(usize::MAX);
        if start > data.len() {
            data.resize(start, 0);
        }
        let end = (start + bytes.len()).max(data.len().min(start + bytes.len()));
        if end > data.len() {
            data.resize(end, 0);
        }
        data[start..start + bytes.len()].copy_from_slice(bytes);
        i32::try_from(bytes.len())
            .map_err(|_| RdbcError::InvalidArgument("blob write exceeds i32".to_owned()))
    }

    async fn set_bytes_range(
        &mut self,
        _position: i64,
        _bytes: &[u8],
        _offset: i32,
        _length: i32,
    ) -> Result<i32, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#setBytes(long,byte[],int,int)",
        ))
    }

    async fn set_binary_stream(&mut self, _position: i64) -> Result<RdbcOutputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#setBinaryStream",
        ))
    }

    async fn truncate(&mut self, length: i64) -> Result<(), RdbcError> {
        self.ensure_open()?;
        if length < 0 {
            return Err(RdbcError::InvalidArgument(format!(
                "invalid Blob#truncate length: {length}"
            )));
        }
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keep = usize::try_from(length).unwrap_or(data.len());
        data.truncate(keep);
        Ok(())
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        self.freed.store(true, Ordering::Release);
        Ok(())
    }

    async fn get_binary_stream_range(
        &mut self,
        _position: i64,
        _length: i64,
    ) -> Result<RdbcInputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryBlob#getBinaryStream(long,long)",
        ))
    }
}

/// 内存文本 LOB 载体：Clob 与 NClob 共用同一份真实实现。
#[derive(Debug, Default)]
struct TextLob {
    text: Mutex<String>,
    freed: AtomicBool,
}

impl TextLob {
    fn ensure_open(&self) -> Result<(), RdbcError> {
        if self.freed.load(Ordering::Acquire) {
            Err(RdbcError::feature_not_supported(
                "Clob operations after free",
            ))
        } else {
            Ok(())
        }
    }
}

/// 内存 Clob。
#[derive(Debug, Default)]
struct MemoryClob(TextLob);

/// 内存 NClob（国家字符集大对象；继承全部 Clob 操作）。
#[derive(Debug, Default)]
struct MemoryNClob(TextLob);

macro_rules! impl_text_clob {
    ($ty:ty) => {
        #[async_trait::async_trait]
        impl Clob for $ty {
            fn capabilities(&self) -> ResourceOperations {
                ResourceOperations::READ
                    | ResourceOperations::WRITE
                    | ResourceOperations::TRUNCATE
                    | ResourceOperations::FREE
            }

            async fn length(&mut self) -> Result<i64, RdbcError> {
                self.0.ensure_open()?;
                let text = self
                    .0
                    .text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                i64::try_from(text.chars().count())
                    .map_err(|_| RdbcError::InvalidArgument("clob length exceeds i64".to_owned()))
            }

            async fn get_sub_string(
                &mut self,
                position: i64,
                length: i32,
            ) -> Result<RdbcString, RdbcError> {
                self.0.ensure_open()?;
                if position < 1 || length < 0 {
                    return Err(RdbcError::InvalidArgument(format!(
                        "invalid Clob#getSubString range: position={position}, length={length}"
                    )));
                }
                let text = self
                    .0
                    .text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let start = usize::try_from(position - 1).unwrap_or(text.len());
                let substring: String = text
                    .chars()
                    .skip(start)
                    .take(usize::try_from(length).unwrap_or(0))
                    .collect();
                Ok(RdbcString::from(substring))
            }

            async fn get_character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#getCharacterStream",
                ))
            }

            async fn get_ascii_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#getAsciiStream",
                ))
            }

            async fn position_string(
                &mut self,
                _pattern: &RdbcString,
                _start: i64,
            ) -> Result<Option<i64>, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#position(String,long)",
                ))
            }

            async fn position_clob(
                &mut self,
                _pattern: ClobPattern<'_>,
                _start: i64,
            ) -> Result<Option<i64>, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#position(Clob,long)",
                ))
            }

            async fn set_string(
                &mut self,
                position: i64,
                value: &RdbcString,
            ) -> Result<i32, RdbcError> {
                self.0.ensure_open()?;
                if position < 1 {
                    return Err(RdbcError::InvalidArgument(format!(
                        "invalid Clob#setString position: {position}"
                    )));
                }
                let replacement = value.as_utf16();
                let decoded = String::from_utf16_lossy(replacement);
                let mut text = self
                    .0
                    .text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let start = usize::try_from(position - 1).unwrap_or(text.len());
                while text.chars().count() < start {
                    text.push(' ');
                }
                let prefix: String = text.chars().take(start).collect();
                let suffix: String = text.chars().skip(start + decoded.chars().count()).collect();
                *text = format!("{prefix}{decoded}{suffix}");
                i32::try_from(decoded.chars().count())
                    .map_err(|_| RdbcError::InvalidArgument("clob write exceeds i32".to_owned()))
            }

            async fn set_string_range(
                &mut self,
                _position: i64,
                _value: &RdbcString,
                _offset: i32,
                _length: i32,
            ) -> Result<i32, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#setString(long,String,int,int)",
                ))
            }

            async fn set_ascii_stream(
                &mut self,
                _position: i64,
            ) -> Result<RdbcOutputStream, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#setAsciiStream",
                ))
            }

            async fn set_character_stream(
                &mut self,
                _position: i64,
            ) -> Result<RdbcWriter, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#setCharacterStream",
                ))
            }

            async fn truncate(&mut self, length: i64) -> Result<(), RdbcError> {
                self.0.ensure_open()?;
                if length < 0 {
                    return Err(RdbcError::InvalidArgument(format!(
                        "invalid Clob#truncate length: {length}"
                    )));
                }
                let mut text = self
                    .0
                    .text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let keep = usize::try_from(length).unwrap_or(text.len());
                *text = text.chars().take(keep).collect();
                Ok(())
            }

            async fn free(&mut self) -> Result<(), RdbcError> {
                self.0.freed.store(true, Ordering::Release);
                Ok(())
            }

            async fn get_character_stream_range(
                &mut self,
                _position: i64,
                _length: i64,
            ) -> Result<RdbcReader, RdbcError> {
                Err(RdbcError::feature_not_supported(
                    "MemoryClob#getCharacterStream(long,long)",
                ))
            }
        }
    };
}

impl_text_clob!(MemoryClob);
impl_text_clob!(MemoryNClob);

impl NClob for MemoryNClob {}

/// 内存 SQLXML：真实实现 string/set_string/free。
#[derive(Debug)]
struct MemorySqlXml {
    text: Mutex<RdbcString>,
    freed: AtomicBool,
}

impl MemorySqlXml {
    fn empty() -> Self {
        Self {
            text: Mutex::new(RdbcString::from("")),
            freed: AtomicBool::new(false),
        }
    }

    fn ensure_open(&self) -> Result<(), RdbcError> {
        if self.freed.load(Ordering::Acquire) {
            Err(RdbcError::feature_not_supported(
                "SQLXML operations after free",
            ))
        } else {
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl SqlXml for MemorySqlXml {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ | ResourceOperations::WRITE | ResourceOperations::FREE
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        self.freed.store(true, Ordering::Release);
        Ok(())
    }

    async fn binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemorySqlXml#getBinaryStream",
        ))
    }

    async fn set_binary_stream(&mut self) -> Result<RdbcOutputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemorySqlXml#setBinaryStream",
        ))
    }

    async fn character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemorySqlXml#getCharacterStream",
        ))
    }

    async fn set_character_stream(&mut self) -> Result<RdbcWriter, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemorySqlXml#setCharacterStream",
        ))
    }

    async fn string(&mut self) -> Result<RdbcString, RdbcError> {
        self.ensure_open()?;
        Ok(self
            .text
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn set_string(&mut self, value: &RdbcString) -> Result<(), RdbcError> {
        self.ensure_open()?;
        *self
            .text
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = value.clone();
        Ok(())
    }

    async fn source(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlSource, RdbcError> {
        Err(RdbcError::feature_not_supported("MemorySqlXml#getSource"))
    }

    async fn result(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlResult, RdbcError> {
        Err(RdbcError::feature_not_supported("MemorySqlXml#setResult"))
    }
}

/// 内存 Array：真实实现元素读取、范围读取、结果游标与 free。
#[derive(Debug)]
struct MemoryArray {
    base_type_name: String,
    base_type: i32,
    values: Vec<RdbcObject>,
    freed: AtomicBool,
}

impl MemoryArray {
    fn new(base_type_name: &str, base_type: i32, values: Vec<RdbcObject>) -> Self {
        Self {
            base_type_name: base_type_name.to_owned(),
            base_type,
            values,
            freed: AtomicBool::new(false),
        }
    }

    fn ensure_open(&self) -> Result<(), RdbcError> {
        if self.freed.load(Ordering::Acquire) {
            Err(RdbcError::feature_not_supported(
                "Array operations after free",
            ))
        } else {
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl Array for MemoryArray {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            | ResourceOperations::RANGE
            | ResourceOperations::RESULT_SET
            | ResourceOperations::FREE
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        self.ensure_open()?;
        Ok(self.base_type_name.clone())
    }

    async fn base_type(&mut self) -> Result<i32, RdbcError> {
        self.ensure_open()?;
        Ok(self.base_type)
    }

    async fn values(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        self.ensure_open()?;
        Ok(self.values.clone())
    }

    async fn values_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryArray#getArray(Map)",
        ))
    }

    async fn values_range(&mut self, index: i64, count: i32) -> Result<Vec<RdbcObject>, RdbcError> {
        self.ensure_open()?;
        if index < 1 || count < 0 {
            return Err(RdbcError::InvalidArgument(format!(
                "invalid Array#getArray(long,int) range: index={index}, count={count}"
            )));
        }
        let start = usize::try_from(index - 1).unwrap_or(self.values.len());
        let values = self
            .values
            .get(start..start + usize::try_from(count).unwrap_or(0))
            .unwrap_or(&[])
            .to_vec();
        Ok(values)
    }

    async fn values_range_with_type_map(
        &mut self,
        _index: i64,
        _count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryArray#getArray(long,int,Map)",
        ))
    }

    async fn result_set(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.ensure_open()?;
        let rows = self
            .values
            .iter()
            .map(|value| match value {
                RdbcObject::Scalar(scalar) => Row::new(vec![scalar.clone()]),
                other => Row::new(vec![Value::String(format!("{other:?}"))]),
            })
            .collect();
        Ok(Box::new(BufferedRowSet::with_column_labels(
            rows,
            vec!["VALUES".to_owned()],
        )))
    }

    async fn result_set_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryArray#getResultSet(Map)",
        ))
    }

    async fn result_set_range(
        &mut self,
        _index: i64,
        _count: i32,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryArray#getResultSet(long,int)",
        ))
    }

    async fn result_set_range_with_type_map(
        &mut self,
        _index: i64,
        _count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "MemoryArray#getResultSet(long,int,Map)",
        ))
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        self.freed.store(true, Ordering::Release);
        Ok(())
    }
}

/// 内存 Struct：真实实现类型名与属性读取。
#[derive(Debug)]
struct MemoryStruct {
    type_name: String,
    attributes: Vec<RdbcObject>,
}

#[async_trait::async_trait]
impl Struct for MemoryStruct {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ | ResourceOperations::TYPE_MAP
    }

    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.type_name.clone())
    }

    async fn attributes(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.attributes.clone())
    }

    async fn attributes_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.attributes.clone())
    }
}

/// 记录型 stub 连接：真实实现 canonical `Connection` 的目标方法族。
struct StubConnection {
    state: Arc<ConnState>,
}

impl StubConnection {
    fn new(state: &Arc<ConnState>) -> Self {
        Self {
            state: Arc::clone(state),
        }
    }
}

druid_rdbc::impl_standard_wrapper!(StubConnection => Connection);

#[async_trait::async_trait]
impl Connection for StubConnection {
    async fn create_struct(
        &mut self,
        type_name: Option<&str>,
        attributes: Option<Vec<RdbcObject>>,
    ) -> Result<Box<dyn Struct>, RdbcError> {
        let type_name = type_name.ok_or_else(|| {
            RdbcError::InvalidArgument("struct type name must not be NULL".to_owned())
        })?;
        let attributes = attributes.unwrap_or_default();
        self.state
            .struct_type_names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(type_name.to_owned());
        self.state
            .record(format!("connection.create_struct:{type_name}"));
        Ok(Box::new(MemoryStruct {
            type_name: type_name.to_owned(),
            attributes,
        }))
    }

    async fn create_statement(
        &mut self,
        options: StatementOptions,
    ) -> Result<Box<dyn Statement>, RdbcError> {
        self.state
            .created_statements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(options);
        self.state.record("connection.create_statement");
        Ok(Box::new(FamilyStatement))
    }

    async fn prepare_statement(
        &mut self,
        sql: &str,
        options: StatementOptions,
    ) -> Result<Box<dyn PreparedStatement>, RdbcError> {
        self.state
            .prepared_statements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((sql.to_owned(), options));
        self.state
            .record(format!("connection.prepare_statement:{sql}"));
        Ok(Box::new(FamilyPrepared))
    }

    async fn prepare_statement_with_generated_keys(
        &mut self,
        sql: &str,
        _options: StatementOptions,
        generated_keys: GeneratedKeys,
    ) -> Result<Box<dyn PreparedStatement>, RdbcError> {
        // GeneratedKeys 标注 #[non_exhaustive]；未知请求身份仍被真实记录而不是静默丢弃。
        let mode = match &generated_keys {
            GeneratedKeys::None => "none",
            GeneratedKeys::ReturnGeneratedKeys => "return_generated_keys",
            GeneratedKeys::ColumnIndexes(_) => "column_indexes",
            GeneratedKeys::ColumnNames(_) => "column_names",
            _ => "unknown",
        };
        self.state
            .generated_key_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((sql.to_owned(), mode));
        self.state.record(format!(
            "connection.prepare_statement_generated_keys:{sql}:{mode}"
        ));
        Ok(Box::new(FamilyPrepared))
    }

    async fn prepare_call(
        &mut self,
        sql: &str,
        options: StatementOptions,
    ) -> Result<Box<dyn CallableStatement>, RdbcError> {
        self.state
            .callable_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((sql.to_owned(), options));
        self.state.record(format!("connection.prepare_call:{sql}"));
        Ok(Box::new(FamilyCallable))
    }

    async fn database_meta_data(&mut self) -> Result<Box<dyn DatabaseMetaData>, RdbcError> {
        self.state.record("connection.database_meta_data");
        Ok(Box::new(FamilyDatabaseMetaData))
    }

    async fn commit(&mut self) -> Result<(), RdbcError> {
        self.state.record("connection.commit");
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), RdbcError> {
        self.state.record("connection.rollback");
        Ok(())
    }

    async fn rollback_to(&mut self, savepoint: &Savepoint) -> Result<(), RdbcError> {
        self.state
            .rolled_back_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(savepoint.id);
        self.state
            .record(format!("connection.rollback_to:{}", savepoint.id));
        Ok(())
    }

    async fn set_savepoint(&mut self) -> Result<Savepoint, RdbcError> {
        let id = self.state.savepoint_seed.fetch_add(1, Ordering::Release);
        self.state.record(format!("connection.set_savepoint:{id}"));
        Ok(Savepoint { id, name: None })
    }

    async fn set_savepoint_named(&mut self, name: &str) -> Result<Savepoint, RdbcError> {
        let id = self.state.savepoint_seed.fetch_add(1, Ordering::Release);
        self.state
            .record(format!("connection.set_savepoint_named:{name}:{id}"));
        Ok(Savepoint {
            id,
            name: Some(name.to_owned()),
        })
    }

    async fn release_savepoint(&mut self, savepoint: &Savepoint) -> Result<(), RdbcError> {
        self.state
            .released_savepoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(savepoint.id);
        self.state
            .record(format!("connection.release_savepoint:{}", savepoint.id));
        Ok(())
    }

    async fn set_auto_commit(&mut self, enabled: bool) -> Result<(), RdbcError> {
        *self
            .state
            .auto_commit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = enabled;
        self.state
            .record(format!("connection.set_auto_commit:{enabled}"));
        Ok(())
    }

    fn auto_commit(&self) -> Result<bool, RdbcError> {
        Ok(*self
            .state
            .auto_commit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn read_only(&self) -> Result<bool, RdbcError> {
        Ok(*self
            .state
            .read_only
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    async fn set_read_only(&mut self, read_only: bool) -> Result<(), RdbcError> {
        *self
            .state
            .read_only
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_only;
        self.state
            .record(format!("connection.set_read_only:{read_only}"));
        Ok(())
    }

    async fn set_client_info(&mut self, name: &str, value: Option<&str>) -> Result<(), RdbcError> {
        let mut info = self
            .state
            .client_info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match value {
            Some(value) => {
                info.insert(name.to_owned(), value.to_owned());
            }
            None => {
                info.remove(name);
            }
        }
        self.state
            .record(format!("connection.set_client_info:{name}"));
        Ok(())
    }

    fn client_info(&self, name: &str) -> Result<Option<String>, RdbcError> {
        Ok(self
            .state
            .client_info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned())
    }

    async fn client_info_properties(&mut self) -> Result<HashMap<String, String>, RdbcError> {
        Ok(self
            .state
            .client_info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .into_iter()
            .collect())
    }

    async fn native_sql(&mut self, sql: &str) -> Result<String, RdbcError> {
        // stub 后端没有方言改写：nativeSQL 返回 identity，与 canonical 默认合同一致。
        self.state
            .native_sqls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(sql.to_owned());
        Ok(sql.to_owned())
    }

    async fn set_network_timeout(&mut self, timeout: Duration) -> Result<(), RdbcError> {
        *self
            .state
            .network_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
        self.state
            .record(format!("connection.set_network_timeout:{timeout:?}"));
        Ok(())
    }

    fn network_timeout(&self) -> Result<Duration, RdbcError> {
        Ok(*self
            .state
            .network_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn type_map(&self) -> Result<Option<RdbcTypeMap>, RdbcError> {
        Ok(self
            .state
            .type_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn set_type_map(&mut self, type_map: RdbcTypeMap) -> Result<(), RdbcError> {
        *self
            .state
            .type_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(type_map);
        self.state.record("connection.set_type_map");
        Ok(())
    }

    fn transaction_isolation(&self) -> Result<TransactionIsolation, RdbcError> {
        Ok(*self
            .state
            .isolation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    async fn set_transaction_isolation(
        &mut self,
        level: TransactionIsolation,
    ) -> Result<(), RdbcError> {
        *self
            .state
            .isolation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = level;
        self.state.record(format!(
            "connection.set_transaction_isolation:{}",
            level.jdbc_code()
        ));
        Ok(())
    }

    fn holdability(&self) -> Result<ResultSetHoldability, RdbcError> {
        Ok(*self
            .state
            .holdability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    async fn set_holdability(
        &mut self,
        holdability: ResultSetHoldability,
    ) -> Result<(), RdbcError> {
        *self
            .state
            .holdability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = holdability;
        self.state
            .record(format!("connection.set_holdability:{holdability:?}"));
        Ok(())
    }

    fn catalog(&self) -> Result<Option<String>, RdbcError> {
        Ok(self
            .state
            .catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn set_catalog(&mut self, catalog: Option<&str>) -> Result<(), RdbcError> {
        *self
            .state
            .catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = catalog.map(str::to_owned);
        self.state.record(format!(
            "connection.set_catalog:{}",
            catalog.unwrap_or_default()
        ));
        Ok(())
    }

    fn schema(&self) -> Result<Option<String>, RdbcError> {
        Ok(self
            .state
            .schema
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn set_schema(&mut self, schema: Option<&str>) -> Result<(), RdbcError> {
        *self
            .state
            .schema
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = schema.map(str::to_owned);
        self.state.record(format!(
            "connection.set_schema:{}",
            schema.unwrap_or_default()
        ));
        Ok(())
    }

    async fn warnings(&mut self) -> Result<Option<SqlWarning>, RdbcError> {
        Ok(self
            .state
            .warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn clear_warnings(&mut self) -> Result<(), RdbcError> {
        *self
            .state
            .warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.state.record("connection.clear_warnings");
        Ok(())
    }

    async fn create_blob(&mut self) -> Result<Box<dyn Blob>, RdbcError> {
        self.state.record("connection.create_blob");
        Ok(Box::new(MemoryBlob::new(vec![1, 2, 3])))
    }

    async fn create_clob(&mut self) -> Result<Box<dyn Clob>, RdbcError> {
        self.state.record("connection.create_clob");
        Ok(Box::new(MemoryClob::default()))
    }

    async fn create_n_clob(&mut self) -> Result<Box<dyn NClob>, RdbcError> {
        self.state.record("connection.create_n_clob");
        Ok(Box::new(MemoryNClob::default()))
    }

    async fn create_sql_xml(&mut self) -> Result<Box<dyn SqlXml>, RdbcError> {
        self.state.record("connection.create_sql_xml");
        Ok(Box::new(MemorySqlXml::empty()))
    }

    async fn create_array_of(
        &mut self,
        type_name: Option<&str>,
        elements: Option<Vec<RdbcObject>>,
    ) -> Result<Box<dyn Array>, RdbcError> {
        let type_name = type_name.ok_or_else(|| {
            RdbcError::InvalidArgument("array base type name must not be NULL".to_owned())
        })?;
        let elements = elements.unwrap_or_default();
        self.state
            .array_base_types
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(type_name.to_owned());
        self.state.record(format!(
            "connection.create_array_of:{type_name}:{}",
            elements.len()
        ));
        Ok(Box::new(MemoryArray::new(type_name, 4, elements)))
    }

    async fn is_valid(&mut self, timeout_seconds: u32) -> Result<bool, RdbcError> {
        if timeout_seconds > 60 {
            return Err(RdbcError::InvalidArgument(format!(
                "isValid timeout exceeds backend bound: {timeout_seconds}"
            )));
        }
        Ok(!self.state.is_closed())
    }

    async fn abort(&mut self) -> Result<(), RdbcError> {
        self.state.record("connection.abort");
        self.state.mark_closed();
        Ok(())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.state.mark_closed();
        self.state.record("connection.close");
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.state.is_closed())
    }

    fn driver_name(&self) -> Result<String, RdbcError> {
        Ok("connection-family-layer".to_owned())
    }
}

/// 记录型连接工厂。
struct StubFactory {
    state: Arc<ConnState>,
}

#[async_trait::async_trait]
impl ConnectionFactory for StubFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(StubConnection::new(&self.state)))
    }

    fn name(&self) -> &str {
        "connection-family-layer"
    }
}

/// 构造一个只承载 stub 后端的 druid 连接池，并取出池化连接。
async fn pooled_connection(state: &Arc<ConnState>) -> (DruidPool, DruidPooledConnection) {
    let pool = DruidPool::builder()
        .name("connection-family-layer")
        .driver_name("connection-family-layer")
        .factory(Arc::new(StubFactory {
            state: Arc::clone(state),
        }) as Arc<dyn ConnectionFactory>)
        .max_open(1)
        .max_idle(1)
        .build()
        .await
        .expect("connection family pool");
    let connection = pool.get().await.expect("pooled connection");
    (pool, connection)
}

/// 构造带一个整型列的单行数组元素列表。
fn family_elements() -> Vec<RdbcObject> {
    vec![
        RdbcObject::Scalar(Value::Int(1)),
        RdbcObject::Scalar(Value::Int(2)),
    ]
}

/// logical_proxy：canonical `Connection` trait 经 trait object 代理暴露事务与保存点控制。
///
/// 覆盖 Java: `setAutoCommit` / `getAutoCommit` / `rollback()` / `rollback(Savepoint)` /
/// `setSavepoint()` / `setSavepoint(String)` / `releaseSavepoint`。
#[tokio::test]
async fn canonical_connection_trait_drives_transaction_and_savepoint_control() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // setAutoCommit(false) / getAutoCommit：默认 true，切换后可观察。
    assert!(connection.auto_commit().unwrap());
    connection.set_auto_commit(false).await.unwrap();
    assert!(!connection.auto_commit().unwrap());
    connection.set_auto_commit(true).await.unwrap();
    assert!(connection.auto_commit().unwrap());

    // setSavepoint()：匿名保存点带递增 id 且无名称。
    let anonymous = connection.set_savepoint().await.unwrap();
    assert!(anonymous.get_savepoint_id().unwrap() >= 1);
    assert!(anonymous.name.is_none());

    // setSavepoint(String)：命名保存点保留名称。
    let named = connection.set_savepoint_named("family_sp").await.unwrap();
    assert_eq!(named.name.as_deref(), Some("family_sp"));

    // rollback(Savepoint)：按保存点 id 回滚，stub 记录真实收到该 id。
    connection.rollback_to(&anonymous).await.unwrap();
    assert_eq!(
        state
            .rolled_back_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![anonymous.id]
    );

    // releaseSavepoint：释放命名保存点，stub 记录真实收到该 id。
    connection.release_savepoint(&named).await.unwrap();
    assert_eq!(
        state
            .released_savepoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![named.id]
    );

    // rollback()：整事务回滚成功。
    connection.rollback().await.unwrap();
    assert!(state
        .events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&"connection.rollback".to_owned()));
}

/// logical_proxy：canonical `Connection` trait 代理暴露语句工厂全部 Java 重载。
///
/// 覆盖 Java: `createStatement()` / `createStatement(int,int)` / `createStatement(int,int,int)` /
/// `prepareStatement(String)` / `(String,int)` / `(String,int,int)` / `(String,int,int,int)` /
/// `(String,int[])` / `(String,String[])` / `prepareCall(String)` / `(String,int,int)` /
/// `(String,int,int,int)`。
#[tokio::test]
async fn canonical_connection_trait_drives_statement_and_callable_factories() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // createStatement 三种重载：选项身份逐重载区分并被真实记录。
    connection
        .create_statement(default_options())
        .await
        .unwrap();
    connection
        .create_statement(type_concurrency_options())
        .await
        .unwrap();
    connection.create_statement(full_options()).await.unwrap();
    assert_eq!(
        state
            .created_statements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![
            default_options(),
            type_concurrency_options(),
            full_options(),
        ]
    );

    // prepareStatement(String) / (String,int,int) / (String,int,int,int)。
    connection
        .prepare_statement("SELECT 1", default_options())
        .await
        .unwrap();
    connection
        .prepare_statement("SELECT 2", type_concurrency_options())
        .await
        .unwrap();
    connection
        .prepare_statement("SELECT 3", full_options())
        .await
        .unwrap();

    // prepareStatement(String,int) / (String,int[]) / (String,String[]) 统一经
    // prepare_statement_with_generated_keys 入口，生成键请求身份被真实记录。
    connection
        .prepare_statement_with_generated_keys(
            "INSERT 4",
            default_options(),
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .unwrap();
    connection
        .prepare_statement_with_generated_keys(
            "INSERT 5",
            default_options(),
            GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
        )
        .await
        .unwrap();
    connection
        .prepare_statement_with_generated_keys(
            "INSERT 6",
            default_options(),
            GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
        )
        .await
        .unwrap();
    assert_eq!(
        state
            .generated_key_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![
            ("INSERT 4".to_owned(), "return_generated_keys"),
            ("INSERT 5".to_owned(), "column_indexes"),
            ("INSERT 6".to_owned(), "column_names"),
        ]
    );

    // prepareCall 三种重载。
    connection
        .prepare_call("{call family_a()}", default_options())
        .await
        .unwrap();
    connection
        .prepare_call("{call family_b(?)}", type_concurrency_options())
        .await
        .unwrap();
    connection
        .prepare_call("{call family_c(?, ?)}", full_options())
        .await
        .unwrap();
    let calls = state
        .callable_requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].0, "{call family_a()}");
    assert_eq!(calls[1].1, type_concurrency_options());
    assert_eq!(calls[2].1, full_options());

    // prepareStatement 的选项透传同样被真实记录。
    let prepared = state
        .prepared_statements
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(prepared.len(), 3);
    assert_eq!(prepared[0], ("SELECT 1".to_owned(), default_options()));
    assert_eq!(prepared[2], ("SELECT 3".to_owned(), full_options()));
}

/// logical_proxy：canonical `Connection` trait 代理暴露连接状态属性访问器。
///
/// 覆盖 Java: `isReadOnly` / `setReadOnly` / `getCatalog` / `setCatalog` / `getSchema` /
/// `setSchema` / `getTransactionIsolation` / `setTransactionIsolation` / `getHoldability` /
/// `setHoldability` / `getWarnings` / `isClosed`。
#[tokio::test]
async fn canonical_connection_trait_drives_state_property_accessors() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // getWarnings 返回初始 warning 链；clearWarnings 后为空（clearWarnings 证据已在册）。
    let warning = connection
        .warnings()
        .await
        .unwrap()
        .expect("initial warning");
    assert_eq!(warning.message(), "stub connection warning");
    connection.clear_warnings().await.unwrap();
    assert!(connection.warnings().await.unwrap().is_none());

    // isReadOnly / setReadOnly：默认 false，切换后可观察。
    assert!(!connection.read_only().unwrap());
    connection.set_read_only(true).await.unwrap();
    assert!(connection.read_only().unwrap());
    connection.set_read_only(false).await.unwrap();

    // getCatalog / setCatalog。
    assert_eq!(connection.catalog().unwrap(), None);
    connection
        .set_catalog(Some("FAMILY_CATALOG"))
        .await
        .unwrap();
    assert_eq!(
        connection.catalog().unwrap(),
        Some("FAMILY_CATALOG".to_owned())
    );

    // getSchema / setSchema。
    assert_eq!(connection.schema().unwrap(), None);
    connection.set_schema(Some("FAMILY_SCHEMA")).await.unwrap();
    assert_eq!(
        connection.schema().unwrap(),
        Some("FAMILY_SCHEMA".to_owned())
    );

    // getTransactionIsolation / setTransactionIsolation：默认 READ_COMMITTED(2)，
    // 切到 SERIALIZABLE(8) 后 jdbc code 可观察。
    assert_eq!(connection.transaction_isolation().unwrap().jdbc_code(), 2);
    connection
        .set_transaction_isolation(TransactionIsolation::from_jdbc(8))
        .await
        .unwrap();
    assert_eq!(connection.transaction_isolation().unwrap().jdbc_code(), 8);

    // getHoldability / setHoldability：默认 CloseAtCommit，切到 HoldOverCommit 后可观察。
    assert_eq!(
        connection.holdability().unwrap(),
        ResultSetHoldability::CloseAtCommit
    );
    connection
        .set_holdability(ResultSetHoldability::HoldOverCommit)
        .await
        .unwrap();
    assert_eq!(
        connection.holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );

    // isClosed：打开状态为 false。
    assert!(!connection.is_closed().unwrap());
}

/// logical_proxy：canonical `Connection` trait 代理暴露 native SQL、类型映射与网络超时面。
///
/// 覆盖 Java: `nativeSQL` / `getTypeMap` / `setTypeMap` / `getNetworkTimeout` /
/// `setNetworkTimeout`。
#[tokio::test]
async fn canonical_connection_trait_drives_sql_type_map_and_network_surface() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // nativeSQL：stub 后端无方言改写，返回 identity 且真实收到原文本。
    let native = connection.native_sql("SELECT ?").await.unwrap();
    assert_eq!(native, "SELECT ?");
    assert_eq!(
        state
            .native_sqls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["SELECT ?".to_owned()]
    );

    // getTypeMap / setTypeMap：初始 None，写入后回读同一映射。
    assert_eq!(connection.type_map().unwrap(), None);
    let mut mappings = HashMap::new();
    mappings.insert(
        "family.Point".to_owned(),
        RdbcTargetType::Custom("family.Point".to_owned()),
    );
    let type_map = RdbcTypeMap::from_mappings(mappings);
    connection.set_type_map(type_map.clone()).await.unwrap();
    assert_eq!(connection.type_map().unwrap(), Some(type_map));

    // getNetworkTimeout / setNetworkTimeout：初始 ZERO，写入后回读同一时长。
    assert_eq!(connection.network_timeout().unwrap(), Duration::ZERO);
    connection
        .set_network_timeout(Duration::from_millis(250))
        .await
        .unwrap();
    assert_eq!(
        connection.network_timeout().unwrap(),
        Duration::from_millis(250)
    );
}

/// logical_proxy：canonical `Connection` trait 代理暴露资源工厂。
///
/// 覆盖 Java: `createBlob` / `createClob` / `createNClob` / `createSQLXML` /
/// `createArrayOf` / `createStruct`。
#[tokio::test]
async fn canonical_connection_trait_drives_resource_factories() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // createBlob：内存 Blob 真实读写往返。
    let mut blob = connection.create_blob().await.unwrap();
    assert_eq!(blob.set_bytes(1, &[9, 8, 7]).await.unwrap(), 3);
    assert_eq!(blob.length().await.unwrap(), 3);
    assert_eq!(blob.get_bytes(1, 3).await.unwrap(), vec![9, 8, 7]);
    blob.truncate(2).await.unwrap();
    assert_eq!(blob.length().await.unwrap(), 2);
    blob.free().await.unwrap();

    // createClob：字符串读写往返。
    let mut clob = connection.create_clob().await.unwrap();
    assert_eq!(
        clob.set_string(1, &RdbcString::from("family"))
            .await
            .unwrap(),
        6
    );
    assert_eq!(clob.length().await.unwrap(), 6);
    assert_eq!(
        clob.get_sub_string(1, 6).await.unwrap(),
        RdbcString::from("family")
    );

    // createNClob：国家字符集大对象继承同一份 Clob 语义。
    let mut n_clob = connection.create_n_clob().await.unwrap();
    assert_eq!(
        n_clob
            .set_string(1, &RdbcString::from("国家"))
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        n_clob.get_sub_string(1, 2).await.unwrap(),
        RdbcString::from("国家")
    );

    // createSQLXML：XML 文本写入回读。
    let mut sql_xml = connection.create_sql_xml().await.unwrap();
    sql_xml
        .set_string(&RdbcString::from("<family/>"))
        .await
        .unwrap();
    assert_eq!(
        sql_xml.string().await.unwrap(),
        RdbcString::from("<family/>")
    );

    // createArrayOf：元素类型与元素顺序真实保留。
    let mut array = connection
        .create_array_of(Some("INTEGER"), Some(family_elements()))
        .await
        .unwrap();
    assert_eq!(array.base_type_name().await.unwrap(), "INTEGER");
    assert_eq!(array.base_type().await.unwrap(), 4);
    assert_eq!(array.values().await.unwrap(), family_elements());
    assert_eq!(
        array.values_range(2, 1).await.unwrap(),
        vec![RdbcObject::Scalar(Value::Int(2))]
    );
    let mut rows = array.result_set().await.unwrap();
    assert!(rows.next().await.unwrap());
    array.free().await.unwrap();
    assert_eq!(
        state
            .array_base_types
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["INTEGER".to_owned()]
    );

    // createStruct：SQL 类型名与有序属性真实保留。
    let mut structure = connection
        .create_struct(
            Some("FAMILY.POINT"),
            Some(vec![
                RdbcObject::Scalar(Value::Int(1)),
                RdbcObject::Scalar(Value::Int(2)),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(structure.sql_type_name().await.unwrap(), "FAMILY.POINT");
    assert_eq!(structure.attributes().await.unwrap(), family_elements());
    assert_eq!(
        state
            .struct_type_names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["FAMILY.POINT".to_owned()]
    );
}

/// logical_proxy：canonical `Connection` trait 代理暴露元数据、有效性验证与中止。
///
/// 覆盖 Java: `getMetaData` / `isValid(int)` / `abort`。
#[tokio::test]
async fn canonical_connection_trait_drives_metadata_validity_and_abort() {
    let state = conn_state();
    let mut connection: Box<dyn Connection> = Box::new(StubConnection::new(&state));

    // getMetaData：live 元数据对象真实回答数据库产品名。
    let mut metadata = connection.database_meta_data().await.unwrap();
    assert_eq!(
        metadata
            .metadata_string(DatabaseMetaDataRequest::new(
                DatabaseMetaDataOperation::GetDatabaseProductName,
                Vec::new(),
            ))
            .await
            .unwrap(),
        Some("connection-family-layer".to_owned())
    );

    // isValid(int)：打开且超时合法时返回 true。
    assert!(connection.is_valid(1).await.unwrap());

    // abort：中止后连接判为关闭，isValid 随之返回 false。
    connection.abort().await.unwrap();
    assert!(connection.is_closed().unwrap());
    assert!(!connection.is_valid(1).await.unwrap());
}

/// adapter：`DruidPooledConnection` 在具体池化后端上覆写并透传语句工厂全部重载。
///
/// 与 canonical 侧同一组 Java 方法：断言池化层把选项与生成键请求透传到同一份 stub 状态。
#[tokio::test]
async fn pooled_connection_adapter_drives_statement_and_callable_factories() {
    let state = conn_state();
    let (_pool, mut pooled) = pooled_connection(&state).await;

    // createStatement(int,int)：池化层创建语句成功，选项真实透传到后端。
    pooled
        .create_statement(type_concurrency_options())
        .await
        .unwrap();
    assert_eq!(
        state
            .created_statements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![type_concurrency_options()]
    );

    // prepareStatement(String) / (String,int,int) / (String,int,int,int)。
    pooled
        .prepare_statement("SELECT 1", default_options())
        .await
        .unwrap();
    pooled
        .prepare_statement("SELECT 2", type_concurrency_options())
        .await
        .unwrap();
    pooled
        .prepare_statement("SELECT 3", full_options())
        .await
        .unwrap();

    // prepareStatement(String,int) / (String,int[]) / (String,String[])。
    pooled
        .prepare_statement_with_generated_keys(
            "INSERT 4",
            default_options(),
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .unwrap();
    pooled
        .prepare_statement_with_generated_keys(
            "INSERT 5",
            default_options(),
            GeneratedKeys::ColumnIndexes(vec![ColumnIndex::new(1).expect("1-based column")]),
        )
        .await
        .unwrap();
    pooled
        .prepare_statement_with_generated_keys(
            "INSERT 6",
            default_options(),
            GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
        )
        .await
        .unwrap();
    assert_eq!(
        state
            .generated_key_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        // 池化 prepareStatement(String)/(int,int)/(int,int,int) 统一经
        // prepare_statement_with_generated_keys 入口，生成键请求身份为 none。
        vec![
            ("SELECT 1".to_owned(), "none"),
            ("SELECT 2".to_owned(), "none"),
            ("SELECT 3".to_owned(), "none"),
            ("INSERT 4".to_owned(), "return_generated_keys"),
            ("INSERT 5".to_owned(), "column_indexes"),
            ("INSERT 6".to_owned(), "column_names"),
        ]
    );

    // prepareCall(String) / (String,int,int) / (String,int,int,int)。
    pooled
        .prepare_call("{call family_a()}", default_options())
        .await
        .unwrap();
    pooled
        .prepare_call("{call family_b(?)}", type_concurrency_options())
        .await
        .unwrap();
    pooled
        .prepare_call("{call family_c(?, ?)}", full_options())
        .await
        .unwrap();
    let calls = state
        .callable_requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].1, full_options());
}

/// adapter：池化连接透传 holdability 与 client-info 面。
///
/// 覆盖 Java: `setHoldability` / `setClientInfo(String,String)` / `getClientInfo(String)` /
/// `getClientInfo()` / `setClientInfo(Properties)`。
#[tokio::test]
async fn pooled_connection_adapter_drives_holdability_and_client_info() {
    let state = conn_state();
    let (_pool, mut pooled) = pooled_connection(&state).await;

    // setHoldability(HoldOverCommit)：池化层写入成功并真实落到后端状态。
    pooled
        .set_holdability(ResultSetHoldability::HoldOverCommit)
        .await
        .unwrap();
    assert_eq!(
        state
            .holdability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        ResultSetHoldability::HoldOverCommit
    );

    // setClientInfo(String,String) 后 getClientInfo(String) 可读回。
    pooled
        .set_client_info("app.name", Some("conn-family"))
        .await
        .unwrap();
    assert_eq!(
        pooled.client_info("app.name").unwrap(),
        Some("conn-family".to_owned())
    );

    // getClientInfo()：返回当前真实快照。
    let snapshot = pooled.client_info_properties().await.unwrap();
    assert_eq!(
        snapshot.get("app.name").map(String::as_str),
        Some("conn-family")
    );

    // setClientInfo(Properties)：整组替换语义真实生效（旧属性被清除）。
    let mut replacement = HashMap::new();
    replacement.insert("feature.flag".to_owned(), "on".to_owned());
    pooled
        .set_client_info_properties(Some(&replacement))
        .await
        .unwrap();
    let replaced = pooled.client_info_properties().await.unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced.get("feature.flag").map(String::as_str), Some("on"));
    assert_eq!(pooled.client_info("app.name").unwrap(), None);
}

/// adapter：池化连接透传 native SQL、类型映射与网络超时面。
#[tokio::test]
async fn pooled_connection_adapter_drives_sql_type_map_and_network_surface() {
    let state = conn_state();
    let (_pool, mut pooled) = pooled_connection(&state).await;

    // nativeSQL：池化层透传原文并返回 identity。
    assert_eq!(pooled.native_sql("SELECT ?").await.unwrap(), "SELECT ?");
    assert_eq!(
        state
            .native_sqls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["SELECT ?".to_owned()]
    );

    // setTypeMap / getTypeMap：写入后回读同一映射。
    assert_eq!(pooled.type_map().unwrap(), None);
    let mut mappings = HashMap::new();
    mappings.insert(
        "family.Point".to_owned(),
        RdbcTargetType::Custom("family.Point".to_owned()),
    );
    let type_map = RdbcTypeMap::from_mappings(mappings);
    pooled.set_type_map(type_map.clone()).await.unwrap();
    assert_eq!(pooled.type_map().unwrap(), Some(type_map));

    // setNetworkTimeout / getNetworkTimeout。
    assert_eq!(pooled.network_timeout().unwrap(), Duration::ZERO);
    pooled
        .set_network_timeout(Duration::from_millis(250))
        .await
        .unwrap();
    assert_eq!(
        pooled.network_timeout().unwrap(),
        Duration::from_millis(250)
    );
}

/// adapter：池化连接的 Struct / SQLXML 资源工厂真实经注册与租约监管后可用。
#[tokio::test]
async fn pooled_connection_adapter_drives_struct_and_sqlxml_factories() {
    let state = conn_state();
    let (_pool, mut pooled) = pooled_connection(&state).await;

    // createStruct：池化层透传可空类型名与有序属性，返回原驱动对象。
    let mut structure = pooled
        .create_struct(
            Some("FAMILY.POINT"),
            Some(vec![
                RdbcObject::Scalar(Value::Int(1)),
                RdbcObject::Scalar(Value::Int(2)),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(structure.sql_type_name().await.unwrap(), "FAMILY.POINT");
    assert_eq!(structure.attributes().await.unwrap(), family_elements());
    assert_eq!(
        state
            .struct_type_names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["FAMILY.POINT".to_owned()]
    );

    // createSQLXML：池化层创建受租约监管的 SQLXML，写入回读真实生效。
    let mut sql_xml = pooled.create_sql_xml().await.unwrap();
    sql_xml
        .set_string(&RdbcString::from("<family/>"))
        .await
        .unwrap();
    assert_eq!(
        sql_xml.string().await.unwrap(),
        RdbcString::from("<family/>")
    );
}

/// adapter：池化连接的语句选项工厂与有效性验证。
///
/// 覆盖 Java: `createStatement(int,int,int)` / `isValid(int)`。
#[tokio::test]
async fn pooled_connection_adapter_drives_statement_options_and_validity() {
    let state = conn_state();
    let (_pool, mut pooled) = pooled_connection(&state).await;

    // createStatement(int,int,int)：三参重载身份（含 holdability）真实透传。
    pooled.create_statement(full_options()).await.unwrap();
    assert_eq!(
        state
            .created_statements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![full_options()]
    );

    // isValid(int)：未关闭且超时合法时返回 true。
    assert!(pooled.is_valid(1).await.unwrap());
}

/// adapter：池化连接的 canonical Wrapper 身份真实可判定与解包。
///
/// 覆盖 Java: `isWrapperFor(Class)` / `unwrap(Class)`（对应 java.sql.Wrapper）。
#[tokio::test]
async fn pooled_connection_adapter_drives_wrapper_identity() {
    let state = conn_state();
    let (_pool, pooled) = pooled_connection(&state).await;

    // isWrapperFor(dyn Connection)：池化连接就是 canonical Connection。
    assert!(pooled
        .is_wrapper_for(Some(TypeId::of::<dyn Connection>()))
        .unwrap());
    // isWrapperFor(dyn Wrapper)：任何 Wrapper 实现都回答 true。
    assert!(pooled
        .is_wrapper_for(Some(TypeId::of::<dyn Wrapper>()))
        .unwrap());
    // isWrapperFor(dyn Statement)：非连接目标回答 false。
    assert!(!pooled
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());

    // unwrap(dyn Connection)：返回 canonical Connection 视图。
    let unwrapped = pooled.unwrap(Some(TypeId::of::<dyn Connection>())).unwrap();
    assert!(matches!(unwrapped, StandardUnwrapped::Connection(_)));

    // unwrap(dyn Statement)：不支持的目标返回精确的 0A000 feature-not-supported。
    let error = pooled
        .unwrap(Some(TypeId::of::<dyn Statement>()))
        .unwrap_err();
    match error {
        RdbcError::SqlException(exception) => {
            assert_eq!(exception.sql_state(), Some("0A000"));
        }
        other => panic!("expected feature-not-supported SqlException, got {other:?}"),
    }

    // unwrap(null)：空目标为参数错误。
    assert!(matches!(
        pooled.unwrap(None).unwrap_err(),
        RdbcError::InvalidArgument(_)
    ));
}
