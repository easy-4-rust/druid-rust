//! `javax.sql.RowSet` 家族与 `java.sql.SQLInput`/`SQLOutput` 资源接口的分层证据。
//!
//! 分层语义严格按 OpenSpec `rdbc-jdbc-method-conformance` 的事实源：
//! - `logical_proxy`：Java 接口方法由 RDBC canonical trait 代理暴露。本文件通过
//!   `&mut dyn RowSet`、`&mut dyn RowSetMetaData`、`&mut dyn RowSetInternal`、
//!   `&mut dyn SqlInput`、`&mut dyn SqlOutput` 与 `dyn RowSetListener` 等 trait
//!   object 调用方法并断言返回值，证明 canonical trait 真的暴露了该方法。
//! - `adapter`：同一方法在 druid-rdbc 的**具体后端实现**上真的被实现并被驱动。
//!   本文件直接调用 `SharedRowSet`（`impl RowSet` / `impl ResultSet`）、
//!   `RowSetMetaDataBuffer`（`impl RowSetMetaData` / `impl ResultSetMetaData`）、
//!   `BufferedSqlInput`（`impl SqlInput`）与 `BufferedSqlOutput`（`impl SqlOutput`）。
//!
//! 每个测试函数同时驱动两层，因此同一条 identity 可以登记 `logical_proxy` 与
//! `adapter` 两行；两行指向同一个真实存在的测试函数。
//!
//! 所有断言都来自真实执行结果：没有实际调用的方法不会被登记为 PASS。

use bigdecimal::BigDecimal;
use druid_rdbc::connection::TransactionIsolation;
use druid_rdbc::error::RdbcError;
use druid_rdbc::extensions::{
    BufferedRowSet, BufferedSqlInput, BufferedSqlOutput, RowSet, RowSetEvent, RowSetInternal,
    RowSetListener, RowSetMetaData, RowSetMetaDataBuffer, RowSetParameterResolver, RowSetReader,
    RowSetWriter, SharedRowSet, SharedRowSetMetaData,
};
use druid_rdbc::metadata::{ColumnNullability, ResultSetMetaData};
use druid_rdbc::resource::{
    RdbcCharacterLength, RdbcInputStream, RdbcReader, RdbcStreamLength, SqlData, SqlInput,
    SqlOutput,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt, ResultSetUpdate};
use druid_rdbc::statement::{
    FetchDirection, ParameterIndex, PreparedInputParameter, ResultSetConcurrency,
    ResultSetHoldability, ResultSetType,
};
use druid_rdbc::types::{
    RdbcCalendar, RdbcCalendarArgument, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime,
    RdbcObject, RdbcRowId, RdbcTargetType, RdbcTypeMap, RdbcUrl, Row, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Java `java.sql.ResultSet.TYPE_SCROLL_INSENSITIVE`：RowSet 需要可滚动游标。
const TYPE_SCROLL_INSENSITIVE: i32 = 1004;
/// Java `java.sql.ResultSet.CONCUR_UPDATABLE`：RowSet 需要可更新并发模式。
const CONCUR_UPDATABLE: i32 = 1008;
/// Java `java.sql.ResultSet.FETCH_FORWARD`。
const FETCH_FORWARD: i32 = 1000;

/// 类型化取值测试使用的列标签；顺序与列下标一一对应。
const TYPED_LABELS: [&str; 17] = [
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
    "url_col",
    "rowid_col",
    "null_col",
];

/// 1-based 列下标。
fn column(index: usize) -> ColumnIndex {
    ColumnIndex::new(index).unwrap()
}

/// 1-based 参数下标。
fn parameter(index: usize) -> ParameterIndex {
    ParameterIndex::new(index).unwrap()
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

/// 读取器：按声明顺序发布固定行；每列一个 typed 值。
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

/// 记录三类通知次数的监听器。
#[derive(Default)]
struct CountingListener {
    row_set_changed: Mutex<usize>,
    row_changed: Mutex<usize>,
    cursor_moved: Mutex<usize>,
    sources: Mutex<Vec<SharedRowSet>>,
}

impl RowSetListener for CountingListener {
    fn row_set_changed(&self, event: &RowSetEvent) {
        *self.row_set_changed.lock().unwrap() += 1;
        self.sources.lock().unwrap().push(event.source());
    }

    fn row_changed(&self, _event: &RowSetEvent) {
        *self.row_changed.lock().unwrap() += 1;
    }

    fn cursor_moved(&self, _event: &RowSetEvent) {
        *self.cursor_moved.lock().unwrap() += 1;
    }
}

/// 构造一个已发布一行 typed 数据的行集；游标停在第 1 行。
async fn typed_row_set() -> SharedRowSet {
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
        RdbcObject::Url(RdbcUrl::new("https://example.invalid/app")),
        RdbcObject::RowId(RdbcRowId::new(vec![7, 8, 9])),
        RdbcObject::Scalar(Value::Null),
    ]];
    let mut source = SharedRowSet::new();
    source
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&TYPED_LABELS),
            rows,
        })))
        .unwrap();
    source.execute().await.unwrap();
    source.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    source.set_read_only(false).unwrap();
    source.set_concurrency(CONCUR_UPDATABLE).unwrap();
    assert!(source.first().await.unwrap());
    source
}

/// 构造一个可滚动、可更新的两行行集；游标停在第 1 行。
async fn updatable_row_set() -> SharedRowSet {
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

/// 构造把参数名解析到 1-based 位置的命名参数解析器。
fn name_resolver() -> RowSetParameterResolver {
    Arc::new(|_command: Option<&str>, name: &str| match name {
        "p1" => Ok(parameter(1)),
        "p2" => Ok(parameter(2)),
        "p3" => Ok(parameter(3)),
        "p4" => Ok(parameter(4)),
        "p5" => Ok(parameter(5)),
        "p6" => Ok(parameter(6)),
        "p7" => Ok(parameter(7)),
        "p8" => Ok(parameter(8)),
        "p9" => Ok(parameter(9)),
        "p10" => Ok(parameter(10)),
        "p11" => Ok(parameter(11)),
        "p12" => Ok(parameter(12)),
        "p13" => Ok(parameter(13)),
        "p14" => Ok(parameter(14)),
        "p15" => Ok(parameter(15)),
        "p16" => Ok(parameter(16)),
        "p17" => Ok(parameter(17)),
        "p18" => Ok(parameter(18)),
        "p19" => Ok(parameter(19)),
        "p20" => Ok(parameter(20)),
        "p21" => Ok(parameter(21)),
        "p22" => Ok(parameter(22)),
        "p23" => Ok(parameter(23)),
        "p24" => Ok(parameter(24)),
        "p25" => Ok(parameter(25)),
        "p26" => Ok(parameter(26)),
        "p27" => Ok(parameter(27)),
        "p28" => Ok(parameter(28)),
        "p29" => Ok(parameter(29)),
        "p30" => Ok(parameter(30)),
        "p31" => Ok(parameter(31)),
        "p32" => Ok(parameter(32)),
        "p33" => Ok(parameter(33)),
        "p34" => Ok(parameter(34)),
        "p35" => Ok(parameter(35)),
        "p36" => Ok(parameter(36)),
        "p37" => Ok(parameter(37)),
        "p38" => Ok(parameter(38)),
        "p39" => Ok(parameter(39)),
        "p40" => Ok(parameter(40)),
        "p41" => Ok(parameter(41)),
        "p42" => Ok(parameter(42)),
        "p43" => Ok(parameter(43)),
        "p44" => Ok(parameter(44)),
        "p45" => Ok(parameter(45)),
        "p46" => Ok(parameter(46)),
        "p47" => Ok(parameter(47)),
        "p48" => Ok(parameter(48)),
        "p49" => Ok(parameter(49)),
        "p50" => Ok(parameter(50)),
        other => Err(RdbcError::InvalidArgument(format!(
            "unknown named parameter: {other}"
        ))),
    })
}

/// 简单的 `SqlData` 实现，用于驱动 `SQLOutput#writeObject` 的真实结构写入路径。
#[derive(Default)]
struct SampleRecord {
    number: i32,
    label: Option<String>,
}

#[async_trait::async_trait]
impl SqlData for SampleRecord {
    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok("app.sample".to_owned())
    }

    async fn read_sql(
        &mut self,
        input: &mut dyn SqlInput,
        _type_name: &str,
    ) -> Result<(), RdbcError> {
        self.number = input.read_int().await?;
        self.label = input.read_string().await?;
        Ok(())
    }

    async fn write_sql(&mut self, output: &mut dyn SqlOutput) -> Result<(), RdbcError> {
        output.write_int(self.number).await?;
        output.write_string(self.label.clone()).await
    }
}

/// `RowSet` 的连接、命令与游标属性在 canonical trait 与具体后端上都可读写。
#[tokio::test]
async fn row_set_canonical_trait_exposes_connection_and_command_properties() {
    // logical_proxy：通过 canonical `RowSet` trait object 调用属性契约。
    let mut proxy = SharedRowSet::new();
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert!(row_set.url().is_none());
        row_set.set_url(Some("jdbc:h2:mem:layer")).unwrap();
        assert_eq!(row_set.url().as_deref(), Some("jdbc:h2:mem:layer"));

        assert!(row_set.data_source_name().is_none());
        row_set.set_data_source_name(Some("appDS")).unwrap();
        assert_eq!(row_set.data_source_name().as_deref(), Some("appDS"));

        assert!(row_set.username().is_none());
        row_set.set_username(Some("scott")).unwrap();
        assert_eq!(row_set.username().as_deref(), Some("scott"));

        assert!(row_set.password().is_none());
        row_set.set_password(Some("tiger")).unwrap();
        assert_eq!(row_set.password().as_deref(), Some("tiger"));

        assert_eq!(
            row_set.transaction_isolation(),
            TransactionIsolation::READ_COMMITTED
        );
        row_set.set_transaction_isolation(8).unwrap();
        assert_eq!(
            row_set.transaction_isolation(),
            TransactionIsolation::SERIALIZABLE
        );

        let type_map = row_set.type_map();
        assert!(type_map.lock().unwrap().is_empty());
        let replacement = Arc::new(Mutex::new(RdbcTypeMap::new()));
        row_set.set_type_map(Arc::clone(&replacement)).unwrap();
        assert!(Arc::ptr_eq(&row_set.type_map(), &replacement));

        assert!(row_set.command().is_none());
        row_set.set_command(Some("select 1")).unwrap();
        assert_eq!(row_set.command().as_deref(), Some("select 1"));

        assert!(row_set.is_read_only());
        row_set.set_read_only(false).unwrap();
        assert!(!row_set.is_read_only());

        assert_eq!(row_set.max_field_size(), 0);
        row_set.set_max_field_size(1024).unwrap();
        assert_eq!(row_set.max_field_size(), 1024);

        assert_eq!(row_set.max_rows(), 0);
        row_set.set_max_rows(10).unwrap();
        assert_eq!(row_set.max_rows(), 10);

        assert!(row_set.escape_processing());
        row_set.set_escape_processing(false).unwrap();
        assert!(!row_set.escape_processing());

        assert_eq!(row_set.query_timeout(), 0);
        row_set.set_query_timeout(30).unwrap();
        assert_eq!(row_set.query_timeout(), 30);

        row_set.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
        row_set.set_concurrency(CONCUR_UPDATABLE).unwrap();
        assert_eq!(
            row_set.result_set_type().unwrap(),
            ResultSetType::ScrollInsensitive
        );
        assert_eq!(
            row_set.concurrency().unwrap(),
            ResultSetConcurrency::Updatable
        );
    }

    // adapter：同一组属性在具体后端 `SharedRowSet` 上被实现并被断言。
    let mut concrete = SharedRowSet::new();
    concrete
        .set_url(Some("jdbc:postgresql://localhost/app"))
        .unwrap();
    assert_eq!(
        RowSet::url(&concrete).as_deref(),
        Some("jdbc:postgresql://localhost/app")
    );
    concrete.set_data_source_name(Some("prodDS")).unwrap();
    assert_eq!(concrete.data_source_name().as_deref(), Some("prodDS"));
    concrete.set_username(Some("app")).unwrap();
    assert_eq!(concrete.username().as_deref(), Some("app"));
    concrete.set_password(Some("secret")).unwrap();
    assert_eq!(concrete.password().as_deref(), Some("secret"));
    concrete.set_transaction_isolation(4).unwrap();
    assert_eq!(
        concrete.transaction_isolation(),
        TransactionIsolation::REPEATABLE_READ
    );
    let concrete_map = Arc::new(Mutex::new(RdbcTypeMap::new()));
    concrete.set_type_map(Arc::clone(&concrete_map)).unwrap();
    assert!(Arc::ptr_eq(&concrete.type_map(), &concrete_map));
    concrete.set_command(Some("select 2")).unwrap();
    assert_eq!(concrete.command().as_deref(), Some("select 2"));
    concrete.set_read_only(false).unwrap();
    assert!(!concrete.is_read_only());
    concrete.set_max_field_size(2048).unwrap();
    assert_eq!(concrete.max_field_size(), 2048);
    concrete.set_max_rows(20).unwrap();
    assert_eq!(concrete.max_rows(), 20);
    concrete.set_escape_processing(false).unwrap();
    assert!(!concrete.escape_processing());
    concrete.set_query_timeout(45).unwrap();
    assert_eq!(concrete.query_timeout(), 45);
    concrete.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    concrete.set_concurrency(CONCUR_UPDATABLE).unwrap();
    assert_eq!(
        concrete.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        concrete.concurrency().unwrap(),
        ResultSetConcurrency::Updatable
    );
}

