//! `java.sql.ResultSet` 家族（导航、行状态、取值、更新、属性、Wrapper）的分层证据。
//!
//! 分层语义严格按 OpenSpec `rdbc-jdbc-method-conformance` 的事实源：
//! - `logical_proxy`：Java 接口方法由 RDBC canonical trait（`druid_rdbc::result_set::ResultSet`
//!   与 `ResultSetExt`）代理暴露。本文件通过 `&mut dyn ResultSet` trait object 调用方法
//!   并断言返回值，证明 canonical trait 真的暴露了该方法。
//! - `adapter`：同一方法在 druid-rdbc 的**具体后端实现**上真的被实现并被驱动。
//!   本文件直接驱动 `BufferedRowSet`（`impl ResultSet`，缓冲只读后端）与
//!   `SharedRowSet`（`impl ResultSet`，可更新行集后端）。
//!
//! 每个测试函数同时驱动两层，因此同一条 identity 可以登记 `logical_proxy` 与
//! `adapter` 两行；两行指向同一个真实存在的测试函数。
//!
//! 所有断言都来自真实执行结果：没有实际调用的方法不会被登记为 PASS。

use bigdecimal::BigDecimal;
use druid_rdbc::error::RdbcError;
use druid_rdbc::extensions::{
    BufferedRowSet, RowSet, RowSetInternal, RowSetMetaData, RowSetMetaDataBuffer, RowSetReader,
    RowSetWriter, SharedRowSet, SharedRowSetMetaData,
};
use druid_rdbc::resource::{
    Array, Blob, BlobPattern, Clob, ClobPattern, NClob, RdbcInputStream, RdbcOutputStream,
    RdbcReader, RdbcWriter, RdbcXmlRepresentationType, RdbcXmlResult, RdbcXmlSource, Ref,
    ResourceHandleFactory, ResourceOperations, SqlXml,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt, ResultSetUpdate};
use druid_rdbc::statement::{
    FetchDirection, ResultSetConcurrency, ResultSetHoldability, ResultSetType, Statement,
};
use druid_rdbc::types::{
    RdbcCalendar, RdbcCalendarArgument, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime,
    RdbcObject, RdbcRowId, RdbcString, RdbcTargetType, RdbcTypeMap, RdbcUrl, Row, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use std::any::TypeId;
use std::str::FromStr;

/// Java `java.sql.ResultSet.TYPE_SCROLL_INSENSITIVE`：分层导航测试需要可滚动游标。
const TYPE_SCROLL_INSENSITIVE: i32 = 1004;
/// Java `java.sql.ResultSet.CONCUR_UPDATABLE`：更新路径需要可更新并发模式。
const CONCUR_UPDATABLE: i32 = 1008;

/// 1-based 列下标。
fn column(index: usize) -> ColumnIndex {
    ColumnIndex::new(index).unwrap()
}

/// 测试使用的固定日期值。
fn sample_date() -> RdbcNaiveDate {
    RdbcNaiveDate::from_ymd_opt(2026, 7, 29).unwrap()
}

/// 测试使用的固定时间值。
fn sample_time() -> RdbcNaiveTime {
    RdbcNaiveTime::from_hms_nano_opt(13, 14, 15, 123_000_000).unwrap()
}

/// 测试使用的固定时间戳值。
fn sample_timestamp() -> RdbcNaiveDateTime {
    sample_date().and_time(sample_time())
}

/// 测试使用的固定 decimal 值。
fn sample_decimal() -> BigDecimal {
    BigDecimal::from_str("123.45").unwrap()
}

/// 构造带列标签的共享行集元数据。
fn metadata(labels: &[&str]) -> SharedRowSetMetaData {
    let mut meta = RowSetMetaDataBuffer::new();
    meta.set_column_count(labels.len() as i32).unwrap();
    for (offset, label) in labels.iter().enumerate() {
        meta.set_column_label(column(offset + 1), Some((*label).to_owned()))
            .unwrap();
    }
    SharedRowSetMetaData::new(Box::new(meta))
}

/// 读取器：按声明顺序发布固定行；每列一个 typed 对象值。
struct FixtureReader {
    meta: SharedRowSetMetaData,
    rows: Vec<Vec<RdbcObject>>,
}

#[async_trait::async_trait]
impl RowSetReader for FixtureReader {
    async fn read_data(&mut self, caller: &mut dyn RowSetInternal) -> Result<(), RdbcError> {
        caller.set_meta_data(self.meta.clone())?;
        {
            let row_set = caller.row_set();
            for row in &self.rows {
                row_set.move_to_insert_row()?;
                for (offset, value) in row.iter().enumerate() {
                    row_set
                        .update_value(column(offset + 1), ResultSetUpdate::Object(value.clone()))?;
                }
                row_set.insert_row()?;
                row_set.move_to_current_row()?;
            }
        }
        Ok(())
    }
}

/// 写入器：显式接受本地修改，回写成功后返回 true。
struct AcceptingWriter;

#[async_trait::async_trait]
impl RowSetWriter for AcceptingWriter {
    async fn write_data(&mut self, _caller: &mut dyn RowSetInternal) -> Result<bool, RdbcError> {
        Ok(true)
    }
}

/// 测试使用的可滚动、可更新两行行集；游标停在第 1 行，值分别为 (1,10) 与 (2,20)。
async fn shared_two_rows() -> SharedRowSet {
    let mut source = SharedRowSet::new();
    source
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1", "c2"]),
            rows: vec![
                vec![RdbcObject::Integer(1), RdbcObject::Integer(10)],
                vec![RdbcObject::Integer(2), RdbcObject::Integer(20)],
            ],
        })))
        .unwrap();
    source.set_writer(Some(Box::new(AcceptingWriter))).unwrap();
    source.execute().await.unwrap();
    source.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    source.set_read_only(false).unwrap();
    source.set_concurrency(CONCUR_UPDATABLE).unwrap();
    assert!(source.first().await.unwrap());
    source
}

/// 标量取值测试使用的列标签；顺序与列下标一一对应。
const SCALAR_LABELS: [&str; 15] = [
    "flag",
    "byte_col",
    "short_col",
    "int_col",
    "long_col",
    "float_col",
    "double_col",
    "text",
    "national_text",
    "bytes_col",
    "decimal_col",
    "date_col",
    "time_col",
    "timestamp_col",
    "null_col",
];

/// 构造已发布一行 typed 对象值的共享行集；游标停在第 1 行。
async fn shared_scalar_row_set() -> SharedRowSet {
    let rows = vec![vec![
        RdbcObject::Boolean(true),
        RdbcObject::Byte(-8),
        RdbcObject::Short(-300),
        RdbcObject::Integer(42),
        RdbcObject::Long(9_000_000_000),
        RdbcObject::Float(1.5),
        RdbcObject::Double(-2.5),
        RdbcObject::String("text".to_owned()),
        RdbcObject::NString("国字".to_owned()),
        RdbcObject::Bytes(vec![1, 2, 3]),
        RdbcObject::BigDecimal(sample_decimal()),
        RdbcObject::Date(sample_date()),
        RdbcObject::Time(sample_time()),
        RdbcObject::Timestamp(sample_timestamp()),
        RdbcObject::Scalar(Value::Null),
    ]];
    let mut source = SharedRowSet::new();
    source
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&SCALAR_LABELS),
            rows,
        })))
        .unwrap();
    source.execute().await.unwrap();
    source.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    assert!(source.first().await.unwrap());
    source
}

