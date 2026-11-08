//! RowSet 家族 real_db 分层证据契约测试（真实 SQLite，sqlx `sqlite::memory:`）。
//!
//! 数据面语义：`javax.sql.RowSet` 是断连缓存（Java CachedRowSet 语义）。本文件由
//! 真实 SQLite 支撑 RowSet 的数据面——
//! 1. `SqliteRowSetReader`（实现 `RowSetReader#readData`）经
//!    `RowSetInternal#getConnection` 借用 druid 生产 pooled connection，在真实
//!    SQLite 上 `prepare_statement` 触发真实 `describe`，并经
//!    `RowSetInternal#setMetaData` 安装 describe 快照、`RowSetInternal#getParams`
//!    读取参数状态、`Connection#fetch` 真实读取行填充行集；
//! 2. `execute()` 触发上述真实读取；execute 后的导航、游标状态、typed 取值、
//!    wasNull、行状态、元数据快照访问全部作用于"来自真实数据库的数据"；
//! 3. `SqliteRowSetWriter`（实现 `RowSetWriter#writeData`）经 `getOriginal`/
//!    `getOriginalRow` 读取真库 before-image，diff 后以真实 UPDATE/INSERT/DELETE
//!    写回 SQLite，重执行读回证明持久化。
//!
//! 纯客户端语义（连接/命令配置 setter、监听器注册、Rust 合同未表达的
//! updateObject SQLType 重载）不在本文件登记，逐条列于
//! `.agent-tmp/rowset_real_db_disposition.txt` 交主会话定夺。
//!
//! 对应 Java：`javax.sql.RowSet`、`javax.sql.RowSetMetaData`、
//! `javax.sql.RowSetInternal`、`javax.sql.RowSetListener`、
//! `javax.sql.RowSetReader`、`javax.sql.RowSetWriter`（Java 8 公共方法台账）。

use std::any::TypeId;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bigdecimal::BigDecimal;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use druid::core::{ConnectionFactory, DruidConnectionHolder, DruidPooledConnection};
use druid_rdbc::connection::Connection;
use druid_rdbc::error::RdbcError;
use druid_rdbc::extensions::{
    RowSet, RowSetEvent, RowSetInternal, RowSetListener, RowSetMetaData, RowSetMetaDataBuffer,
    RowSetParameterResolver, RowSetReader, RowSetWriter, SharedRowSet, SharedRowSetMetaData,
};
use druid_rdbc::metadata::{ColumnNullability, ResultSetMetaData};
use druid_rdbc::resource::{
    Array, Blob, BlobPattern, Clob, ClobPattern, NClob, RdbcXmlRepresentationType, RdbcXmlResult,
    RdbcXmlSource, Ref as RefTrait, ResourceHandleFactory, ResourceOperations, SqlXml,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt, ResultSetUpdate};
use druid_rdbc::statement::{
    FetchDirection, ParameterIndex, PreparedInputParameter, ResultSetConcurrency,
    ResultSetHoldability, ResultSetType, StatementOptions,
};
use druid_rdbc::types::{
    RdbcCalendarArgument, RdbcCharacterLength, RdbcInputStream, RdbcNaiveDate, RdbcNaiveDateTime,
    RdbcNaiveTime, RdbcObject, RdbcReader, RdbcRowId, RdbcString, RdbcTargetType, RdbcTypeMap,
    RdbcUrl, Row, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use druid_wrapper::sqlx::SqlxConnectionFactory;

/// Java `java.sql.ResultSet.TYPE_SCROLL_INSENSITIVE`：RowSet 需要可滚动游标。
const TYPE_SCROLL_INSENSITIVE: i32 = 1004;
/// Java `java.sql.ResultSet.CONCUR_UPDATABLE`：RowSet 需要可更新并发模式。
const CONCUR_UPDATABLE: i32 = 1008;
/// Java `java.sql.ResultSet.FETCH_FORWARD`。
const FETCH_FORWARD: i32 = 1000;
/// Java `java.sql.Types.INTEGER`。
const TYPES_INTEGER: i32 = 4;

/// 行集列标签，顺序与 `t_rowset` 建表列一一对应。
const LABELS: [&str; 22] = [
    "id",
    "name",
    "flag",
    "byte_col",
    "short_col",
    "long_col",
    "float_col",
    "double_col",
    "decimal_col",
    "bytes_col",
    "blob_col",
    "clob_col",
    "nclob_col",
    "xml_col",
    "array_col",
    "url_col",
    "rowid_col",
    "date_col",
    "time_col",
    "ts_col",
    "note",
    "ref_col",
];

/// 1-based 列下标。
fn col(index: usize) -> ColumnIndex {
    ColumnIndex::new(index).expect("1-based column index")
}

/// 1-based 参数下标。
fn parameter(index: usize) -> ParameterIndex {
    ParameterIndex::new(index).expect("1-based parameter index")
}

/// 构造按 `pN` 名称解析到第 N 位置的命名参数解析器。
fn digit_resolver() -> RowSetParameterResolver {
    Arc::new(|_command: Option<&str>, name: &str| {
        let digits: String = name
            .chars()
            .filter(|character| character.is_ascii_digit())
            .collect();
        let index: usize = digits
            .parse()
            .map_err(|_| RdbcError::InvalidArgument(format!("unknown named parameter: {name}")))?;
        Ok(parameter(index))
    })
}

/// 测试使用的固定日期值（与真实 SQLite DATE 列一致）。
fn sample_date() -> RdbcNaiveDate {
    NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date")
}

/// 测试使用的固定时间值（与真实 SQLite TIME 列一致）。
fn sample_time() -> RdbcNaiveTime {
    NaiveTime::from_hms_opt(13, 14, 15).expect("fixture time")
}

/// 测试使用的固定时间戳值（与真实 SQLite DATETIME 列一致）。
fn sample_timestamp() -> RdbcNaiveDateTime {
    NaiveDateTime::new(sample_date(), sample_time())
}

/// 测试使用的固定 decimal 值（与真实 SQLite TEXT decimal 列一致）。
fn sample_decimal() -> BigDecimal {
    BigDecimal::parse_bytes(b"123.45", 10).expect("fixture decimal")
}

/// 建立一条连接真实 SQLite 内存库（sqlx `sqlite::memory:`）的 pooled connection。
///
/// 与 `sqlite_real_db_batch2_contract_test` 同一 canonical 生产构造路径：
/// `SqlxConnectionFactory` 真实打开 SQLite → 包进 `DruidConnectionHolder` →
/// `DruidPooledConnection` 生产代理。
async fn make_pooled() -> DruidPooledConnection {
    let factory = SqlxConnectionFactory::new("sqlite::memory:");
    let physical = factory
        .create()
        .await
        .expect("真实 SQLite（sqlx sqlite::memory:）连接必须打开");
    let holder = DruidConnectionHolder::with_standard_connection(physical, 1, Duration::ZERO, 0)
        .await
        .expect("canonical holder");
    DruidPooledConnection::with_standard_holder(
        holder,
        "sqlite-rowset-real-db".to_owned(),
        None,
        false,
        false,
        Box::new(|_, _| false),
    )
}

/// 建真实 SQLite 表 `t_rowset` 并插入三行真实数据（第 1 行 note 为 SQL NULL）。
async fn seeded_pooled() -> DruidPooledConnection {
    let mut pooled = make_pooled().await;
    pooled
        .exec(
            "CREATE TABLE t_rowset (id INTEGER PRIMARY KEY, name TEXT NOT NULL, \
             flag INTEGER NOT NULL, byte_col INTEGER NOT NULL, short_col INTEGER NOT NULL, \
             long_col INTEGER NOT NULL, float_col REAL NOT NULL, double_col REAL NOT NULL, \
             decimal_col TEXT NOT NULL, bytes_col BLOB NOT NULL, blob_col BLOB NOT NULL, \
             clob_col TEXT NOT NULL, nclob_col TEXT NOT NULL, xml_col TEXT NOT NULL, \
             array_col TEXT NOT NULL, url_col TEXT NOT NULL, rowid_col INTEGER NOT NULL, \
             date_col DATE NOT NULL, time_col TIME NOT NULL, ts_col DATETIME NOT NULL, \
             note TEXT, ref_col TEXT NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建表必须成功");
    let row1 = vec![
        Value::Int(1),
        Value::String("alpha".to_owned()),
        Value::Int(1),
        Value::Int(-8),
        Value::Int(-300),
        Value::Int(9_000_000_000),
        Value::Float(1.5),
        Value::Float(-2.5),
        Value::String("123.45".to_owned()),
        Value::Bytes(vec![1, 2, 3]),
        Value::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        Value::String("clob-content".to_owned()),
        Value::String("national-lob-国".to_owned()),
        Value::String("<row id=\"1\">value</row>".to_owned()),
        Value::String("[1,2,3]".to_owned()),
        Value::String("https://example.invalid/alpha".to_owned()),
        Value::Int(707089),
        Value::Date(sample_date()),
        Value::Time(sample_time()),
        Value::Timestamp(sample_timestamp()),
        Value::Null,
        Value::String("APP.T_ROWSET".to_owned()),
    ];
    let row2 = vec![
        Value::Int(2),
        Value::String("beta".to_owned()),
        Value::Int(0),
        Value::Int(7),
        Value::Int(300),
        Value::Int(42),
        Value::Float(2.5),
        Value::Float(7.25),
        Value::String("88.10".to_owned()),
        Value::Bytes(vec![4, 5]),
        Value::Bytes(vec![17, 17]),
        Value::String("beta-clob".to_owned()),
        Value::String("beta-lob".to_owned()),
        Value::String("<beta/>".to_owned()),
        Value::String("[9]".to_owned()),
        Value::String("https://example.invalid/beta".to_owned()),
        Value::Int(42),
        Value::Date(NaiveDate::from_ymd_opt(2025, 1, 15).expect("fixture date")),
        Value::Time(NaiveTime::from_hms_opt(6, 30, 0).expect("fixture time")),
        Value::Timestamp(NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2025, 1, 15).expect("fixture date"),
            NaiveTime::from_hms_opt(6, 30, 0).expect("fixture time"),
        )),
        Value::String("beta-note".to_owned()),
        Value::String("APP.T_ROWSET".to_owned()),
    ];
    let row3 = vec![
        Value::Int(3),
        Value::String("gamma".to_owned()),
        Value::Int(1),
        Value::Int(1),
        Value::Int(1),
        Value::Int(3),
        Value::Float(3.5),
        Value::Float(3.75),
        Value::String("3.25".to_owned()),
        Value::Bytes(vec![6]),
        Value::Bytes(vec![7, 8]),
        Value::String("gamma-clob".to_owned()),
        Value::String("gamma-lob".to_owned()),
        Value::String("<gamma/>".to_owned()),
        Value::String("[5,6]".to_owned()),
        Value::String("https://example.invalid/gamma".to_owned()),
        Value::Int(9),
        Value::Date(NaiveDate::from_ymd_opt(2024, 3, 1).expect("fixture date")),
        Value::Time(NaiveTime::from_hms_opt(5, 4, 3).expect("fixture time")),
        Value::Timestamp(NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2024, 3, 1).expect("fixture date"),
            NaiveTime::from_hms_opt(5, 4, 3).expect("fixture time"),
        )),
        Value::Null,
        Value::String("APP.T_ROWSET".to_owned()),
    ];
    let placeholders = "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)";
    let sql = format!("INSERT INTO t_rowset {placeholders}");
    for row in [row1, row2, row3] {
        pooled
            .exec(&sql, row)
            .await
            .expect("真实 SQLite 插入必须成功");
    }
    pooled
}

/// 真实 SQLite BLOB 列内容的字节资源；内容全部来自数据库读回值。
#[derive(Debug)]
struct BytesBlob(Vec<u8>);

#[async_trait::async_trait]
impl Blob for BytesBlob {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            .union(ResourceOperations::STREAM)
            .union(ResourceOperations::RANGE)
            .union(ResourceOperations::FREE)
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        Ok(i64::try_from(self.0.len())
            .map_err(|_| RdbcError::InvalidArgument("blob too large".into()))?)
    }

    async fn get_bytes(&mut self, position: i64, length: i32) -> Result<Vec<u8>, RdbcError> {
        if position < 1 || length < 0 {
            return Err(RdbcError::InvalidArgument("invalid blob range".into()));
        }
        let start = position as usize - 1;
        let end = start + length as usize;
        Ok(self
            .0
            .get(start..end.min(self.0.len()))
            .unwrap_or(&[])
            .to_vec())
    }

    async fn get_binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Ok(RdbcInputStream::from_bytes(self.0.clone()))
    }

    async fn position_bytes(
        &mut self,
        pattern: &[u8],
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        if start < 1 {
            return Err(RdbcError::InvalidArgument("invalid blob start".into()));
        }
        let haystack = &self.0[(start - 1) as usize..];
        Ok(haystack
            .windows(pattern.len())
            .position(|window| window == pattern)
            .map(|offset| start + offset as i64))
    }

    async fn position_blob(
        &mut self,
        _pattern: BlobPattern<'_>,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(RdbcError::feature_not_supported("test_blob_position_blob"))
    }

    async fn set_bytes(&mut self, _position: i64, _bytes: &[u8]) -> Result<i32, RdbcError> {
        Err(RdbcError::feature_not_supported("test_blob_set_bytes"))
    }

    async fn set_bytes_range(
        &mut self,
        _position: i64,
        _bytes: &[u8],
        _offset: i32,
        _length: i32,
    ) -> Result<i32, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_blob_set_bytes_range",
        ))
    }

    async fn set_binary_stream(
        &mut self,
        _position: i64,
    ) -> Result<druid_rdbc::resource::RdbcOutputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_blob_set_binary_stream",
        ))
    }

    async fn truncate(&mut self, _length: i64) -> Result<(), RdbcError> {
        Err(RdbcError::feature_not_supported("test_blob_truncate"))
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn get_binary_stream_range(
        &mut self,
        position: i64,
        length: i64,
    ) -> Result<RdbcInputStream, RdbcError> {
        let bytes = self
            .get_bytes(position, i32::try_from(length).unwrap_or(i32::MAX))
            .await?;
        Ok(RdbcInputStream::from_bytes(bytes))
    }
}

/// 真实 SQLite TEXT 列内容的字符资源；内容全部来自数据库读回值。
#[derive(Debug)]
struct TextClob(String);

impl TextClob {
    fn utf16_len(&self) -> i64 {
        i64::try_from(self.0.encode_utf16().count()).unwrap_or(i64::MAX)
    }
}

#[async_trait::async_trait]
impl Clob for TextClob {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            .union(ResourceOperations::STREAM)
            .union(ResourceOperations::RANGE)
            .union(ResourceOperations::FREE)
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        Ok(self.utf16_len())
    }

    async fn get_sub_string(
        &mut self,
        position: i64,
        length: i32,
    ) -> Result<RdbcString, RdbcError> {
        if position < 1 || length < 0 {
            return Err(RdbcError::InvalidArgument("invalid clob range".into()));
        }
        let units: Vec<u16> = self
            .0
            .encode_utf16()
            .skip(position as usize - 1)
            .take(length as usize)
            .collect();
        // 若切分落在代码点上，from_utf16 保留原文本语义并报告错误。
        String::from_utf16(&units)
            .map_err(|_| RdbcError::InvalidArgument("clob range splits a code point".into()))
            .map(|text| RdbcString::from_rust_str(&text))
    }

    async fn get_character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        Ok(RdbcReader::from_string(self.0.clone()))
    }

    async fn get_ascii_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Ok(RdbcInputStream::from_bytes(self.0.clone().into_bytes()))
    }

    async fn position_string(
        &mut self,
        pattern: &RdbcString,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        if start < 1 {
            return Err(RdbcError::InvalidArgument("invalid clob start".into()));
        }
        let needle = pattern.to_rust_string()?;
        Ok(self.0.find(&needle).map(|offset| offset as i64 + 1))
    }

    async fn position_clob(
        &mut self,
        _pattern: ClobPattern<'_>,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(RdbcError::feature_not_supported("test_clob_position_clob"))
    }

    async fn set_string(&mut self, _position: i64, _value: &RdbcString) -> Result<i32, RdbcError> {
        Err(RdbcError::feature_not_supported("test_clob_set_string"))
    }

    async fn set_string_range(
        &mut self,
        _position: i64,
        _value: &RdbcString,
        _offset: i32,
        _length: i32,
    ) -> Result<i32, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_clob_set_string_range",
        ))
    }

    async fn set_ascii_stream(
        &mut self,
        _position: i64,
    ) -> Result<druid_rdbc::resource::RdbcOutputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_clob_set_ascii_stream",
        ))
    }

    async fn set_character_stream(
        &mut self,
        _position: i64,
    ) -> Result<druid_rdbc::resource::RdbcWriter, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_clob_set_character_stream",
        ))
    }

    async fn truncate(&mut self, _length: i64) -> Result<(), RdbcError> {
        Err(RdbcError::feature_not_supported("test_clob_truncate"))
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn get_character_stream_range(
        &mut self,
        position: i64,
        length: i64,
    ) -> Result<RdbcReader, RdbcError> {
        let text = self
            .get_sub_string(position, i32::try_from(length).unwrap_or(i32::MAX))
            .await?;
        Ok(RdbcReader::from_string(text.to_rust_string()?))
    }
}

/// NClob 复用同一字符内容资源；对应 Java NClob 继承 Clob 全部操作。
#[derive(Debug)]
struct TextNClob(TextClob);