/// `RowSet` 的标量参数绑定在 canonical trait 与具体后端上都真实落到参数描述符。
#[tokio::test]
async fn row_set_canonical_trait_binds_scalar_parameters_by_index_and_name() {
    let calendar = RdbcCalendar::new("Asia/Shanghai").unwrap();
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let decimal = sample_decimal();

    // logical_proxy：下标入口全部经由 canonical `RowSet` trait object 绑定。
    let mut proxy = SharedRowSet::new();
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        row_set.set_null(parameter(1), 0).unwrap();
        row_set
            .set_null_with_type_name(parameter(2), 1111, Some("VARCHAR"))
            .unwrap();
        row_set.set_boolean(parameter(3), true).unwrap();
        row_set.set_byte(parameter(4), -8).unwrap();
        row_set.set_short(parameter(5), -300).unwrap();
        row_set.set_int(parameter(6), 42).unwrap();
        row_set.set_long(parameter(7), 9_000_000_000).unwrap();
        row_set.set_float(parameter(8), 1.5).unwrap();
        row_set.set_double(parameter(9), -2.5).unwrap();
        row_set
            .set_big_decimal(parameter(10), Some(decimal.clone()))
            .unwrap();
        row_set.set_string(parameter(11), Some("text")).unwrap();
        row_set
            .set_bytes(parameter(12), Some(vec![1, 2, 3]))
            .unwrap();
        row_set.set_date(parameter(13), Some(date)).unwrap();
        row_set.set_time(parameter(14), Some(time)).unwrap();
        row_set
            .set_timestamp(parameter(15), Some(timestamp))
            .unwrap();
        row_set.set_n_string(parameter(16), Some("国字")).unwrap();
        row_set
            .set_date_with_calendar(parameter(17), Some(date), Some(calendar.clone()))
            .unwrap();
        row_set
            .set_time_with_calendar(parameter(18), Some(time), None)
            .unwrap();
        row_set
            .set_timestamp_with_calendar(parameter(19), Some(timestamp), Some(calendar.clone()))
            .unwrap();
        row_set
            .set_object(parameter(20), Some(RdbcObject::Integer(7)))
            .unwrap();
        row_set
            .set_object_with_type(parameter(21), Some(RdbcObject::Integer(8)), 4)
            .unwrap();
        row_set
            .set_object_with_type_and_scale_or_length(
                parameter(22),
                Some(RdbcObject::Integer(9)),
                4,
                2,
            )
            .unwrap();
    }
    let bound = proxy.params().unwrap();
    assert_eq!(bound.len(), 22);
    assert_eq!(bound[0], PreparedInputParameter::null(0));
    assert_eq!(
        bound[1],
        PreparedInputParameter::null_with_type_name(1111, Some("VARCHAR".to_owned()))
    );
    assert_eq!(bound[2], PreparedInputParameter::Boolean(true));
    assert_eq!(bound[3], PreparedInputParameter::Byte(-8));
    assert_eq!(bound[4], PreparedInputParameter::Short(-300));
    assert_eq!(bound[5], PreparedInputParameter::Int(42));
    assert_eq!(bound[6], PreparedInputParameter::Long(9_000_000_000));
    assert_eq!(bound[7], PreparedInputParameter::Float(1.5));
    assert_eq!(bound[8], PreparedInputParameter::Double(-2.5));
    assert_eq!(
        bound[9],
        PreparedInputParameter::BigDecimal(Some(decimal.clone()))
    );
    assert_eq!(
        bound[10],
        PreparedInputParameter::String(Some("text".to_owned()))
    );
    assert_eq!(
        bound[11],
        PreparedInputParameter::Bytes(Some(vec![1, 2, 3]))
    );
    assert_eq!(
        bound[12],
        PreparedInputParameter::Date {
            value: Some(date),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        bound[13],
        PreparedInputParameter::Time {
            value: Some(time),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        bound[14],
        PreparedInputParameter::Timestamp {
            value: Some(timestamp),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        bound[15],
        PreparedInputParameter::NString(Some("国字".to_owned()))
    );
    assert_eq!(
        bound[16],
        PreparedInputParameter::Date {
            value: Some(date),
            calendar: RdbcCalendarArgument::Specified(Some(calendar.clone())),
        }
    );
    assert_eq!(
        bound[17],
        PreparedInputParameter::Time {
            value: Some(time),
            calendar: RdbcCalendarArgument::Specified(None),
        }
    );
    assert_eq!(
        bound[18],
        PreparedInputParameter::Timestamp {
            value: Some(timestamp),
            calendar: RdbcCalendarArgument::Specified(Some(calendar.clone())),
        }
    );
    assert_eq!(
        bound[19],
        PreparedInputParameter::object(Some(RdbcObject::Integer(7)))
    );
    assert_eq!(
        bound[20],
        PreparedInputParameter::object_with_sql_type(Some(RdbcObject::Integer(8)), 4)
    );
    assert_eq!(
        bound[21],
        PreparedInputParameter::object_with_sql_type_and_scale(Some(RdbcObject::Integer(9)), 4, 2)
    );

    // logical_proxy：名称入口经由 canonical `RowSet` trait object 绑定。
    let mut named = SharedRowSet::new();
    named
        .set_named_parameter_resolver(Some(name_resolver()))
        .unwrap();
    {
        let row_set: &mut dyn RowSet = &mut named;
        row_set.set_null_by_name(Some("p1"), 0).unwrap();
        row_set
            .set_null_with_type_name_by_name(Some("p2"), 1111, Some("VARCHAR"))
            .unwrap();
        row_set.set_boolean_by_name(Some("p3"), true).unwrap();
        row_set.set_byte_by_name(Some("p4"), -8).unwrap();
        row_set.set_short_by_name(Some("p5"), -300).unwrap();
        row_set.set_int_by_name(Some("p6"), 42).unwrap();
        row_set.set_long_by_name(Some("p7"), 9_000_000_000).unwrap();
        row_set.set_float_by_name(Some("p8"), 1.5).unwrap();
        row_set.set_double_by_name(Some("p9"), -2.5).unwrap();
        row_set
            .set_big_decimal_by_name(Some("p10"), Some(decimal.clone()))
            .unwrap();
        row_set
            .set_string_by_name(Some("p11"), Some("text"))
            .unwrap();
        row_set
            .set_bytes_by_name(Some("p12"), Some(vec![1, 2, 3]))
            .unwrap();
        row_set.set_date_by_name(Some("p13"), Some(date)).unwrap();
        row_set.set_time_by_name(Some("p14"), Some(time)).unwrap();
        row_set
            .set_timestamp_by_name(Some("p15"), Some(timestamp))
            .unwrap();
        row_set
            .set_n_string_by_name(Some("p16"), Some("国字"))
            .unwrap();
        row_set
            .set_date_with_calendar_by_name(Some("p17"), Some(date), Some(calendar.clone()))
            .unwrap();
        row_set
            .set_time_with_calendar_by_name(Some("p18"), Some(time), None)
            .unwrap();
        row_set
            .set_timestamp_with_calendar_by_name(
                Some("p19"),
                Some(timestamp),
                Some(calendar.clone()),
            )
            .unwrap();
        row_set
            .set_object_by_name(Some("p20"), Some(RdbcObject::Integer(7)))
            .unwrap();
        row_set
            .set_object_with_type_by_name(Some("p21"), Some(RdbcObject::Integer(8)), 4)
            .unwrap();
        row_set
            .set_object_with_type_and_scale_or_length_by_name(
                Some("p22"),
                Some(RdbcObject::Integer(9)),
                4,
                2,
            )
            .unwrap();
    }
    let named_bound = named.params().unwrap();
    assert_eq!(named_bound.len(), 22);
    assert_eq!(named_bound[0], PreparedInputParameter::null(0));
    assert_eq!(
        named_bound[1],
        PreparedInputParameter::null_with_type_name(1111, Some("VARCHAR".to_owned()))
    );
    assert_eq!(named_bound[2], PreparedInputParameter::Boolean(true));
    assert_eq!(named_bound[3], PreparedInputParameter::Byte(-8));
    assert_eq!(named_bound[4], PreparedInputParameter::Short(-300));
    assert_eq!(named_bound[5], PreparedInputParameter::Int(42));
    assert_eq!(named_bound[6], PreparedInputParameter::Long(9_000_000_000));
    assert_eq!(named_bound[7], PreparedInputParameter::Float(1.5));
    assert_eq!(named_bound[8], PreparedInputParameter::Double(-2.5));
    assert_eq!(
        named_bound[9],
        PreparedInputParameter::BigDecimal(Some(decimal.clone()))
    );
    assert_eq!(
        named_bound[10],
        PreparedInputParameter::String(Some("text".to_owned()))
    );
    assert_eq!(
        named_bound[11],
        PreparedInputParameter::Bytes(Some(vec![1, 2, 3]))
    );
    assert_eq!(
        named_bound[12],
        PreparedInputParameter::Date {
            value: Some(date),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        named_bound[13],
        PreparedInputParameter::Time {
            value: Some(time),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        named_bound[14],
        PreparedInputParameter::Timestamp {
            value: Some(timestamp),
            calendar: RdbcCalendarArgument::Unspecified,
        }
    );
    assert_eq!(
        named_bound[15],
        PreparedInputParameter::NString(Some("国字".to_owned()))
    );
    assert_eq!(
        named_bound[16],
        PreparedInputParameter::Date {
            value: Some(date),
            calendar: RdbcCalendarArgument::Specified(Some(calendar.clone())),
        }
    );
    assert_eq!(
        named_bound[17],
        PreparedInputParameter::Time {
            value: Some(time),
            calendar: RdbcCalendarArgument::Specified(None),
        }
    );
    assert_eq!(
        named_bound[18],
        PreparedInputParameter::Timestamp {
            value: Some(timestamp),
            calendar: RdbcCalendarArgument::Specified(Some(calendar.clone())),
        }
    );
    assert_eq!(
        named_bound[19],
        PreparedInputParameter::object(Some(RdbcObject::Integer(7)))
    );
    assert_eq!(
        named_bound[20],
        PreparedInputParameter::object_with_sql_type(Some(RdbcObject::Integer(8)), 4)
    );
    assert_eq!(
        named_bound[21],
        PreparedInputParameter::object_with_sql_type_and_scale(Some(RdbcObject::Integer(9)), 4, 2)
    );

    // adapter：同一组标量 setter 在具体后端 `SharedRowSet` 上被实现并绑定成功。
    let mut concrete = SharedRowSet::new();
    concrete.set_null(parameter(1), 0).unwrap();
    concrete
        .set_null_with_type_name(parameter(2), 1111, Some("VARCHAR"))
        .unwrap();
    concrete.set_boolean(parameter(3), true).unwrap();
    concrete.set_byte(parameter(4), -8).unwrap();
    concrete.set_short(parameter(5), -300).unwrap();
    concrete.set_int(parameter(6), 42).unwrap();
    concrete.set_long(parameter(7), 9_000_000_000).unwrap();
    concrete.set_float(parameter(8), 1.5).unwrap();
    concrete.set_double(parameter(9), -2.5).unwrap();
    concrete
        .set_big_decimal(parameter(10), Some(decimal.clone()))
        .unwrap();
    concrete.set_string(parameter(11), Some("text")).unwrap();
    concrete
        .set_bytes(parameter(12), Some(vec![1, 2, 3]))
        .unwrap();
    concrete.set_date(parameter(13), Some(date)).unwrap();
    concrete.set_time(parameter(14), Some(time)).unwrap();
    concrete
        .set_timestamp(parameter(15), Some(timestamp))
        .unwrap();
    concrete.set_n_string(parameter(16), Some("国字")).unwrap();
    concrete
        .set_date_with_calendar(parameter(17), Some(date), Some(calendar.clone()))
        .unwrap();
    concrete
        .set_time_with_calendar(parameter(18), Some(time), None)
        .unwrap();
    concrete
        .set_timestamp_with_calendar(parameter(19), Some(timestamp), Some(calendar.clone()))
        .unwrap();
    concrete
        .set_object(parameter(20), Some(RdbcObject::Integer(7)))
        .unwrap();
    concrete
        .set_object_with_type(parameter(21), Some(RdbcObject::Integer(8)), 4)
        .unwrap();
    concrete
        .set_object_with_type_and_scale_or_length(parameter(22), Some(RdbcObject::Integer(9)), 4, 2)
        .unwrap();
    let concrete_bound = concrete.params().unwrap();
    assert_eq!(concrete_bound.len(), 22);
    assert_eq!(concrete_bound[0], PreparedInputParameter::null(0));
    assert_eq!(concrete_bound[2], PreparedInputParameter::Boolean(true));
    assert_eq!(
        concrete_bound[6],
        PreparedInputParameter::Long(9_000_000_000)
    );
    assert_eq!(
        concrete_bound[15],
        PreparedInputParameter::NString(Some("国字".to_owned()))
    );
    assert_eq!(
        concrete_bound[21],
        PreparedInputParameter::object_with_sql_type_and_scale(Some(RdbcObject::Integer(9)), 4, 2)
    );

    // clearParameters 在两层都清空全部绑定。
    proxy.clear_parameters().unwrap();
    assert!(proxy.params().unwrap().is_empty());
    concrete.clear_parameters().unwrap();
    assert!(concrete.params().unwrap().is_empty());
}

/// `RowSet` 的资源与流参数绑定在 canonical trait 与具体后端上都真实落到参数描述符。
#[tokio::test]
async fn row_set_canonical_trait_binds_resource_and_stream_parameters() {
    let ascii = RdbcInputStream::from_bytes(b"ascii".to_vec());
    let binary = RdbcInputStream::from_bytes(vec![0, 255, 128]);
    let reader = RdbcReader::from_string("reader");
    let national = RdbcReader::from_string("国字");
    let row_id = RdbcRowId::new(vec![1, 2, 3]);
    let url = RdbcUrl::new("https://example.invalid/param");

    // logical_proxy：下标入口经由 canonical `RowSet` trait object 绑定。
    let mut proxy = SharedRowSet::new();
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        row_set.set_array(parameter(1), None).unwrap();
        row_set.set_blob(parameter(2), None).unwrap();
        row_set
            .set_blob_stream(parameter(3), Some(ascii.clone()))
            .unwrap();
        row_set
            .set_blob_stream_with_length(parameter(4), Some(ascii.clone()), 5)
            .unwrap();
        row_set.set_clob(parameter(5), None).unwrap();
        row_set
            .set_clob_reader(parameter(6), Some(reader.clone()))
            .unwrap();
        row_set
            .set_clob_reader_with_length(parameter(7), Some(reader.clone()), 6)
            .unwrap();
        row_set.set_n_clob(parameter(8), None).unwrap();
        row_set
            .set_n_clob_reader(parameter(9), Some(national.clone()))
            .unwrap();
        row_set
            .set_n_clob_reader_with_length(parameter(10), Some(national.clone()), 2)
            .unwrap();
        row_set.set_ref(parameter(11), None).unwrap();
        row_set
            .set_row_id(parameter(12), Some(row_id.clone()))
            .unwrap();
        row_set.set_sql_xml(parameter(13), None).unwrap();
        row_set
            .set_parameter_url(parameter(14), Some(url.clone()))
            .unwrap();
        row_set
            .set_ascii_stream(parameter(15), Some(ascii.clone()))
            .unwrap();
        row_set
            .set_ascii_stream_with_length(parameter(16), Some(ascii.clone()), 5)
            .unwrap();
        row_set
            .set_binary_stream(parameter(17), Some(binary.clone()))
            .unwrap();
        row_set
            .set_binary_stream_with_length(parameter(18), Some(binary.clone()), 3)
            .unwrap();
        row_set
            .set_character_stream(parameter(19), Some(reader.clone()))
            .unwrap();
        row_set
            .set_character_stream_with_length(parameter(20), Some(reader.clone()), 6)
            .unwrap();
        row_set
            .set_n_character_stream(parameter(21), Some(national.clone()))
            .unwrap();
        row_set
            .set_n_character_stream_with_length(parameter(22), Some(national.clone()), 2)
            .unwrap();
    }
    let bound = proxy.params().unwrap();
    assert_eq!(bound.len(), 22);
    assert_eq!(bound[0], PreparedInputParameter::Array(None));
    assert_eq!(bound[1], PreparedInputParameter::Blob(None));
    assert_eq!(
        bound[2],
        PreparedInputParameter::BlobStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Unspecified,
        }
    );
    assert_eq!(
        bound[3],
        PreparedInputParameter::BlobStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Long(5),
        }
    );
    assert_eq!(bound[4], PreparedInputParameter::Clob(None));
    assert_eq!(
        bound[5],
        PreparedInputParameter::ClobReader {
            reader: Some(reader.clone()),
            length: RdbcCharacterLength::Unspecified,
        }
    );
    assert_eq!(
        bound[6],
        PreparedInputParameter::ClobReader {
            reader: Some(reader.clone()),
            length: RdbcCharacterLength::Long(6),
        }
    );
    assert_eq!(bound[7], PreparedInputParameter::NClob(None));
    assert_eq!(
        bound[8],
        PreparedInputParameter::NClobReader {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Unspecified,
        }
    );
    assert_eq!(
        bound[9],
        PreparedInputParameter::NClobReader {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Long(2),
        }
    );
    assert_eq!(bound[10], PreparedInputParameter::Ref(None));
    assert_eq!(
        bound[11],
        PreparedInputParameter::RowId(Some(row_id.clone()))
    );
    assert_eq!(bound[12], PreparedInputParameter::SqlXml(None));
    assert_eq!(bound[13], PreparedInputParameter::Url(Some(url.clone())));
    assert_eq!(
        bound[14],
        PreparedInputParameter::AsciiStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Unspecified,
        }
    );
    assert_eq!(
        bound[15],
        PreparedInputParameter::AsciiStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Int(5),
        }
    );
    assert_eq!(
        bound[16],
        PreparedInputParameter::BinaryStream {
            stream: Some(binary.clone()),
            length: RdbcStreamLength::Unspecified,
        }
    );
    assert_eq!(
        bound[17],
        PreparedInputParameter::BinaryStream {
            stream: Some(binary.clone()),
            length: RdbcStreamLength::Int(3),
        }
    );
    assert_eq!(
        bound[18],
        PreparedInputParameter::CharacterStream {
            reader: Some(reader.clone()),
            length: RdbcCharacterLength::Unspecified,
        }
    );
    assert_eq!(
        bound[19],
        PreparedInputParameter::CharacterStream {
            reader: Some(reader.clone()),
            length: RdbcCharacterLength::Int(6),
        }
    );
    assert_eq!(
        bound[20],
        PreparedInputParameter::NCharacterStream {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Unspecified,
        }
    );
    assert_eq!(
        bound[21],
        PreparedInputParameter::NCharacterStream {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Long(2),
        }
    );

    // logical_proxy：名称入口经由 canonical `RowSet` trait object 绑定。
    let mut named = SharedRowSet::new();
    named
        .set_named_parameter_resolver(Some(name_resolver()))
        .unwrap();
    {
        let row_set: &mut dyn RowSet = &mut named;
        row_set.set_blob_by_name(Some("p1"), None).unwrap();
        row_set
            .set_blob_stream_by_name(Some("p2"), Some(ascii.clone()))
            .unwrap();
        row_set
            .set_blob_stream_with_length_by_name(Some("p3"), Some(ascii.clone()), 5)
            .unwrap();
        row_set.set_clob_by_name(Some("p4"), None).unwrap();
        row_set
            .set_clob_reader_by_name(Some("p5"), Some(reader.clone()))
            .unwrap();
        row_set
            .set_clob_reader_with_length_by_name(Some("p6"), Some(reader.clone()), 6)
            .unwrap();
        row_set.set_n_clob_by_name(Some("p7"), None).unwrap();
        row_set
            .set_n_clob_reader_by_name(Some("p8"), Some(national.clone()))
            .unwrap();
        row_set
            .set_n_clob_reader_with_length_by_name(Some("p9"), Some(national.clone()), 2)
            .unwrap();
        row_set
            .set_row_id_by_name(Some("p10"), Some(row_id.clone()))
            .unwrap();
        row_set.set_sql_xml_by_name(Some("p11"), None).unwrap();
        row_set
            .set_ascii_stream_by_name(Some("p12"), Some(ascii.clone()))
            .unwrap();
        row_set
            .set_ascii_stream_with_length_by_name(Some("p13"), Some(ascii.clone()), 5)
            .unwrap();
        row_set
            .set_binary_stream_by_name(Some("p14"), Some(binary.clone()))
            .unwrap();
        row_set
            .set_binary_stream_with_length_by_name(Some("p15"), Some(binary.clone()), 3)
            .unwrap();
        row_set
            .set_character_stream_by_name(Some("p16"), Some(reader.clone()))
            .unwrap();
        row_set
            .set_character_stream_with_length_by_name(Some("p17"), Some(reader.clone()), 6)
            .unwrap();
        row_set
            .set_n_character_stream_by_name(Some("p18"), Some(national.clone()))
            .unwrap();
        row_set
            .set_n_character_stream_with_length_by_name(Some("p19"), Some(national.clone()), 2)
            .unwrap();
    }
    let named_bound = named.params().unwrap();
    assert_eq!(named_bound.len(), 19);
    assert_eq!(named_bound[0], PreparedInputParameter::Blob(None));
    assert_eq!(
        named_bound[2],
        PreparedInputParameter::BlobStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Long(5),
        }
    );
    assert_eq!(named_bound[6], PreparedInputParameter::NClob(None));
    assert_eq!(
        named_bound[9],
        PreparedInputParameter::RowId(Some(row_id.clone()))
    );
    assert_eq!(
        named_bound[18],
        PreparedInputParameter::NCharacterStream {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Long(2),
        }
    );

    // adapter：同一组资源与流 setter 在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = SharedRowSet::new();
    concrete.set_array(parameter(1), None).unwrap();
    concrete.set_blob(parameter(2), None).unwrap();
    concrete
        .set_blob_stream(parameter(3), Some(ascii.clone()))
        .unwrap();
    concrete
        .set_blob_stream_with_length(parameter(4), Some(ascii.clone()), 5)
        .unwrap();
    concrete.set_clob(parameter(5), None).unwrap();
    concrete
        .set_clob_reader(parameter(6), Some(reader.clone()))
        .unwrap();
    concrete
        .set_clob_reader_with_length(parameter(7), Some(reader.clone()), 6)
        .unwrap();
    concrete.set_n_clob(parameter(8), None).unwrap();
    concrete
        .set_n_clob_reader(parameter(9), Some(national.clone()))
        .unwrap();
    concrete
        .set_n_clob_reader_with_length(parameter(10), Some(national.clone()), 2)
        .unwrap();
    concrete.set_ref(parameter(11), None).unwrap();
    concrete
        .set_row_id(parameter(12), Some(row_id.clone()))
        .unwrap();
    concrete.set_sql_xml(parameter(13), None).unwrap();
    concrete
        .set_parameter_url(parameter(14), Some(url.clone()))
        .unwrap();
    concrete
        .set_ascii_stream(parameter(15), Some(ascii.clone()))
        .unwrap();
    concrete
        .set_ascii_stream_with_length(parameter(16), Some(ascii.clone()), 5)
        .unwrap();
    concrete
        .set_binary_stream(parameter(17), Some(binary.clone()))
        .unwrap();
    concrete
        .set_binary_stream_with_length(parameter(18), Some(binary.clone()), 3)
        .unwrap();
    concrete
        .set_character_stream(parameter(19), Some(reader.clone()))
        .unwrap();
    concrete
        .set_character_stream_with_length(parameter(20), Some(reader.clone()), 6)
        .unwrap();
    concrete
        .set_n_character_stream(parameter(21), Some(national.clone()))
        .unwrap();
    concrete
        .set_n_character_stream_with_length(parameter(22), Some(national.clone()), 2)
        .unwrap();
    let concrete_bound = concrete.params().unwrap();
    assert_eq!(concrete_bound.len(), 22);
    assert_eq!(concrete_bound[0], PreparedInputParameter::Array(None));
    assert_eq!(
        concrete_bound[3],
        PreparedInputParameter::BlobStream {
            stream: Some(ascii.clone()),
            length: RdbcStreamLength::Long(5),
        }
    );
    assert_eq!(
        concrete_bound[11],
        PreparedInputParameter::RowId(Some(row_id.clone()))
    );
    assert_eq!(
        concrete_bound[13],
        PreparedInputParameter::Url(Some(url.clone()))
    );
    assert_eq!(
        concrete_bound[21],
        PreparedInputParameter::NCharacterStream {
            reader: Some(national.clone()),
            length: RdbcCharacterLength::Long(2),
        }
    );
}