/// 构造带标签的单行缓冲结果集；值与 `SCALAR_LABELS` 一一对应；游标停在第 1 行。
fn buffered_scalar_row_set() -> BufferedRowSet {
    let row = Row::new(vec![
        Value::Bool(true),
        Value::Int(-8),
        Value::Int(-300),
        Value::Int(42),
        Value::Int(9_000_000_000),
        Value::Float(1.5),
        Value::Float(-2.5),
        Value::String("text".to_owned()),
        Value::String("国字".to_owned()),
        Value::Bytes(vec![1, 2, 3]),
        Value::Decimal(sample_decimal()),
        Value::Date(sample_date()),
        Value::Time(sample_time()),
        Value::Timestamp(sample_timestamp()),
        Value::Null,
    ]);
    let mut buffered = BufferedRowSet::with_column_labels(
        vec![row],
        SCALAR_LABELS
            .iter()
            .map(|label| (*label).to_owned())
            .collect(),
    );
    assert!(futures::executor::block_on(buffered.next()).unwrap());
    buffered
}

/// 构造可滚动的两行缓冲结果集；游标停在第 1 行，值分别为 (1,10) 与 (2,20)。
fn buffered_two_rows() -> BufferedRowSet {
    let rows = vec![
        Row::new(vec![Value::Int(1), Value::Int(10)]),
        Row::new(vec![Value::Int(2), Value::Int(20)]),
    ];
    let mut buffered =
        BufferedRowSet::with_column_labels(rows, vec!["c1".to_owned(), "c2".to_owned()]);
    assert!(futures::executor::block_on(buffered.next()).unwrap());
    buffered
}

/// 测试夹具资源：仅用于承载资源句柄身份，不承载内容。
///
/// 声明空能力集合；所有行为方法显式返回不支持错误，保持能力声明与行为一致。
#[derive(Debug)]
struct IdentityResource;

fn identity_resource_error() -> RdbcError {
    RdbcError::feature_not_supported("identity_fixture_resource")
}

/// 构造身份 Array 句柄。
fn identity_array() -> druid_rdbc::resource::RdbcArray {
    ResourceHandleFactory::array(Box::new(IdentityResource))
}

/// 构造身份 Blob 句柄。
fn identity_blob() -> druid_rdbc::resource::RdbcBlob {
    ResourceHandleFactory::blob(Box::new(IdentityResource))
}

/// 构造身份 Clob 句柄。
fn identity_clob() -> druid_rdbc::resource::RdbcClob {
    ResourceHandleFactory::clob(Box::new(IdentityResource))
}

/// 构造身份 NClob 句柄。
fn identity_n_clob() -> druid_rdbc::resource::RdbcNClob {
    ResourceHandleFactory::n_clob(Box::new(IdentityResource))
}

/// 构造身份 Ref 句柄。
fn identity_ref() -> druid_rdbc::resource::RdbcRef {
    ResourceHandleFactory::reference(Box::new(IdentityResource))
}

/// 构造身份 SQLXML 句柄。
fn identity_sql_xml() -> druid_rdbc::resource::RdbcSqlXml {
    ResourceHandleFactory::sql_xml(Box::new(IdentityResource))
}