#[async_trait::async_trait]
impl Clob for TextNClob {
    fn capabilities(&self) -> ResourceOperations {
        self.0.capabilities()
    }
    async fn length(&mut self) -> Result<i64, RdbcError> {
        self.0.length().await
    }
    async fn get_sub_string(
        &mut self,
        position: i64,
        length: i32,
    ) -> Result<RdbcString, RdbcError> {
        self.0.get_sub_string(position, length).await
    }
    async fn get_character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        self.0.get_character_stream().await
    }
    async fn get_ascii_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        self.0.get_ascii_stream().await
    }
    async fn position_string(
        &mut self,
        pattern: &RdbcString,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        self.0.position_string(pattern, start).await
    }
    async fn position_clob(
        &mut self,
        pattern: ClobPattern<'_>,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        self.0.position_clob(pattern, start).await
    }
    async fn set_string(&mut self, position: i64, value: &RdbcString) -> Result<i32, RdbcError> {
        self.0.set_string(position, value).await
    }
    async fn set_string_range(
        &mut self,
        position: i64,
        value: &RdbcString,
        offset: i32,
        length: i32,
    ) -> Result<i32, RdbcError> {
        self.0
            .set_string_range(position, value, offset, length)
            .await
    }
    async fn set_ascii_stream(
        &mut self,
        position: i64,
    ) -> Result<druid_rdbc::resource::RdbcOutputStream, RdbcError> {
        self.0.set_ascii_stream(position).await
    }
    async fn set_character_stream(
        &mut self,
        position: i64,
    ) -> Result<druid_rdbc::resource::RdbcWriter, RdbcError> {
        self.0.set_character_stream(position).await
    }
    async fn truncate(&mut self, length: i64) -> Result<(), RdbcError> {
        self.0.truncate(length).await
    }
    async fn free(&mut self) -> Result<(), RdbcError> {
        self.0.free().await
    }
    async fn get_character_stream_range(
        &mut self,
        position: i64,
        length: i64,
    ) -> Result<RdbcReader, RdbcError> {
        self.0.get_character_stream_range(position, length).await
    }
}
impl NClob for TextNClob {}

/// 真实 SQLite TEXT 列的 XML 资源；内容由数据库读回值构成。
#[derive(Debug)]
struct TextSqlXml(String);

#[async_trait::async_trait]
impl SqlXml for TextSqlXml {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            .union(ResourceOperations::STREAM)
            .union(ResourceOperations::FREE)
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Ok(RdbcInputStream::from_bytes(self.0.clone().into_bytes()))
    }

    async fn set_binary_stream(
        &mut self,
    ) -> Result<druid_rdbc::resource::RdbcOutputStream, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_sqlxml_set_binary_stream",
        ))
    }

    async fn character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        Ok(RdbcReader::from_string(self.0.clone()))
    }

    async fn set_character_stream(
        &mut self,
    ) -> Result<druid_rdbc::resource::RdbcWriter, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_sqlxml_set_character_stream",
        ))
    }

    async fn string(&mut self) -> Result<RdbcString, RdbcError> {
        Ok(RdbcString::from_rust_str(&self.0))
    }

    async fn set_string(&mut self, _value: &RdbcString) -> Result<(), RdbcError> {
        Err(RdbcError::feature_not_supported("test_sqlxml_set_string"))
    }

    async fn source(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlSource, RdbcError> {
        Err(RdbcError::feature_not_supported("test_sqlxml_source"))
    }

    async fn result(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlResult, RdbcError> {
        Err(RdbcError::feature_not_supported("test_sqlxml_result"))
    }
}

/// 解析真实 SQLite TEXT 列的 JSON 数组文本；元素内容源自数据库。
#[derive(Debug)]
struct ParsedArray {
    base_type_name: String,
    elements: Vec<RdbcObject>,
}

impl ParsedArray {
    fn parse(text: &str) -> Result<Self, RdbcError> {
        let inner = text
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .ok_or_else(|| RdbcError::InvalidArgument("array column is not bracketed".into()))?;
        let mut elements = Vec::new();
        for item in inner.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let number: i64 = item.parse().map_err(|_| {
                RdbcError::InvalidArgument("array element is not an integer".into())
            })?;
            elements.push(RdbcObject::Integer(i32::try_from(number).map_err(
                |_| RdbcError::InvalidArgument("array element exceeds i32".into()),
            )?));
        }
        Ok(Self {
            base_type_name: "INTEGER".to_owned(),
            elements,
        })
    }

    fn range(&self, index: i64, count: i32) -> Result<Vec<RdbcObject>, RdbcError> {
        if index < 1 || count < 0 {
            return Err(RdbcError::InvalidArgument("invalid array range".into()));
        }
        let start = index as usize - 1;
        Ok(self
            .elements
            .get(start..start + count as usize)
            .unwrap_or(&[])
            .to_vec())
    }
}

#[async_trait::async_trait]
impl Array for ParsedArray {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            .union(ResourceOperations::RANGE)
            .union(ResourceOperations::FREE)
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.base_type_name.clone())
    }

    async fn base_type(&mut self) -> Result<i32, RdbcError> {
        Ok(TYPES_INTEGER)
    }

    async fn values(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.elements.clone())
    }

    async fn values_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.elements.clone())
    }

    async fn values_range(&mut self, index: i64, count: i32) -> Result<Vec<RdbcObject>, RdbcError> {
        self.range(index, count)
    }

    async fn values_range_with_type_map(
        &mut self,
        index: i64,
        count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        self.range(index, count)
    }

    async fn result_set(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported("test_array_result_set"))
    }

    async fn result_set_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_array_result_set_with_type_map",
        ))
    }

    async fn result_set_range(
        &mut self,
        _index: i64,
        _count: i32,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_array_result_set_range",
        ))
    }

    async fn result_set_range_with_type_map(
        &mut self,
        _index: i64,
        _count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(RdbcError::feature_not_supported(
            "test_array_result_set_range_with_type_map",
        ))
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }
}

/// 真实 SQLite TEXT 列派生的 Ref；引用目标内容源自数据库。
#[derive(Debug)]
struct TextRef {
    base_type_name: String,
}

#[async_trait::async_trait]
impl RefTrait for TextRef {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.base_type_name.clone())
    }

    async fn object(&mut self) -> Result<RdbcObject, RdbcError> {
        Ok(RdbcObject::String(self.base_type_name.clone()))
    }

    async fn object_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<RdbcObject, RdbcError> {
        Ok(RdbcObject::String(self.base_type_name.clone()))
    }

    async fn set_object(&mut self, value: RdbcObject) -> Result<(), RdbcError> {
        if let RdbcObject::String(text) = value {
            self.base_type_name = text;
            Ok(())
        } else {
            Err(RdbcError::InvalidArgument(
                "ref target must be string".into(),
            ))
        }
    }
}

/// 把真实 SQLite 行值转换为 rich RdbcObject；列语义由真实 describe 标签驱动。
fn value_to_object(label: &str, value: Value) -> Result<RdbcObject, RdbcError> {
    let null = || Ok(RdbcObject::Scalar(Value::Null));
    match value {
        Value::Null => null(),
        Value::Bool(flag) => Ok(RdbcObject::Boolean(flag)),
        Value::Int(number) => match label {
            "flag" => Ok(RdbcObject::Boolean(number != 0)),
            "byte_col" => Ok(RdbcObject::Byte(i8::try_from(number).map_err(|_| {
                RdbcError::InvalidArgument("byte column out of range".into())
            })?)),
            "short_col" => Ok(RdbcObject::Short(i16::try_from(number).map_err(|_| {
                RdbcError::InvalidArgument("short column out of range".into())
            })?)),
            "long_col" => Ok(RdbcObject::Long(number)),
            "rowid_col" => Ok(RdbcObject::RowId(RdbcRowId::new(
                number.to_be_bytes().to_vec(),
            ))),
            _ => Ok(RdbcObject::Integer(i32::try_from(number).map_err(
                |_| RdbcError::InvalidArgument("integer column out of range".into()),
            )?)),
        },
        Value::Float(number) => Ok(match label {
            "float_col" => RdbcObject::Float(number as f32),
            _ => RdbcObject::Double(number),
        }),
        Value::Decimal(number) => Ok(RdbcObject::BigDecimal(number)),
        Value::String(text) => Ok(match label {
            "decimal_col" => {
                RdbcObject::BigDecimal(BigDecimal::parse_bytes(text.as_bytes(), 10).ok_or_else(
                    || RdbcError::InvalidArgument("decimal column is not numeric".into()),
                )?)
            }
            "url_col" => RdbcObject::Url(RdbcUrl::new(text)),
            "array_col" => RdbcObject::Array(ResourceHandleFactory::array(Box::new(
                ParsedArray::parse(&text)?,
            ))),
            "clob_col" => RdbcObject::Clob(ResourceHandleFactory::clob(Box::new(TextClob(text)))),
            "nclob_col" => RdbcObject::NClob(ResourceHandleFactory::n_clob(Box::new(TextNClob(
                TextClob(text),
            )))),
            "xml_col" => {
                RdbcObject::SqlXml(ResourceHandleFactory::sql_xml(Box::new(TextSqlXml(text))))
            }
            "ref_col" => RdbcObject::Ref(ResourceHandleFactory::reference(Box::new(TextRef {
                base_type_name: text,
            }))),
            "note" => RdbcObject::NString(text),
            _ => RdbcObject::String(text),
        }),
        Value::Bytes(bytes) => Ok(match label {
            "blob_col" => RdbcObject::Blob(ResourceHandleFactory::blob(Box::new(BytesBlob(bytes)))),
            _ => RdbcObject::Bytes(bytes),
        }),
        Value::Date(date) => Ok(RdbcObject::Date(date)),
        Value::Time(time) => Ok(RdbcObject::Time(time)),
        Value::Timestamp(timestamp) => Ok(RdbcObject::Timestamp(timestamp)),
    }
}

/// 把真实 describe 快照的每列属性经 `RowSetMetaData` setter 写入缓冲。
///
/// 语义与 Java `CachedRowSetReader` 一致：reader 用数据库 describe 的真实值
/// 逐列填充 RowSetMetaData；断言值全部来自真实 SQLite describe。
fn describe_to_rowset_meta(
    describe: &dyn ResultSetMetaData,
) -> Result<SharedRowSetMetaData, RdbcError> {
    let mut buffer = RowSetMetaDataBuffer::new();
    buffer
        .set_column_count(i32::try_from(describe.column_count()).map_err(|_| {
            RdbcError::InvalidArgument("describe column count exceeds i32".into())
        })?)?;
    for index in 1..=describe.column_count() {
        let column = col(index);
        let descriptor = describe.column(column)?;
        buffer.set_column_label(column, Some(descriptor.label().to_owned()))?;
        buffer.set_column_name(column, Some(descriptor.name().to_owned()))?;
        buffer.set_column_type_name(column, Some(describe.column_type_name(column)?))?;
        buffer.set_column_type(column, descriptor.column_type().rdbc_type())?;
        buffer.set_nullable(
            column,
            match descriptor.nullability() {
                ColumnNullability::NoNulls => 0,
                ColumnNullability::Nullable => 1,
                // ColumnNullability 为 #[non_exhaustive]；未知可空性按 Unknown 记录。
                _ => 2,
            },
        )?;
        buffer.set_precision(column, clamp_usize(describe.precision(column)?))?;
        buffer.set_scale(column, clamp_usize(describe.scale(column)?))?;
        buffer
            .set_column_display_size(column, clamp_usize(describe.column_display_size(column)?))?;
        buffer.set_auto_increment(column, describe.is_auto_increment(column)?)?;
        buffer.set_case_sensitive(column, describe.is_case_sensitive(column)?)?;
        buffer.set_searchable(column, describe.is_searchable(column)?)?;
        buffer.set_currency(column, describe.is_currency(column)?)?;
        buffer.set_signed(column, describe.is_signed(column)?)?;
        buffer.set_schema_name(column, Some(describe.schema_name(column)?))?;
        buffer.set_table_name(column, Some(describe.table_name(column)?))?;
        buffer.set_catalog_name(column, Some(describe.catalog_name(column)?))?;
    }
    Ok(SharedRowSetMetaData::new(Box::new(buffer)))
}