/// `RowSet` 的执行、监听器登记与通知在 canonical trait 与具体后端上都可观察。
#[tokio::test]
async fn row_set_canonical_trait_executes_and_notifies_listeners() {
    let listener = Arc::new(CountingListener::default());

    // logical_proxy：经由 canonical `RowSet` trait object 执行并登记监听器。
    let mut proxy = SharedRowSet::new();
    proxy
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1"]),
            rows: vec![vec![RdbcObject::Integer(1)]],
        })))
        .unwrap();
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        row_set.add_row_set_listener(Arc::clone(&listener) as Arc<dyn RowSetListener>);
        row_set.execute().await.unwrap();
        assert!(row_set.next().await.unwrap());
        row_set.remove_row_set_listener(&(Arc::clone(&listener) as Arc<dyn RowSetListener>));
    }
    assert_eq!(*listener.row_set_changed.lock().unwrap(), 1);
    assert_eq!(*listener.cursor_moved.lock().unwrap(), 1);
    assert_eq!(*listener.row_changed.lock().unwrap(), 0);
    assert_eq!(listener.sources.lock().unwrap().len(), 1);

    // adapter：同一执行与通知路径在具体后端 `SharedRowSet` 上被实现。
    let concrete_listener = Arc::new(CountingListener::default());
    let mut concrete = SharedRowSet::new();
    concrete
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1"]),
            rows: vec![vec![RdbcObject::Integer(1)]],
        })))
        .unwrap();
    concrete.add_row_set_listener(Arc::clone(&concrete_listener) as Arc<dyn RowSetListener>);
    concrete.execute().await.unwrap();
    assert!(concrete.next().await.unwrap());
    concrete.remove_row_set_listener(&(Arc::clone(&concrete_listener) as Arc<dyn RowSetListener>));
    assert_eq!(*concrete_listener.row_set_changed.lock().unwrap(), 1);
    assert_eq!(*concrete_listener.cursor_moved.lock().unwrap(), 1);
    assert_eq!(*concrete_listener.row_changed.lock().unwrap(), 0);

    // rowChanged 在插入行后由具体后端发出。
    let mut concrete = updatable_row_set().await;
    let row_listener = Arc::new(CountingListener::default());
    concrete.add_row_set_listener(Arc::clone(&row_listener) as Arc<dyn RowSetListener>);
    concrete.move_to_insert_row().unwrap();
    concrete
        .update_value(column(1), ResultSetUpdate::Int(9))
        .unwrap();
    concrete.insert_row().unwrap();
    concrete.move_to_current_row().unwrap();
    assert_eq!(*row_listener.row_changed.lock().unwrap(), 1);
    assert_eq!(*row_listener.row_set_changed.lock().unwrap(), 0);
}