#[async_trait::async_trait]
impl Blob for IdentityResource {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::empty()
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_bytes(&mut self, _position: i64, _length: i32) -> Result<Vec<u8>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn position_bytes(
        &mut self,
        _pattern: &[u8],
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn position_blob(
        &mut self,
        _pattern: BlobPattern<'_>,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_bytes(&mut self, _position: i64, _bytes: &[u8]) -> Result<i32, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_bytes_range(
        &mut self,
        _position: i64,
        _bytes: &[u8],
        _offset: i32,
        _length: i32,
    ) -> Result<i32, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_binary_stream(&mut self, _position: i64) -> Result<RdbcOutputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn truncate(&mut self, _length: i64) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_binary_stream_range(
        &mut self,
        _position: i64,
        _length: i64,
    ) -> Result<RdbcInputStream, RdbcError> {
        Err(identity_resource_error())
    }
}

#[async_trait::async_trait]
impl Clob for IdentityResource {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::empty()
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_sub_string(
        &mut self,
        _position: i64,
        _length: i32,
    ) -> Result<RdbcString, RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_ascii_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn position_string(
        &mut self,
        _pattern: &RdbcString,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn position_clob(
        &mut self,
        _pattern: ClobPattern<'_>,
        _start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_string(&mut self, _position: i64, _value: &RdbcString) -> Result<i32, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_string_range(
        &mut self,
        _position: i64,
        _value: &RdbcString,
        _offset: i32,
        _length: i32,
    ) -> Result<i32, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_ascii_stream(&mut self, _position: i64) -> Result<RdbcOutputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_character_stream(&mut self, _position: i64) -> Result<RdbcWriter, RdbcError> {
        Err(identity_resource_error())
    }

    async fn truncate(&mut self, _length: i64) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn get_character_stream_range(
        &mut self,
        _position: i64,
        _length: i64,
    ) -> Result<RdbcReader, RdbcError> {
        Err(identity_resource_error())
    }
}

impl NClob for IdentityResource {}

#[async_trait::async_trait]
impl Array for IdentityResource {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::empty()
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Err(identity_resource_error())
    }

    async fn base_type(&mut self) -> Result<i32, RdbcError> {
        Err(identity_resource_error())
    }

    async fn values(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn values_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn values_range(
        &mut self,
        _index: i64,
        _count: i32,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn values_range_with_type_map(
        &mut self,
        _index: i64,
        _count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn result_set(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn result_set_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn result_set_range(
        &mut self,
        _index: i64,
        _count: i32,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn result_set_range_with_type_map(
        &mut self,
        _index: i64,
        _count: i32,
        _type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Err(identity_resource_error())
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }
}

#[async_trait::async_trait]
impl Ref for IdentityResource {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::empty()
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Err(identity_resource_error())
    }

    async fn object(&mut self) -> Result<RdbcObject, RdbcError> {
        Err(identity_resource_error())
    }

    async fn object_with_type_map(
        &mut self,
        _type_map: &RdbcTypeMap,
    ) -> Result<RdbcObject, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_object(&mut self, _value: RdbcObject) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }
}

#[async_trait::async_trait]
impl SqlXml for IdentityResource {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::empty()
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_binary_stream(&mut self) -> Result<RdbcOutputStream, RdbcError> {
        Err(identity_resource_error())
    }

    async fn character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_character_stream(&mut self) -> Result<RdbcWriter, RdbcError> {
        Err(identity_resource_error())
    }

    async fn string(&mut self) -> Result<RdbcString, RdbcError> {
        Err(identity_resource_error())
    }

    async fn set_string(&mut self, _value: &RdbcString) -> Result<(), RdbcError> {
        Err(identity_resource_error())
    }

    async fn source(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlSource, RdbcError> {
        Err(identity_resource_error())
    }

    async fn result(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlResult, RdbcError> {
        Err(identity_resource_error())
    }
}

/// 资源取值测试使用的列标签；顺序与列下标一一对应。
const RESOURCE_LABELS: [&str; 9] = [
    "array_col",
    "blob_col",
    "clob_col",
    "nclob_col",
    "ref_col",
    "rowid_col",
    "sqlxml_col",
    "url_col",
    "null_col",
];

/// 构造已发布一行资源对象的共享行集；游标停在第 1 行。
///
/// 参数 `row` 是测试本地创建的资源对象；行集发布同一组句柄，
/// 以便断言资源句柄身份在读取路径上被保留（PartialEq 比较资源身份）。
async fn shared_resource_row_set(row: Vec<RdbcObject>) -> SharedRowSet {
    let mut source = SharedRowSet::new();
    source
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&RESOURCE_LABELS),
            rows: vec![row],
        })))
        .unwrap();
    source.execute().await.unwrap();
    source.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    assert!(source.first().await.unwrap());
    source
}

/// 构造已发布一行资源占位 NULL 的缓冲结果集；游标停在第 1 行。
fn buffered_null_resource_row_set() -> BufferedRowSet {
    let row = Row::new(
        (0..RESOURCE_LABELS.len())
            .map(|_| Value::Null)
            .collect::<Vec<_>>(),
    );
    let mut buffered = BufferedRowSet::with_column_labels(
        vec![row],
        RESOURCE_LABELS
            .iter()
            .map(|label| (*label).to_owned())
            .collect(),
    );
    assert!(futures::executor::block_on(buffered.next()).unwrap());
    buffered
}

/// 缓冲后端对单个 update 描述符的期望结果：原地发布为标量，或拒绝非标量资源更新。
enum BufferedUpdateExpectation {
    /// 缓冲后端把该更新原地写为缓冲标量；携带期望读回的对象。
    Published(RdbcObject),
    /// 缓冲后端明确拒绝该更新（`buffered_row_set_resource_update` 不支持错误）。
    Rejected,
}

/// `ResultSet` 可滚动导航入口（absolute/relative/first/last/previous/beforeFirst/
/// afterLast/getRow）在 canonical trait object 与两个具体后端上都真实移动同一游标。
#[tokio::test]
async fn scrollable_navigation_entries_move_the_cursor_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 导航。
    let mut proxy = shared_two_rows().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(row_set.first().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);
        assert!(row_set.absolute(2).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(row_set.absolute(-1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(row_set.relative(-1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);
        assert!(row_set.relative(1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(!row_set.relative(1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 0);
        assert!(row_set.previous().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(row_set.last().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(row_set.previous().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);
        row_set.before_first().await.unwrap();
        assert_eq!(row_set.row().unwrap(), 0);
        row_set.after_last().await.unwrap();
        assert_eq!(row_set.row().unwrap(), 0);
        assert!(!row_set.absolute(0).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 0);
    }

    // adapter：同一导航序列在具体后端 `BufferedRowSet` 上被实现。
    let mut concrete = buffered_two_rows();
    assert!(concrete.first().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.absolute(2).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.absolute(-1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.relative(-1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.relative(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(!concrete.relative(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 0);
    assert!(concrete.previous().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.last().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.previous().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    concrete.before_first().await.unwrap();
    assert_eq!(concrete.row().unwrap(), 0);
    concrete.after_last().await.unwrap();
    assert_eq!(concrete.row().unwrap(), 0);
    assert!(!concrete.absolute(0).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 0);

    // adapter：同一导航序列在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = shared_two_rows().await;
    assert!(concrete.first().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.absolute(2).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.absolute(-1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.relative(-1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.relative(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(!concrete.relative(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 0);
    assert!(concrete.previous().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.last().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.previous().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    concrete.before_first().await.unwrap();
    assert_eq!(concrete.row().unwrap(), 0);
    concrete.after_last().await.unwrap();
    assert_eq!(concrete.row().unwrap(), 0);
    assert!(!concrete.absolute(0).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 0);
}

/// `ResultSet` 游标位置旗标（isFirst/isLast/isBeforeFirst/isAfterLast）与
/// findColumn 列定位在 canonical trait object 与两个具体后端上都可观察。
#[tokio::test]
async fn cursor_position_flags_are_observed_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 观察位置旗标。
    let mut proxy = shared_two_rows().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(row_set.first().await.unwrap());
        assert!(row_set.is_first().unwrap());
        assert!(!row_set.is_last().unwrap());
        assert!(!row_set.is_before_first().unwrap());
        assert!(!row_set.is_after_last().unwrap());

        row_set.before_first().await.unwrap();
        assert!(row_set.is_before_first().unwrap());
        assert!(!row_set.is_first().unwrap());

        row_set.after_last().await.unwrap();
        assert!(row_set.is_after_last().unwrap());
        assert!(!row_set.is_last().unwrap());

        assert!(row_set.last().await.unwrap());
        assert!(row_set.is_last().unwrap());

        assert_eq!(
            row_set.find_column("c1").unwrap().get(),
            1,
            "findColumn must resolve the declared label"
        );
        assert_eq!(
            row_set.find_column("C1").unwrap().get(),
            1,
            "findColumn must match labels case-insensitively"
        );
        assert!(row_set.find_column("missing").is_err());
    }

    // adapter：同一组旗标在具体后端 `BufferedRowSet` 上被实现。
    let mut concrete = buffered_two_rows();
    assert!(concrete.is_first().unwrap());
    assert!(!concrete.is_last().unwrap());
    assert!(!concrete.is_before_first().unwrap());
    assert!(!concrete.is_after_last().unwrap());
    concrete.before_first().await.unwrap();
    assert!(concrete.is_before_first().unwrap());
    concrete.after_last().await.unwrap();
    assert!(concrete.is_after_last().unwrap());
    assert!(concrete.last().await.unwrap());
    assert!(concrete.is_last().unwrap());
    assert_eq!(concrete.find_column("c1").unwrap().get(), 1);
    assert_eq!(concrete.find_column("C1").unwrap().get(), 1);
    assert!(concrete.find_column("missing").is_err());

    // adapter：同一组旗标在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = shared_two_rows().await;
    assert!(concrete.is_first().unwrap());
    assert!(!concrete.is_last().unwrap());
    assert!(!concrete.is_before_first().unwrap());
    assert!(!concrete.is_after_last().unwrap());
    concrete.before_first().await.unwrap();
    assert!(concrete.is_before_first().unwrap());
    concrete.after_last().await.unwrap();
    assert!(concrete.is_after_last().unwrap());
    assert!(concrete.last().await.unwrap());
    assert!(concrete.is_last().unwrap());
    assert_eq!(concrete.find_column("c1").unwrap().get(), 1);
    assert_eq!(concrete.find_column("C1").unwrap().get(), 1);
    assert!(concrete.find_column("missing").is_err());
}

/// `wasNull` 在 canonical trait object 与两个具体后端上都如实反映最近一次读取。
#[tokio::test]
async fn was_null_tracks_last_primitive_read_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 观察 wasNull。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(!row_set.was_null().unwrap());
        assert_eq!(row_set.byte(column(15)).unwrap(), 0, "SQL NULL reads as 0");
        assert!(row_set.was_null().unwrap());
        assert_eq!(row_set.byte(column(2)).unwrap(), -8);
        assert!(!row_set.was_null().unwrap());
    }

    // adapter：同一 wasNull 状态在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert_eq!(concrete.byte(column(15)).unwrap(), 0);
    assert!(concrete.was_null().unwrap());
    assert_eq!(concrete.byte(column(2)).unwrap(), -8);
    assert!(!concrete.was_null().unwrap());

    // adapter：同一 wasNull 状态在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert_eq!(concrete.byte(column(15)).unwrap(), 0);
    assert!(concrete.was_null().unwrap());
    assert_eq!(concrete.byte(column(2)).unwrap(), -8);
    assert!(!concrete.was_null().unwrap());
}

/// 标量取值入口（getByte/getShort/getInt/getLong/getFloat/getDouble/getString/
/// getBoolean/getBytes 的下标与标签重载）在两层上都读到与列一致的值。
#[tokio::test]
async fn typed_scalar_getters_read_by_index_and_label_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 读取类型化标量。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(row_set.boolean_by_label("flag").unwrap());
        assert_eq!(row_set.byte(column(2)).unwrap(), -8);
        assert_eq!(row_set.byte_by_label("byte_col").unwrap(), -8);
        assert_eq!(row_set.short(column(3)).unwrap(), -300);
        assert_eq!(row_set.short_by_label("short_col").unwrap(), -300);
        assert_eq!(row_set.int_by_label("int_col").unwrap(), 42);
        assert_eq!(row_set.long(column(5)).unwrap(), 9_000_000_000);
        assert_eq!(row_set.long_by_label("long_col").unwrap(), 9_000_000_000);
        assert_eq!(row_set.float(column(6)).unwrap(), 1.5);
        assert_eq!(row_set.float_by_label("float_col").unwrap(), 1.5);
        assert_eq!(row_set.double(column(7)).unwrap(), -2.5);
        assert_eq!(row_set.double_by_label("double_col").unwrap(), -2.5);
        assert_eq!(row_set.string(column(8)).unwrap().as_deref(), Some("text"));
        assert_eq!(
            row_set.string_by_label("text").unwrap().as_deref(),
            Some("text")
        );
        assert_eq!(
            row_set
                .n_string_by_label("national_text")
                .unwrap()
                .as_deref(),
            Some("国字")
        );
        assert_eq!(
            row_set.string(column(15)).unwrap(),
            None,
            "SQL NULL stays NULL"
        );
        assert_eq!(
            row_set.bytes_by_label("bytes_col").unwrap(),
            Some(vec![1, 2, 3])
        );
        assert_eq!(row_set.bytes_by_label("null_col").unwrap(), None);
    }

    // adapter：同一组标量入口在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert!(concrete.boolean_by_label("flag").unwrap());
    assert_eq!(concrete.byte(column(2)).unwrap(), -8);
    assert_eq!(concrete.byte_by_label("byte_col").unwrap(), -8);
    assert_eq!(concrete.short(column(3)).unwrap(), -300);
    assert_eq!(concrete.short_by_label("short_col").unwrap(), -300);
    assert_eq!(concrete.int_by_label("int_col").unwrap(), 42);
    assert_eq!(concrete.long(column(5)).unwrap(), 9_000_000_000);
    assert_eq!(concrete.long_by_label("long_col").unwrap(), 9_000_000_000);
    assert_eq!(concrete.float(column(6)).unwrap(), 1.5);
    assert_eq!(concrete.float_by_label("float_col").unwrap(), 1.5);
    assert_eq!(concrete.double(column(7)).unwrap(), -2.5);
    assert_eq!(concrete.double_by_label("double_col").unwrap(), -2.5);
    assert_eq!(concrete.string(column(8)).unwrap().as_deref(), Some("text"));
    assert_eq!(
        concrete.string_by_label("text").unwrap().as_deref(),
        Some("text")
    );
    assert_eq!(
        concrete
            .n_string_by_label("national_text")
            .unwrap()
            .as_deref(),
        Some("国字")
    );
    assert_eq!(concrete.string(column(15)).unwrap(), None);
    assert_eq!(
        concrete.bytes_by_label("bytes_col").unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(concrete.bytes_by_label("null_col").unwrap(), None);

    // adapter：同一组标量入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert!(concrete.boolean_by_label("flag").unwrap());
    assert_eq!(concrete.byte(column(2)).unwrap(), -8);
    assert_eq!(concrete.byte_by_label("byte_col").unwrap(), -8);
    assert_eq!(concrete.short(column(3)).unwrap(), -300);
    assert_eq!(concrete.short_by_label("short_col").unwrap(), -300);
    assert_eq!(concrete.int_by_label("int_col").unwrap(), 42);
    assert_eq!(concrete.long(column(5)).unwrap(), 9_000_000_000);
    assert_eq!(concrete.long_by_label("long_col").unwrap(), 9_000_000_000);
    assert_eq!(concrete.float(column(6)).unwrap(), 1.5);
    assert_eq!(concrete.float_by_label("float_col").unwrap(), 1.5);
    assert_eq!(concrete.double(column(7)).unwrap(), -2.5);
    assert_eq!(concrete.double_by_label("double_col").unwrap(), -2.5);
    assert_eq!(concrete.string(column(8)).unwrap().as_deref(), Some("text"));
    assert_eq!(
        concrete.string_by_label("text").unwrap().as_deref(),
        Some("text")
    );
    assert_eq!(
        concrete
            .n_string_by_label("national_text")
            .unwrap()
            .as_deref(),
        Some("国字")
    );
    assert_eq!(concrete.string(column(15)).unwrap(), None);
    assert_eq!(
        concrete.bytes_by_label("bytes_col").unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(concrete.bytes_by_label("null_col").unwrap(), None);
}

/// decimal/日期/时间/时间戳取值入口（含 scale 与 Calendar 重载身份）在两层上都可读。
#[tokio::test]
async fn decimal_and_temporal_getters_cover_scale_and_calendar_on_both_layers() {
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let decimal = sample_decimal();
    let calendar = RdbcCalendar::new("Asia/Shanghai").unwrap();

    // logical_proxy：经由 canonical `ResultSet` trait object 读取 decimal 与时间值。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set.big_decimal_by_label("decimal_col").unwrap(),
            Some(decimal.clone())
        );
        assert_eq!(
            row_set
                .big_decimal_by_label_with_scale("decimal_col", 4)
                .unwrap()
                .map(|value| value.to_string()),
            Some("123.4500".to_owned()),
            "scale must widen the published decimal without changing digits"
        );
        assert_eq!(row_set.big_decimal_by_label("null_col").unwrap(), None);
        assert_eq!(
            row_set
                .date_by_label("date_col", &RdbcCalendarArgument::Unspecified)
                .unwrap(),
            Some(date)
        );
        assert_eq!(
            row_set
                .date_by_label(
                    "date_col",
                    &RdbcCalendarArgument::Specified(Some(calendar.clone()))
                )
                .unwrap(),
            Some(date),
            "the Calendar overload identity must be preserved"
        );
        assert_eq!(
            row_set
                .time(column(13), &RdbcCalendarArgument::Unspecified)
                .unwrap(),
            Some(time)
        );
        assert_eq!(
            row_set
                .time_by_label("time_col", &RdbcCalendarArgument::Unspecified)
                .unwrap(),
            Some(time)
        );
        assert_eq!(
            row_set
                .time_by_label(
                    "time_col",
                    &RdbcCalendarArgument::Specified(Some(calendar.clone()))
                )
                .unwrap(),
            Some(time)
        );
        assert_eq!(
            row_set
                .timestamp(column(14), &RdbcCalendarArgument::Unspecified)
                .unwrap(),
            Some(timestamp)
        );
        assert_eq!(
            row_set
                .timestamp_by_label("timestamp_col", &RdbcCalendarArgument::Unspecified)
                .unwrap(),
            Some(timestamp)
        );
        assert_eq!(
            row_set
                .timestamp_by_label(
                    "timestamp_col",
                    &RdbcCalendarArgument::Specified(Some(calendar.clone()))
                )
                .unwrap(),
            Some(timestamp)
        );
    }

    // adapter：同一组入口在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert_eq!(
        concrete.big_decimal_by_label("decimal_col").unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(
        concrete
            .big_decimal_by_label_with_scale("decimal_col", 4)
            .unwrap()
            .map(|value| value.to_string()),
        Some("123.4500".to_owned())
    );
    assert_eq!(concrete.big_decimal_by_label("null_col").unwrap(), None);
    assert_eq!(
        concrete
            .date_by_label("date_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(date)
    );
    assert_eq!(
        concrete
            .date_by_label(
                "date_col",
                &RdbcCalendarArgument::Specified(Some(calendar.clone()))
            )
            .unwrap(),
        Some(date)
    );
    assert_eq!(
        concrete
            .time(column(13), &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete
            .time_by_label("time_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete
            .time_by_label(
                "time_col",
                &RdbcCalendarArgument::Specified(Some(calendar.clone()))
            )
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete
            .timestamp(column(14), &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        concrete
            .timestamp_by_label("timestamp_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        concrete
            .timestamp_by_label(
                "timestamp_col",
                &RdbcCalendarArgument::Specified(Some(calendar))
            )
            .unwrap(),
        Some(timestamp)
    );

    // adapter：同一组入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert_eq!(
        concrete.big_decimal_by_label("decimal_col").unwrap(),
        Some(decimal)
    );
    assert_eq!(
        concrete
            .big_decimal_by_label_with_scale("decimal_col", 4)
            .unwrap()
            .map(|value| value.to_string()),
        Some("123.4500".to_owned())
    );
    assert_eq!(concrete.big_decimal_by_label("null_col").unwrap(), None);
    assert_eq!(
        concrete
            .date_by_label("date_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(date)
    );
    assert_eq!(
        concrete
            .time(column(13), &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete
            .time_by_label("time_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete
            .timestamp(column(14), &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        concrete
            .timestamp_by_label("timestamp_col", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(timestamp)
    );
}

/// getObject 家族（标签入口与 `getObject(int/String, Class)` 强类型重载）在两层上
/// 都返回与列一致的类型化对象。
#[tokio::test]
async fn object_accessors_return_typed_objects_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 读取 object。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set.object_by_label("int_col").unwrap(),
            RdbcObject::Integer(42)
        );
        assert_eq!(
            row_set.object_by_label("null_col").unwrap(),
            RdbcObject::Scalar(Value::Null)
        );
        assert_eq!(
            row_set
                .object_as(column(4), &RdbcTargetType::Integer)
                .unwrap(),
            RdbcObject::Integer(42)
        );
        assert_eq!(
            row_set
                .object_as_by_label("int_col", &RdbcTargetType::Integer)
                .unwrap(),
            RdbcObject::Integer(42)
        );
        assert_eq!(
            row_set
                .object_as_by_label("text", &RdbcTargetType::String)
                .unwrap(),
            RdbcObject::String("text".to_owned())
        );
    }

    // adapter：同一组 object 入口在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert_eq!(
        concrete.object_by_label("int_col").unwrap(),
        RdbcObject::Scalar(Value::Int(42)),
        "buffered rows keep raw scalar identity"
    );
    assert_eq!(
        concrete
            .object_as(column(4), &RdbcTargetType::Integer)
            .unwrap(),
        RdbcObject::Integer(42)
    );
    assert_eq!(
        concrete
            .object_as_by_label("int_col", &RdbcTargetType::Integer)
            .unwrap(),
        RdbcObject::Integer(42)
    );
    assert_eq!(
        concrete
            .object_as_by_label("text", &RdbcTargetType::String)
            .unwrap(),
        RdbcObject::String("text".to_owned())
    );

    // adapter：同一组 object 入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert_eq!(
        concrete.object_by_label("int_col").unwrap(),
        RdbcObject::Integer(42)
    );
    assert_eq!(
        concrete
            .object_as(column(4), &RdbcTargetType::Integer)
            .unwrap(),
        RdbcObject::Integer(42)
    );
    assert_eq!(
        concrete
            .object_as_by_label("int_col", &RdbcTargetType::Integer)
            .unwrap(),
        RdbcObject::Integer(42)
    );
    assert_eq!(
        concrete
            .object_as_by_label("text", &RdbcTargetType::String)
            .unwrap(),
        RdbcObject::String("text".to_owned())
    );
}

/// 字节流取值入口（getAsciiStream/getBinaryStream/getUnicodeStream 的标签重载）在
/// 两层上都暴露与列一致的字节内容；SQL NULL 返回 None。
#[tokio::test]
async fn byte_stream_getters_expose_column_bytes_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 读取字节流。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set
                .ascii_stream_by_label("text")
                .unwrap()
                .map(|stream| stream.read_to_end().unwrap()),
            Some(b"text".to_vec())
        );
        assert_eq!(
            row_set
                .binary_stream_by_label("bytes_col")
                .unwrap()
                .map(|stream| stream.read_to_end().unwrap()),
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            row_set
                .unicode_stream_by_label("national_text")
                .unwrap()
                .map(|stream| stream.read_to_end().unwrap()),
            // 共享后端把 String/NString 的 Unicode 流编码为 UTF-16BE。
            Some(vec![0x56, 0xFD, 0x5B, 0x57])
        );
        assert_eq!(
            row_set.ascii_stream_by_label("null_col").unwrap(),
            None,
            "SQL NULL yields no stream"
        );
    }

    // adapter：同一组字节流入口在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert_eq!(
        concrete
            .ascii_stream_by_label("text")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        Some(b"text".to_vec())
    );
    assert_eq!(
        concrete
            .binary_stream_by_label("bytes_col")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        concrete
            .unicode_stream_by_label("national_text")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        // 缓冲后端的流来自原始缓冲值，使用 UTF-8 字节。
        Some("国字".as_bytes().to_vec())
    );
    assert_eq!(concrete.ascii_stream_by_label("null_col").unwrap(), None);

    // adapter：同一组字节流入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert_eq!(
        concrete
            .ascii_stream_by_label("text")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        Some(b"text".to_vec())
    );
    assert_eq!(
        concrete
            .binary_stream_by_label("bytes_col")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        concrete
            .unicode_stream_by_label("national_text")
            .unwrap()
            .map(|stream| stream.read_to_end().unwrap()),
        Some(vec![0x56, 0xFD, 0x5B, 0x57])
    );
    assert_eq!(concrete.ascii_stream_by_label("null_col").unwrap(), None);
}

/// 字符流取值入口（getCharacterStream/getNCharacterStream 的标签重载）在两层上都
/// 暴露与列一致的字符内容；SQL NULL 返回 None。
#[tokio::test]
async fn character_stream_getters_expose_column_readers_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 读取字符流。
    let mut proxy = shared_scalar_row_set().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set
                .character_stream_by_label("text")
                .unwrap()
                .map(|reader| reader.read_to_string().unwrap()),
            Some("text".to_owned())
        );
        assert_eq!(
            row_set
                .n_character_stream_by_label("national_text")
                .unwrap()
                .map(|reader| reader.read_to_string().unwrap()),
            Some("国字".to_owned())
        );
        assert_eq!(row_set.character_stream_by_label("null_col").unwrap(), None);
    }

    // adapter：同一组字符流入口在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_scalar_row_set();
    assert_eq!(
        concrete
            .character_stream_by_label("text")
            .unwrap()
            .map(|reader| reader.read_to_string().unwrap()),
        Some("text".to_owned())
    );
    assert_eq!(
        concrete
            .n_character_stream_by_label("national_text")
            .unwrap()
            .map(|reader| reader.read_to_string().unwrap()),
        Some("国字".to_owned())
    );
    assert_eq!(
        concrete.character_stream_by_label("null_col").unwrap(),
        None
    );

    // adapter：同一组字符流入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_scalar_row_set().await;
    assert_eq!(
        concrete
            .character_stream_by_label("text")
            .unwrap()
            .map(|reader| reader.read_to_string().unwrap()),
        Some("text".to_owned())
    );
    assert_eq!(
        concrete
            .n_character_stream_by_label("national_text")
            .unwrap()
            .map(|reader| reader.read_to_string().unwrap()),
        Some("国字".to_owned())
    );
    assert_eq!(
        concrete.character_stream_by_label("null_col").unwrap(),
        None
    );
}

/// 资源取值入口（getArray/getBlob/getClob/getNClob/getRef/getRowId/getSQLXML/
/// getURL 的标签重载）在两层上都保留句柄身份、如实报告 SQL NULL，并在缓冲后端上
/// 对非资源列显式拒绝。
#[tokio::test]
async fn resource_getters_preserve_handles_or_report_null_on_both_layers() {
    let array = identity_array();
    let blob = identity_blob();
    let clob = identity_clob();
    let n_clob = identity_n_clob();
    let reference = identity_ref();
    let row_id = RdbcRowId::new(vec![7, 8, 9]);
    let sql_xml = identity_sql_xml();
    let url = RdbcUrl::new("https://example.invalid/rs");

    // logical_proxy：经由 canonical `ResultSet` trait object 读取资源句柄。
    let mut proxy = shared_resource_row_set(vec![
        RdbcObject::Array(array.clone()),
        RdbcObject::Blob(blob.clone()),
        RdbcObject::Clob(clob.clone()),
        RdbcObject::NClob(n_clob.clone()),
        RdbcObject::Ref(reference.clone()),
        RdbcObject::RowId(row_id.clone()),
        RdbcObject::SqlXml(sql_xml.clone()),
        RdbcObject::Url(url.clone()),
        RdbcObject::Scalar(Value::Null),
    ])
    .await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set.array_by_label("array_col").unwrap(),
            Some(array.clone())
        );
        assert_eq!(
            row_set.blob_by_label("blob_col").unwrap(),
            Some(blob.clone())
        );
        assert_eq!(
            row_set.clob_by_label("clob_col").unwrap(),
            Some(clob.clone())
        );
        assert_eq!(
            row_set.n_clob_by_label("nclob_col").unwrap(),
            Some(n_clob.clone())
        );
        assert_eq!(
            row_set.reference_by_label("ref_col").unwrap(),
            Some(reference.clone())
        );
        assert_eq!(
            row_set.row_id_by_label("rowid_col").unwrap(),
            Some(row_id.clone())
        );
        assert_eq!(
            row_set.sql_xml_by_label("sqlxml_col").unwrap(),
            Some(sql_xml.clone())
        );
        assert_eq!(row_set.url_by_label("url_col").unwrap(), Some(url.clone()));
        assert_eq!(row_set.blob_by_label("null_col").unwrap(), None);
        assert_eq!(row_set.url_by_label("null_col").unwrap(), None);
    }

    // adapter：同一组资源入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_resource_row_set(vec![
        RdbcObject::Array(array.clone()),
        RdbcObject::Blob(blob.clone()),
        RdbcObject::Clob(clob.clone()),
        RdbcObject::NClob(n_clob.clone()),
        RdbcObject::Ref(reference.clone()),
        RdbcObject::RowId(row_id.clone()),
        RdbcObject::SqlXml(sql_xml.clone()),
        RdbcObject::Url(url.clone()),
        RdbcObject::Scalar(Value::Null),
    ])
    .await;
    assert_eq!(concrete.array_by_label("array_col").unwrap(), Some(array));
    assert_eq!(concrete.blob_by_label("blob_col").unwrap(), Some(blob));
    assert_eq!(concrete.clob_by_label("clob_col").unwrap(), Some(clob));
    assert_eq!(concrete.n_clob_by_label("nclob_col").unwrap(), Some(n_clob));
    assert_eq!(
        concrete.reference_by_label("ref_col").unwrap(),
        Some(reference)
    );
    assert_eq!(concrete.row_id_by_label("rowid_col").unwrap(), Some(row_id));
    assert_eq!(
        concrete.sql_xml_by_label("sqlxml_col").unwrap(),
        Some(sql_xml)
    );
    assert_eq!(concrete.url_by_label("url_col").unwrap(), Some(url));
    assert_eq!(concrete.blob_by_label("null_col").unwrap(), None);

    // adapter：缓冲后端把 SQL NULL 资源列读为 None，并对非资源列显式拒绝。
    let buffered = buffered_null_resource_row_set();
    assert_eq!(buffered.array_by_label("array_col").unwrap(), None);
    assert_eq!(buffered.blob_by_label("blob_col").unwrap(), None);
    assert_eq!(buffered.clob_by_label("clob_col").unwrap(), None);
    assert_eq!(buffered.n_clob_by_label("nclob_col").unwrap(), None);
    assert_eq!(buffered.reference_by_label("ref_col").unwrap(), None);
    assert_eq!(buffered.row_id_by_label("rowid_col").unwrap(), None);
    assert_eq!(buffered.sql_xml_by_label("sqlxml_col").unwrap(), None);
    assert_eq!(buffered.url_by_label("url_col").unwrap(), None);

    let buffered = buffered_scalar_row_set();
    let error = buffered.blob_by_label("text").unwrap_err();
    assert!(
        matches!(error, RdbcError::UnsupportedOperation { .. }),
        "buffered backend must reject resource reads on non-resource columns"
    );
}

/// 游标属性（getType/getConcurrency/getHoldability/getFetchDirection/
/// setFetchDirection/getFetchSize/setFetchSize）在两层上都按 JDBC 合同往返。
#[tokio::test]
async fn cursor_properties_round_trip_and_validate_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 读写游标属性。
    let mut proxy = shared_two_rows().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert_eq!(
            row_set.result_set_type().unwrap(),
            ResultSetType::ScrollInsensitive
        );
        assert_eq!(
            row_set.concurrency().unwrap(),
            ResultSetConcurrency::Updatable
        );
        assert_eq!(
            row_set.holdability().unwrap(),
            ResultSetHoldability::HoldOverCommit
        );
        assert_eq!(row_set.fetch_direction().unwrap(), FetchDirection::Forward);
        row_set
            .set_fetch_direction(FetchDirection::Reverse)
            .unwrap();
        assert_eq!(row_set.fetch_direction().unwrap(), FetchDirection::Reverse);
        assert_eq!(row_set.fetch_size().unwrap(), 0);
        row_set.set_fetch_size(25).unwrap();
        assert_eq!(row_set.fetch_size().unwrap(), 25);
        assert!(
            row_set.set_fetch_size(-1).is_err(),
            "negative fetch size must be rejected"
        );
    }

    // adapter：同一组属性入口在具体后端 `BufferedRowSet` 上被实现。
    let mut concrete = buffered_two_rows();
    assert_eq!(
        concrete.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        concrete.concurrency().unwrap(),
        ResultSetConcurrency::ReadOnly
    );
    assert_eq!(
        concrete.holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Forward);
    concrete
        .set_fetch_direction(FetchDirection::Reverse)
        .unwrap();
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Reverse);
    assert_eq!(concrete.fetch_size().unwrap(), 0);
    concrete.set_fetch_size(25).unwrap();
    assert_eq!(concrete.fetch_size().unwrap(), 25);
    let error = concrete.set_fetch_size(-1).unwrap_err();
    assert!(matches!(error, RdbcError::InvalidArgument(_)));

    // adapter：同一组属性入口在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = shared_two_rows().await;
    assert_eq!(
        concrete.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        concrete.concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
    assert_eq!(
        concrete.holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Forward);
    concrete
        .set_fetch_direction(FetchDirection::Reverse)
        .unwrap();
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Reverse);
    assert_eq!(concrete.fetch_size().unwrap(), 0);
    concrete.set_fetch_size(25).unwrap();
    assert_eq!(concrete.fetch_size().unwrap(), 25);
    assert!(concrete.set_fetch_size(-1).is_err());
}

/// 警告链与游标名生命周期入口（clearWarnings/getCursorName）在两层上都可观察。
#[tokio::test]
async fn warnings_and_cursor_name_lifecycle_are_exposed_on_both_layers() {
    // logical_proxy：经由 canonical `ResultSet` trait object 驱动警告与游标名。
    let mut proxy = shared_two_rows().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(row_set.warnings().unwrap().is_none());
        row_set.clear_warnings().unwrap();
        assert!(row_set.warnings().unwrap().is_none());
        assert!(row_set.cursor_name().unwrap().is_none());
    }

    // adapter：同一生命周期入口在具体后端 `BufferedRowSet` 上被实现。
    let mut concrete = buffered_two_rows();
    assert!(concrete.warnings().unwrap().is_none());
    concrete.clear_warnings().unwrap();
    assert!(concrete.warnings().unwrap().is_none());
    assert!(concrete.cursor_name().unwrap().is_none());

    // adapter：同一生命周期入口在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = shared_two_rows().await;
    assert!(concrete.warnings().unwrap().is_none());
    concrete.clear_warnings().unwrap();
    assert!(concrete.warnings().unwrap().is_none());
    assert!(concrete.cursor_name().unwrap().is_none());
}

/// `java.sql.Wrapper` 继承入口（isWrapperFor/unwrap）在 canonical trait object 与
/// 两个具体后端上都如实报告 `ResultSet` 身份并拒绝空目标。
#[tokio::test]
async fn wrapper_identity_reports_result_set_capability_on_both_layers() {
    let result_set_target = TypeId::of::<dyn ResultSet>();
    let statement_target = TypeId::of::<dyn Statement>();

    // logical_proxy：经由 canonical `ResultSet` trait object 检查 Wrapper 身份。
    let mut proxy = shared_two_rows().await;
    {
        let row_set: &mut dyn ResultSet = &mut proxy;
        assert!(row_set.is_wrapper_for(Some(result_set_target)).unwrap());
        assert!(matches!(
            row_set.unwrap(Some(result_set_target)).unwrap(),
            StandardUnwrapped::ResultSet(_)
        ));
        assert!(!row_set.is_wrapper_for(Some(statement_target)).unwrap());
        assert!(row_set
            .is_wrapper_for(Some(TypeId::of::<dyn Wrapper>()))
            .unwrap());
        let error = row_set.is_wrapper_for(None).unwrap_err();
        assert!(matches!(error, RdbcError::InvalidArgument(_)));
        let error = row_set.unwrap(None).unwrap_err();
        assert!(matches!(error, RdbcError::InvalidArgument(_)));
    }

    // adapter：同一 Wrapper 合同在具体后端 `BufferedRowSet` 上被实现。
    let concrete = buffered_two_rows();
    assert!(concrete.is_wrapper_for(Some(result_set_target)).unwrap());
    assert!(matches!(
        concrete.unwrap(Some(result_set_target)).unwrap(),
        StandardUnwrapped::ResultSet(_)
    ));
    assert!(!concrete.is_wrapper_for(Some(statement_target)).unwrap());
    let error = concrete.is_wrapper_for(None).unwrap_err();
    assert!(matches!(error, RdbcError::InvalidArgument(_)));
    let error = concrete.unwrap(None).unwrap_err();
    assert!(matches!(error, RdbcError::InvalidArgument(_)));

    // adapter：同一 Wrapper 合同在具体后端 `SharedRowSet` 上被实现。
    let concrete = shared_two_rows().await;
    assert!(concrete.is_wrapper_for(Some(result_set_target)).unwrap());
    assert!(matches!(
        concrete.unwrap(Some(result_set_target)).unwrap(),
        StandardUnwrapped::ResultSet(_)
    ));
    assert!(!concrete.is_wrapper_for(Some(statement_target)).unwrap());
    let error = concrete.is_wrapper_for(None).unwrap_err();
    assert!(matches!(error, RdbcError::InvalidArgument(_)));
    let error = concrete.unwrap(None).unwrap_err();
    assert!(matches!(error, RdbcError::InvalidArgument(_)));
}

/// updateXxx 家族（int 与 String 两个重载身份）经由 `update_value`/
/// `update_value_by_label` 在两层上都真实发布更新值。
///
/// - canonical trait object 与具体 `SharedRowSet`：全部描述符发布为期望对象；
/// - 具体 `BufferedRowSet`：标量描述符原地生效，非标量资源描述符被显式拒绝。
#[tokio::test]
async fn update_entries_publish_every_jdbc_update_overload_on_both_layers() {
    let decimal = sample_decimal();
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let row_id = RdbcRowId::new(vec![4, 5, 6]);
    let update_array = identity_array();
    let update_blob = identity_blob();
    let update_clob = identity_clob();
    let update_n_clob = identity_n_clob();
    let update_ref = identity_ref();
    let update_sql_xml = identity_sql_xml();

    // (Java 重载名, 更新描述符, 共享后端期望发布对象, 缓冲后端期望)。
    let cases: Vec<(
        &'static str,
        ResultSetUpdate,
        RdbcObject,
        BufferedUpdateExpectation,
    )> = vec![
        (
            "updateArray(int/String,Array)=null",
            ResultSetUpdate::Array(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateArray(int/String,Array)",
            ResultSetUpdate::Array(Some(update_array.clone())),
            RdbcObject::Array(update_array.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateBigDecimal(int/String,BigDecimal)",
            ResultSetUpdate::BigDecimal(Some(decimal.clone())),
            RdbcObject::BigDecimal(decimal.clone()),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Decimal(
                decimal.clone(),
            ))),
        ),
        (
            "updateBlob(int/String,Blob)=null",
            ResultSetUpdate::Blob(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateBlob(int/String,Blob)",
            ResultSetUpdate::Blob(Some(update_blob.clone())),
            RdbcObject::Blob(update_blob.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateBoolean(int/String,boolean)",
            ResultSetUpdate::Boolean(true),
            RdbcObject::Boolean(true),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Bool(true))),
        ),
        (
            "updateByte(int/String,byte)",
            ResultSetUpdate::Byte(-8),
            RdbcObject::Byte(-8),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Int(-8))),
        ),
        (
            "updateBytes(int/String,byte[])",
            ResultSetUpdate::Bytes(Some(vec![1, 2, 3])),
            RdbcObject::Bytes(vec![1, 2, 3]),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Bytes(vec![1, 2, 3]))),
        ),
        (
            "updateClob(int/String,Clob)=null",
            ResultSetUpdate::Clob(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateClob(int/String,Clob)",
            ResultSetUpdate::Clob(Some(update_clob.clone())),
            RdbcObject::Clob(update_clob.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateDate(int/String,Date)",
            ResultSetUpdate::Date(Some(date)),
            RdbcObject::Date(date),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Date(date))),
        ),
        (
            "updateDouble(int/String,double)",
            ResultSetUpdate::Double(-2.5),
            RdbcObject::Double(-2.5),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Float(-2.5))),
        ),
        (
            "updateFloat(int/String,float)",
            ResultSetUpdate::Float(1.5),
            RdbcObject::Float(1.5),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Float(1.5))),
        ),
        (
            "updateInt(int/String,int)",
            ResultSetUpdate::Int(42),
            RdbcObject::Integer(42),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Int(42))),
        ),
        (
            "updateLong(int/String,long)",
            ResultSetUpdate::Long(9_000_000_000),
            RdbcObject::Long(9_000_000_000),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Int(9_000_000_000))),
        ),
        (
            "updateNClob(int/String,NClob)=null",
            ResultSetUpdate::NClob(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateNClob(int/String,NClob)",
            ResultSetUpdate::NClob(Some(update_n_clob.clone())),
            RdbcObject::NClob(update_n_clob.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateNString(int/String,String)",
            ResultSetUpdate::NString(Some("国字".to_owned())),
            RdbcObject::NString("国字".to_owned()),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::String(
                "国字".to_owned(),
            ))),
        ),
        (
            "updateNull(int)/(String)",
            ResultSetUpdate::Null,
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateObject(String,Object)",
            ResultSetUpdate::Object(RdbcObject::Integer(7)),
            RdbcObject::Integer(7),
            // 缓冲后端只接受标量 Object；typed 对象更新被显式拒绝。
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateObject(String,Object)=scalar",
            ResultSetUpdate::Object(RdbcObject::Scalar(Value::Int(5))),
            RdbcObject::Scalar(Value::Int(5)),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Int(5))),
        ),
        (
            "updateObject(String,Object,scaleOrLength)",
            ResultSetUpdate::ObjectWithScaleOrLength {
                value: RdbcObject::Integer(9),
                scale_or_length: 2,
            },
            RdbcObject::Integer(9),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateRef(int/String,Ref)=null",
            ResultSetUpdate::Ref(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateRef(int/String,Ref)",
            ResultSetUpdate::Ref(Some(update_ref.clone())),
            RdbcObject::Ref(update_ref.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateRowId(int/String,RowId)",
            ResultSetUpdate::RowId(Some(row_id.clone())),
            RdbcObject::RowId(row_id.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateSQLXML(int/String,SQLXML)=null",
            ResultSetUpdate::SqlXml(None),
            RdbcObject::Scalar(Value::Null),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Null)),
        ),
        (
            "updateSQLXML(int/String,SQLXML)",
            ResultSetUpdate::SqlXml(Some(update_sql_xml.clone())),
            RdbcObject::SqlXml(update_sql_xml.clone()),
            BufferedUpdateExpectation::Rejected,
        ),
        (
            "updateShort(int/String,short)",
            ResultSetUpdate::Short(-300),
            RdbcObject::Short(-300),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Int(-300))),
        ),
        (
            "updateString(int/String,String)",
            ResultSetUpdate::String(Some("text".to_owned())),
            RdbcObject::String("text".to_owned()),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::String(
                "text".to_owned(),
            ))),
        ),
        (
            "updateTime(int/String,Time)",
            ResultSetUpdate::Time(Some(time)),
            RdbcObject::Time(time),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Time(time))),
        ),
        (
            "updateTimestamp(int/String,Timestamp)",
            ResultSetUpdate::Timestamp(Some(timestamp)),
            RdbcObject::Timestamp(timestamp),
            BufferedUpdateExpectation::Published(RdbcObject::Scalar(Value::Timestamp(timestamp))),
        ),
    ];

    // logical_proxy：下标入口经由 canonical `ResultSet` trait object 写入并发布。
    for (label, update, expected, _) in &cases {
        let mut proxy = shared_two_rows().await;
        {
            let row_set: &mut dyn ResultSet = &mut proxy;
            row_set.update_value(column(1), update.clone()).unwrap();
            row_set.update_row().unwrap();
        }
        assert!(proxy.accept_changes().await.unwrap());
        assert_eq!(
            proxy.object(column(1)).unwrap(),
            *expected,
            "{label}: index entry must publish the updated object via the canonical trait"
        );
    }

    // logical_proxy：标签入口经由 canonical `ResultSet` trait object 写入并发布。
    for (label, update, expected, _) in &cases {
        let mut proxy = shared_two_rows().await;
        {
            let row_set: &mut dyn ResultSet = &mut proxy;
            row_set.update_value_by_label("c1", update.clone()).unwrap();
            row_set.update_row().unwrap();
        }
        assert!(proxy.accept_changes().await.unwrap());
        assert_eq!(
            proxy.object(column(1)).unwrap(),
            *expected,
            "{label}: label entry must publish the updated object via the canonical trait"
        );
    }

    // adapter：下标入口在具体后端 `SharedRowSet` 上发布同一批描述符。
    for (label, update, expected, _) in &cases {
        let mut concrete = shared_two_rows().await;
        concrete.update_value(column(1), update.clone()).unwrap();
        concrete.update_row().unwrap();
        assert!(concrete.accept_changes().await.unwrap());
        assert_eq!(
            concrete.object(column(1)).unwrap(),
            *expected,
            "{label}: index entry must publish the updated object on the concrete backend"
        );
    }

    // adapter：标签入口在具体后端 `SharedRowSet` 上发布同一批描述符。
    for (label, update, expected, _) in &cases {
        let mut concrete = shared_two_rows().await;
        concrete
            .update_value_by_label("c1", update.clone())
            .unwrap();
        concrete.update_row().unwrap();
        assert!(concrete.accept_changes().await.unwrap());
        assert_eq!(
            concrete.object(column(1)).unwrap(),
            *expected,
            "{label}: label entry must publish the updated object on the concrete backend"
        );
    }

    // adapter：同一批下标描述符在具体后端 `BufferedRowSet` 上原地生效或被显式拒绝。
    for (label, update, _, buffered_expected) in &cases {
        let mut concrete = buffered_two_rows();
        let result = concrete.update_value(column(1), update.clone());
        match buffered_expected {
            BufferedUpdateExpectation::Published(expected) => {
                result.unwrap();
                assert_eq!(
                    concrete.object(column(1)).unwrap(),
                    expected.clone(),
                    "{label}: buffered backend must apply the scalar update in place"
                );
            }
            BufferedUpdateExpectation::Rejected => {
                // 缓冲后端以明确的 feature_not_supported 错误拒绝非标量资源更新。
                assert!(
                    result.is_err(),
                    "{label}: buffered backend must reject non-scalar resource updates"
                );
                assert_eq!(
                    concrete.object(column(1)).unwrap(),
                    RdbcObject::Scalar(Value::Int(1)),
                    "{label}: a rejected update must leave the buffered row untouched"
                );
            }
        }
    }

    // adapter：同一批标签描述符在具体后端 `BufferedRowSet` 上原地生效或被显式拒绝。
    for (label, update, _, buffered_expected) in &cases {
        let mut concrete = buffered_two_rows();
        let result = concrete.update_value_by_label("c1", update.clone());
        match buffered_expected {
            BufferedUpdateExpectation::Published(expected) => {
                result.unwrap();
                assert_eq!(
                    concrete.object(column(1)).unwrap(),
                    expected.clone(),
                    "{label}: buffered backend must apply the scalar label update in place"
                );
            }
            BufferedUpdateExpectation::Rejected => {
                // 缓冲后端以明确的 feature_not_supported 错误拒绝非标量资源更新。
                assert!(
                    result.is_err(),
                    "{label}: buffered backend must reject non-scalar resource label updates"
                );
                assert_eq!(
                    concrete.object(column(1)).unwrap(),
                    RdbcObject::Scalar(Value::Int(1)),
                    "{label}: a rejected label update must leave the buffered row untouched"
                );
            }
        }
    }
}