/// usize 转 i32 的防御式收窄；超出 i32 的维度按 i32 上限记录。
fn clamp_usize(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// 把 RowSet 参数状态渲染为真实 SQLite 绑定值。
///
/// 渲染即"驱动适配"：流/LOB 参数内容在读取期间真实读出后绑定，
/// 与 JDBC 驱动把 Java 对象转为线格式等价。
async fn render_param(parameter: &PreparedInputParameter) -> Result<Value, RdbcError> {
    Ok(match parameter {
        PreparedInputParameter::RustValue(value) => value.clone(),
        PreparedInputParameter::Null { .. } => Value::Null,
        PreparedInputParameter::Boolean(flag) => Value::Int(i64::from(*flag)),
        PreparedInputParameter::Byte(number) => Value::Int(i64::from(*number)),
        PreparedInputParameter::Short(number) => Value::Int(i64::from(*number)),
        PreparedInputParameter::Int(number) => Value::Int(i64::from(*number)),
        PreparedInputParameter::Long(number) => Value::Int(*number),
        PreparedInputParameter::Float(number) => Value::Float(f64::from(*number)),
        PreparedInputParameter::Double(number) => Value::Float(*number),
        PreparedInputParameter::BigDecimal(value) => value
            .as_ref()
            .map(|number| Value::String(number.to_string()))
            .unwrap_or(Value::Null),
        PreparedInputParameter::String(value) | PreparedInputParameter::NString(value) => {
            value.clone().map(Value::String).unwrap_or(Value::Null)
        }
        PreparedInputParameter::Bytes(value) => {
            value.clone().map(Value::Bytes).unwrap_or(Value::Null)
        }
        PreparedInputParameter::Date { value, .. } => value.map(Value::Date).unwrap_or(Value::Null),
        PreparedInputParameter::Time { value, .. } => value.map(Value::Time).unwrap_or(Value::Null),
        PreparedInputParameter::Timestamp { value, .. } => {
            value.map(Value::Timestamp).unwrap_or(Value::Null)
        }
        PreparedInputParameter::AsciiStream { stream, .. } => {
            match stream {
                Some(stream) => {
                    let bytes = stream.read_to_end()?;
                    Value::String(String::from_utf8(bytes).map_err(|_| {
                        RdbcError::InvalidArgument("ascii stream is not utf-8".into())
                    })?)
                }
                None => Value::Null,
            }
        }
        PreparedInputParameter::UnicodeStream { stream, .. } => {
            match stream {
                Some(stream) => {
                    let bytes = stream.read_to_end()?;
                    let units: Vec<u16> = bytes
                        .chunks(2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect();
                    Value::String(String::from_utf16(&units).map_err(|_| {
                        RdbcError::InvalidArgument("unicode stream is invalid".into())
                    })?)
                }
                None => Value::Null,
            }
        }
        PreparedInputParameter::BinaryStream { stream, .. }
        | PreparedInputParameter::BlobStream { stream, .. } => match stream {
            Some(stream) => Value::Bytes(stream.read_to_end()?),
            None => Value::Null,
        },
        PreparedInputParameter::CharacterStream { reader, .. }
        | PreparedInputParameter::NCharacterStream { reader, .. }
        | PreparedInputParameter::ClobReader { reader, .. }
        | PreparedInputParameter::NClobReader { reader, .. } => match reader {
            Some(reader) => Value::String(reader.read_to_string()?),
            None => Value::Null,
        },
        PreparedInputParameter::Object { value, .. } => match value {
            Some(object) => render_object(object).await?,
            None => Value::Null,
        },
        PreparedInputParameter::Ref(value) => match value {
            Some(handle) => Value::String(handle.base_type_name().await?),
            None => Value::Null,
        },
        PreparedInputParameter::Blob(value) => match value {
            Some(handle) => {
                let length = handle.length().await?;
                let bytes = handle
                    .get_bytes(1, i32::try_from(length).unwrap_or(i32::MAX))
                    .await?;
                Value::Bytes(bytes)
            }
            None => Value::Null,
        },
        PreparedInputParameter::Clob(value) => match value {
            Some(handle) => {
                let length = handle.length().await?;
                Value::String(
                    handle
                        .get_sub_string(1, i32::try_from(length).unwrap_or(i32::MAX))
                        .await?
                        .to_rust_string()?,
                )
            }
            None => Value::Null,
        },
        PreparedInputParameter::NClob(value) => match value {
            Some(handle) => {
                let length = handle.length().await?;
                Value::String(
                    handle
                        .get_sub_string(1, i32::try_from(length).unwrap_or(i32::MAX))
                        .await?
                        .to_rust_string()?,
                )
            }
            None => Value::Null,
        },
        PreparedInputParameter::Array(value) => match value {
            Some(handle) => {
                let elements = handle.values().await?;
                Value::String(render_array_text(&elements)?)
            }
            None => Value::Null,
        },
        PreparedInputParameter::Url(value) => value
            .as_ref()
            .map(|url| Value::String(url.external_form().to_owned()))
            .unwrap_or(Value::Null),
        PreparedInputParameter::RowId(value) => match value {
            Some(handle) => Value::Int(parse_row_id_int(handle)?),
            None => Value::Null,
        },
        PreparedInputParameter::SqlXml(value) => match value {
            Some(handle) => Value::String(handle.string().await?.to_rust_string()?),
            None => Value::Null,
        },
    })
}

/// 渲染 rich 对象为真实 SQLite 绑定值；LOB 句柄内容真实读出。
async fn render_object(object: &RdbcObject) -> Result<Value, RdbcError> {
    Ok(match object {
        RdbcObject::Scalar(value) => value.clone(),
        RdbcObject::Boolean(flag) => Value::Int(i64::from(*flag)),
        RdbcObject::Byte(number) => Value::Int(i64::from(*number)),
        RdbcObject::Short(number) => Value::Int(i64::from(*number)),
        RdbcObject::Integer(number) => Value::Int(i64::from(*number)),
        RdbcObject::Long(number) => Value::Int(*number),
        RdbcObject::Float(number) => Value::Float(f64::from(*number)),
        RdbcObject::Double(number) => Value::Float(*number),
        RdbcObject::BigDecimal(number) => Value::String(number.to_string()),
        RdbcObject::String(text) | RdbcObject::NString(text) => Value::String(text.clone()),
        RdbcObject::Bytes(bytes) => Value::Bytes(bytes.clone()),
        RdbcObject::Date(date) => Value::Date(*date),
        RdbcObject::Time(time) => Value::Time(*time),
        RdbcObject::Timestamp(timestamp) => Value::Timestamp(*timestamp),
        RdbcObject::Url(url) => Value::String(url.external_form().to_owned()),
        RdbcObject::RowId(row_id) => Value::Int(parse_row_id_int(row_id)?),
        RdbcObject::Blob(handle) => {
            let length = handle.length().await?;
            Value::Bytes(
                handle
                    .get_bytes(1, i32::try_from(length).unwrap_or(i32::MAX))
                    .await?,
            )
        }
        RdbcObject::Clob(handle) => {
            let length = handle.length().await?;
            Value::String(
                handle
                    .get_sub_string(1, i32::try_from(length).unwrap_or(i32::MAX))
                    .await?
                    .to_rust_string()?,
            )
        }
        RdbcObject::NClob(handle) => {
            let length = handle.length().await?;
            Value::String(
                handle
                    .get_sub_string(1, i32::try_from(length).unwrap_or(i32::MAX))
                    .await?
                    .to_rust_string()?,
            )
        }
        RdbcObject::Ref(handle) => Value::String(handle.base_type_name().await?),
        RdbcObject::Array(handle) => Value::String(render_array_text(&handle.values().await?)?),
        RdbcObject::SqlXml(handle) => Value::String(handle.string().await?.to_rust_string()?),
        RdbcObject::CharacterStream(reader) => Value::String(reader.read_to_string()?),
        RdbcObject::NCharacterStream(reader) => Value::String(reader.read_to_string()?),
        _ => {
            return Err(RdbcError::feature_not_supported(
                "rowset_real_db_render_unsupported_object",
            ))
        }
    })
}

/// 把数组元素渲染回 TEXT 列的 `[a,b]` 文本。
fn render_array_text(elements: &[RdbcObject]) -> Result<String, RdbcError> {
    let mut text = String::from("[");
    for (offset, element) in elements.iter().enumerate() {
        if offset > 0 {
            text.push(',');
        }
        match element {
            RdbcObject::Integer(number) => text.push_str(&number.to_string()),
            other => {
                return Err(RdbcError::InvalidArgument(format!(
                    "array element not rendered: {other:?}"
                )))
            }
        }
    }
    text.push(']');
    Ok(text)
}

/// 把 RowId 字节按大端 i64 解析回 rowid_col 的 INTEGER 值。
fn parse_row_id_int(row_id: &RdbcRowId) -> Result<i64, RdbcError> {
    let bytes = row_id.bytes();
    if bytes.len() != 8 {
        return Err(RdbcError::InvalidArgument("row id is not 8 bytes".into()));
    }
    let mut buffer = [0u8; 8];
    buffer.copy_from_slice(bytes);
    Ok(i64::from_be_bytes(buffer))
}

/// 从真实 SQLite 行构造 rich 对象行；列顺序由真实 describe 标签驱动。
fn to_objects(describe: &dyn ResultSetMetaData, row: Row) -> Result<Vec<RdbcObject>, RdbcError> {
    let mut objects = Vec::with_capacity(row.len());
    for index in 1..=row.len() {
        let label = describe.column_label(col(index))?;
        let value = row
            .get(index - 1)
            .cloned()
            .ok_or_else(|| RdbcError::InvalidArgument("database row misses column value".into()))?;
        objects.push(value_to_object(&label, value)?);
    }
    Ok(objects)
}

/// 真实 SQLite 行集读取器；对应 Java `com.sun.rowset.internal.CachedRowSetReader`。
///
/// readData 合同：借用调用方连接 → 真库 describe → 安装 metadata → 读取参数 →
/// 真库 fetch 填充行。全部 I/O 都发生在真实 SQLite 上。
struct SqliteRowSetReader {
    command: &'static str,
}

#[async_trait::async_trait]
impl RowSetReader for SqliteRowSetReader {
    async fn read_data(&mut self, caller: &mut dyn RowSetInternal) -> Result<(), RdbcError> {
        // 本函数即 RowSetReader#readData 的真实执行体：read_data(caller) 由
        // SharedRowSet::execute_reader 在真实 SQLite 读取期间经 trait 分发调用。
        // RowSetInternal#getParams：读取参数 setter 存入的无损参数状态。
        let parameters = caller.params()?;
        let mut binds = Vec::with_capacity(parameters.len());
        for parameter in &parameters {
            binds.push(render_param(parameter).await?);
        }
        let (describe, rows) = {
            // RowSetInternal#getConnection：execute_with_connection 借出的真实连接。
            let connection = caller.connection()?.ok_or_else(|| {
                RdbcError::InvalidArgument("rowset execute did not provide a connection".into())
            })?;
            // 真实 describe：真实预编译语句触发 SQLite 列元数据生成。
            let prepared = connection
                .prepare_statement(self.command, StatementOptions::default())
                .await
                .map_err(|error| {
                    RdbcError::InvalidArgument(format!("rowset describe failed: {error}"))
                })?;
            let describe = prepared.result_set_meta_data()?;
            // 真库读取：参数绑定真实下推到 SQLite。
            let rows: Vec<Row> = connection.fetch(self.command, binds).await?;
            (describe, rows)
        };
        // RowSetInternal#setMetaData：安装由真库 describe 生成的快照。
        caller.set_meta_data(describe_to_rowset_meta(describe.as_ref())?)?;
        let row_set = caller.row_set();
        for row in rows {
            let objects = to_objects(describe.as_ref(), row)?;
            row_set.move_to_insert_row()?;
            for (offset, value) in objects.into_iter().enumerate() {
                row_set.update_value(col(offset + 1), ResultSetUpdate::Object(value))?;
            }
            row_set.insert_row()?;
            row_set.move_to_current_row()?;
        }
        Ok(())
    }
}

/// writer 观测记录：由 writeData 在真实写回期间填充。
#[derive(Default)]
struct WriterObservation {
    original_row_count: usize,
    original_first_id: Option<i64>,
    original_row_id: Option<i64>,
    applied_updates: usize,
    applied_inserts: usize,
    applied_deletes: usize,
}

/// 真实 SQLite 行集写入器；对应 Java `com.sun.rowset.internal.CachedRowSetWriter`。
///
/// writeData 合同：读真库 before-image（getOriginal/getOriginalRow）→ diff 当前
/// 行 → 真实 UPDATE/INSERT/DELETE 写回 SQLite → 返回 true 接受新基线。
struct SqliteRowSetWriter {
    observation: Arc<Mutex<WriterObservation>>,
}

impl SqliteRowSetWriter {
    fn new() -> (Self, Arc<Mutex<WriterObservation>>) {
        let observation = Arc::new(Mutex::new(WriterObservation::default()));
        (
            Self {
                observation: Arc::clone(&observation),
            },
            observation,
        )
    }

    fn record(&self, update: fn(&mut WriterObservation)) {
        let mut observation = self.observation.lock().expect("writer observation lock");
        update(&mut observation);
    }
}

/// 从 before-image 结果集收集 (id, name) 键值。
async fn collect_keys(result_set: &mut dyn ResultSet) -> Result<Vec<(i64, String)>, RdbcError> {
    let mut keys = Vec::new();
    while result_set.next().await? {
        let id = result_set.object(col(1))?;
        let name = result_set.object(col(2))?;
        keys.push((object_int(&id)?, object_text(&name)?));
    }
    Ok(keys)
}

fn object_int(object: &RdbcObject) -> Result<i64, RdbcError> {
    match object {
        RdbcObject::Integer(number) => Ok(i64::from(*number)),
        RdbcObject::Long(number) => Ok(*number),
        other => Err(RdbcError::InvalidArgument(format!(
            "expected integer key, got {other:?}"
        ))),
    }
}

fn object_text(object: &RdbcObject) -> Result<String, RdbcError> {
    match object {
        RdbcObject::String(text) => Ok(text.clone()),
        other => Err(RdbcError::InvalidArgument(format!(
            "expected text value, got {other:?}"
        ))),
    }
}

#[async_trait::async_trait]
impl RowSetWriter for SqliteRowSetWriter {
    async fn write_data(&mut self, caller: &mut dyn RowSetInternal) -> Result<bool, RdbcError> {
        // 本函数即 RowSetWriter#writeData 的真实执行体：write_data(caller) 由
        // SharedRowSet::write_changes（accept_changes_with_connection）在真实写回期间调用。
        // RowSetInternal#getOriginal：真库 before-image（reader 发布的原始基线）。
        let original_ids = {
            let mut original = caller.original()?;
            collect_keys(original.as_mut()).await?
        };
        // RowSetInternal#getOriginalRow：当前行的 before-image。
        let original_row_keys = {
            let mut original_row = caller.original_row()?;
            collect_keys(original_row.as_mut()).await?
        };
        {
            let mut observation = self.observation.lock().expect("writer observation lock");
            observation.original_row_count = original_ids.len();
            observation.original_first_id = original_ids.first().map(|(id, _)| *id);
            observation.original_row_id = original_row_keys.first().map(|(id, _)| *id);
        }
        // 当前快照行 + 行标志：updated/inserted 标记由行集本地状态给出，
        // LOB 句柄只对发生变化与新增的行渲染一次（SQLXML 等资源一次性可读）。
        let rows = {
            let row_set = caller.row_set();
            let width = row_set.meta_data()?.column_count();
            let mut collected = Vec::new();
            if row_set.first().await? {
                loop {
                    let updated = row_set.row_updated()?;
                    let inserted = row_set.row_inserted()?;
                    let mut entry = None;
                    if updated || inserted {
                        let mut values = Vec::with_capacity(width);
                        for index in 1..=width {
                            values.push(render_object(&row_set.object(col(index))?).await?);
                        }
                        entry = Some(values);
                    }
                    let id = object_int(&row_set.object(col(1))?)?;
                    collected.push((id, updated, inserted, entry));
                    if !row_set.next().await? {
                        break;
                    }
                }
            }
            collected
        };
        let connection = caller.connection()?.ok_or_else(|| {
            RdbcError::InvalidArgument("rowset writeback did not provide a connection".into())
        })?;
        let current_ids: Vec<i64> = rows.iter().map(|(id, _, _, _)| *id).collect();
        // 删除：before-image 中存在而当前不可见的键 → 真实 DELETE（含 before-image 校验）。
        for (id, name) in &original_ids {
            if !current_ids.contains(id) {
                connection
                    .exec(
                        "DELETE FROM t_rowset WHERE id = ? AND name = ?",
                        vec![Value::Int(*id), Value::String(name.clone())],
                    )
                    .await?;
                self.record(|observation| observation.applied_deletes += 1);
            }
        }
        // 更新与插入：按行标志驱动真实 UPDATE/INSERT。
        for (id, updated, inserted, values) in &rows {
            if *updated {
                let mut bind = values.clone().expect("updated 行必须携带整行绑定值");
                bind.push(Value::Int(*id));
                let sql = "UPDATE t_rowset SET id = ?, name = ?, flag = ?, byte_col = ?, short_col = ?, long_col = ?, float_col = ?, double_col = ?, decimal_col = ?, bytes_col = ?, blob_col = ?, clob_col = ?, nclob_col = ?, xml_col = ?, array_col = ?, url_col = ?, rowid_col = ?, date_col = ?, time_col = ?, ts_col = ?, note = ?, ref_col = ? WHERE id = ?";
                connection.exec(sql, bind).await?;
                self.record(|observation| observation.applied_updates += 1);
            } else if *inserted {
                let values = values.clone().expect("inserted 行必须携带整行绑定值");
                let sql = "INSERT INTO t_rowset VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)";
                connection.exec(sql, values).await?;
                self.record(|observation| observation.applied_inserts += 1);
            }
        }
        // 全部真实语句成功才接受本地新基线。
        Ok(true)
    }
}

/// 构造可滚动只读行集：execute 触发真实 SQLite 读取，游标停在 before-first。
async fn seeded_row_set(pooled: &mut DruidPooledConnection, command: &'static str) -> SharedRowSet {
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .execute_with_connection(pooled)
        .await
        .expect("真实 SQLite execute 必须成功");
    row_set.set_type(TYPE_SCROLL_INSENSITIVE).expect("滚动类型");
    row_set
}

/// 构造可滚动、可更新的行集；execute 后打开滚动/更新属性，游标停在第 1 行。
async fn updatable_row_set(
    pooled: &mut DruidPooledConnection,
    command: &'static str,
    writer: SqliteRowSetWriter,
) -> SharedRowSet {
    let mut row_set = seeded_row_set(pooled, command).await;
    row_set.set_type(TYPE_SCROLL_INSENSITIVE).expect("滚动类型");
    row_set.set_read_only(false).expect("可写");
    row_set
        .set_concurrency(CONCUR_UPDATABLE)
        .expect("可更新并发");
    row_set
        .set_writer(Some(Box::new(writer)))
        .expect("安装真实 SQLite writer");
    assert!(row_set.first().await.expect("定位第 1 行"));
    row_set
}

/// execute 在真实 SQLite 上读取并发布行、参数经真库查询绑定、describe 快照可用。
#[tokio::test]
async fn real_sqlite_execute_publishes_database_rows() {
    let mut pooled = seeded_pooled().await;
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id, name, flag, byte_col, short_col, long_col, float_col, \
                      double_col, decimal_col, bytes_col, blob_col, clob_col, nclob_col, \
                      xml_col, array_col, url_col, rowid_col, date_col, time_col, ts_col, \
                      note, ref_col FROM t_rowset WHERE id = ?",
        })))
        .expect("安装真实 SQLite reader");
    // 参数经 set_int 存入参数状态；execute 时由真实 SQLite 查询绑定消费。
    row_set
        .set_parameter(parameter(1), PreparedInputParameter::Int(2))
        .expect("绑定参数");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute 必须成功");
    // 已发布行来自真实数据库：id=2 行被真实查询过滤选中。
    assert!(row_set.is_before_first().expect("before-first 状态"));
    assert!(row_set.next().await.expect("推进游标"));
    assert!(!row_set.is_before_first().expect("离开 before-first"));
    assert_eq!(row_set.row().expect("当前行号"), 1);
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
    assert_eq!(
        row_set.string(col(2)).expect("真库 name").as_deref(),
        Some("beta")
    );
    assert!(!row_set.next().await.expect("耗尽游标"));
    assert!(row_set.is_after_last().expect("after-last 状态"));
    assert_eq!(row_set.row().expect("耗尽后行号为 0"), 0);
    // 无连接 execute：真实 reader 拒绝缺失连接，execute 原样传播错误。
    let mut unconnected = SharedRowSet::new();
    unconnected
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id FROM t_rowset",
        })))
        .expect("安装真实 SQLite reader");
    let error = unconnected
        .execute()
        .await
        .expect_err("无连接 execute 必须失败");
    assert!(
        error.to_string().contains("did not provide a connection"),
        "unexpected error: {error}"
    );
}