/// `RowSet` 继承的游标导航方法在 canonical trait 与具体后端上都移动同一游标。
#[tokio::test]
async fn row_set_result_set_navigation_moves_the_canonical_cursor() {
    // logical_proxy：经由 canonical `RowSet` trait object 导航。
    let mut proxy = updatable_row_set().await;
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert!(row_set.first().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);
        assert!(row_set.is_first().unwrap());
        assert!(!row_set.is_last().unwrap());
        assert!(!row_set.is_before_first().unwrap());
        assert!(!row_set.is_after_last().unwrap());

        assert!(row_set.next().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);
        assert!(row_set.is_last().unwrap());

        assert!(row_set.previous().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);

        assert!(row_set.last().await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);

        assert!(row_set.absolute(1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 1);

        assert!(row_set.relative(1).await.unwrap());
        assert_eq!(row_set.row().unwrap(), 2);

        row_set.before_first().await.unwrap();
        assert!(row_set.is_before_first().unwrap());
        assert_eq!(row_set.row().unwrap(), 0);

        row_set.after_last().await.unwrap();
        assert!(row_set.is_after_last().unwrap());
    }

    // adapter：同一组导航方法在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = updatable_row_set().await;
    assert!(concrete.first().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.is_first().unwrap());
    assert!(!concrete.is_last().unwrap());
    assert!(!concrete.is_before_first().unwrap());
    assert!(!concrete.is_after_last().unwrap());
    assert!(concrete.next().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.is_last().unwrap());
    assert!(concrete.previous().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.last().await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    assert!(concrete.absolute(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 1);
    assert!(concrete.relative(1).await.unwrap());
    assert_eq!(concrete.row().unwrap(), 2);
    concrete.before_first().await.unwrap();
    assert!(concrete.is_before_first().unwrap());
    assert_eq!(concrete.row().unwrap(), 0);
    concrete.after_last().await.unwrap();
    assert!(concrete.is_after_last().unwrap());
}

/// `RowSet` 继承的行状态、生命周期与元数据入口在两层上都可观察。
#[tokio::test]
async fn row_set_result_set_row_state_and_lifecycle_are_observable() {
    // logical_proxy：经由 canonical `RowSet` trait object 驱动行状态。
    let mut proxy = updatable_row_set().await;
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert!(!row_set.row_updated().unwrap());
        assert!(!row_set.row_inserted().unwrap());
        assert!(!row_set.row_deleted().unwrap());
        assert_eq!(
            row_set.find_column("c1").unwrap().get(),
            1,
            "findColumn must resolve the declared label"
        );
        let meta = row_set.meta_data().unwrap();
        assert_eq!(meta.column_count(), 2);
        assert!(row_set.warnings().unwrap().is_none());
        row_set.clear_warnings().unwrap();
        assert!(row_set.cursor_name().unwrap().is_none());

        row_set
            .update_value(column(1), ResultSetUpdate::Int(100))
            .unwrap();
        row_set.update_row().unwrap();
        assert!(row_set.row_updated().unwrap());

        row_set.move_to_insert_row().unwrap();
        row_set
            .update_value(column(1), ResultSetUpdate::Int(3))
            .unwrap();
        row_set.insert_row().unwrap();
        row_set.move_to_current_row().unwrap();
        assert!(row_set.last().await.unwrap());
        assert!(row_set.row_inserted().unwrap());
        assert!(!row_set.row_updated().unwrap());

        row_set
            .update_value(column(1), ResultSetUpdate::Int(999))
            .unwrap();
        row_set.cancel_row_updates().unwrap();
        assert_eq!(
            row_set.object(column(1)).unwrap(),
            RdbcObject::Integer(3),
            "cancelRowUpdates must drop the staged column update"
        );

        row_set.delete_row().unwrap();
        assert!(
            !matches!(row_set.row_deleted(), Ok(true)),
            "a deleted row must not be reported as the current visible row"
        );

        row_set.close().await.unwrap();
        assert!(row_set.is_closed().unwrap());
    }

    // adapter：同一组行状态入口在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = updatable_row_set().await;
    assert!(!concrete.row_updated().unwrap());
    assert!(!concrete.row_inserted().unwrap());
    assert!(!concrete.row_deleted().unwrap());
    assert_eq!(concrete.find_column("c1").unwrap().get(), 1);
    assert_eq!(concrete.meta_data().unwrap().column_count(), 2);
    assert!(concrete.warnings().unwrap().is_none());
    concrete.clear_warnings().unwrap();
    assert!(concrete.cursor_name().unwrap().is_none());
    concrete
        .update_value(column(1), ResultSetUpdate::Int(100))
        .unwrap();
    concrete.update_row().unwrap();
    assert!(concrete.row_updated().unwrap());
    concrete.move_to_insert_row().unwrap();
    concrete
        .update_value(column(1), ResultSetUpdate::Int(3))
        .unwrap();
    concrete.insert_row().unwrap();
    concrete.move_to_current_row().unwrap();
    assert!(concrete.last().await.unwrap());
    assert!(concrete.row_inserted().unwrap());
    concrete
        .update_value(column(1), ResultSetUpdate::Int(999))
        .unwrap();
    concrete.cancel_row_updates().unwrap();
    assert_eq!(concrete.object(column(1)).unwrap(), RdbcObject::Integer(3));
    concrete.delete_row().unwrap();
    assert!(
        !matches!(concrete.row_deleted(), Ok(true)),
        "a deleted row must not be reported as the current visible row"
    );
    concrete.close().await.unwrap();
    assert!(concrete.is_closed().unwrap());
}

/// `RowSet` 继承的 getObject 家族在两层上都返回当前列值。
#[tokio::test]
async fn row_set_result_set_object_accessors_return_the_current_value() {
    // logical_proxy：经由 canonical `RowSet` trait object 读取 object。
    let mut proxy = typed_row_set().await;
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert_eq!(row_set.object(column(4)).unwrap(), RdbcObject::Integer(42));
        assert_eq!(
            row_set.object_by_label("int_col").unwrap(),
            RdbcObject::Integer(42)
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
        assert!(!row_set.was_null().unwrap());
    }

    // adapter：同一组 getObject 入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = typed_row_set().await;
    assert_eq!(concrete.object(column(4)).unwrap(), RdbcObject::Integer(42));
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
    assert!(!concrete.was_null().unwrap());
}

/// `RowSet` 继承的 fetch、类型与并发属性在两层上都按 JDBC 常量往返。
#[tokio::test]
async fn row_set_result_set_fetch_and_cursor_properties_round_trip() {
    // logical_proxy：经由 canonical `RowSet` trait object 读写游标属性。
    let mut proxy = updatable_row_set().await;
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert_eq!(row_set.fetch_direction().unwrap(), FetchDirection::Forward);
        assert_eq!(row_set.fetch_size().unwrap(), 0);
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

        // setFetchDirection(int) 的整数入口经由 `FetchDirection::try_from` 保留身份。
        let direction = FetchDirection::try_from(FETCH_FORWARD).unwrap();
        assert_eq!(direction, FetchDirection::Forward);
        row_set.set_fetch_direction(direction).unwrap();
        assert_eq!(row_set.fetch_direction().unwrap(), FetchDirection::Forward);

        row_set.set_fetch_size(25).unwrap();
        assert_eq!(row_set.fetch_size().unwrap(), 25);
    }

    // adapter：同一组属性入口在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = updatable_row_set().await;
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Forward);
    assert_eq!(concrete.fetch_size().unwrap(), 0);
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
    let direction = FetchDirection::try_from(FETCH_FORWARD).unwrap();
    concrete.set_fetch_direction(direction).unwrap();
    assert_eq!(concrete.fetch_direction().unwrap(), FetchDirection::Forward);
    concrete.set_fetch_size(25).unwrap();
    assert_eq!(concrete.fetch_size().unwrap(), 25);
}