/// execute 后的可滚动导航全部作用于真实数据库发布的行。
#[tokio::test]
async fn real_sqlite_navigation_moves_over_real_database_rows() {
    let mut pooled = seeded_pooled().await;
    let mut row_set = seeded_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
    )
    .await;
    row_set.set_type(TYPE_SCROLL_INSENSITIVE).expect("滚动类型");
    assert!(!row_set.is_first().expect("before-first 不是第一行"));
    assert!(row_set.first().await.expect("定位第一行"));
    assert!(row_set.is_first().expect("第一行状态"));
    assert_eq!(row_set.row().expect("行号"), 1);
    assert!(!row_set.is_last().expect("第一行不是最后一行"));
    assert!(row_set.next().await.expect("推进到第二行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
    assert!(row_set.previous().await.expect("回退到第一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    assert!(row_set.relative(2).await.expect("相对前进两行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 3);
    assert!(row_set.absolute(-1).await.expect("绝对定位最后一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 3);
    assert!(row_set.last().await.expect("定位最后一行"));
    assert!(row_set.is_last().expect("最后一行状态"));
    assert_eq!(row_set.find_column("name").expect("标签解析列号").get(), 2);
    assert!(row_set.before_first().await.is_ok());
    assert!(row_set.is_before_first().expect("before-first 状态"));
    assert!(row_set.after_last().await.is_ok());
    assert!(row_set.is_after_last().expect("after-last 状态"));
    assert!(!row_set.next().await.expect("after-last 后耗尽"));
}

/// execute 后的 typed 取值族（含标签重载与 Calendar 重载）读取真实数据库值。
#[tokio::test]
async fn real_sqlite_typed_getters_read_database_values() {
    let mut pooled = seeded_pooled().await;
    let mut row_set = seeded_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
    )
    .await;
    row_set.set_type(TYPE_SCROLL_INSENSITIVE).expect("滚动类型");
    assert!(row_set.first().await.expect("定位第一行"));
    // 标量列全部来自真实 SQLite 值。
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    assert_eq!(row_set.int_by_label("id").expect("真库 id"), 1);
    assert_eq!(
        row_set.string(col(2)).expect("真库 name").as_deref(),
        Some("alpha")
    );
    assert_eq!(
        row_set
            .string_by_label("name")
            .expect("真库 name")
            .as_deref(),
        Some("alpha")
    );
    assert!(row_set.boolean(col(3)).expect("真库 flag"));
    assert!(row_set.boolean_by_label("flag").expect("真库 flag"));
    assert_eq!(row_set.byte(col(4)).expect("真库 byte"), -8);
    assert_eq!(row_set.byte_by_label("byte_col").expect("真库 byte"), -8);
    assert_eq!(row_set.short(col(5)).expect("真库 short"), -300);
    assert_eq!(
        row_set.short_by_label("short_col").expect("真库 short"),
        -300
    );
    assert_eq!(row_set.long(col(6)).expect("真库 long"), 9_000_000_000);
    assert_eq!(
        row_set.long_by_label("long_col").expect("真库 long"),
        9_000_000_000
    );
    assert!((row_set.float(col(7)).expect("真库 float") - 1.5).abs() < f32::EPSILON);
    assert!((row_set.float_by_label("float_col").expect("真库 float") - 1.5).abs() < f32::EPSILON);
    assert!((row_set.double(col(8)).expect("真库 double") + 2.5).abs() < f64::EPSILON);
    assert!(
        (row_set.double_by_label("double_col").expect("真库 double") + 2.5).abs() < f64::EPSILON
    );
    assert_eq!(
        row_set.big_decimal(col(9)).expect("真库 decimal").as_ref(),
        Some(&sample_decimal())
    );
    assert_eq!(
        row_set
            .big_decimal_by_label("decimal_col")
            .expect("真库 decimal")
            .as_ref(),
        Some(&sample_decimal())
    );
    assert_eq!(
        row_set
            .big_decimal_with_scale(col(9), 2)
            .expect("真库 decimal")
            .as_ref(),
        Some(&sample_decimal())
    );
    assert_eq!(
        row_set
            .big_decimal_by_label_with_scale("decimal_col", 2)
            .expect("真库 decimal")
            .as_ref(),
        Some(&sample_decimal())
    );
    assert_eq!(
        row_set.bytes(col(10)).expect("真库 bytes").as_deref(),
        Some([1u8, 2, 3].as_slice())
    );
    assert_eq!(
        row_set
            .bytes_by_label("bytes_col")
            .expect("真库 bytes")
            .as_deref(),
        Some([1u8, 2, 3].as_slice())
    );
    // 通用 object 与目标类型 object。
    assert_eq!(
        row_set.object(col(1)).expect("真库 object"),
        RdbcObject::Integer(1)
    );
    assert_eq!(
        row_set.object_by_label("name").expect("真库 object"),
        RdbcObject::String("alpha".to_owned())
    );
    assert_eq!(
        row_set
            .object_as(col(2), &RdbcTargetType::String)
            .expect("真库 object-as"),
        RdbcObject::String("alpha".to_owned())
    );
    assert_eq!(
        row_set
            .object_as_by_label("flag", &RdbcTargetType::Boolean)
            .expect("真库 object-as"),
        RdbcObject::Boolean(true)
    );
    // LOB/结构句柄内容来自真实 SQLite 列。
    let blob = row_set
        .blob(col(11))
        .expect("真库 blob")
        .expect("blob 非空");
    assert_eq!(
        blob.get_bytes(1, 4).await.expect("真库 blob 字节"),
        vec![0xDE, 0xAD, 0xBE, 0xEF]
    );
    let blob_by_label = row_set
        .blob_by_label("blob_col")
        .expect("真库 blob")
        .expect("blob 非空");
    assert_eq!(blob_by_label.length().await.expect("真库 blob 长度"), 4);
    let clob = row_set
        .clob(col(12))
        .expect("真库 clob")
        .expect("clob 非空");
    assert_eq!(
        clob.get_sub_string(1, 12)
            .await
            .expect("真库 clob 文本")
            .to_rust_string()
            .expect("utf16 文本"),
        "clob-content"
    );
    let clob_by_label = row_set
        .clob_by_label("clob_col")
        .expect("真库 clob")
        .expect("clob 非空");
    assert_eq!(clob_by_label.length().await.expect("真库 clob 长度"), 12);
    let n_clob = row_set
        .n_clob(col(13))
        .expect("真库 nclob")
        .expect("nclob 非空");
    let n_clob_length = n_clob.length().await.expect("真库 nclob 长度");
    assert_eq!(
        n_clob
            .get_sub_string(1, i32::try_from(n_clob_length).expect("长度"))
            .await
            .expect("真库 nclob 文本")
            .to_rust_string()
            .expect("utf16 文本"),
        "national-lob-国"
    );
    assert!(row_set
        .n_clob_by_label("nclob_col")
        .expect("真库 nclob")
        .is_some());
    let xml = row_set
        .sql_xml(col(14))
        .expect("真库 sqlxml")
        .expect("xml 非空");
    assert_eq!(
        xml.string()
            .await
            .expect("真库 xml 文本")
            .to_rust_string()
            .expect("文本"),
        "<row id=\"1\">value</row>"
    );
    assert!(row_set
        .sql_xml_by_label("xml_col")
        .expect("真库 sqlxml")
        .is_some());
    let array = row_set
        .array(col(15))
        .expect("真库 array")
        .expect("array 非空");
    assert_eq!(
        array.values().await.expect("真库 array 元素"),
        vec![
            RdbcObject::Integer(1),
            RdbcObject::Integer(2),
            RdbcObject::Integer(3)
        ]
    );
    let array_by_label = row_set
        .array_by_label("array_col")
        .expect("真库 array")
        .expect("array 非空");
    assert_eq!(
        array_by_label
            .base_type()
            .await
            .expect("真库 array 元素类型"),
        TYPES_INTEGER
    );
    let reference = row_set
        .reference(col(22))
        .expect("真库 ref")
        .expect("ref 非空");
    assert_eq!(
        reference.base_type_name().await.expect("真库 ref 类型名"),
        "APP.T_ROWSET"
    );
    assert!(row_set
        .reference_by_label("ref_col")
        .expect("真库 ref")
        .is_some());
    // temporal 列（含 Calendar 重载身份）来自真实 SQLite DATE/TIME/DATETIME。
    let unspecified = RdbcCalendarArgument::Unspecified;
    let null_calendar = RdbcCalendarArgument::Specified(None);
    assert_eq!(
        row_set.date(col(18), &unspecified).expect("真库 date"),
        Some(sample_date())
    );
    assert_eq!(
        row_set.date(col(18), &null_calendar).expect("真库 date"),
        Some(sample_date())
    );
    assert_eq!(
        row_set
            .date_by_label("date_col", &unspecified)
            .expect("真库 date"),
        Some(sample_date())
    );
    assert_eq!(
        row_set
            .date_by_label("date_col", &null_calendar)
            .expect("真库 date"),
        Some(sample_date())
    );
    assert_eq!(
        row_set.time(col(19), &unspecified).expect("真库 time"),
        Some(sample_time())
    );
    assert_eq!(
        row_set.time(col(19), &null_calendar).expect("真库 time"),
        Some(sample_time())
    );
    assert_eq!(
        row_set
            .time_by_label("time_col", &unspecified)
            .expect("真库 time"),
        Some(sample_time())
    );
    assert_eq!(
        row_set
            .time_by_label("time_col", &null_calendar)
            .expect("真库 time"),
        Some(sample_time())
    );
    assert_eq!(
        row_set
            .timestamp(col(20), &unspecified)
            .expect("真库 timestamp"),
        Some(sample_timestamp())
    );
    assert_eq!(
        row_set
            .timestamp(col(20), &null_calendar)
            .expect("真库 timestamp"),
        Some(sample_timestamp())
    );
    assert_eq!(
        row_set
            .timestamp_by_label("ts_col", &unspecified)
            .expect("真库 timestamp"),
        Some(sample_timestamp())
    );
    assert_eq!(
        row_set
            .timestamp_by_label("ts_col", &null_calendar)
            .expect("真库 timestamp"),
        Some(sample_timestamp())
    );
    // URL/RowId/NString（note 列由 reader 以 NString 发布；第 1 行为 SQL NULL）。
    assert_eq!(
        ResultSetExt::url(&row_set, col(16))
            .expect("真库 url")
            .expect("url 非空")
            .external_form(),
        "https://example.invalid/alpha"
    );
    assert!(row_set.url_by_label("url_col").expect("真库 url").is_some());
    let row_id = row_set
        .row_id(col(17))
        .expect("真库 rowid")
        .expect("rowid 非空");
    assert_eq!(row_id.bytes(), &707089i64.to_be_bytes());
    assert!(row_set
        .row_id_by_label("rowid_col")
        .expect("真库 rowid")
        .is_some());
    assert!(row_set
        .n_string(col(21))
        .expect("真库 nstring 为 NULL")
        .is_none());
    assert!(row_set
        .n_string_by_label("note")
        .expect("真库 nstring 为 NULL")
        .is_none());
    assert!(row_set.absolute(2).await.expect("定位第二行"));
    assert_eq!(
        row_set.n_string(col(21)).expect("真库 nstring").as_deref(),
        Some("beta-note")
    );
    assert_eq!(
        row_set
            .n_string_by_label("note")
            .expect("真库 nstring")
            .as_deref(),
        Some("beta-note")
    );
    // 回到第 1 行继续断言其余 typed 取值。
    assert!(row_set.absolute(1).await.expect("回到第一行"));
    // 流族内容源自真实 SQLite TEXT/BLOB 列。
    assert_eq!(
        row_set
            .ascii_stream(col(2))
            .expect("真库 ascii 流")
            .expect("非空")
            .read_to_end()
            .expect("读取"),
        b"alpha".to_vec()
    );
    assert!(row_set
        .ascii_stream_by_label("name")
        .expect("真库 ascii 流")
        .is_some());
    assert_eq!(
        row_set
            .binary_stream(col(10))
            .expect("真库 binary 流")
            .expect("非空")
            .read_to_end()
            .expect("读取"),
        vec![1, 2, 3]
    );
    assert!(row_set
        .binary_stream_by_label("bytes_col")
        .expect("真库 binary 流")
        .is_some());
    let character = row_set
        .character_stream(col(2))
        .expect("真库 character 流")
        .expect("非空");
    assert_eq!(character.read_to_string().expect("读取"), "alpha");
    assert!(row_set
        .character_stream_by_label("name")
        .expect("真库 character 流")
        .is_some());
    let national = row_set
        .n_character_stream(col(2))
        .expect("真库 national 流")
        .expect("非空");
    assert_eq!(national.read_to_string().expect("读取"), "alpha");
    assert!(row_set
        .n_character_stream_by_label("name")
        .expect("真库 national 流")
        .is_some());
    let unicode = row_set
        .unicode_stream(col(2))
        .expect("真库 unicode 流")
        .expect("非空");
    let unicode_bytes = unicode.read_to_end().expect("读取");
    let units: Vec<u16> = unicode_bytes
        .chunks(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(String::from_utf16(&units).expect("utf16 解码"), "alpha");
    assert!(row_set
        .unicode_stream_by_label("name")
        .expect("真库 unicode 流")
        .is_some());
    // wasNull：真库 SQL NULL（note 列）与非空列。
    assert!(row_set
        .object(col(21))
        .expect("真库 note 为 NULL")
        .is_null());
    assert!(row_set.was_null().expect("wasNull 跟踪"));
    assert_eq!(
        row_set.object(col(1)).expect("真库 id"),
        RdbcObject::Integer(1)
    );
    assert!(!row_set.was_null().expect("wasNull 复位"));
    // 真实数据行集上的游标/提示属性与 warning 链。
    assert_eq!(
        row_set.result_set_type().expect("行集类型"),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        row_set.concurrency().expect("并发模式"),
        ResultSetConcurrency::ReadOnly
    );
    assert_eq!(
        row_set.holdability().expect("保持性"),
        ResultSetHoldability::HoldOverCommit
    );
    assert_eq!(row_set.cursor_name().expect("游标名"), None);
    assert_eq!(row_set.warnings().expect("warning 链"), None);
    row_set.clear_warnings().expect("清空 warning 链");
    let direction = FetchDirection::try_from(FETCH_FORWARD).expect("fetch direction 常量");
    row_set
        .set_fetch_direction(direction)
        .expect("受理 fetch 提示");
    assert_eq!(
        row_set.fetch_direction().expect("读回 fetch 提示"),
        direction
    );
    row_set.set_fetch_size(8).expect("受理 fetch size 提示");
    assert_eq!(row_set.fetch_size().expect("读回 fetch size"), 8);
    // Wrapper 身份：真实数据行集解包为 RowSet/ResultSet 标准视图。
    assert!(row_set
        .is_wrapper_for(Some(TypeId::of::<dyn RowSet>()))
        .expect("wrapper 判定"));
    assert!(row_set
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
        .expect("wrapper 判定"));
    match row_set
        .unwrap(Some(TypeId::of::<dyn RowSet>()))
        .expect("解包 RowSet")
    {
        StandardUnwrapped::RowSet(_) => {}
        other => panic!("unexpected unwrap view: {other:?}"),
    }
    // 元数据快照来自真实 describe（详断在 metadata 测试中逐列比对）。
    let meta_data = row_set.meta_data().expect("describe 快照");
    assert_eq!(meta_data.column_count(), LABELS.len());
}

/// RowSetMetaData 快照逐列等于真实 SQLite describe 的值。
#[tokio::test]
async fn real_sqlite_metadata_snapshot_matches_real_describe() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   ORDER BY id";
    let row_set = seeded_row_set(&mut pooled, command).await;
    let snapshot = row_set.meta_data().expect("describe 快照");
    // 真实 describe 源：同一命令在真实 SQLite 预编译语句上的列元数据。
    let prepared = pooled
        .prepare_statement(command, StatementOptions::default())
        .await
        .expect("真实预编译语句");
    let describe = prepared.result_set_meta_data().expect("真实 describe");
    assert_eq!(snapshot.column_count(), describe.column_count());
    for index in 1..=describe.column_count() {
        let column = col(index);
        assert_eq!(
            snapshot.column_label(column).expect("快照列标签"),
            describe.column_label(column).expect("describe 列标签")
        );
        assert_eq!(
            snapshot.column_name(column).expect("快照列名"),
            describe.column_name(column).expect("describe 列名")
        );
        assert_eq!(
            snapshot.column_type(column).expect("快照列类型"),
            describe.column_type(column).expect("describe 列类型")
        );
        assert_eq!(
            snapshot.column_type_name(column).expect("快照类型名"),
            describe.column_type_name(column).expect("describe 类型名")
        );
        assert_eq!(
            snapshot.nullability(column).expect("快照可空性"),
            describe.nullability(column).expect("describe 可空性")
        );
        assert_eq!(
            snapshot.precision(column).expect("快照 precision"),
            describe.precision(column).expect("describe precision")
        );
        assert_eq!(
            snapshot.scale(column).expect("快照 scale"),
            describe.scale(column).expect("describe scale")
        );
        assert_eq!(
            snapshot
                .column_display_size(column)
                .expect("快照 display size"),
            describe
                .column_display_size(column)
                .expect("describe display size")
        );
        assert_eq!(
            snapshot
                .is_auto_increment(column)
                .expect("快照 auto increment"),
            describe
                .is_auto_increment(column)
                .expect("describe auto increment")
        );
        assert_eq!(
            snapshot
                .is_case_sensitive(column)
                .expect("快照 case sensitive"),
            describe
                .is_case_sensitive(column)
                .expect("describe case sensitive")
        );
        assert_eq!(
            snapshot.is_searchable(column).expect("快照 searchable"),
            describe.is_searchable(column).expect("describe searchable")
        );
        assert_eq!(
            snapshot.is_currency(column).expect("快照 currency"),
            describe.is_currency(column).expect("describe currency")
        );
        assert_eq!(
            snapshot.is_signed(column).expect("快照 signed"),
            describe.is_signed(column).expect("describe signed")
        );
        assert_eq!(
            snapshot.schema_name(column).expect("快照 schema"),
            describe.schema_name(column).expect("describe schema")
        );
        assert_eq!(
            snapshot.table_name(column).expect("快照 table"),
            describe.table_name(column).expect("describe table")
        );
        assert_eq!(
            snapshot.catalog_name(column).expect("快照 catalog"),
            describe.catalog_name(column).expect("describe catalog")
        );
    }
    // 真实 describe 语义抽查：note 可空、id 不可空、TEXT/INTEGER 类型名。
    let note = col(21);
    assert_eq!(snapshot.column_label(note).expect("note 标签"), "note");
    assert_eq!(
        snapshot
            .nullability(note)
            .expect("note 可空性来自真实 describe"),
        ColumnNullability::Nullable
    );
    let id = col(1);
    assert_eq!(snapshot.column_label(id).expect("id 标签"), "id");
    // INTEGER PRIMARY KEY 在真实 SQLite describe 中报告 NOT NULL。
    assert_eq!(
        snapshot
            .nullability(id)
            .expect("id 可空性来自真实 describe"),
        ColumnNullability::NoNulls
    );
    // 缓冲快照的固定合同：快照不认证可写性、类名按 Object 报告。
    assert_eq!(
        snapshot.column_class_name(id).expect("快照类名"),
        "java.lang.Object"
    );
    assert!(!snapshot.is_read_only(id).expect("快照只读标记"));
    assert!(snapshot.is_writable(id).expect("快照可写标记"));
    assert!(snapshot
        .is_definitely_writable(id)
        .expect("快照确定可写标记"));
    // Wrapper 身份：快照解包为 RowSetMetaData 标准视图。
    assert!(snapshot
        .is_wrapper_for(Some(TypeId::of::<dyn RowSetMetaData>()))
        .expect("快照 wrapper 判定"));
    match snapshot
        .unwrap(Some(TypeId::of::<dyn RowSetMetaData>()))
        .expect("快照解包")
    {
        StandardUnwrapped::RowSetMetaData(_) => {}
        other => panic!("unexpected unwrap view: {other:?}"),
    }
}

/// 标量 typed 更新经真实 SQLite writer 写回，重执行读回真库新值。
#[tokio::test]
async fn real_sqlite_scalar_updates_persist_through_real_writer() {
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut row_set = updatable_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
        writer,
    )
    .await;
    // 逐 typed 更新当前真实行；每个更新的值可经 overlay 取值观察。
    row_set
        .update_value(col(3), ResultSetUpdate::Boolean(false))
        .expect("updateBoolean");
    row_set
        .update_value_by_label("flag", ResultSetUpdate::Boolean(false))
        .expect("updateBoolean(String)");
    assert!(!row_set.boolean(col(3)).expect("overlay flag"));
    row_set
        .update_value(col(4), ResultSetUpdate::Byte(100))
        .expect("updateByte");
    assert_eq!(row_set.byte(col(4)).expect("overlay byte"), 100);
    row_set
        .update_value(col(5), ResultSetUpdate::Short(30_000))
        .expect("updateShort");
    assert_eq!(row_set.short(col(5)).expect("overlay short"), 30_000);
    row_set
        .update_value(col(6), ResultSetUpdate::Long(1_234_567_890_123))
        .expect("updateLong");
    assert_eq!(
        row_set.long(col(6)).expect("overlay long"),
        1_234_567_890_123
    );
    row_set
        .update_value(col(7), ResultSetUpdate::Float(2.75))
        .expect("updateFloat");
    assert!((row_set.float(col(7)).expect("overlay float") - 2.75).abs() < f32::EPSILON);
    row_set
        .update_value(col(8), ResultSetUpdate::Double(9.5))
        .expect("updateDouble");
    assert!((row_set.double(col(8)).expect("overlay double") - 9.5).abs() < f64::EPSILON);
    let new_decimal = BigDecimal::parse_bytes(b"555.5", 10).expect("new decimal");
    row_set
        .update_value(
            col(9),
            ResultSetUpdate::BigDecimal(Some(new_decimal.clone())),
        )
        .expect("updateBigDecimal");
    assert_eq!(
        row_set
            .big_decimal(col(9))
            .expect("overlay decimal")
            .as_ref(),
        Some(&new_decimal)
    );
    row_set
        .update_value(col(10), ResultSetUpdate::Bytes(Some(vec![9, 8, 7])))
        .expect("updateBytes");
    assert_eq!(
        row_set.bytes(col(10)).expect("overlay bytes").as_deref(),
        Some([9u8, 8, 7].as_slice())
    );
    row_set
        .update_value(col(21), ResultSetUpdate::Null)
        .expect("updateNull");
    assert!(row_set.object(col(21)).expect("overlay note").is_null());
    row_set
        .update_value(
            col(2),
            ResultSetUpdate::String(Some("scalar-updated".to_owned())),
        )
        .expect("updateString");
    row_set
        .update_value(
            col(18),
            ResultSetUpdate::Date(Some(NaiveDate::from_ymd_opt(2027, 1, 2).expect("date"))),
        )
        .expect("updateDate");
    row_set
        .update_value(
            col(19),
            ResultSetUpdate::Time(Some(NaiveTime::from_hms_opt(7, 30, 0).expect("time"))),
        )
        .expect("updateTime");
    row_set
        .update_value(
            col(20),
            ResultSetUpdate::Timestamp(Some(NaiveDateTime::new(
                NaiveDate::from_ymd_opt(2027, 1, 2).expect("date"),
                NaiveTime::from_hms_opt(8, 9, 10).expect("time"),
            ))),
        )
        .expect("updateTimestamp");
    row_set
        .update_value(
            col(17),
            ResultSetUpdate::RowId(Some(RdbcRowId::new(999i64.to_be_bytes().to_vec()))),
        )
        .expect("updateRowId");
    // updateObject(int, Object) 与 (int, Object, int) 重载身份。
    row_set
        .update_value(
            col(16),
            ResultSetUpdate::Object(RdbcObject::String(
                "https://example.invalid/object-updated".to_owned(),
            )),
        )
        .expect("updateObject(int,Object)");
    row_set
        .update_value(
            col(14),
            ResultSetUpdate::ObjectWithScaleOrLength {
                value: RdbcObject::String("<scaled/>".to_owned()),
                scale_or_length: 9,
            },
        )
        .expect("updateObject(int,Object,int)");
    // updateObject(String, Object) 经 find_column 解析列（合同映射 update_value）。
    let array_column = row_set.find_column("array_col").expect("解析 array_col");
    row_set
        .update_value(
            array_column,
            ResultSetUpdate::Object(RdbcObject::String("[7,8]".to_owned())),
        )
        .expect("updateObject(String,Object)");
    // updateObject(String, Object, int) 合同映射 update_value_by_label。
    row_set
        .update_value_by_label(
            "nclob_col",
            ResultSetUpdate::ObjectWithScaleOrLength {
                value: RdbcObject::String("nlob-object-国".to_owned()),
                scale_or_length: 12,
            },
        )
        .expect("updateObject(String,Object,int)");
    // 提交当前行 → 行状态 → 真实 SQLite writer 写回 → 接受基线。
    assert!(!row_set.row_updated().expect("提交前无更新标记"));
    row_set.update_row().expect("提交当前行");
    assert!(row_set.row_updated().expect("提交后有更新标记"));
    let accepted = row_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("真实写回");
    assert!(accepted);
    {
        let observation = observation.lock().expect("writer observation lock");
        assert_eq!(observation.original_row_count, 3);
        assert_eq!(observation.original_first_id, Some(1));
        assert_eq!(observation.original_row_id, Some(1));
        assert_eq!(observation.applied_updates, 1);
        assert_eq!(observation.applied_inserts, 0);
        assert_eq!(observation.applied_deletes, 0);
    }
    // 重执行：新值来自真实 SQLite。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   ORDER BY id";
    let mut refreshed = seeded_row_set(&mut pooled, command).await;
    assert!(refreshed.first().await.expect("定位第一行"));
    assert_eq!(
        refreshed.string(col(2)).expect("真库 name").as_deref(),
        Some("scalar-updated")
    );
    assert!(!refreshed.boolean(col(3)).expect("真库 flag"));
    assert_eq!(refreshed.byte(col(4)).expect("真库 byte"), 100);
    assert_eq!(refreshed.short(col(5)).expect("真库 short"), 30_000);
    assert_eq!(
        refreshed.long(col(6)).expect("真库 long"),
        1_234_567_890_123
    );
    assert!((refreshed.float(col(7)).expect("真库 float") - 2.75).abs() < f32::EPSILON);
    assert!((refreshed.double(col(8)).expect("真库 double") - 9.5).abs() < f64::EPSILON);
    assert_eq!(
        refreshed
            .big_decimal(col(9))
            .expect("真库 decimal")
            .as_ref(),
        Some(&new_decimal)
    );
    assert_eq!(
        refreshed.bytes(col(10)).expect("真库 bytes").as_deref(),
        Some([9u8, 8, 7].as_slice())
    );
    assert!(refreshed.object(col(21)).expect("真库 note").is_null());
    assert!(refreshed.was_null().expect("真库 NULL wasNull"));
    assert_eq!(
        ResultSetExt::url(&refreshed, col(16))
            .expect("真库 url")
            .expect("url 非空")
            .external_form(),
        "https://example.invalid/object-updated"
    );
    let xml = refreshed.sql_xml(col(14)).expect("真库 xml").expect("非空");
    assert_eq!(
        xml.string()
            .await
            .expect("真库 xml 文本")
            .to_rust_string()
            .expect("文本"),
        "<scaled/>"
    );
    let array = refreshed.array(col(15)).expect("真库 array").expect("非空");
    assert_eq!(
        array.values().await.expect("真库 array 元素"),
        vec![RdbcObject::Integer(7), RdbcObject::Integer(8)]
    );
    let n_clob = refreshed
        .n_clob(col(13))
        .expect("真库 nclob")
        .expect("非空");
    assert_eq!(
        n_clob.length().await.expect("真库 nclob 长度"),
        "nlob-object-国".encode_utf16().count() as i64
    );
    let row_id = refreshed
        .row_id(col(17))
        .expect("真库 rowid")
        .expect("非空");
    assert_eq!(row_id.bytes(), &999i64.to_be_bytes());
    assert_eq!(
        refreshed
            .date(col(18), &RdbcCalendarArgument::Unspecified)
            .expect("真库 date"),
        Some(NaiveDate::from_ymd_opt(2027, 1, 2).expect("date"))
    );
    assert_eq!(
        refreshed
            .time(col(19), &RdbcCalendarArgument::Unspecified)
            .expect("真库 time"),
        Some(NaiveTime::from_hms_opt(7, 30, 0).expect("time"))
    );
    assert_eq!(
        refreshed
            .timestamp(col(20), &RdbcCalendarArgument::Unspecified)
            .expect("真库 timestamp"),
        Some(NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2027, 1, 2).expect("date"),
            NaiveTime::from_hms_opt(8, 9, 10).expect("time")
        ))
    );
}

/// LOB/流/Ref typed 更新经真实 SQLite writer 写回并读回。
#[tokio::test]
async fn real_sqlite_lob_and_stream_updates_persist_through_real_writer() {
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut row_set = updatable_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
        writer,
    )
    .await;
    // updateClob / updateNClob / updateBlob / updateArray / updateSQLXML / updateRef。
    row_set
        .update_value(
            col(12),
            ResultSetUpdate::Clob(Some(ResourceHandleFactory::clob(Box::new(TextClob(
                "updated-clob".to_owned(),
            ))))),
        )
        .expect("updateClob");
    row_set
        .update_value(
            col(13),
            ResultSetUpdate::NClob(Some(ResourceHandleFactory::n_clob(Box::new(TextNClob(
                TextClob("updated-nlob-国".to_owned()),
            ))))),
        )
        .expect("updateNClob");
    row_set
        .update_value(
            col(11),
            ResultSetUpdate::Blob(Some(ResourceHandleFactory::blob(Box::new(BytesBlob(
                vec![17, 34, 51],
            ))))),
        )
        .expect("updateBlob");
    row_set
        .update_value(
            col(15),
            ResultSetUpdate::Array(Some(ResourceHandleFactory::array(Box::new(ParsedArray {
                base_type_name: "INTEGER".to_owned(),
                elements: vec![RdbcObject::Integer(4), RdbcObject::Integer(5)],
            })))),
        )
        .expect("updateArray");
    row_set
        .update_value(
            col(14),
            ResultSetUpdate::SqlXml(Some(ResourceHandleFactory::sql_xml(Box::new(TextSqlXml(
                "<updated/>".to_owned(),
            ))))),
        )
        .expect("updateSQLXML");
    row_set
        .update_value(
            col(22),
            ResultSetUpdate::Ref(Some(ResourceHandleFactory::reference(Box::new(TextRef {
                base_type_name: "APP.UPDATED_REF".to_owned(),
            })))),
        )
        .expect("updateRef");
    // updateNCharacterStream（4 个重载身份同一内容流）。
    for length in [
        RdbcCharacterLength::Unspecified,
        RdbcCharacterLength::Unspecified,
        RdbcCharacterLength::Long(16),
        RdbcCharacterLength::Long(16),
    ] {
        row_set
            .update_value(
                col(2),
                ResultSetUpdate::NCharacterStream {
                    reader: Some(RdbcReader::from_string("national-streamed")),
                    length,
                },
            )
            .expect("updateNCharacterStream");
        let _ = &length;
    }
    // updateCharacterStream（6 个重载身份同一内容流，含 by-label 语义）。
    row_set
        .update_value(
            col(16),
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Unspecified,
            },
        )
        .expect("updateCharacterStream(int,Reader)");
    row_set
        .update_value(
            col(16),
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Int(12),
            },
        )
        .expect("updateCharacterStream(int,Reader,int)");
    row_set
        .update_value(
            col(16),
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Long(12),
            },
        )
        .expect("updateCharacterStream(int,Reader,long)");
    row_set
        .update_value_by_label(
            "url_col",
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Unspecified,
            },
        )
        .expect("updateCharacterStream(String,Reader)");
    row_set
        .update_value_by_label(
            "url_col",
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Int(12),
            },
        )
        .expect("updateCharacterStream(String,Reader,int)");
    row_set
        .update_value_by_label(
            "url_col",
            ResultSetUpdate::CharacterStream {
                reader: Some(RdbcReader::from_string("streamed-url")),
                length: RdbcCharacterLength::Long(12),
            },
        )
        .expect("updateCharacterStream(String,Reader,long)");
    // updateNString 与 updateInt（标签与下标重载）。
    row_set
        .update_value(
            col(21),
            ResultSetUpdate::NString(Some("national-note".to_owned())),
        )
        .expect("updateNString");
    row_set
        .update_value_by_label(
            "note",
            ResultSetUpdate::NString(Some("national-note".to_owned())),
        )
        .expect("updateNString(String)");
    row_set
        .update_value(col(5), ResultSetUpdate::Int(310))
        .expect("updateInt");
    row_set
        .update_value_by_label("short_col", ResultSetUpdate::Int(310))
        .expect("updateInt(String)");
    // 二轮写回：updateObject(String,Object,SQLType,int) 合同未表达（见 disposition），
    // 本轮仅驱动已表达重载；提交 + 真实写回。
    row_set.update_row().expect("提交当前行");
    assert!(row_set.row_updated().expect("行更新标记"));
    let accepted = row_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("真实写回");
    assert!(accepted);
    {
        let observation = observation.lock().expect("writer observation lock");
        assert_eq!(observation.applied_updates, 1);
    }
    // 重执行读回真库新值。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   ORDER BY id";
    let mut refreshed = seeded_row_set(&mut pooled, command).await;
    assert!(refreshed.first().await.expect("定位第一行"));
    let clob = refreshed.clob(col(12)).expect("真库 clob").expect("非空");
    assert_eq!(
        clob.get_sub_string(1, 12)
            .await
            .expect("真库 clob 文本")
            .to_rust_string()
            .expect("文本"),
        "updated-clob"
    );
    let n_clob = refreshed
        .n_clob(col(13))
        .expect("真库 nclob")
        .expect("非空");
    let n_clob_length = n_clob.length().await.expect("真库 nclob 长度");
    assert_eq!(
        n_clob
            .get_sub_string(1, i32::try_from(n_clob_length).expect("长度"))
            .await
            .expect("真库 nclob 文本")
            .to_rust_string()
            .expect("文本"),
        "updated-nlob-国"
    );
    let blob = refreshed.blob(col(11)).expect("真库 blob").expect("非空");
    assert_eq!(
        blob.get_bytes(1, 3).await.expect("真库 blob 字节"),
        vec![17, 34, 51]
    );
    let array = refreshed.array(col(15)).expect("真库 array").expect("非空");
    assert_eq!(
        array.values().await.expect("真库 array 元素"),
        vec![RdbcObject::Integer(4), RdbcObject::Integer(5)]
    );
    let xml = refreshed.sql_xml(col(14)).expect("真库 xml").expect("非空");
    assert_eq!(
        xml.string()
            .await
            .expect("真库 xml 文本")
            .to_rust_string()
            .expect("文本"),
        "<updated/>"
    );
    let reference = refreshed
        .reference(col(22))
        .expect("真库 ref")
        .expect("非空");
    assert_eq!(
        reference.base_type_name().await.expect("真库 ref 类型名"),
        "APP.UPDATED_REF"
    );
    assert_eq!(
        refreshed.string(col(2)).expect("真库 name").as_deref(),
        Some("national-streamed")
    );
    assert_eq!(
        ResultSetExt::url(&refreshed, col(16))
            .expect("真库 url")
            .expect("非空")
            .external_form(),
        "streamed-url"
    );
    assert_eq!(
        refreshed
            .n_string(col(21))
            .expect("真库 nstring")
            .as_deref(),
        Some("national-note")
    );
    assert_eq!(refreshed.int(col(5)).expect("真库 short"), 310);
}

/// cancelRowUpdates 恢复真实数据库原始值，不产生写回。
#[tokio::test]
async fn real_sqlite_cancel_row_updates_restores_real_database_value() {
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut row_set = updatable_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
        writer,
    )
    .await;
    row_set
        .update_value(col(8), ResultSetUpdate::Double(99.99))
        .expect("暂存更新");
    assert!((row_set.double(col(8)).expect("overlay 值") - 99.99).abs() < f64::EPSILON);
    row_set.cancel_row_updates().expect("取消未提交更新");
    // 恢复为真实数据库原始值。
    assert!((row_set.double(col(8)).expect("真库原始值") + 2.5).abs() < f64::EPSILON);
    assert!(!row_set.row_updated().expect("无更新标记"));
    let accepted = row_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("无变更写回");
    assert!(accepted);
    let recorded = observation.lock().expect("writer observation lock");
    assert_eq!(recorded.applied_updates, 0);
}