/// `RowSet` 继承的 updateXxx 家族在两层上都真的发布到已接受行。
#[tokio::test]
async fn row_set_result_set_update_entry_publishes_values_by_index_and_label() {
    let decimal = sample_decimal();
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let row_id = RdbcRowId::new(vec![4, 5, 6]);
    let character_reader = RdbcReader::from_string("reader");
    let national_reader = RdbcReader::from_string("国字");

    // 每个 update 描述符及其期望的已发布值。
    let cases: Vec<(&'static str, ResultSetUpdate, RdbcObject)> = vec![
        (
            "updateArray",
            ResultSetUpdate::Array(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateBigDecimal",
            ResultSetUpdate::BigDecimal(Some(decimal.clone())),
            RdbcObject::BigDecimal(decimal.clone()),
        ),
        (
            "updateBlob",
            ResultSetUpdate::Blob(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateBoolean",
            ResultSetUpdate::Boolean(true),
            RdbcObject::Boolean(true),
        ),
        (
            "updateByte",
            ResultSetUpdate::Byte(-8),
            RdbcObject::Byte(-8),
        ),
        (
            "updateBytes",
            ResultSetUpdate::Bytes(Some(vec![1, 2, 3])),
            RdbcObject::Bytes(vec![1, 2, 3]),
        ),
        (
            "updateCharacterStream",
            ResultSetUpdate::CharacterStream {
                reader: Some(character_reader.clone()),
                length: RdbcCharacterLength::Unspecified,
            },
            RdbcObject::CharacterStream(character_reader.clone()),
        ),
        (
            "updateCharacterStreamWithIntLength",
            ResultSetUpdate::CharacterStream {
                reader: Some(character_reader.clone()),
                length: RdbcCharacterLength::Int(6),
            },
            RdbcObject::CharacterStream(character_reader.clone()),
        ),
        (
            "updateCharacterStreamWithLongLength",
            ResultSetUpdate::CharacterStream {
                reader: Some(character_reader.clone()),
                length: RdbcCharacterLength::Long(6),
            },
            RdbcObject::CharacterStream(character_reader.clone()),
        ),
        (
            "updateClob",
            ResultSetUpdate::Clob(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateDate",
            ResultSetUpdate::Date(Some(date)),
            RdbcObject::Date(date),
        ),
        (
            "updateDouble",
            ResultSetUpdate::Double(-2.5),
            RdbcObject::Double(-2.5),
        ),
        (
            "updateFloat",
            ResultSetUpdate::Float(1.5),
            RdbcObject::Float(1.5),
        ),
        (
            "updateInt",
            ResultSetUpdate::Int(42),
            RdbcObject::Integer(42),
        ),
        (
            "updateLong",
            ResultSetUpdate::Long(9_000_000_000),
            RdbcObject::Long(9_000_000_000),
        ),
        (
            "updateNCharacterStream",
            ResultSetUpdate::NCharacterStream {
                reader: Some(national_reader.clone()),
                length: RdbcCharacterLength::Unspecified,
            },
            RdbcObject::NCharacterStream(national_reader.clone()),
        ),
        (
            "updateNCharacterStreamWithLongLength",
            ResultSetUpdate::NCharacterStream {
                reader: Some(national_reader.clone()),
                length: RdbcCharacterLength::Long(2),
            },
            RdbcObject::NCharacterStream(national_reader.clone()),
        ),
        (
            "updateNClob",
            ResultSetUpdate::NClob(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateNString",
            ResultSetUpdate::NString(Some("国字".to_owned())),
            RdbcObject::NString("国字".to_owned()),
        ),
        (
            "updateNull",
            ResultSetUpdate::Null,
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateObject",
            ResultSetUpdate::Object(RdbcObject::Integer(7)),
            RdbcObject::Integer(7),
        ),
        (
            "updateObjectWithSqlType",
            ResultSetUpdate::Object(RdbcObject::Integer(8)),
            RdbcObject::Integer(8),
        ),
        (
            "updateObjectWithSqlTypeAndScale",
            ResultSetUpdate::ObjectWithScaleOrLength {
                value: RdbcObject::Integer(9),
                scale_or_length: 2,
            },
            RdbcObject::Integer(9),
        ),
        (
            "updateRef",
            ResultSetUpdate::Ref(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateRowId",
            ResultSetUpdate::RowId(Some(row_id.clone())),
            RdbcObject::RowId(row_id.clone()),
        ),
        (
            "updateSQLXML",
            ResultSetUpdate::SqlXml(None),
            RdbcObject::Scalar(Value::Null),
        ),
        (
            "updateShort",
            ResultSetUpdate::Short(-300),
            RdbcObject::Short(-300),
        ),
        (
            "updateString",
            ResultSetUpdate::String(Some("text".to_owned())),
            RdbcObject::String("text".to_owned()),
        ),
        (
            "updateTime",
            ResultSetUpdate::Time(Some(time)),
            RdbcObject::Time(time),
        ),
        (
            "updateTimestamp",
            ResultSetUpdate::Timestamp(Some(timestamp)),
            RdbcObject::Timestamp(timestamp),
        ),
    ];

    // logical_proxy：下标入口经由 canonical `RowSet` trait object 写入并发布。
    for (label, update, expected) in &cases {
        let mut proxy = updatable_row_set().await;
        {
            let row_set: &mut dyn RowSet = &mut proxy;
            row_set.update_value(column(1), update.clone()).unwrap();
            row_set.update_row().unwrap();
        }
        assert!(proxy.accept_changes().await.unwrap());
        assert_eq!(
            proxy.object(column(1)).unwrap(),
            expected.clone(),
            "{label}: index entry must publish the updated object"
        );
    }

    // logical_proxy：标签入口经由 canonical `RowSet` trait object 写入并发布。
    for (label, update, expected) in &cases {
        let mut proxy = updatable_row_set().await;
        {
            let row_set: &mut dyn RowSet = &mut proxy;
            row_set.update_value_by_label("c1", update.clone()).unwrap();
            row_set.update_row().unwrap();
        }
        assert!(proxy.accept_changes().await.unwrap());
        assert_eq!(
            proxy.object_by_label("c1").unwrap(),
            expected.clone(),
            "{label}: label entry must publish the updated object"
        );
    }

    // adapter：同一组 update 描述符在具体后端 `SharedRowSet` 上被实现并发布。
    for (label, update, expected) in &cases {
        let mut concrete = updatable_row_set().await;
        concrete.update_value(column(1), update.clone()).unwrap();
        concrete.update_row().unwrap();
        assert!(concrete.accept_changes().await.unwrap());
        assert_eq!(
            concrete.object(column(1)).unwrap(),
            expected.clone(),
            "{label}: concrete backend must publish the updated object"
        );
    }
    for (label, update, expected) in &cases {
        let mut concrete = updatable_row_set().await;
        concrete
            .update_value_by_label("c1", update.clone())
            .unwrap();
        concrete.update_row().unwrap();
        assert!(concrete.accept_changes().await.unwrap());
        assert_eq!(
            concrete.object_by_label("c1").unwrap(),
            expected.clone(),
            "{label}: concrete backend label entry must publish the updated object"
        );
    }
}

/// `RowSet` 继承的类型化 getter 在两层上都按索引与标签返回同一值。
#[tokio::test]
async fn row_set_result_set_ext_typed_getters_match_index_and_label() {
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let decimal = sample_decimal();
    let url = RdbcUrl::new("https://example.invalid/app");
    let row_id = RdbcRowId::new(vec![7, 8, 9]);
    let calendar = RdbcCalendarArgument::Unspecified;

    // logical_proxy：经由 canonical `RowSet` trait object 读取类型化值。
    let mut proxy = typed_row_set().await;
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert!(row_set.boolean(column(1)).unwrap());
        assert!(row_set.boolean_by_label("flag").unwrap());
        assert_eq!(row_set.byte(column(2)).unwrap(), -8);
        assert_eq!(row_set.byte_by_label("byte_col").unwrap(), -8);
        assert_eq!(row_set.short(column(3)).unwrap(), -300);
        assert_eq!(row_set.short_by_label("short_col").unwrap(), -300);
        assert_eq!(row_set.int(column(4)).unwrap(), 42);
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
            row_set.n_string(column(9)).unwrap().as_deref(),
            Some("国字")
        );
        assert_eq!(
            row_set
                .n_string_by_label("national_text")
                .unwrap()
                .as_deref(),
            Some("国字")
        );
        assert_eq!(row_set.bytes(column(10)).unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(
            row_set.bytes_by_label("bytes_col").unwrap(),
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            row_set.big_decimal(column(11)).unwrap(),
            Some(decimal.clone())
        );
        assert_eq!(
            row_set.big_decimal_by_label("decimal_col").unwrap(),
            Some(decimal.clone())
        );
        assert_eq!(
            row_set.big_decimal_with_scale(column(11), 2).unwrap(),
            Some(decimal.clone().with_scale(2i64))
        );
        assert_eq!(
            row_set
                .big_decimal_by_label_with_scale("decimal_col", 2)
                .unwrap(),
            Some(decimal.clone().with_scale(2i64))
        );
        assert_eq!(row_set.date(column(12), &calendar).unwrap(), Some(date));
        assert_eq!(
            row_set.date_by_label("date_col", &calendar).unwrap(),
            Some(date)
        );
        assert_eq!(row_set.time(column(13), &calendar).unwrap(), Some(time));
        assert_eq!(
            row_set.time_by_label("time_col", &calendar).unwrap(),
            Some(time)
        );
        assert_eq!(
            row_set.timestamp(column(14), &calendar).unwrap(),
            Some(timestamp)
        );
        assert_eq!(
            row_set
                .timestamp_by_label("timestamp_col", &calendar)
                .unwrap(),
            Some(timestamp)
        );
        assert_eq!(
            ResultSetExt::url(row_set, column(15)).unwrap(),
            Some(url.clone())
        );
        assert_eq!(row_set.url_by_label("url_col").unwrap(), Some(url.clone()));
        assert_eq!(row_set.row_id(column(16)).unwrap(), Some(row_id.clone()));
        assert_eq!(
            row_set.row_id_by_label("rowid_col").unwrap(),
            Some(row_id.clone())
        );

        // SQL NULL 列上的资源 getter 返回空并保留 wasNull 语义。
        assert!(row_set.blob(column(17)).unwrap().is_none());
        assert!(row_set.blob_by_label("null_col").unwrap().is_none());
        assert!(row_set.clob(column(17)).unwrap().is_none());
        assert!(row_set.clob_by_label("null_col").unwrap().is_none());
        assert!(row_set.n_clob(column(17)).unwrap().is_none());
        assert!(row_set.n_clob_by_label("null_col").unwrap().is_none());
        assert!(row_set.array(column(17)).unwrap().is_none());
        assert!(row_set.array_by_label("null_col").unwrap().is_none());
        assert!(row_set.sql_xml(column(17)).unwrap().is_none());
        assert!(row_set.sql_xml_by_label("null_col").unwrap().is_none());
        assert!(row_set.reference(column(17)).unwrap().is_none());
        assert!(row_set.reference_by_label("null_col").unwrap().is_none());
        assert!(row_set.was_null().unwrap());

        // 流 getter 保留流句柄身份。
        assert!(row_set.ascii_stream(column(8)).unwrap().is_some());
        assert!(row_set.ascii_stream_by_label("text").unwrap().is_some());
        assert!(row_set.unicode_stream(column(8)).unwrap().is_some());
        assert!(row_set.unicode_stream_by_label("text").unwrap().is_some());
        assert!(row_set.binary_stream(column(10)).unwrap().is_some());
        assert!(row_set
            .binary_stream_by_label("bytes_col")
            .unwrap()
            .is_some());
        assert!(row_set.character_stream(column(8)).unwrap().is_some());
        assert!(row_set.character_stream_by_label("text").unwrap().is_some());
        assert!(row_set.n_character_stream(column(9)).unwrap().is_some());
        assert!(row_set
            .n_character_stream_by_label("national_text")
            .unwrap()
            .is_some());
    }

    // adapter：同一组类型化 getter 在具体后端 `SharedRowSet` 上被实现。
    let concrete = typed_row_set().await;
    assert!(concrete.boolean(column(1)).unwrap());
    assert!(concrete.boolean_by_label("flag").unwrap());
    assert_eq!(concrete.byte(column(2)).unwrap(), -8);
    assert_eq!(concrete.byte_by_label("byte_col").unwrap(), -8);
    assert_eq!(concrete.short(column(3)).unwrap(), -300);
    assert_eq!(concrete.short_by_label("short_col").unwrap(), -300);
    assert_eq!(concrete.int(column(4)).unwrap(), 42);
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
        concrete.n_string(column(9)).unwrap().as_deref(),
        Some("国字")
    );
    assert_eq!(
        concrete
            .n_string_by_label("national_text")
            .unwrap()
            .as_deref(),
        Some("国字")
    );
    assert_eq!(concrete.bytes(column(10)).unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(
        concrete.bytes_by_label("bytes_col").unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        concrete.big_decimal(column(11)).unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(
        concrete.big_decimal_by_label("decimal_col").unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(
        concrete.big_decimal_with_scale(column(11), 2).unwrap(),
        Some(decimal.clone().with_scale(2i64))
    );
    assert_eq!(
        concrete
            .big_decimal_by_label_with_scale("decimal_col", 2)
            .unwrap(),
        Some(decimal.clone().with_scale(2i64))
    );
    assert_eq!(concrete.date(column(12), &calendar).unwrap(), Some(date));
    assert_eq!(
        concrete.date_by_label("date_col", &calendar).unwrap(),
        Some(date)
    );
    assert_eq!(concrete.time(column(13), &calendar).unwrap(), Some(time));
    assert_eq!(
        concrete.time_by_label("time_col", &calendar).unwrap(),
        Some(time)
    );
    assert_eq!(
        concrete.timestamp(column(14), &calendar).unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        concrete
            .timestamp_by_label("timestamp_col", &calendar)
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        ResultSetExt::url(&concrete, column(15)).unwrap(),
        Some(url.clone())
    );
    assert_eq!(concrete.url_by_label("url_col").unwrap(), Some(url.clone()));
    assert_eq!(concrete.row_id(column(16)).unwrap(), Some(row_id.clone()));
    assert_eq!(
        concrete.row_id_by_label("rowid_col").unwrap(),
        Some(row_id.clone())
    );
    assert!(concrete.blob(column(17)).unwrap().is_none());
    assert!(concrete.blob_by_label("null_col").unwrap().is_none());
    assert!(concrete.clob(column(17)).unwrap().is_none());
    assert!(concrete.clob_by_label("null_col").unwrap().is_none());
    assert!(concrete.n_clob(column(17)).unwrap().is_none());
    assert!(concrete.n_clob_by_label("null_col").unwrap().is_none());
    assert!(concrete.array(column(17)).unwrap().is_none());
    assert!(concrete.array_by_label("null_col").unwrap().is_none());
    assert!(concrete.sql_xml(column(17)).unwrap().is_none());
    assert!(concrete.sql_xml_by_label("null_col").unwrap().is_none());
    assert!(concrete.reference(column(17)).unwrap().is_none());
    assert!(concrete.reference_by_label("null_col").unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.ascii_stream(column(8)).unwrap().is_some());
    assert!(concrete.ascii_stream_by_label("text").unwrap().is_some());
    assert!(concrete.unicode_stream(column(8)).unwrap().is_some());
    assert!(concrete.unicode_stream_by_label("text").unwrap().is_some());
    assert!(concrete.binary_stream(column(10)).unwrap().is_some());
    assert!(concrete
        .binary_stream_by_label("bytes_col")
        .unwrap()
        .is_some());
    assert!(concrete.character_stream(column(8)).unwrap().is_some());
    assert!(concrete
        .character_stream_by_label("text")
        .unwrap()
        .is_some());
    assert!(concrete.n_character_stream(column(9)).unwrap().is_some());
    assert!(concrete
        .n_character_stream_by_label("national_text")
        .unwrap()
        .is_some());

    // adapter：第二个独立的具体后端 `BufferedRowSet` 走同一 canonical getter 路径。
    let mut buffered = BufferedRowSet::with_column_labels(
        vec![Row::new(vec![
            Value::Int(42),
            Value::String("text".to_owned()),
            Value::Bytes(vec![1, 2, 3]),
            Value::Decimal(decimal.clone()),
            Value::Null,
        ])],
        vec![
            "int_col".to_owned(),
            "text".to_owned(),
            "bytes_col".to_owned(),
            "decimal_col".to_owned(),
            "null_col".to_owned(),
        ],
    );
    assert!(buffered.first().await.unwrap());
    assert_eq!(buffered.int(column(1)).unwrap(), 42);
    assert_eq!(buffered.int_by_label("int_col").unwrap(), 42);
    assert_eq!(buffered.long(column(1)).unwrap(), 42);
    assert_eq!(buffered.long_by_label("int_col").unwrap(), 42);
    assert_eq!(buffered.string(column(2)).unwrap().as_deref(), Some("text"));
    assert_eq!(
        buffered.string_by_label("text").unwrap().as_deref(),
        Some("text")
    );
    assert_eq!(buffered.bytes(column(3)).unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(
        buffered.bytes_by_label("bytes_col").unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        buffered.big_decimal(column(4)).unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(
        buffered.big_decimal_by_label("decimal_col").unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(
        buffered.big_decimal_with_scale(column(4), 2).unwrap(),
        Some(decimal.clone().with_scale(2i64))
    );
    assert!(buffered.blob(column(5)).unwrap().is_none());
    assert!(buffered.blob_by_label("null_col").unwrap().is_none());
    assert!(buffered.clob(column(5)).unwrap().is_none());
    assert!(buffered.n_clob(column(5)).unwrap().is_none());
    assert!(buffered.array(column(5)).unwrap().is_none());
    assert!(buffered.sql_xml(column(5)).unwrap().is_none());
    assert!(buffered.reference(column(5)).unwrap().is_none());
    assert!(buffered.was_null().unwrap());
    assert_eq!(buffered.row().unwrap(), 1);
    assert!(buffered.is_first().unwrap());
    assert!(buffered.is_last().unwrap());
    assert!(!buffered.next().await.unwrap());
}

/// `RowSetMetaData` 的继承 getter 与 setter 在两层上都读写同一列状态。
#[tokio::test]
async fn row_set_meta_data_getters_and_setters_share_one_column_state() {
    let calendar_free = RdbcCalendarArgument::Unspecified;
    let _ = calendar_free;

    // logical_proxy：经由 canonical `RowSetMetaData` trait object 读写列状态。
    let mut proxy = RowSetMetaDataBuffer::new();
    {
        let meta: &mut dyn RowSetMetaData = &mut proxy;
        meta.set_column_count(1).unwrap();
        meta.set_column_label(column(1), Some("c1".to_owned()))
            .unwrap();
        meta.set_column_name(column(1), Some("c1".to_owned()))
            .unwrap();
        meta.set_schema_name(column(1), Some("app".to_owned()))
            .unwrap();
        meta.set_table_name(column(1), Some("t1".to_owned()))
            .unwrap();
        meta.set_catalog_name(column(1), Some("cat".to_owned()))
            .unwrap();
        meta.set_column_type_name(column(1), Some("INTEGER".to_owned()))
            .unwrap();
        meta.set_column_type(column(1), 4).unwrap();
        meta.set_column_display_size(column(1), 10).unwrap();
        meta.set_precision(column(1), 12).unwrap();
        meta.set_scale(column(1), 2).unwrap();
        meta.set_auto_increment(column(1), true).unwrap();
        meta.set_case_sensitive(column(1), true).unwrap();
        meta.set_searchable(column(1), true).unwrap();
        meta.set_currency(column(1), true).unwrap();
        meta.set_signed(column(1), true).unwrap();
        meta.set_nullable(column(1), 1).unwrap();

        assert_eq!(meta.column_count(), 1);
        assert_eq!(meta.column_label(column(1)).unwrap(), "c1");
        assert_eq!(meta.column_name(column(1)).unwrap(), "c1");
        assert_eq!(meta.schema_name(column(1)).unwrap(), "app");
        assert_eq!(meta.table_name(column(1)).unwrap(), "t1");
        assert_eq!(meta.catalog_name(column(1)).unwrap(), "cat");
        assert_eq!(meta.column_type_name(column(1)).unwrap(), "INTEGER");
        assert_eq!(meta.column_type(column(1)).unwrap().rdbc_type(), 4);
        assert_eq!(meta.column_display_size(column(1)).unwrap(), 10);
        assert_eq!(meta.precision(column(1)).unwrap(), 12);
        assert_eq!(meta.scale(column(1)).unwrap(), 2);
        assert!(meta.is_auto_increment(column(1)).unwrap());
        assert!(meta.is_case_sensitive(column(1)).unwrap());
        assert!(meta.is_searchable(column(1)).unwrap());
        assert!(meta.is_currency(column(1)).unwrap());
        assert!(meta.is_signed(column(1)).unwrap());
        assert_eq!(
            meta.nullability(column(1)).unwrap(),
            ColumnNullability::Nullable
        );
        assert!(!meta.is_read_only(column(1)).unwrap());
        assert!(meta.is_writable(column(1)).unwrap());
        assert!(meta.is_definitely_writable(column(1)).unwrap());
        assert_eq!(
            meta.column_class_name(column(1)).unwrap(),
            "java.lang.Object"
        );
    }

    // adapter：同一组 getter/setter 在具体后端 `RowSetMetaDataBuffer` 上被实现。
    let mut concrete = RowSetMetaDataBuffer::new();
    concrete.set_column_count(1).unwrap();
    concrete
        .set_column_label(column(1), Some("c1".to_owned()))
        .unwrap();
    concrete
        .set_column_name(column(1), Some("c1".to_owned()))
        .unwrap();
    concrete
        .set_schema_name(column(1), Some("app".to_owned()))
        .unwrap();
    concrete
        .set_table_name(column(1), Some("t1".to_owned()))
        .unwrap();
    concrete
        .set_catalog_name(column(1), Some("cat".to_owned()))
        .unwrap();
    concrete
        .set_column_type_name(column(1), Some("INTEGER".to_owned()))
        .unwrap();
    concrete.set_column_type(column(1), 4).unwrap();
    concrete.set_column_display_size(column(1), 10).unwrap();
    concrete.set_precision(column(1), 12).unwrap();
    concrete.set_scale(column(1), 2).unwrap();
    concrete.set_auto_increment(column(1), true).unwrap();
    concrete.set_case_sensitive(column(1), true).unwrap();
    concrete.set_searchable(column(1), true).unwrap();
    concrete.set_currency(column(1), true).unwrap();
    concrete.set_signed(column(1), true).unwrap();
    concrete.set_nullable(column(1), 1).unwrap();
    assert_eq!(concrete.column_count(), 1);
    assert_eq!(concrete.column_label(column(1)).unwrap(), "c1");
    assert_eq!(concrete.column_name(column(1)).unwrap(), "c1");
    assert_eq!(concrete.schema_name(column(1)).unwrap(), "app");
    assert_eq!(concrete.table_name(column(1)).unwrap(), "t1");
    assert_eq!(concrete.catalog_name(column(1)).unwrap(), "cat");
    assert_eq!(concrete.column_type_name(column(1)).unwrap(), "INTEGER");
    assert_eq!(concrete.column_type(column(1)).unwrap().rdbc_type(), 4);
    assert_eq!(concrete.column_display_size(column(1)).unwrap(), 10);
    assert_eq!(concrete.precision(column(1)).unwrap(), 12);
    assert_eq!(concrete.scale(column(1)).unwrap(), 2);
    assert!(concrete.is_auto_increment(column(1)).unwrap());
    assert!(concrete.is_case_sensitive(column(1)).unwrap());
    assert!(concrete.is_searchable(column(1)).unwrap());
    assert!(concrete.is_currency(column(1)).unwrap());
    assert!(concrete.is_signed(column(1)).unwrap());
    assert_eq!(
        concrete.nullability(column(1)).unwrap(),
        ColumnNullability::Nullable
    );
    assert!(!concrete.is_read_only(column(1)).unwrap());
    assert!(concrete.is_writable(column(1)).unwrap());
    assert!(concrete.is_definitely_writable(column(1)).unwrap());
    assert_eq!(
        concrete.column_class_name(column(1)).unwrap(),
        "java.lang.Object"
    );
}

/// `RowSet` 与 `RowSetMetaData` 的 `Wrapper` 身份在两层上都可解包。
#[tokio::test]
async fn row_set_wrapper_identity_is_observable() {
    // logical_proxy：经由 canonical `RowSet` trait object 解包。
    let mut proxy = SharedRowSet::new();
    {
        let row_set: &mut dyn RowSet = &mut proxy;
        assert!(row_set
            .is_wrapper_for(Some(std::any::TypeId::of::<dyn RowSet>()))
            .unwrap());
        assert!(
            row_set
                .is_wrapper_for(Some(std::any::TypeId::of::<dyn ResultSet>()))
                .unwrap(),
            "a RowSet is also a canonical ResultSet"
        );
        assert!(!row_set
            .is_wrapper_for(Some(std::any::TypeId::of::<String>()))
            .unwrap());
        let unwrapped = row_set
            .unwrap(Some(std::any::TypeId::of::<dyn RowSet>()))
            .unwrap();
        assert!(matches!(unwrapped, StandardUnwrapped::RowSet(_)));
    }

    // adapter：同一 `Wrapper` 入口在具体后端 `SharedRowSet` 上被实现。
    let concrete = SharedRowSet::new();
    assert!(concrete
        .is_wrapper_for(Some(std::any::TypeId::of::<dyn RowSet>()))
        .unwrap());
    assert!(concrete
        .is_wrapper_for(Some(std::any::TypeId::of::<dyn ResultSet>()))
        .unwrap());
    let unwrapped = concrete
        .unwrap(Some(std::any::TypeId::of::<dyn RowSet>()))
        .unwrap();
    assert!(matches!(unwrapped, StandardUnwrapped::RowSet(_)));

    // `RowSetMetaData` 的 Wrapper 身份在两层上都可解包。
    let mut meta_proxy = RowSetMetaDataBuffer::new();
    {
        let meta: &mut dyn RowSetMetaData = &mut meta_proxy;
        assert!(meta
            .is_wrapper_for(Some(std::any::TypeId::of::<dyn RowSetMetaData>()))
            .unwrap());
        let unwrapped = meta
            .unwrap(Some(std::any::TypeId::of::<dyn RowSetMetaData>()))
            .unwrap();
        assert!(matches!(unwrapped, StandardUnwrapped::RowSetMetaData(_)));
    }
    let meta_concrete = RowSetMetaDataBuffer::new();
    assert!(meta_concrete
        .is_wrapper_for(Some(std::any::TypeId::of::<dyn RowSetMetaData>()))
        .unwrap());
    let unwrapped = meta_concrete
        .unwrap(Some(std::any::TypeId::of::<dyn RowSetMetaData>()))
        .unwrap();
    assert!(matches!(unwrapped, StandardUnwrapped::RowSetMetaData(_)));
}

/// `RowSetInternal` 的参数、连接、元数据与原始行视图在两层上都可观察。
#[tokio::test]
async fn row_set_internal_exposes_params_connection_metadata_and_original_views() {
    // logical_proxy：经由 canonical `RowSetInternal` trait object 读取内部视图。
    let mut proxy = SharedRowSet::new();
    proxy
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1"]),
            rows: vec![vec![RdbcObject::Integer(1)]],
        })))
        .unwrap();
    proxy.set_read_only(false).unwrap();
    proxy.set_concurrency(CONCUR_UPDATABLE).unwrap();
    {
        let internal: &mut dyn RowSetInternal = &mut proxy;
        assert!(internal.connection().unwrap().is_none());
        internal.set_meta_data(metadata(&["c1"])).unwrap();
        assert!(internal.params().unwrap().is_empty());
    }
    proxy.execute().await.unwrap();
    proxy.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    assert!(proxy.first().await.unwrap());
    {
        let internal: &mut dyn RowSetInternal = &mut proxy;
        let mut original = internal.original().unwrap();
        assert!(original.next().await.unwrap());
        assert_eq!(original.object(column(1)).unwrap(), RdbcObject::Integer(1));
        let mut original_row = internal.original_row().unwrap();
        assert!(original_row.next().await.unwrap());
        assert_eq!(
            original_row.object(column(1)).unwrap(),
            RdbcObject::Integer(1)
        );
        assert_eq!(
            internal.row_set().object(column(1)).unwrap(),
            RdbcObject::Integer(1)
        );
    }

    // adapter：同一组内部入口在具体后端 `SharedRowSet` 上被实现。
    let mut concrete = SharedRowSet::new();
    concrete
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1"]),
            rows: vec![vec![RdbcObject::Integer(1)]],
        })))
        .unwrap();
    concrete.set_read_only(false).unwrap();
    concrete.set_concurrency(CONCUR_UPDATABLE).unwrap();
    concrete.set_meta_data(metadata(&["c1"])).unwrap();
    assert!(concrete.params().unwrap().is_empty());
    concrete.execute().await.unwrap();
    concrete.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    assert!(concrete.first().await.unwrap());
    assert!(concrete.connection().unwrap().is_none());
    let mut original = concrete.original().unwrap();
    assert!(original.next().await.unwrap());
    assert_eq!(original.object(column(1)).unwrap(), RdbcObject::Integer(1));
    let mut original_row = concrete.original_row().unwrap();
    assert!(original_row.next().await.unwrap());
    assert_eq!(
        original_row.object(column(1)).unwrap(),
        RdbcObject::Integer(1)
    );
    assert_eq!(
        concrete.row_set().object(column(1)).unwrap(),
        RdbcObject::Integer(1)
    );
}

/// `RowSetReader` 与 `RowSetWriter` 在两层上都真的驱动数据填充与回写。
#[tokio::test]
async fn row_set_reader_and_writer_drive_data_in_and_out() {
    // logical_proxy：经由 canonical `RowSetReader` trait object 填充行集。
    let mut reader = FixtureReader {
        meta: metadata(&["c1"]),
        rows: vec![vec![RdbcObject::Integer(11)]],
    };
    let mut proxy = SharedRowSet::new();
    proxy.set_read_only(false).unwrap();
    proxy.set_concurrency(CONCUR_UPDATABLE).unwrap();
    proxy.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    {
        let internal: &mut dyn RowSetInternal = &mut proxy;
        let provider: &mut dyn RowSetReader = &mut reader;
        provider.read_data(internal).await.unwrap();
    }
    let mut proxy_view = proxy;
    assert!(proxy_view.first().await.unwrap());
    assert_eq!(
        proxy_view.object(column(1)).unwrap(),
        RdbcObject::Integer(11)
    );

    // adapter：具体后端 `SharedRowSet` 在执行时真的调用了 reader。
    let mut concrete = SharedRowSet::new();
    concrete
        .set_reader(Some(Box::new(FixtureReader {
            meta: metadata(&["c1"]),
            rows: vec![vec![RdbcObject::Integer(22)]],
        })))
        .unwrap();
    concrete.execute().await.unwrap();
    concrete.set_type(TYPE_SCROLL_INSENSITIVE).unwrap();
    assert!(concrete.first().await.unwrap());
    assert_eq!(concrete.object(column(1)).unwrap(), RdbcObject::Integer(22));

    // logical_proxy：经由 canonical `RowSetWriter` trait object 回写本地修改。
    let mut writer = AcceptingWriter;
    let mut writable = updatable_row_set().await;
    writable
        .update_value(column(1), ResultSetUpdate::Int(33))
        .unwrap();
    writable.update_row().unwrap();
    {
        let internal: &mut dyn RowSetInternal = &mut writable;
        let provider: &mut dyn RowSetWriter = &mut writer;
        assert!(provider.write_data(internal).await.unwrap());
    }
    assert_eq!(writable.object(column(1)).unwrap(), RdbcObject::Integer(33));

    // adapter：具体后端 `SharedRowSet` 的回写入口真的调用了 writer。
    let mut concrete_writable = updatable_row_set().await;
    concrete_writable
        .update_value(column(1), ResultSetUpdate::Int(44))
        .unwrap();
    concrete_writable.update_row().unwrap();
    assert!(concrete_writable.accept_changes().await.unwrap());
    assert_eq!(
        concrete_writable.object(column(1)).unwrap(),
        RdbcObject::Integer(44)
    );
}

/// `SQLInput` 的读取家族在 canonical trait 与具体后端上都按声明顺序消费属性。
#[tokio::test]
async fn sql_input_reads_declared_attributes_in_order() {
    let decimal = sample_decimal();
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let url = RdbcUrl::new("https://example.invalid/udt");

    let mut attributes = vec![
        RdbcObject::String("text".to_owned()),
        RdbcObject::Boolean(true),
        RdbcObject::Byte(-8),
        RdbcObject::Short(-300),
        RdbcObject::Integer(42),
        RdbcObject::Long(9_000_000_000),
        RdbcObject::Float(1.5),
        RdbcObject::Double(-2.5),
        RdbcObject::BigDecimal(decimal.clone()),
        RdbcObject::Bytes(vec![1, 2, 3]),
        RdbcObject::Date(date),
        RdbcObject::Time(time),
        RdbcObject::Timestamp(timestamp),
        RdbcObject::CharacterStream(RdbcReader::from_string("reader")),
        RdbcObject::Url(url.clone()),
        RdbcObject::RowId(RdbcRowId::new(vec![1, 2, 3])),
        RdbcObject::NString("国字".to_owned()),
    ];
    // 后续属性全部是 SQL NULL，用于驱动资源类读取入口的 NULL 分支。
    attributes.extend(std::iter::repeat_n(RdbcObject::Scalar(Value::Null), 9));

    // logical_proxy：经由 canonical `SqlInput` trait object 读取。
    let mut proxy = BufferedSqlInput::new(attributes.clone());
    {
        let input: &mut dyn SqlInput = &mut proxy;
        assert_eq!(input.read_string().await.unwrap().as_deref(), Some("text"));
        assert!(!input.was_null().unwrap());
        assert!(input.read_boolean().await.unwrap());
        assert_eq!(input.read_byte().await.unwrap(), -8);
        assert_eq!(input.read_short().await.unwrap(), -300);
        assert_eq!(input.read_int().await.unwrap(), 42);
        assert_eq!(input.read_long().await.unwrap(), 9_000_000_000);
        assert_eq!(input.read_float().await.unwrap(), 1.5);
        assert_eq!(input.read_double().await.unwrap(), -2.5);
        assert_eq!(
            input.read_big_decimal().await.unwrap(),
            Some(decimal.clone())
        );
        assert_eq!(input.read_bytes().await.unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(input.read_date().await.unwrap(), Some(date));
        assert_eq!(input.read_time().await.unwrap(), Some(time));
        assert_eq!(input.read_timestamp().await.unwrap(), Some(timestamp));
        assert!(input.read_character_stream().await.unwrap().is_some());
        assert_eq!(input.read_url().await.unwrap(), Some(url.clone()));
        assert!(input.read_row_id().await.unwrap().is_some());
        assert_eq!(
            input.read_n_string().await.unwrap().as_deref(),
            Some("国字")
        );
        assert!(input.read_object().await.unwrap().is_null());
        assert!(input.was_null().unwrap());
        // 资源类读取入口在 SQL NULL 属性上返回空并保持 wasNull 语义。
        assert!(input.read_ref().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_blob().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_clob().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_array().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_n_clob().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_sql_xml().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_ascii_stream().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
        assert!(input.read_binary_stream().await.unwrap().is_none());
        assert!(input.was_null().unwrap());
    }

    // adapter：同一组读取入口在具体后端 `BufferedSqlInput` 上被实现。
    let mut concrete = BufferedSqlInput::new(attributes);
    assert_eq!(
        concrete.read_string().await.unwrap().as_deref(),
        Some("text")
    );
    assert!(!concrete.was_null().unwrap());
    assert!(concrete.read_boolean().await.unwrap());
    assert_eq!(concrete.read_byte().await.unwrap(), -8);
    assert_eq!(concrete.read_short().await.unwrap(), -300);
    assert_eq!(concrete.read_int().await.unwrap(), 42);
    assert_eq!(concrete.read_long().await.unwrap(), 9_000_000_000);
    assert_eq!(concrete.read_float().await.unwrap(), 1.5);
    assert_eq!(concrete.read_double().await.unwrap(), -2.5);
    assert_eq!(
        concrete.read_big_decimal().await.unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(concrete.read_bytes().await.unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(concrete.read_date().await.unwrap(), Some(date));
    assert_eq!(concrete.read_time().await.unwrap(), Some(time));
    assert_eq!(concrete.read_timestamp().await.unwrap(), Some(timestamp));
    assert!(concrete.read_character_stream().await.unwrap().is_some());
    assert_eq!(concrete.read_url().await.unwrap(), Some(url.clone()));
    assert!(concrete.read_row_id().await.unwrap().is_some());
    assert_eq!(
        concrete.read_n_string().await.unwrap().as_deref(),
        Some("国字")
    );
    assert!(concrete.read_object().await.unwrap().is_null());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_ref().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_blob().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_clob().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_array().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_n_clob().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_sql_xml().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_ascii_stream().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
    assert!(concrete.read_binary_stream().await.unwrap().is_none());
    assert!(concrete.was_null().unwrap());
}

/// `SQLOutput` 的写入家族在 canonical trait 与具体后端上都按声明顺序追加属性。
#[tokio::test]
async fn sql_output_writes_declared_attributes_in_order() {
    let decimal = sample_decimal();
    let date = sample_date();
    let time = sample_time();
    let timestamp = sample_timestamp();
    let url = RdbcUrl::new("https://example.invalid/udt");

    // logical_proxy：经由 canonical `SqlOutput` trait object 写入。
    let mut proxy = BufferedSqlOutput::new();
    {
        let output: &mut dyn SqlOutput = &mut proxy;
        output.write_string(Some("text".to_owned())).await.unwrap();
        output.write_boolean(true).await.unwrap();
        output.write_byte(-8).await.unwrap();
        output.write_short(-300).await.unwrap();
        output.write_int(42).await.unwrap();
        output.write_long(9_000_000_000).await.unwrap();
        output.write_float(1.5).await.unwrap();
        output.write_double(-2.5).await.unwrap();
        output
            .write_big_decimal(Some(decimal.clone()))
            .await
            .unwrap();
        output.write_bytes(Some(vec![1, 2, 3])).await.unwrap();
        output.write_date(Some(date)).await.unwrap();
        output.write_time(Some(time)).await.unwrap();
        output.write_timestamp(Some(timestamp)).await.unwrap();
        output
            .write_n_string(Some("国字".to_owned()))
            .await
            .unwrap();
        output.write_url(Some(url.clone())).await.unwrap();
        output.write_ref(None).await.unwrap();
        output.write_blob(None).await.unwrap();
        output.write_clob(None).await.unwrap();
        output.write_n_clob(None).await.unwrap();
        output.write_array(None).await.unwrap();
        output.write_struct(None).await.unwrap();
        output.write_sql_xml(None).await.unwrap();
        output.write_row_id(None).await.unwrap();
        output.write_character_stream(None).await.unwrap();
        output.write_ascii_stream(None).await.unwrap();
        output.write_binary_stream(None).await.unwrap();
        output.write_object(None).await.unwrap();
    }
    let mut proxy_input = proxy.into_input();
    assert_eq!(
        proxy_input.read_string().await.unwrap().as_deref(),
        Some("text")
    );
    assert!(proxy_input.read_boolean().await.unwrap());
    assert_eq!(proxy_input.read_byte().await.unwrap(), -8);
    assert_eq!(proxy_input.read_short().await.unwrap(), -300);
    assert_eq!(proxy_input.read_int().await.unwrap(), 42);
    assert_eq!(proxy_input.read_long().await.unwrap(), 9_000_000_000);
    assert_eq!(proxy_input.read_float().await.unwrap(), 1.5);
    assert_eq!(proxy_input.read_double().await.unwrap(), -2.5);
    assert_eq!(
        proxy_input.read_big_decimal().await.unwrap(),
        Some(decimal.clone())
    );
    assert_eq!(proxy_input.read_bytes().await.unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(proxy_input.read_date().await.unwrap(), Some(date));
    assert_eq!(proxy_input.read_time().await.unwrap(), Some(time));
    assert_eq!(proxy_input.read_timestamp().await.unwrap(), Some(timestamp));
    assert_eq!(
        proxy_input.read_n_string().await.unwrap().as_deref(),
        Some("国字")
    );
    assert_eq!(proxy_input.read_url().await.unwrap(), Some(url.clone()));
    assert!(proxy_input.read_ref().await.unwrap().is_none());
    assert!(proxy_input.read_blob().await.unwrap().is_none());
    assert!(proxy_input.read_clob().await.unwrap().is_none());
    assert!(proxy_input.read_n_clob().await.unwrap().is_none());
    assert!(proxy_input.read_array().await.unwrap().is_none());
    assert!(proxy_input.read_object().await.unwrap().is_null());
    assert!(proxy_input.read_sql_xml().await.unwrap().is_none());
    assert!(proxy_input.read_row_id().await.unwrap().is_none());
    assert!(proxy_input.read_character_stream().await.unwrap().is_none());
    assert!(proxy_input.read_ascii_stream().await.unwrap().is_none());
    assert!(proxy_input.read_binary_stream().await.unwrap().is_none());
    assert!(proxy_input.read_object().await.unwrap().is_null());
    assert!(proxy_input.was_null().unwrap());

    // adapter：同一组写入入口在具体后端 `BufferedSqlOutput` 上被实现。
    let mut concrete = BufferedSqlOutput::new();
    concrete
        .write_string(Some("text".to_owned()))
        .await
        .unwrap();
    concrete.write_boolean(true).await.unwrap();
    concrete.write_byte(-8).await.unwrap();
    concrete.write_short(-300).await.unwrap();
    concrete.write_int(42).await.unwrap();
    concrete.write_long(9_000_000_000).await.unwrap();
    concrete.write_float(1.5).await.unwrap();
    concrete.write_double(-2.5).await.unwrap();
    concrete
        .write_big_decimal(Some(decimal.clone()))
        .await
        .unwrap();
    concrete.write_bytes(Some(vec![1, 2, 3])).await.unwrap();
    concrete.write_date(Some(date)).await.unwrap();
    concrete.write_time(Some(time)).await.unwrap();
    concrete.write_timestamp(Some(timestamp)).await.unwrap();
    concrete
        .write_n_string(Some("国字".to_owned()))
        .await
        .unwrap();
    concrete.write_url(Some(url.clone())).await.unwrap();
    concrete.write_ref(None).await.unwrap();
    concrete.write_blob(None).await.unwrap();
    concrete.write_clob(None).await.unwrap();
    concrete.write_n_clob(None).await.unwrap();
    concrete.write_array(None).await.unwrap();
    concrete.write_struct(None).await.unwrap();
    concrete.write_sql_xml(None).await.unwrap();
    concrete.write_row_id(None).await.unwrap();
    concrete.write_character_stream(None).await.unwrap();
    concrete.write_ascii_stream(None).await.unwrap();
    concrete.write_binary_stream(None).await.unwrap();
    concrete.write_object(None).await.unwrap();
    let mut concrete_input = concrete.into_input();
    assert_eq!(
        concrete_input.read_string().await.unwrap().as_deref(),
        Some("text")
    );
    assert!(concrete_input.read_boolean().await.unwrap());
    assert_eq!(concrete_input.read_byte().await.unwrap(), -8);
    assert_eq!(concrete_input.read_short().await.unwrap(), -300);
    assert_eq!(concrete_input.read_int().await.unwrap(), 42);
    assert_eq!(concrete_input.read_long().await.unwrap(), 9_000_000_000);
    assert_eq!(concrete_input.read_float().await.unwrap(), 1.5);
    assert_eq!(concrete_input.read_double().await.unwrap(), -2.5);
    assert_eq!(
        concrete_input.read_big_decimal().await.unwrap(),
        Some(decimal)
    );
    assert_eq!(
        concrete_input.read_bytes().await.unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(concrete_input.read_date().await.unwrap(), Some(date));
    assert_eq!(concrete_input.read_time().await.unwrap(), Some(time));
    assert_eq!(
        concrete_input.read_timestamp().await.unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        concrete_input.read_n_string().await.unwrap().as_deref(),
        Some("国字")
    );
    assert_eq!(concrete_input.read_url().await.unwrap(), Some(url.clone()));
    assert!(concrete_input.read_ref().await.unwrap().is_none());
    assert!(concrete_input.read_blob().await.unwrap().is_none());
    assert!(concrete_input.read_clob().await.unwrap().is_none());
    assert!(concrete_input.read_n_clob().await.unwrap().is_none());
    assert!(concrete_input.read_array().await.unwrap().is_none());
    assert!(concrete_input.read_object().await.unwrap().is_null());
    assert!(concrete_input.read_sql_xml().await.unwrap().is_none());
    assert!(concrete_input.read_row_id().await.unwrap().is_none());
    assert!(concrete_input
        .read_character_stream()
        .await
        .unwrap()
        .is_none());
    assert!(concrete_input.read_ascii_stream().await.unwrap().is_none());
    assert!(concrete_input.read_binary_stream().await.unwrap().is_none());
    assert!(concrete_input.read_object().await.unwrap().is_null());
    assert!(concrete_input.was_null().unwrap());
}

/// `SQLOutput#writeObject` 在两层上都真的调用自定义 `SQLData#writeSQL`。
#[tokio::test]
async fn sql_output_write_object_publishes_the_custom_udt() {
    // logical_proxy：经由 canonical `SqlOutput` trait object 写入自定义 UDT。
    let mut proxy = BufferedSqlOutput::new();
    let mut record = SampleRecord {
        number: 41,
        label: Some("row".to_owned()),
    };
    {
        let output: &mut dyn SqlOutput = &mut proxy;
        output.write_object(Some(&mut record)).await.unwrap();
    }
    let mut proxy_input = proxy.into_input();
    let published = proxy_input.read_object().await.unwrap();
    let RdbcObject::Struct(structure) = published else {
        panic!("write_object must publish a struct attribute");
    };
    assert_eq!(structure.sql_type_name().await.unwrap(), "app.sample");
    let attributes = structure.attributes().await.unwrap();
    assert_eq!(attributes.len(), 2);
    assert_eq!(attributes[0], RdbcObject::Scalar(Value::Int(41)));
    assert_eq!(
        attributes[1],
        RdbcObject::Scalar(Value::String("row".to_owned()))
    );

    // adapter：同一写入入口在具体后端 `BufferedSqlOutput` 上被实现。
    let mut concrete = BufferedSqlOutput::new();
    let mut concrete_record = SampleRecord {
        number: 42,
        label: Some("other".to_owned()),
    };
    concrete
        .write_object(Some(&mut concrete_record))
        .await
        .unwrap();
    let mut concrete_input = concrete.into_input();
    let published = concrete_input.read_object().await.unwrap();
    let RdbcObject::Struct(structure) = published else {
        panic!("write_object must publish a struct attribute");
    };
    assert_eq!(structure.sql_type_name().await.unwrap(), "app.sample");
    let attributes = structure.attributes().await.unwrap();
    assert_eq!(attributes.len(), 2);
    assert_eq!(attributes[0], RdbcObject::Scalar(Value::Int(42)));
    assert_eq!(
        attributes[1],
        RdbcObject::Scalar(Value::String("other".to_owned()))
    );
}