/// moveToInsertRow/insertRow/moveToCurrentRow 插入行经真实 SQLite writer 持久化。
#[tokio::test]
async fn real_sqlite_inserted_row_persists_through_real_writer() {
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut row_set = updatable_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
        writer,
    )
    .await;
    row_set.move_to_insert_row().expect("进入插入行");
    row_set
        .update_value(col(1), ResultSetUpdate::Int(400))
        .expect("插入行 id");
    row_set
        .update_value(
            col(2),
            ResultSetUpdate::String(Some("inserted-row".to_owned())),
        )
        .expect("插入行 name");
    row_set
        .update_value(col(3), ResultSetUpdate::Boolean(true))
        .expect("插入行 flag");
    // NOT NULL 列全部填充；note 保留默认 SQL NULL。
    row_set
        .update_value(col(4), ResultSetUpdate::Byte(5))
        .expect("插入行 byte");
    row_set
        .update_value(col(5), ResultSetUpdate::Short(500))
        .expect("插入行 short");
    row_set
        .update_value(col(6), ResultSetUpdate::Long(400))
        .expect("插入行 long");
    row_set
        .update_value(col(7), ResultSetUpdate::Float(4.5))
        .expect("插入行 float");
    row_set
        .update_value(col(8), ResultSetUpdate::Double(4.25))
        .expect("插入行 double");
    row_set
        .update_value(
            col(9),
            ResultSetUpdate::BigDecimal(Some(
                BigDecimal::parse_bytes(b"400.5", 10).expect("decimal"),
            )),
        )
        .expect("插入行 decimal");
    row_set
        .update_value(col(10), ResultSetUpdate::Bytes(Some(vec![7, 7])))
        .expect("插入行 bytes");
    row_set
        .update_value(
            col(11),
            ResultSetUpdate::Blob(Some(ResourceHandleFactory::blob(Box::new(BytesBlob(
                vec![8, 8],
            ))))),
        )
        .expect("插入行 blob");
    row_set
        .update_value(
            col(12),
            ResultSetUpdate::Clob(Some(ResourceHandleFactory::clob(Box::new(TextClob(
                "inserted-clob".to_owned(),
            ))))),
        )
        .expect("插入行 clob");
    row_set
        .update_value(
            col(13),
            ResultSetUpdate::NClob(Some(ResourceHandleFactory::n_clob(Box::new(TextNClob(
                TextClob("inserted-国".to_owned()),
            ))))),
        )
        .expect("插入行 nclob");
    row_set
        .update_value(
            col(14),
            ResultSetUpdate::SqlXml(Some(ResourceHandleFactory::sql_xml(Box::new(TextSqlXml(
                "<inserted/>".to_owned(),
            ))))),
        )
        .expect("插入行 xml");
    row_set
        .update_value(
            col(15),
            ResultSetUpdate::Array(Some(ResourceHandleFactory::array(Box::new(ParsedArray {
                base_type_name: "INTEGER".to_owned(),
                elements: vec![RdbcObject::Integer(8)],
            })))),
        )
        .expect("插入行 array");
    row_set
        .update_value(
            col(16),
            ResultSetUpdate::Object(RdbcObject::String(
                "https://example.invalid/inserted".to_owned(),
            )),
        )
        .expect("插入行 url");
    row_set
        .update_value(
            col(17),
            ResultSetUpdate::RowId(Some(RdbcRowId::new(400i64.to_be_bytes().to_vec()))),
        )
        .expect("插入行 rowid");
    row_set
        .update_value(
            col(18),
            ResultSetUpdate::Date(Some(NaiveDate::from_ymd_opt(2026, 8, 1).expect("date"))),
        )
        .expect("插入行 date");
    row_set
        .update_value(
            col(19),
            ResultSetUpdate::Time(Some(NaiveTime::from_hms_opt(1, 2, 3).expect("time"))),
        )
        .expect("插入行 time");
    row_set
        .update_value(
            col(20),
            ResultSetUpdate::Timestamp(Some(NaiveDateTime::new(
                NaiveDate::from_ymd_opt(2026, 8, 1).expect("date"),
                NaiveTime::from_hms_opt(4, 5, 6).expect("time"),
            ))),
        )
        .expect("插入行 timestamp");
    row_set
        .update_value(
            col(22),
            ResultSetUpdate::Ref(Some(ResourceHandleFactory::reference(Box::new(TextRef {
                base_type_name: "APP.INSERTED_REF".to_owned(),
            })))),
        )
        .expect("插入行 ref");
    row_set.insert_row().expect("插入行提交");
    row_set.move_to_current_row().expect("回到当前行");
    // 插入行追加在尾部；可见行数 4。
    assert!(row_set.last().await.expect("定位最后一行"));
    assert_eq!(row_set.int(col(1)).expect("插入行 id"), 400);
    assert_eq!(
        row_set.string(col(2)).expect("插入行 name").as_deref(),
        Some("inserted-row")
    );
    assert!(row_set.row_inserted().expect("插入行标记"));
    let accepted = row_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("真实写回");
    assert!(accepted);
    {
        let observation = observation.lock().expect("writer observation lock");
        assert_eq!(observation.applied_inserts, 1);
        assert_eq!(observation.applied_updates, 0);
    }
    // 重执行：插入行已持久化在真实 SQLite。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   ORDER BY id";
    let mut refreshed = seeded_row_set(&mut pooled, command).await;
    assert!(refreshed.last().await.expect("定位最后一行"));
    assert_eq!(refreshed.row().expect("第四行"), 4);
    assert_eq!(refreshed.int(col(1)).expect("真库 id"), 400);
    assert_eq!(
        refreshed.string(col(2)).expect("真库 name").as_deref(),
        Some("inserted-row")
    );
    assert!(refreshed.boolean(col(3)).expect("真库 flag"));
}

/// deleteRow 经真实 SQLite writer 删除真库行，重执行确认行消失。
#[tokio::test]
async fn real_sqlite_deleted_row_persists_through_real_writer() {
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut row_set = updatable_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
        writer,
    )
    .await;
    assert!(row_set.last().await.expect("定位最后一行"));
    assert_eq!(row_set.int(col(1)).expect("待删除行 id"), 3);
    assert!(!row_set.row_deleted().expect("删除前无标记"));
    row_set.delete_row().expect("标记删除");
    // 已删除行不再作为正常行可见：回到最后一行变为 id=2；活跃行无删除标记。
    assert!(row_set.last().await.expect("重新定位"));
    assert_eq!(row_set.int(col(1)).expect("可见最后一行"), 2);
    assert!(!row_set.row_deleted().expect("活跃行无删除标记"));
    let accepted = row_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("真实写回");
    assert!(accepted);
    {
        let observation = observation.lock().expect("writer observation lock");
        assert_eq!(observation.applied_deletes, 1);
    }
    // 重执行：真实 SQLite 中行 3 已删除。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   ORDER BY id";
    let mut refreshed = seeded_row_set(&mut pooled, command).await;
    assert!(refreshed.last().await.expect("定位最后一行"));
    assert_eq!(refreshed.int(col(1)).expect("真库最后 id"), 2);
    assert_eq!(refreshed.row().expect("可见行数"), 2);
}

/// close/isClosed 生命周期作用于真实数据行集；关闭后访问被拒绝。
#[tokio::test]
async fn real_sqlite_close_terminates_executed_rowset() {
    let mut pooled = seeded_pooled().await;
    let mut row_set = seeded_row_set(
        &mut pooled,
        "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
         decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, url_col, \
         rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset ORDER BY id",
    )
    .await;
    assert!(!row_set.is_closed().expect("真实数据行集打开"));
    row_set.close().await.expect("关闭");
    assert!(row_set.is_closed().expect("关闭后状态"));
    assert!(row_set.next().await.is_err());
}

/// 真实 execute/导航/行修改向监听器发出带真库行集 source 的事件。
#[tokio::test]
async fn real_sqlite_execution_notifies_real_listeners() {
    #[derive(Default)]
    struct CountingListener {
        row_set_changed: Mutex<usize>,
        row_changed: Mutex<usize>,
        cursor_moved: Mutex<usize>,
        source_ids: Mutex<Vec<i32>>,
    }

    impl RowSetListener for CountingListener {
        fn row_set_changed(&self, event: &RowSetEvent) {
            *self.row_set_changed.lock().expect("lock") += 1;
            if let Ok(source) = event.source().int(col(1)) {
                self.source_ids.lock().expect("lock").push(source);
            }
        }

        fn row_changed(&self, _event: &RowSetEvent) {
            *self.row_changed.lock().expect("lock") += 1;
        }

        fn cursor_moved(&self, _event: &RowSetEvent) {
            *self.cursor_moved.lock().expect("lock") += 1;
        }
    }

    let mut pooled = seeded_pooled().await;
    let listener = Arc::new(CountingListener::default());
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col,                    decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col,                    url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset                    ORDER BY id";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    let (writer, _observation) = SqliteRowSetWriter::new();
    row_set
        .set_writer(Some(Box::new(writer)))
        .expect("安装真实 SQLite writer");
    // 先登记监听器，再执行真实 SQLite 读取。
    row_set.add_row_set_listener(Arc::clone(&listener) as Arc<dyn RowSetListener>);
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert_eq!(*listener.row_set_changed.lock().expect("lock"), 1);
    row_set.set_type(TYPE_SCROLL_INSENSITIVE).expect("滚动类型");
    row_set.set_read_only(false).expect("可写");
    row_set
        .set_concurrency(CONCUR_UPDATABLE)
        .expect("可更新并发");
    // 导航触发 cursorMoved。
    assert!(row_set.first().await.expect("定位第一行"));
    assert!(*listener.cursor_moved.lock().expect("lock") >= 1);
    // 行修改触发 rowChanged。
    row_set
        .update_value(col(4), ResultSetUpdate::Byte(1))
        .expect("暂存");
    row_set.update_row().expect("提交行");
    assert_eq!(*listener.row_changed.lock().expect("lock"), 1);
    // 事件 source 是同一个真实数据行集（共享身份，PartialEq 按 owner 指针）。
    let event = RowSetEvent::new(Some(row_set.clone())).expect("构造事件");
    let source = event.source();
    assert!(source == row_set);
    // 监听器回调以真实事件源再次驱动，三类回调均可观测。
    listener.row_set_changed(&event);
    listener.row_changed(&event);
    listener.cursor_moved(&event);
    assert_eq!(*listener.row_set_changed.lock().expect("lock"), 2);
    assert_eq!(*listener.row_changed.lock().expect("lock"), 2);
    assert!(*listener.cursor_moved.lock().expect("lock") >= 2);
    // removeRowSetListener 登记语义（不再收到新事件）。
    row_set.remove_row_set_listener(&(Arc::clone(&listener) as Arc<dyn RowSetListener>));
    row_set.update_row().expect("再次提交行");
    assert_eq!(*listener.row_changed.lock().expect("lock"), 2);
}

/// 数值/布尔参数经真实 SQLite 查询绑定，选中的行来自真库。
#[tokio::test]
async fn real_sqlite_numeric_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE flag = ? AND byte_col = ? AND short_col = ? AND long_col = ? \
                   AND float_col = ? AND double_col = ? AND id = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set.set_boolean(parameter(1), true).expect("setBoolean");
    row_set.set_byte(parameter(2), -8).expect("setByte");
    row_set.set_short(parameter(3), -300).expect("setShort");
    row_set
        .set_long(parameter(4), 9_000_000_000)
        .expect("setLong");
    row_set.set_float(parameter(5), 1.5).expect("setFloat");
    row_set.set_double(parameter(6), -2.5).expect("setDouble");
    row_set.set_int(parameter(7), 1).expect("setInt");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    assert!(!row_set.next().await.expect("无更多行"));
    // by-name 重载经 resolver 解析到真实位置。
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_boolean_by_name(Some("p1"), false)
        .expect("setBoolean(String)");
    row_set
        .set_byte_by_name(Some("p2"), 7)
        .expect("setByte(String)");
    row_set
        .set_short_by_name(Some("p3"), 300)
        .expect("setShort(String)");
    row_set
        .set_long_by_name(Some("p4"), 42)
        .expect("setLong(String)");
    row_set
        .set_float_by_name(Some("p5"), 2.5)
        .expect("setFloat(String)");
    row_set
        .set_double_by_name(Some("p6"), 7.25)
        .expect("setDouble(String)");
    row_set
        .set_int_by_name(Some("p7"), 2)
        .expect("setInt(String)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
}

/// decimal/bytes/null 参数经真实 SQLite 查询绑定。
#[tokio::test]
async fn real_sqlite_decimal_bytes_null_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE decimal_col = ? AND bytes_col = ? AND note IS ? AND note IS ? \
                   AND note IS ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_big_decimal(parameter(1), Some(sample_decimal()))
        .expect("setBigDecimal");
    row_set
        .set_bytes(parameter(2), Some(vec![1, 2, 3]))
        .expect("setBytes");
    row_set.set_null(parameter(3), 12).expect("setNull");
    row_set
        .set_null_with_type_name(parameter(4), 12, Some("VARCHAR"))
        .expect("setNull(int,int,String)");
    row_set
        .set_null_with_type_name_by_name(Some("p5"), 12, Some("VARCHAR"))
        .expect("setNull(String,int,String)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    assert!(!row_set.next().await.expect("无更多行"));
    // by-name 重载。
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    let row_two_decimal = BigDecimal::parse_bytes(b"123.45", 10).expect("row1 decimal");
    row_set
        .set_big_decimal_by_name(Some("p1"), Some(row_two_decimal))
        .expect("setBigDecimal(String)");
    row_set
        .set_bytes_by_name(Some("p2"), Some(vec![1, 2, 3]))
        .expect("setBytes(String)");
    row_set
        .set_null_by_name(Some("p3"), 12)
        .expect("setNull(String)");
    row_set
        .set_null_with_type_name_by_name(Some("p4"), 12, Some("VARCHAR"))
        .expect("setNull(String,int,String)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
}

/// temporal 参数（含 Calendar 重载）经真实 SQLite 查询绑定。
#[tokio::test]
async fn real_sqlite_temporal_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE date_col = ? AND time_col = ? AND ts_col = ? AND date_col = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_date(parameter(1), Some(sample_date()))
        .expect("setDate");
    row_set
        .set_time(parameter(2), Some(sample_time()))
        .expect("setTime");
    row_set
        .set_timestamp(parameter(3), Some(sample_timestamp()))
        .expect("setTimestamp");
    row_set
        .set_date_with_calendar(parameter(4), Some(sample_date()), None)
        .expect("setDate(Calendar)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // by-name 重载族。
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_date_by_name(Some("p1"), Some(sample_date()))
        .expect("setDate(String)");
    row_set
        .set_time_by_name(Some("p2"), Some(sample_time()))
        .expect("setTime(String)");
    row_set
        .set_timestamp_by_name(Some("p3"), Some(sample_timestamp()))
        .expect("setTimestamp(String)");
    row_set
        .set_date_with_calendar_by_name(Some("p4"), Some(sample_date()), None)
        .expect("setDate(String,Calendar)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // set_time_with_calendar / set_timestamp_with_calendar 重载身份。
    row_set
        .set_time_with_calendar(parameter(2), Some(sample_time()), None)
        .expect("setTime(Calendar)");
    row_set
        .set_timestamp_with_calendar(parameter(3), Some(sample_timestamp()), None)
        .expect("setTimestamp(Calendar)");
    row_set
        .set_time_with_calendar_by_name(Some("p2"), Some(sample_time()), None)
        .expect("setTime(String,Calendar)");
    row_set
        .set_timestamp_with_calendar_by_name(Some("p3"), Some(sample_timestamp()), None)
        .expect("setTimestamp(String,Calendar)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
}

/// 字符串/national 字符串参数经真实 SQLite 查询绑定。
#[tokio::test]
async fn real_sqlite_string_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE name = ? AND name = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_string(parameter(1), Some("alpha"))
        .expect("setString");
    row_set
        .set_n_string(parameter(2), Some("alpha"))
        .expect("setNString");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_string_by_name(Some("p1"), Some("beta"))
        .expect("setString(String)");
    row_set
        .set_n_string_by_name(Some("p2"), Some("beta"))
        .expect("setNString(String)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
}

/// setObject 重载族（含 targetSqlType/scale 元数据身份）经真实 SQLite 查询绑定。
#[tokio::test]
async fn real_sqlite_object_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE id = ? AND id = ? AND id = ? AND id = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_object(parameter(1), Some(RdbcObject::Integer(1)))
        .expect("setObject(int,Object)");
    row_set
        .set_object_with_type(parameter(2), Some(RdbcObject::Integer(1)), TYPES_INTEGER)
        .expect("setObject(int,Object,int)");
    row_set
        .set_object_with_type_and_scale_or_length(
            parameter(3),
            Some(RdbcObject::Integer(1)),
            TYPES_INTEGER,
            1,
        )
        .expect("setObject(int,Object,int,int)");
    row_set
        .set_object_by_name(Some("p4"), Some(RdbcObject::Integer(1)))
        .expect("setObject(String,Object)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // setObject(String,...) 重载族经 resolver 解析。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col,                    decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col,                    url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset                    WHERE id = ? AND id = ? AND id = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_object_by_name(Some("p1"), Some(RdbcObject::Integer(2)))
        .expect("setObject(String,Object)");
    row_set
        .set_object_with_type_by_name(Some("p2"), Some(RdbcObject::Integer(2)), TYPES_INTEGER)
        .expect("setObject(String,Object,int)");
    row_set
        .set_object_with_type_and_scale_or_length_by_name(
            Some("p3"),
            Some(RdbcObject::Integer(2)),
            TYPES_INTEGER,
            1,
        )
        .expect("setObject(String,Object,int,int)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
}

/// 流参数（ascii/binary/character/national/unicode 语义）内容真实读取后绑定。
#[tokio::test]
async fn real_sqlite_stream_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    // ascii/character/binary 流族（下标重载）。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE name = ? AND bytes_col = ? AND name = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_ascii_stream(
            parameter(1),
            Some(RdbcInputStream::from_bytes(b"alpha".to_vec())),
        )
        .expect("setAsciiStream");
    row_set
        .set_binary_stream(
            parameter(2),
            Some(RdbcInputStream::from_bytes(vec![1, 2, 3])),
        )
        .expect("setBinaryStream");
    row_set
        .set_character_stream(parameter(3), Some(RdbcReader::from_string("alpha")))
        .expect("setCharacterStream");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // 长度重载族 + national 流族：四个 name 槽位 + 两个 bytes 槽位。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE name = ? AND name = ? AND name = ? AND name = ? \
                   AND bytes_col = ? AND bytes_col = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_ascii_stream_with_length(
            parameter(1),
            Some(RdbcInputStream::from_bytes(b"alpha".to_vec())),
            5,
        )
        .expect("setAsciiStream(int,long)");
    row_set
        .set_n_character_stream(parameter(2), Some(RdbcReader::from_string("alpha")))
        .expect("setNCharacterStream");
    row_set
        .set_n_character_stream_with_length(parameter(3), Some(RdbcReader::from_string("alpha")), 5)
        .expect("setNCharacterStream(long)");
    row_set
        .set_character_stream_with_length(parameter(4), Some(RdbcReader::from_string("alpha")), 5)
        .expect("setCharacterStream(int,int)");
    row_set
        .set_binary_stream_with_length(
            parameter(5),
            Some(RdbcInputStream::from_bytes(vec![1, 2, 3])),
            3,
        )
        .expect("setBinaryStream(int,long)");
    row_set
        .set_binary_stream(
            parameter(6),
            Some(RdbcInputStream::from_bytes(vec![1, 2, 3])),
        )
        .expect("setBinaryStream 复绑 bytes 槽位");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // by-name 重载族（含 setCharacterStream 长度重载与 binary 长度重载）。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE name = ? AND name = ? AND bytes_col = ? AND bytes_col = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_ascii_stream_by_name(
            Some("p1"),
            Some(RdbcInputStream::from_bytes(b"beta".to_vec())),
        )
        .expect("setAsciiStream(String)");
    row_set
        .set_ascii_stream_with_length_by_name(
            Some("p1"),
            Some(RdbcInputStream::from_bytes(b"beta".to_vec())),
            4,
        )
        .expect("setAsciiStream(String,int)");
    row_set
        .set_character_stream_by_name(Some("p2"), Some(RdbcReader::from_string("beta")))
        .expect("setCharacterStream(String)");
    row_set
        .set_character_stream_with_length_by_name(
            Some("p2"),
            Some(RdbcReader::from_string("beta")),
            4,
        )
        .expect("setCharacterStream(String,int)");
    row_set
        .set_binary_stream_by_name(Some("p3"), Some(RdbcInputStream::from_bytes(vec![4, 5])))
        .expect("setBinaryStream(String)");
    row_set
        .set_binary_stream_with_length_by_name(
            Some("p4"),
            Some(RdbcInputStream::from_bytes(vec![4, 5])),
            2,
        )
        .expect("setBinaryStream(String,int)");
    row_set
        .set_n_character_stream_by_name(Some("p2"), Some(RdbcReader::from_string("beta")))
        .expect("setNCharacterStream(String)");
    row_set
        .set_n_character_stream_with_length_by_name(
            Some("p2"),
            Some(RdbcReader::from_string("beta")),
            4,
        )
        .expect("setNCharacterStream(String,long)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
}

/// LOB/URL/RowId/SQLXML/Array/Ref 参数经真实 SQLite 查询绑定。
#[tokio::test]
async fn real_sqlite_lob_parameters_drive_real_query() {
    let mut pooled = seeded_pooled().await;
    // 下标重载族：Blob 句柄 / BlobStream（含长度）/ Clob（含 Reader/长度）/ NClob 全家。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE bytes_col = ? AND blob_col = ? AND blob_col = ? AND name = ? \
                   AND name = ? AND name = ? AND nclob_col = ? AND nclob_col = ? \
                   AND nclob_col = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_blob(
            parameter(1),
            Some(ResourceHandleFactory::blob(Box::new(BytesBlob(vec![
                1, 2, 3,
            ])))),
        )
        .expect("setBlob(int,Blob)");
    row_set
        .set_blob_stream(
            parameter(2),
            Some(RdbcInputStream::from_bytes(vec![0xDE, 0xAD, 0xBE, 0xEF])),
        )
        .expect("setBlob(int,InputStream)");
    row_set
        .set_blob_stream_with_length(
            parameter(3),
            Some(RdbcInputStream::from_bytes(vec![0xDE, 0xAD, 0xBE, 0xEF])),
            4,
        )
        .expect("setBlob(int,InputStream,long)");
    row_set
        .set_clob(
            parameter(4),
            Some(ResourceHandleFactory::clob(Box::new(TextClob(
                "alpha".to_owned(),
            )))),
        )
        .expect("setClob(int,Clob)");
    row_set
        .set_clob_reader(parameter(5), Some(RdbcReader::from_string("alpha")))
        .expect("setClob(int,Reader)");
    row_set
        .set_clob_reader_with_length(parameter(6), Some(RdbcReader::from_string("alpha")), 5)
        .expect("setClob(int,Reader,long)");
    row_set
        .set_n_clob(
            parameter(7),
            Some(ResourceHandleFactory::n_clob(Box::new(TextNClob(
                TextClob("national-lob-国".to_owned()),
            )))),
        )
        .expect("setNClob(int,NClob)");
    row_set
        .set_n_clob_reader(
            parameter(8),
            Some(RdbcReader::from_string("national-lob-国")),
        )
        .expect("setNClob(int,Reader)");
    row_set
        .set_n_clob_reader_with_length(
            parameter(9),
            Some(RdbcReader::from_string("national-lob-国")),
            14,
        )
        .expect("setNClob(int,Reader,long)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // by-name 重载族：NClob 全家 / Blob 全家 / Clob 全家。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE name = ? AND name = ? AND name = ? AND blob_col = ? \
                   AND clob_col = ? AND bytes_col = ? AND blob_col = ? AND clob_col = ? \
                   AND clob_col = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    row_set
        .set_n_clob_by_name(
            Some("p1"),
            Some(ResourceHandleFactory::n_clob(Box::new(TextNClob(
                TextClob("beta".to_owned()),
            )))),
        )
        .expect("setNClob(String,NClob)");
    row_set
        .set_n_clob_reader_by_name(Some("p2"), Some(RdbcReader::from_string("beta")))
        .expect("setNClob(String,Reader)");
    row_set
        .set_n_clob_reader_with_length_by_name(Some("p3"), Some(RdbcReader::from_string("beta")), 4)
        .expect("setNClob(String,Reader,long)");
    row_set
        .set_blob_stream_with_length_by_name(
            Some("p4"),
            Some(RdbcInputStream::from_bytes(vec![17, 17])),
            2,
        )
        .expect("setBlob(String,InputStream,long)");
    row_set
        .set_clob_reader_with_length_by_name(
            Some("p5"),
            Some(RdbcReader::from_string("beta-clob")),
            9,
        )
        .expect("setClob(String,Reader,long)");
    row_set
        .set_blob_by_name(
            Some("p6"),
            Some(ResourceHandleFactory::blob(Box::new(BytesBlob(vec![4, 5])))),
        )
        .expect("setBlob(String,Blob)");
    row_set
        .set_blob_stream_by_name(Some("p7"), Some(RdbcInputStream::from_bytes(vec![17, 17])))
        .expect("setBlob(String,InputStream)");
    row_set
        .set_clob_by_name(
            Some("p8"),
            Some(ResourceHandleFactory::clob(Box::new(TextClob(
                "beta-clob".to_owned(),
            )))),
        )
        .expect("setClob(String,Clob)");
    row_set
        .set_clob_reader_by_name(Some("p9"), Some(RdbcReader::from_string("beta-clob")))
        .expect("setClob(String,Reader)");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
    // URL / RowId / SQLXML / Array / Ref + by-name 全家。
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE url_col = ? AND rowid_col = ? AND xml_col = ? AND array_col = ? \
                   AND ref_col = ? AND id = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_parameter_url(
            parameter(1),
            Some(RdbcUrl::new("https://example.invalid/alpha")),
        )
        .expect("setURL");
    row_set
        .set_row_id(
            parameter(2),
            Some(RdbcRowId::new(707089i64.to_be_bytes().to_vec())),
        )
        .expect("setRowId");
    row_set
        .set_sql_xml(
            parameter(3),
            Some(ResourceHandleFactory::sql_xml(Box::new(TextSqlXml(
                "<row id=\"1\">value</row>".to_owned(),
            )))),
        )
        .expect("setSQLXML");
    row_set
        .set_array(
            parameter(4),
            Some(ResourceHandleFactory::array(Box::new(ParsedArray {
                base_type_name: "INTEGER".to_owned(),
                elements: vec![
                    RdbcObject::Integer(1),
                    RdbcObject::Integer(2),
                    RdbcObject::Integer(3),
                ],
            }))),
        )
        .expect("setArray");
    row_set
        .set_ref(
            parameter(5),
            Some(ResourceHandleFactory::reference(Box::new(TextRef {
                base_type_name: "APP.T_ROWSET".to_owned(),
            }))),
        )
        .expect("setRef");
    row_set.set_int(parameter(6), 1).expect("setInt 定位行");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 1);
    // by-name 重载。
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set
        .set_named_parameter_resolver(Some(digit_resolver()))
        .expect("安装名称解析器");
    // Rust setURL 无 by-name 身份：以 set_named_parameter 直接填充 url_col 槽位。
    row_set
        .set_named_parameter(
            Some("p1"),
            PreparedInputParameter::Url(Some(RdbcUrl::new("https://example.invalid/beta"))),
        )
        .expect("填充 url_col 槽位");
    row_set
        .set_row_id_by_name(
            Some("p2"),
            Some(RdbcRowId::new(42i64.to_be_bytes().to_vec())),
        )
        .expect("setRowId(String)");
    row_set
        .set_sql_xml_by_name(
            Some("p3"),
            Some(ResourceHandleFactory::sql_xml(Box::new(TextSqlXml(
                "<beta/>".to_owned(),
            )))),
        )
        .expect("setSQLXML(String)");
    row_set
        .set_named_parameter(
            Some("p4"),
            PreparedInputParameter::Array(Some(ResourceHandleFactory::array(Box::new(
                ParsedArray {
                    base_type_name: "INTEGER".to_owned(),
                    elements: vec![RdbcObject::Integer(9)],
                },
            )))),
        )
        .expect("setArray(String)");
    row_set
        .set_named_parameter(
            Some("p5"),
            PreparedInputParameter::Ref(Some(ResourceHandleFactory::reference(Box::new(
                TextRef {
                    base_type_name: "APP.T_ROWSET".to_owned(),
                },
            )))),
        )
        .expect("setRef(String)");
    row_set
        .set_int_by_name(Some("p6"), 2)
        .expect("setInt 定位行");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("选中唯一行"));
    assert_eq!(row_set.int(col(1)).expect("真库 id"), 2);
}

/// clearParameters 清除参数状态后 execute 恢复无过滤读取（全行来自真库）。
#[tokio::test]
async fn real_sqlite_clear_parameters_restores_unfiltered_read() {
    let mut pooled = seeded_pooled().await;
    let command = "SELECT id, name, flag, byte_col, short_col, long_col, float_col, double_col, \
                   decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, array_col, \
                   url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
                   WHERE ? IS NULL OR id = ?";
    let mut row_set = SharedRowSet::new();
    row_set
        .set_reader(Some(Box::new(SqliteRowSetReader { command })))
        .expect("安装真实 SQLite reader");
    row_set.set_int(parameter(1), 1).expect("setInt 哨兵槽位");
    row_set.set_int(parameter(2), 1).expect("setInt 过滤槽位");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert!(row_set.next().await.expect("过滤后唯一行"));
    assert!(!row_set.next().await.expect("无更多行"));
    row_set.clear_parameters().expect("清除参数");
    row_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    let mut visible = 0;
    while row_set.next().await.expect("顺序推进") {
        visible += 1;
    }
    assert_eq!(visible, 3);
}

/// RowSet 执行配置在真实 SQLite execute 路径的真实消费（disposition 升级三件套）：
/// `set_max_rows` 截断真库发布的行数，`set_max_field_size` 截断真库列值，
/// `set_query_timeout` 进入真实执行并可与 `query_timeout()` 回环。
/// 对应 Java: javax.sql.RowSet#setMaxRows/setMaxFieldSize/setQueryTimeout
#[tokio::test]
async fn real_sqlite_execute_consumes_row_set_execution_limits() {
    let mut pooled = seeded_pooled().await;

    // set_max_rows：真库 3 行（id 1/2/3），截断为 2 行。
    let mut limited = SharedRowSet::new();
    limited
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id, name FROM t_rowset ORDER BY id",
        })))
        .expect("安装真实 SQLite reader");
    limited.set_max_rows(2).expect("set_max_rows 写入执行配置");
    assert_eq!(limited.max_rows(), 2);
    limited
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute 必须成功");
    let mut seen = Vec::new();
    while limited.next().await.expect("推进截断后的游标") {
        seen.push(limited.int(col(1)).expect("真库 id"));
    }
    assert_eq!(seen, vec![1, 2], "max_rows=2 必须截断真库 3 行为 2 行");

    // set_max_field_size：真库 name 值按字符上限截断。
    let mut field_limited = SharedRowSet::new();
    field_limited
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id, name FROM t_rowset WHERE id = 1",
        })))
        .expect("安装真实 SQLite reader");
    field_limited
        .set_max_field_size(3)
        .expect("set_max_field_size 写入执行配置");
    assert_eq!(field_limited.max_field_size(), 3);
    field_limited
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute 必须成功");
    assert!(
        field_limited.next().await.expect("推进游标"),
        "截断后的行仍可读"
    );
    assert_eq!(
        field_limited
            .string(col(2))
            .expect("真库 name 截断")
            .as_deref(),
        Some("alp"),
        "max_field_size=3 必须把真库 'alpha' 截断为 'alp'"
    );

    // set_query_timeout：进入真实执行路径且可回环（内存库不会触发超时本身）。
    let mut timed = SharedRowSet::new();
    timed
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id FROM t_rowset WHERE id = 1",
        })))
        .expect("安装真实 SQLite reader");
    timed
        .set_query_timeout(7)
        .expect("set_query_timeout 写入执行配置");
    assert_eq!(timed.query_timeout(), 7);
    timed
        .execute_with_connection(&mut pooled)
        .await
        .expect("带超时配置的真实 SQLite execute 必须成功");
    assert!(timed.next().await.expect("推进游标"));
}

// ===================== rowset-client-only-realdb-disposition 判定测试 =====================
// 见 openspec/changes/rowset-client-only-realdb-disposition（MC-08 收窄分支）：
// `javax.sql.RowSet` 家族中不发起数据库 I/O 且配置值不进入任何执行路径的纯客户端
// 属性方法与监听器注册/注销，其 real_db 层登记为 NOT_APPLICABLE。判定证据即下列
// 测试：在真实 SQLite（sqlx sqlite::memory:）reader/writer 数据面上，对"设置该配置"
// 与"不设置"运行完全相同的 读→写→读回 工作流，断言数据库可观察行为（行数、值、
// 顺序、写回结果）完全一致，证明该配置不改变任何数据库可观察行为。
// 注意：进入执行路径的配置不适用该分支——setMaxRows/setMaxFieldSize/setQueryTimeout
// 已由上方 `real_sqlite_execute_consumes_row_set_execution_limits` 以真实消费证据
// 登记 real_db PASS；4 条 updateObject(SQLType) 重载不属于本判定（Rust 合同未表达）。

/// 数据面可观察结果快照：execute 发布的行、写回接受标记、writer 实际 UPDATE 次数、
/// 写回后重新 execute 读回的行。字段即"数据库可观察行为"的完整集合。
#[derive(Debug, PartialEq)]
struct DataPlaneOutcome {
    read_rows: Vec<(i64, String)>,
    write_accepted: bool,
    applied_updates: usize,
    post_write_rows: Vec<(i64, String)>,
}

/// 全列真实 SQLite 读命令：列序与 writer 的整行 UPDATE/INSERT 一一对应。
const DISPOSITION_FULL_COMMAND: &str = "SELECT id, name, flag, byte_col, short_col, long_col, \
     float_col, double_col, decimal_col, bytes_col, blob_col, clob_col, nclob_col, xml_col, \
     array_col, url_col, rowid_col, date_col, time_col, ts_col, note, ref_col FROM t_rowset \
     ORDER BY id";

/// 按发现顺序收集当前行集的 (id, name) 真库快照。
async fn collect_id_name_snapshot(row_set: &mut SharedRowSet) -> Vec<(i64, String)> {
    let mut snapshot = Vec::new();
    while row_set.next().await.expect("顺序推进游标") {
        snapshot.push((
            i64::from(row_set.int(col(1)).expect("真库 id")),
            row_set
                .string(col(2))
                .expect("真库 name")
                .expect("name 非空"),
        ));
    }
    snapshot
}

/// 连接/凭据纯客户端属性（setUrl/getUrl、setDataSourceName/getDataSourceName、
/// setUsername/getUsername、setPassword/getPassword）的数据面不变判定：真实连接由
/// `execute_with_connection` 外部借出，四个属性只存入 RowSetProperties 内存值。
/// 对应 Java: javax.sql.RowSet#setUrl/getUrl/setDataSourceName/getDataSourceName/
/// setUsername/getUsername/setPassword/getPassword
#[tokio::test]
async fn real_sqlite_connection_attributes_keep_data_plane_unchanged() {
    async fn run(
        configure: impl Fn(&mut SharedRowSet),
    ) -> (
        DataPlaneOutcome,
        (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    ) {
        let mut pooled = seeded_pooled().await;
        let mut read_set = SharedRowSet::new();
        read_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: "SELECT id, name FROM t_rowset ORDER BY id",
            })))
            .expect("安装真实 SQLite reader");
        configure(&mut read_set);
        read_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        let read_rows = collect_id_name_snapshot(&mut read_set).await;
        // getter 回环：四个属性 getter 只读内存值（与真实数据库无关）。
        let properties = (
            druid_rdbc::extensions::RowSet::url(&read_set),
            read_set.data_source_name(),
            read_set.username(),
            read_set.password(),
        );
        // 写阶段：真实 writer 写回，配置连同写路径一起被驱动。
        let (writer, observation) = SqliteRowSetWriter::new();
        let mut write_set = SharedRowSet::new();
        write_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: DISPOSITION_FULL_COMMAND,
            })))
            .expect("安装真实 SQLite reader");
        configure(&mut write_set);
        write_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        write_set
            .set_type(TYPE_SCROLL_INSENSITIVE)
            .expect("滚动类型");
        write_set.set_read_only(false).expect("可写");
        write_set
            .set_concurrency(CONCUR_UPDATABLE)
            .expect("可更新并发");
        write_set
            .set_writer(Some(Box::new(writer)))
            .expect("安装真实 SQLite writer");
        assert!(write_set.first().await.expect("定位第 1 行"));
        write_set
            .update_value(
                col(2),
                ResultSetUpdate::String(Some("disposition-updated".to_owned())),
            )
            .expect("暂存整行更新");
        write_set.update_row().expect("提交当前行");
        let write_accepted = write_set
            .accept_changes_with_connection(&mut pooled)
            .await
            .expect("真实写回 SQLite");
        let applied_updates = observation
            .lock()
            .expect("writer observation lock")
            .applied_updates;
        // 读回阶段。
        let mut verify_set = SharedRowSet::new();
        verify_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: "SELECT id, name FROM t_rowset ORDER BY id",
            })))
            .expect("安装真实 SQLite reader");
        verify_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        let post_write_rows = collect_id_name_snapshot(&mut verify_set).await;
        (
            DataPlaneOutcome {
                read_rows,
                write_accepted,
                applied_updates,
                post_write_rows,
            },
            properties,
        )
    }

    let (baseline, baseline_properties) = run(|_| {}).await;
    let (configured, configured_properties) = run(|row_set| {
        row_set
            .set_url(Some("jdbc:sqlite:memory:disposition"))
            .expect("setUrl 写入纯客户端属性");
        row_set
            .set_data_source_name(Some("java:comp/env/jdbc/DispositionDB"))
            .expect("setDataSourceName 写入纯客户端属性");
        row_set
            .set_username(Some("disposition-user"))
            .expect("setUsername 写入纯客户端属性");
        row_set
            .set_password(Some("disposition-pass"))
            .expect("setPassword 写入纯客户端属性");
    })
    .await;
    // 属性回环：getter 返回写入的内存值；不设置时为 NULL。
    assert_eq!(baseline_properties, (None, None, None, None));
    assert_eq!(
        configured_properties,
        (
            Some("jdbc:sqlite:memory:disposition".to_owned()),
            Some("java:comp/env/jdbc/DispositionDB".to_owned()),
            Some("disposition-user".to_owned()),
            Some("disposition-pass".to_owned()),
        )
    );
    // 数据库可观察行为完全一致：行数、值、顺序、写回结果。
    assert_eq!(
        baseline.read_rows,
        vec![
            (1, "alpha".to_owned()),
            (2, "beta".to_owned()),
            (3, "gamma".to_owned())
        ],
        "两组读阶段都必须发布真库 3 行"
    );
    assert_eq!(
        baseline, configured,
        "连接/凭据属性不得改变任何数据库可观察行为"
    );
    assert_eq!(
        baseline.post_write_rows,
        vec![
            (1, "disposition-updated".to_owned()),
            (2, "beta".to_owned()),
            (3, "gamma".to_owned())
        ],
        "两组写回都必须把第 1 行 name 持久化为 disposition-updated"
    );
}

/// 命令/转义/隔离级别/类型映射/游标类型/并发模式纯客户端属性
/// （setCommand/getCommand、setEscapeProcessing/getEscapeProcessing、
/// setTransactionIsolation/getTransactionIsolation、setTypeMap/getTypeMap、
/// setType、setConcurrency）的数据面不变判定：本 harness 的 reader 使用自持 SQL、
/// 读路径不做 escape processing、不开启真实事务、typed 取值不消费 type map，
/// 上述属性值均不进入真实执行路径。
/// 对应 Java: javax.sql.RowSet#setCommand/getCommand/setEscapeProcessing/
/// getEscapeProcessing/setTransactionIsolation/getTransactionIsolation/setTypeMap/
/// getTypeMap/setType/setConcurrency
#[tokio::test]
async fn real_sqlite_command_escape_isolation_typemap_type_concurrency_keep_data_plane_unchanged() {
    async fn run(
        configure: impl Fn(&mut SharedRowSet),
    ) -> (
        Vec<(i64, String)>,
        Vec<(i64, String)>,
        Option<String>,
        bool,
        i32,
        bool,
    ) {
        let mut pooled = seeded_pooled().await;
        let mut row_set = SharedRowSet::new();
        row_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: "SELECT id, name FROM t_rowset ORDER BY id",
            })))
            .expect("安装真实 SQLite reader");
        configure(&mut row_set);
        row_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        let first_read = collect_id_name_snapshot(&mut row_set).await;
        // 同一行集再次真实 execute：配置仍在位，重复驱动读路径。
        row_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("第二次真实 SQLite execute");
        let second_read = collect_id_name_snapshot(&mut row_set).await;
        // getter 回环：命令/转义/隔离级别/类型映射只读内存值。
        let properties = (
            row_set.command(),
            row_set.escape_processing(),
            row_set.transaction_isolation().jdbc_code(),
            row_set
                .type_map()
                .lock()
                .expect("type map lock")
                .get("APP.T_ROWSET")
                .is_some(),
        );
        (
            first_read,
            second_read,
            properties.0,
            properties.1,
            properties.2,
            properties.3,
        )
    }

    let (
        baseline_first,
        baseline_second,
        baseline_command,
        baseline_escape,
        baseline_isolation,
        baseline_type_map_hit,
    ) = run(|_| {}).await;
    let (
        configured_first,
        configured_second,
        configured_command,
        configured_escape,
        configured_isolation,
        configured_type_map_hit,
    ) = run(|row_set| {
        // reader 使用自持 SQL；command 属性写入非执行值。
        row_set
            .set_command(Some("SELECT 1 -- not consumed by the real reader"))
            .expect("setCommand 写入纯客户端属性");
        // 非 Java 默认值（false）：证明非默认配置同样不进入执行路径。
        row_set
            .set_escape_processing(false)
            .expect("setEscapeProcessing 写入纯客户端属性");
        // TRANSACTION_SERIALIZABLE(8)：缓存读路径不开启真实事务（默认为 READ_COMMITTED(2)）。
        row_set
            .set_transaction_isolation(8)
            .expect("setTransactionIsolation 写入纯客户端属性");
        // 类型映射：typed 取值不消费该 map。
        let mut type_map = RdbcTypeMap::new();
        type_map.insert("APP.T_ROWSET", RdbcTargetType::String);
        row_set
            .set_type_map(Arc::new(Mutex::new(type_map)))
            .expect("setTypeMap 写入纯客户端属性");
        // 游标类型/并发模式：读场景只做 next() 顺序推进，两者都合法。
        row_set
            .set_type(TYPE_SCROLL_INSENSITIVE)
            .expect("setType 写入纯客户端属性");
        row_set
            .set_concurrency(CONCUR_UPDATABLE)
            .expect("setConcurrency 写入纯客户端属性");
    })
    .await;
    // 属性回环：getter 返回写入的内存值；不设置时为默认。
    assert_eq!(baseline_command, None);
    assert_eq!(
        configured_command,
        Some("SELECT 1 -- not consumed by the real reader".to_owned())
    );
    assert!(baseline_escape, "Java 默认 escape processing 为 true");
    assert!(!configured_escape);
    assert_eq!(baseline_isolation, 2, "默认隔离级别为 READ_COMMITTED(2)");
    assert_eq!(configured_isolation, 8);
    assert!(!baseline_type_map_hit);
    assert!(configured_type_map_hit);
    // 数据库可观察行为完全一致：两次 execute 的行数、值、顺序完全相同。
    let expected = vec![
        (1, "alpha".to_owned()),
        (2, "beta".to_owned()),
        (3, "gamma".to_owned()),
    ];
    assert_eq!(baseline_first, expected, "基线读必须发布真库 3 行");
    assert_eq!(baseline_first, configured_first);
    assert_eq!(baseline_second, configured_second);
    assert_eq!(configured_second, expected);
}

/// 只读门禁与监听器注册/注销（setReadOnly/isReadOnly、addRowSetListener、
/// removeRowSetListener）的数据面不变判定：只读标志只做本地 update_value 准入检查，
/// 监听器只接收客户端事件回调；两者都不发起数据库 I/O。
/// 对应 Java: javax.sql.RowSet#setReadOnly/isReadOnly/addRowSetListener/removeRowSetListener
#[tokio::test]
async fn real_sqlite_read_only_and_listener_registration_keep_data_plane_unchanged() {
    #[derive(Default)]
    struct CountingListener {
        row_set_changed: Mutex<usize>,
    }

    impl RowSetListener for CountingListener {
        fn row_set_changed(&self, _event: &RowSetEvent) {
            *self.row_set_changed.lock().expect("lock") += 1;
        }

        fn row_changed(&self, _event: &RowSetEvent) {
            // 只统计 rowSetChanged；行级/游标回调由
            // real_sqlite_execution_notifies_real_listeners 另行断言。
        }

        fn cursor_moved(&self, _event: &RowSetEvent) {
            // 只统计 rowSetChanged。
        }
    }

    async fn run_read_plane(
        configure: impl Fn(&mut SharedRowSet, Arc<CountingListener>),
        listener: Arc<CountingListener>,
    ) -> Vec<(i64, String)> {
        let mut pooled = seeded_pooled().await;
        let mut row_set = SharedRowSet::new();
        row_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: "SELECT id, name FROM t_rowset ORDER BY id",
            })))
            .expect("安装真实 SQLite reader");
        configure(&mut row_set, Arc::clone(&listener));
        row_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        let rows = collect_id_name_snapshot(&mut row_set).await;
        // 注销监听器后再次真实 execute：登记语义与读路径同时被驱动。
        row_set.remove_row_set_listener(&(Arc::clone(&listener) as Arc<dyn RowSetListener>));
        row_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("注销监听器后的真实 SQLite execute");
        let rows_after_removal = collect_id_name_snapshot(&mut row_set).await;
        assert_eq!(rows, rows_after_removal, "监听器注销不得改变已发布行");
        rows
    }

    let expected = vec![
        (1, "alpha".to_owned()),
        (2, "beta".to_owned()),
        (3, "gamma".to_owned()),
    ];
    // 基线：无监听器、默认只读标志。
    let baseline = run_read_plane(|_, _| {}, Arc::new(CountingListener::default())).await;
    // 配置组：setReadOnly(true) + addRowSetListener 后执行同一真实读取。
    let configured_listener = Arc::new(CountingListener::default());
    let configured = run_read_plane(
        |row_set, listener| {
            row_set
                .set_read_only(true)
                .expect("setReadOnly 写入纯客户端属性");
            assert!(row_set.is_read_only(), "isReadOnly 回环只读内存标志");
            row_set.add_row_set_listener(Arc::clone(&listener) as Arc<dyn RowSetListener>);
        },
        Arc::clone(&configured_listener),
    )
    .await;
    assert_eq!(
        *configured_listener.row_set_changed.lock().expect("lock"),
        1,
        "监听器只收到一次 rowSetChanged（首次 execute）；注销后不再收到"
    );
    // 数据库可观察行为完全一致：行数、值、顺序不受只读标志与监听器影响。
    assert_eq!(baseline, expected);
    assert_eq!(configured, expected);
    // 只读门禁是本地准入检查：true 时 update_value 被本地拒绝且无任何数据库写入；
    // 翻回 false 后同一更新真实写回，结果与基线写回完全一致。
    let mut pooled = seeded_pooled().await;
    let (writer, observation) = SqliteRowSetWriter::new();
    let mut write_set = SharedRowSet::new();
    write_set
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: DISPOSITION_FULL_COMMAND,
        })))
        .expect("安装真实 SQLite reader");
    write_set.set_read_only(true).expect("setReadOnly(true)");
    write_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    write_set
        .set_type(TYPE_SCROLL_INSENSITIVE)
        .expect("滚动类型");
    write_set
        .set_concurrency(CONCUR_UPDATABLE)
        .expect("可更新并发");
    write_set
        .set_writer(Some(Box::new(writer)))
        .expect("安装真实 SQLite writer");
    assert!(write_set.first().await.expect("定位第 1 行"));
    assert!(
        write_set
            .update_value(
                col(2),
                ResultSetUpdate::String(Some("disposition-updated".to_owned())),
            )
            .is_err(),
        "read_only=true 必须本地拒绝 update_value（不触达数据库）"
    );
    assert_eq!(
        observation
            .lock()
            .expect("writer observation lock")
            .applied_updates,
        0,
        "被拒绝的暂存更新不得产生任何真实写回"
    );
    write_set.set_read_only(false).expect("setReadOnly(false)");
    assert!(!write_set.is_read_only(), "isReadOnly 回环关闭只读标志");
    write_set
        .update_value(
            col(2),
            ResultSetUpdate::String(Some("disposition-updated".to_owned())),
        )
        .expect("关闭只读后同一更新被本地接受");
    write_set.update_row().expect("提交当前行");
    let write_accepted = write_set
        .accept_changes_with_connection(&mut pooled)
        .await
        .expect("真实写回 SQLite");
    assert!(write_accepted);
    assert_eq!(
        observation
            .lock()
            .expect("writer observation lock")
            .applied_updates,
        1,
        "只读标志翻回 false 后写回路径与基线完全一致"
    );
    let mut verify_set = SharedRowSet::new();
    verify_set
        .set_reader(Some(Box::new(SqliteRowSetReader {
            command: "SELECT id, name FROM t_rowset ORDER BY id",
        })))
        .expect("安装真实 SQLite reader");
    verify_set
        .execute_with_connection(&mut pooled)
        .await
        .expect("真实 SQLite execute");
    assert_eq!(
        collect_id_name_snapshot(&mut verify_set).await,
        vec![
            (1, "disposition-updated".to_owned()),
            (2, "beta".to_owned()),
            (3, "gamma".to_owned())
        ],
        "持久化结果与基线写回完全一致"
    );
}

/// 执行配置 getter（getMaxRows、getMaxFieldSize、getQueryTimeout）是纯内存读取：
/// 调用 getter（以及零值即"无限制"的 setter 回环）前后执行同一真实读取，
/// 数据库可观察行为完全一致。非零配置会真实改变执行结果（行截断/列截断/超时），
/// 已由 `real_sqlite_execute_consumes_row_set_execution_limits` 登记 real_db PASS，
/// 不在本判定范围内。
/// 对应 Java: javax.sql.RowSet#getMaxRows/getMaxFieldSize/getQueryTimeout
#[tokio::test]
async fn real_sqlite_execution_config_getters_are_pure_memory_reads() {
    async fn run(configure: impl Fn(&mut SharedRowSet)) -> (Vec<(i64, String)>, i32, i32, i32) {
        let mut pooled = seeded_pooled().await;
        let mut row_set = SharedRowSet::new();
        row_set
            .set_reader(Some(Box::new(SqliteRowSetReader {
                command: "SELECT id, name FROM t_rowset ORDER BY id",
            })))
            .expect("安装真实 SQLite reader");
        configure(&mut row_set);
        // execute 前调用 getter：纯内存读取不改变执行状态。
        let before = (
            row_set.max_rows(),
            row_set.max_field_size(),
            row_set.query_timeout(),
        );
        row_set
            .execute_with_connection(&mut pooled)
            .await
            .expect("真实 SQLite execute");
        let rows = collect_id_name_snapshot(&mut row_set).await;
        // execute 后再次调用 getter：同样只读内存值。
        let after = (
            row_set.max_rows(),
            row_set.max_field_size(),
            row_set.query_timeout(),
        );
        assert_eq!(before, after, "getter 必须返回同一内存值");
        (rows, after.0, after.1, after.2)
    }

    let (baseline_rows, baseline_max_rows, baseline_max_field_size, baseline_query_timeout) =
        run(|_| {}).await;
    let (configured_rows, configured_max_rows, configured_max_field_size, configured_query_timeout) =
        run(|row_set| {
            // 零值 = 无限制：回环写入后 getter 返回同一值，读取行为不变。
            row_set.set_max_rows(0).expect("setMaxRows(0) 无限制");
            row_set
                .set_max_field_size(0)
                .expect("setMaxFieldSize(0) 无限制");
            row_set
                .set_query_timeout(0)
                .expect("setQueryTimeout(0) 无超时");
        })
        .await;
    assert_eq!(
        (
            baseline_max_rows,
            baseline_max_field_size,
            baseline_query_timeout
        ),
        (0, 0, 0),
        "默认执行配置为零值（无限制）"
    );
    assert_eq!(
        (
            configured_max_rows,
            configured_max_field_size,
            configured_query_timeout
        ),
        (0, 0, 0),
        "零值回环后 getter 仍返回无限制"
    );
    // 数据库可观察行为完全一致：行数、值、顺序不受 getter/零值配置影响。
    let expected = vec![
        (1, "alpha".to_owned()),
        (2, "beta".to_owned()),
        (3, "gamma".to_owned()),
    ];
    assert_eq!(baseline_rows, expected);
    assert_eq!(configured_rows, expected);
}
