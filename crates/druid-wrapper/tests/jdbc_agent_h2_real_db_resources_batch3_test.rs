//! `druid-wrapper` real_db 第三批：H2 2.1.214（经 JDBC Agent 子进程协议）上的
//! 资源句柄/流/SQLInput-SQLOutput/ConnectionPoolDataSource 路径。
//!
//! 覆盖三类真实路径：
//! 1. SQLOutput/SQLInput 全家族数据面（canonical BufferedSqlOutput/BufferedSqlInput），
//!    属性值全部来自真实 H2 存储往返（真实表写入→读回→喂入缓冲→读出比对）；
//!    H2 2.1.214 探针实测无结构化 UDT（createStruct 50100、CREATE TYPE 语法错误、
//!    typeMap 50100），故本批为"数据面等价"而非真 UDT——SQLInput/SQLOutput 对象
//!    由 canonical 缓冲实现承载，属性内容与流经真实 H2 数据验证。
//! 2. ConnectionPoolDataSource 家族：真实 H2 DruidPool 提升为 DruidDataSource 后
//!    pooled_connection 真实发放池化连接并完成 H2 往返；其余入口在真实数据源上
//!    断言精确行为（凭据重载 0A000、login timeout 只读、log writer 本地诊断）。
//! 3. 资源身份探针：真实 BLOB/CLOB 列经 Agent 协议进入缓冲结果集后保持标量身份
//!    （bytes/string），资源 getter 返回 result_set_* 不支持错误，update 族被
//!    buffered_update_rejection 拒绝——为跳过清单提供实测依据。
//!
//! 运行方式（环境变量缺失时整文件静默跳过）：
//! `DRUID_JDBC_AGENT_JAR=... DRUID_JDBC_DRIVER_JAR=... cargo test -p druid-wrapper
//!   --features jdbc-agent --test jdbc_agent_h2_real_db_resources_batch3_test`
//! 注意：agent jar 为 Java 17 编译目标，本机默认 JDK 8 时需将 JDK 17 的 bin 前置到 PATH。
#![cfg(feature = "jdbc-agent")]
#![allow(dead_code, unused_imports, deprecated)]

use bigdecimal::BigDecimal;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use druid::pool::{DruidDataSource, DruidPool};
use druid::core::Pool as DruidPoolHandle;
use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{CommonDataSource, ConnectionPoolDataSource};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::extensions::{BufferedSqlInput, BufferedSqlOutput, SqlDataRegistry};
use druid_rdbc::resource::{SqlData, SqlInput, SqlOutput};
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt};
use druid_rdbc::statement::{
    ParameterIndex, PreparedParameter, PreparedStatement, Statement, StatementOptions,
};
use druid_rdbc::types::{
    OpaqueObjectValue, RdbcObject, RdbcRowId, RdbcTargetType, RdbcTypeMap, RdbcUrl, Value,
};
use druid_wrapper::jdbc_agent::{JdbcAgentConnectionFactory, JdbcAgentOptions};
use std::path::PathBuf;
use std::sync::Arc;

/// 读取环境变量并构造跨平台 Java classpath 配置；未配置时返回 None 静默跳过。
fn h2_options(identity: &str) -> Option<JdbcAgentOptions> {
    let agent = std::env::var_os("DRUID_JDBC_AGENT_JAR")?;
    let driver = std::env::var_os("DRUID_JDBC_DRIVER_JAR")?;
    Some(
        JdbcAgentOptions::java("java", [PathBuf::from(agent), PathBuf::from(driver)])
            .expect("JDBC Agent classpath 必须可构造")
            // 每个测试独立 runtime identity，隔离 Agent JVM，避免共享进程上的
            // 请求串行排队（30s 超时）与关停/重建竞态（ConnectionDiscarded）。
            .runtime_identity(identity, "local", "isolated"),
    )
}

/// 打开一条真实 H2 内存库连接；每个测试使用独立库名避免相互干扰。
async fn open_h2(db: &str, options: JdbcAgentOptions) -> Box<dyn Connection> {
    let factory = JdbcAgentConnectionFactory::new(
        format!("jdbc:h2:mem:{db};DB_CLOSE_DELAY=-1"),
        Some("SELECT 1".to_owned()),
        options,
    );
    factory
        .create()
        .await
        .expect("真实 H2（JDBC Agent，h2-2.1.214）连接必须打开")
}

/// 建表并写入一行真实 H2 全类型行；返回整行读回值（真实存储往返后的标量）。
async fn seed_h2_row(connection: &mut Box<dyn Connection>) -> Vec<Value> {
    connection
        .exec(
            "CREATE TABLE t_batch3_plane (\
             id INT PRIMARY KEY, title VARCHAR(50), national_col VARCHAR(50), \
             flag BOOLEAN, tiny_col TINYINT, small_col SMALLINT, int_col INTEGER, \
             big_col BIGINT, real_col REAL, double_col DOUBLE, price DECIMAL(10,2), \
             payload VARBINARY(16), day_col DATE, time_col TIME, stamp_col TIMESTAMP, \
             body CLOB, data BLOB)",
            vec![],
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_batch3_plane VALUES \
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            StatementOptions::default(),
        )
        .await
        .expect("真实 H2 预编译插入必须创建");
    let bindings = [
        Value::Int(1),
        Value::String("h2-udt-标题".to_owned()),
        Value::String("h2-national-中文".to_owned()),
        Value::Bool(true),
        Value::Int(7),
        Value::Int(300),
        Value::Int(42),
        Value::Int(9_007_199_254),
        Value::Float(0.25),
        Value::Float(2.5),
        Value::Decimal(BigDecimal::from(19_995) / BigDecimal::from(1000)),
        Value::Bytes(vec![0x00, 0xF0, 0x7F, 0x4C]),
        Value::Date(NaiveDate::from_ymd_opt(2024, 7, 15).expect("合法日期")),
        Value::Time(NaiveTime::from_hms_opt(12, 34, 56).expect("合法时间")),
        Value::Timestamp(
            NaiveDate::from_ymd_opt(2024, 7, 15)
                .expect("合法日期")
                .and_hms_micro_opt(8, 9, 10, 123_000)
                .expect("合法时间戳"),
        ),
        Value::String("h2-clob-中文内容".to_owned()),
        Value::Bytes(vec![0x41, 0x42, 0x43, 0x44]),
    ];
    for (offset, value) in bindings.iter().enumerate() {
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(offset + 1).expect("一基参数下标"),
                value: value.clone(),
            })
            .expect("typed 参数绑定必须成功");
    }
    assert_eq!(
        prepared
            .execute_prepared_update()
            .await
            .expect("真实 H2 插入必须执行"),
        1,
        "真实 H2 必须写入一行"
    );
    prepared.close().await.expect("预编译语句必须关闭");
    let rows = connection
        .fetch("SELECT * FROM t_batch3_plane WHERE id = 1", vec![])
        .await
        .expect("真实 H2 查询必须执行");
    assert_eq!(rows.len(), 1, "真实 H2 必须返回一行");
    let row = &rows[0];
    assert_eq!(row.len(), 17, "整行必须按列顺序返回");
    (0..row.len())
        .map(|offset| row.get(offset).expect("列存在").clone())
        .collect()
}

/// 测试自供的 SQLData 应用对象：字段与真实 H2 行一一对应。
/// Java 合同中 SQLData 由应用实现，驱动只负责 SQLInput/SQLOutput 通道。
struct H2UdtPoint {
    type_name: String,
    title: Option<String>,
    national: Option<String>,
    flag: bool,
    tiny: i8,
    small: i16,
    normal: i32,
    wide: i64,
    ratio32: f32,
    ratio: f64,
    price: Option<BigDecimal>,
    payload: Option<Vec<u8>>,
    day: Option<NaiveDate>,
    moment: Option<NaiveTime>,
    stamp: Option<NaiveDateTime>,
}

impl H2UdtPoint {
    /// 用真实 H2 行值构造应用对象。
    fn from_h2_row(values: &[Value]) -> Self {
        let int_at = |values: &[Value], offset: usize| match &values[offset] {
            Value::Int(value) => *value,
            other => panic!("H2 整数列必须返回 Value::Int，实际 {other:?}"),
        };
        Self {
            type_name: "H2_BATCH3_PLANE".to_owned(),
            title: match &values[1] {
                Value::String(value) => Some(value.clone()),
                other => panic!("H2 VARCHAR 必须返回 Value::String，实际 {other:?}"),
            },
            national: match &values[2] {
                Value::String(value) => Some(value.clone()),
                other => panic!("H2 NATIONAL 必须返回 Value::String，实际 {other:?}"),
            },
            flag: match &values[3] {
                Value::Bool(value) => *value,
                other => panic!("H2 BOOLEAN 必须返回 Value::Bool，实际 {other:?}"),
            },
            tiny: i8::try_from(int_at(values, 4)).expect("TINYINT 必须落在 i8"),
            small: i16::try_from(int_at(values, 5)).expect("SMALLINT 必须落在 i16"),
            normal: i32::try_from(int_at(values, 6)).expect("INTEGER 必须落在 i32"),
            wide: int_at(values, 7),
            ratio32: match &values[8] {
                Value::Float(value) => *value as f32,
                other => panic!("H2 REAL 必须返回 Value::Float，实际 {other:?}"),
            },
            ratio: match &values[9] {
                Value::Float(value) => *value,
                other => panic!("H2 DOUBLE 必须返回 Value::Float，实际 {other:?}"),
            },
            price: match &values[10] {
                Value::Decimal(value) => Some(value.clone()),
                other => panic!("H2 DECIMAL 必须返回 Value::Decimal，实际 {other:?}"),
            },
            payload: match &values[11] {
                Value::Bytes(value) => Some(value.clone()),
                other => panic!("H2 VARBINARY 必须返回 Value::Bytes，实际 {other:?}"),
            },
            day: match &values[12] {
                Value::Date(value) => Some(*value),
                other => panic!("H2 DATE 必须返回 Value::Date，实际 {other:?}"),
            },
            moment: match &values[13] {
                Value::Time(value) => Some(*value),
                other => panic!("H2 TIME 必须返回 Value::Time，实际 {other:?}"),
            },
            stamp: match &values[14] {
                Value::Timestamp(value) => Some(*value),
                other => panic!("H2 TIMESTAMP 必须返回 Value::Timestamp，实际 {other:?}"),
            },
        }
    }
}

#[async_trait::async_trait]
impl SqlData for H2UdtPoint {
    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.type_name.clone())
    }

    /// 按声明顺序读取 UDT 属性；对应 Java: SQLData#readSQL。
    async fn read_sql(
        &mut self,
        input: &mut dyn SqlInput,
        type_name: &str,
    ) -> Result<(), RdbcError> {
        self.type_name = type_name.to_owned();
        self.title = input.read_string().await?;
        self.national = input.read_n_string().await?;
        self.flag = input.read_boolean().await?;
        self.tiny = input.read_byte().await?;
        self.small = input.read_short().await?;
        self.normal = input.read_int().await?;
        self.wide = input.read_long().await?;
        self.ratio32 = input.read_float().await?;
        self.ratio = input.read_double().await?;
        self.price = input.read_big_decimal().await?;
        self.payload = input.read_bytes().await?;
        self.day = input.read_date().await?;
        self.moment = input.read_time().await?;
        self.stamp = input.read_timestamp().await?;
        Ok(())
    }

    /// 按声明顺序写出 UDT 属性；对应 Java: SQLData#writeSQL。
    async fn write_sql(&mut self, output: &mut dyn SqlOutput) -> Result<(), RdbcError> {
        output.write_string(self.title.clone()).await?;
        output.write_n_string(self.national.clone()).await?;
        output.write_boolean(self.flag).await?;
        output.write_byte(self.tiny).await?;
        output.write_short(self.small).await?;
        output.write_int(self.normal).await?;
        output.write_long(self.wide).await?;
        output.write_float(self.ratio32).await?;
        output.write_double(self.ratio).await?;
        output.write_big_decimal(self.price.clone()).await?;
        output.write_bytes(self.payload.clone()).await?;
        output.write_date(self.day).await?;
        output.write_time(self.moment).await?;
        output.write_timestamp(self.stamp).await?;
        Ok(())
    }
}

/// 嵌套 SQLData：由 SQLOutput#writeObject 写成子结构、SQLInput#readObject 经
/// SqlDataRegistry 映射回应用对象，覆盖 UDT 嵌套合同。
#[derive(Default)]
struct H2NestedPoint {
    rank: i32,
    label: Option<String>,
}

#[async_trait::async_trait]
impl SqlData for H2NestedPoint {
    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok("H2_BATCH3_NESTED".to_owned())
    }

    async fn read_sql(
        &mut self,
        input: &mut dyn SqlInput,
        _type_name: &str,
    ) -> Result<(), RdbcError> {
        self.rank = input.read_int().await?;
        self.label = input.read_string().await?;
        Ok(())
    }

    async fn write_sql(&mut self, output: &mut dyn SqlOutput) -> Result<(), RdbcError> {
        output.write_int(self.rank).await?;
        output.write_string(self.label.clone()).await?;
        Ok(())
    }
}

/// SQLOutput 全家族：真实 H2 行值经 write_sql 全量写出（含嵌套 writeObject 与
/// 流属性），into_input 读回后逐属性断言；再把写出的标量属性绑定回真实 H2 行
/// UPDATE 存储、重新读出比对——写出值必须经真实 H2 存储往返保真。
#[tokio::test]
async fn h2_real_db_sql_output_family_written_values_survive_h2_storage() {
    let Some(options) = h2_options("h2-batch3-sql-output") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_batch3_sql_output", options).await;
    let values = seed_h2_row(&mut connection).await;
    let mut point = H2UdtPoint::from_h2_row(&values);

    // SQLOutput 写出：标量族用真实 H2 值；流属性用真实 BLOB/CLOB 内容；
    // 资源句柄族因 canonical 共享句柄由驱动发布（RdbcBlob::from_standard 为
    // pub(crate)），测试只能走 NULL 通道——如实覆盖 NULL 语义。
    let blob_bytes = point.payload.clone().expect("BLOB 字节必须存在");
    let clob_text = values[15].clone();
    let clob_string = match &clob_text {
        Value::String(value) => value.clone(),
        other => panic!("H2 CLOB 列必须以字符串缓冲返回，实际 {other:?}"),
    };
    assert_eq!(clob_string, "h2-clob-中文内容");
    let mut output = BufferedSqlOutput::new();
    // 标量族逐属性直写 canonical SQLOutput，值全部来自真实 H2 行。
    output
        .write_string(point.title.clone())
        .await
        .expect("写出 title");
    output
        .write_n_string(point.national.clone())
        .await
        .expect("写出 national");
    output
        .write_boolean(point.flag)
        .await
        .expect("写出 flag");
    output.write_byte(point.tiny).await.expect("写出 tiny");
    output.write_short(point.small).await.expect("写出 small");
    output.write_int(point.normal).await.expect("写出 int");
    output.write_long(point.wide).await.expect("写出 wide");
    output.write_float(point.ratio32).await.expect("写出 real");
    output.write_double(point.ratio).await.expect("写出 double");
    output
        .write_big_decimal(point.price.clone())
        .await
        .expect("写出 price");
    output
        .write_bytes(point.payload.clone())
        .await
        .expect("写出 payload");
    output.write_date(point.day).await.expect("写出 day");
    output.write_time(point.moment).await.expect("写出 time");
    output
        .write_timestamp(point.stamp)
        .await
        .expect("写出 stamp");
    // SqlData 合同路径：writeSQL 经 trait 输出到第二缓冲，供末尾属性数比对。
    let mut trait_output = BufferedSqlOutput::new();
    point
        .write_sql(&mut trait_output)
        .await
        .expect("SqlData#writeSQL 必须按声明顺序写出 14 个标量属性");
    output
        .write_ascii_stream(Some(druid_rdbc::types::RdbcInputStream::from_bytes(
            clob_string.clone().into_bytes(),
        )))
        .await
        .expect("写出 ASCII 流属性");
    output
        .write_binary_stream(Some(druid_rdbc::types::RdbcInputStream::from_bytes(
            blob_bytes.clone(),
        )))
        .await
        .expect("写出二进制流属性");
    output
        .write_character_stream(Some(druid_rdbc::types::RdbcReader::from_string(
            clob_string.clone(),
        )))
        .await
        .expect("写出字符流属性");
    output
        .write_url(Some(RdbcUrl::new("https://h2.example/batch3")))
        .await
        .expect("写出 URL 属性");
    output
        .write_row_id(Some(RdbcRowId::new(blob_bytes.clone())))
        .await
        .expect("写出 RowId 属性");
    output.write_blob(None).await.expect("写出 NULL Blob");
    output.write_clob(None).await.expect("写出 NULL Clob");
    output.write_array(None).await.expect("写出 NULL Array");
    output.write_n_clob(None).await.expect("写出 NULL NClob");
    output.write_ref(None).await.expect("写出 NULL Ref");
    output.write_sql_xml(None).await.expect("写出 NULL SQLXML");
    output.write_struct(None).await.expect("写出 NULL Struct");
    let mut nested = H2NestedPoint {
        rank: 9,
        label: Some("nested-h2".to_owned()),
    };
    output
        .write_object(Some(&mut nested))
        .await
        .expect("嵌套 writeObject 必须写成子结构");

    // 读回：属性顺序、真实值与 NULL 语义逐项比对。
    let mut input = output.into_input();
    assert_eq!(input.read_string().await.expect("title"), point.title);
    assert_eq!(input.read_n_string().await.expect("national"), point.national);
    assert!(input.read_boolean().await.expect("flag"));
    assert_eq!(input.read_byte().await.expect("tiny"), point.tiny);
    assert_eq!(input.read_short().await.expect("small"), point.small);
    assert_eq!(input.read_int().await.expect("int"), point.normal);
    assert_eq!(input.read_long().await.expect("big"), point.wide);
    assert_eq!(input.read_float().await.expect("real"), point.ratio32);
    assert_eq!(input.read_double().await.expect("double"), point.ratio);
    assert_eq!(
        input.read_big_decimal().await.expect("price"),
        point.price
    );
    assert_eq!(input.read_bytes().await.expect("payload"), point.payload);
    assert_eq!(input.read_date().await.expect("day"), point.day);
    assert_eq!(input.read_time().await.expect("time"), point.moment);
    assert_eq!(
        input.read_timestamp().await.expect("stamp"),
        point.stamp
    );
    let ascii = input
        .read_ascii_stream()
        .await
        .expect("读 ASCII 流")
        .expect("非 NULL ASCII 流必须存在");
    assert_eq!(
        ascii.read_to_end().expect("ASCII 流读完"),
        clob_string.as_bytes(),
        "ASCII 流必须保真给出真实 H2 CLOB 内容"
    );
    ascii.close().expect("ASCII 流必须关闭");
    assert!(ascii.is_closed(), "ASCII 流关闭后必须报告关闭");
    let binary = input
        .read_binary_stream()
        .await
        .expect("读二进制流")
        .expect("非 NULL 二进制流必须存在");
    assert_eq!(
        binary.read_to_end().expect("二进制流读完"),
        blob_bytes,
        "二进制流必须保真给出真实 H2 BLOB 字节"
    );
    binary.close().expect("二进制流必须关闭");
    let character = input
        .read_character_stream()
        .await
        .expect("读字符流")
        .expect("非 NULL 字符流必须存在");
    assert_eq!(
        character.read_to_string().expect("字符流读完"),
        clob_string,
        "字符流必须保真给出真实 H2 CLOB 文本"
    );
    character.close().expect("字符流必须关闭");
    assert_eq!(
        input
            .read_url()
            .await
            .expect("读 URL")
            .expect("非 NULL URL 必须存在")
            .external_form()
            .to_owned(),
        "https://h2.example/batch3",
    );
    let row_id = input
        .read_row_id()
        .await
        .expect("读 RowId")
        .expect("非 NULL RowId 必须存在");
    assert_eq!(row_id.get_bytes(), point.payload.clone().expect("payload"));
    assert!(!input.was_null().expect("非 NULL RowId wasNull 必须为 false"));
    assert!(input.read_blob().await.expect("读 NULL Blob").is_none());
    assert!(input.was_null().expect("Blob wasNull"));
    assert!(input.read_clob().await.expect("读 NULL Clob").is_none());
    assert!(input.read_array().await.expect("读 NULL Array").is_none());
    assert!(input.read_n_clob().await.expect("读 NULL NClob").is_none());
    assert!(input.read_ref().await.expect("读 NULL Ref").is_none());
    assert!(
        input.read_sql_xml().await.expect("读 NULL SQLXML").is_none()
    );

    // 先消费 write_struct(None) 写出的 NULL Struct 属性（SQLInput 无独立
    // read_struct 入口，canonical 语义下 NULL 结构经 readObject 原样透传）。
    let null_struct = input.read_object().await.expect("读 NULL Struct 属性");
    assert_eq!(null_struct, RdbcObject::Scalar(Value::Null));

    // 嵌套 Struct：无类型映射时 readObject 原样返回结构；注册 SqlDataRegistry 后
    // 同一结构映射回应用对象——canonical UDT 嵌套合同闭环。
    let struct_object = input.read_object().await.expect("读嵌套 Struct");
    let RdbcObject::Struct(ref structure) = struct_object else {
        panic!("writeObject 必须产出 Struct 属性，实际 {struct_object:?}");
    };
    assert_eq!(
        structure.sql_type_name().await.expect("嵌套类型名"),
        "H2_BATCH3_NESTED",
    );
    let mut registry = SqlDataRegistry::new();
    registry.register("druid.test.H2NestedPoint", || {
        Ok(Box::<H2NestedPoint>::default())
    });
    let mut type_map = RdbcTypeMap::new();
    type_map.insert(
        "H2_BATCH3_NESTED",
        RdbcTargetType::Custom("druid.test.H2NestedPoint".to_owned()),
    );
    let mut mapped_input = BufferedSqlInput::with_type_map(
        vec![struct_object],
        type_map,
        Arc::new(registry),
    );
    let mapped = mapped_input.read_object().await.expect("映射嵌套对象");
    let RdbcObject::Custom(handle) = mapped else {
        panic!("类型映射必须产出 Custom 对象，实际 {mapped:?}");
    };
    let data_object = handle
        .downcast_ref::<druid_rdbc::extensions::SqlDataObject>()
        .expect("Custom 必须承载 SqlDataObject");
    assert_eq!(
        data_object.class_name(),
        "druid.test.H2NestedPoint",
        "共享身份必须保留映射注册的类名",
    );
    assert_eq!(
        data_object.sql_type_name().await.expect("应用对象类型名"),
        "H2_BATCH3_NESTED",
    );
    let mut round_output = BufferedSqlOutput::new();
    data_object
        .write_sql(&mut round_output)
        .await
        .expect("应用对象回写");
    let mut round_input = round_output.into_input();
    assert_eq!(round_input.read_int().await.expect("嵌套 rank"), 9);
    assert_eq!(
        round_input.read_string().await.expect("嵌套 label"),
        Some("nested-h2".to_owned())
    );

    // 写出值真实 H2 存储往返：把 write_sql 的标量属性绑定回 UPDATE 语句，
    // 重新读出后必须与写出值一致。
    let mut update = connection
        .prepare_statement(
            "UPDATE t_batch3_plane SET title = ?1, int_col = ?2, price = ?3, \
             payload = ?4 WHERE id = 1",
            StatementOptions::default(),
        )
        .await
        .expect("真实 H2 UPDATE 预编译必须创建");
    for (offset, value) in [
        Value::String(point.title.clone().expect("title")),
        Value::Int(i64::from(point.normal)),
        Value::Decimal(point.price.clone().expect("price")),
        Value::Bytes(point.payload.clone().expect("payload")),
    ]
    .into_iter()
    .enumerate()
    {
        update
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(offset + 1).expect("一基参数下标"),
                value,
            })
            .expect("写出值参数绑定必须成功");
    }
    assert_eq!(
        update
            .execute_prepared_update()
            .await
            .expect("真实 H2 UPDATE 必须执行"),
        1,
    );
    update.close().await.expect("UPDATE 语句必须关闭");
    let rows = connection
        .fetch(
            "SELECT title, int_col, price, payload FROM t_batch3_plane WHERE id = 1",
            vec![],
        )
        .await
        .expect("真实 H2 回读必须执行");
    let row = &rows[0];
    assert_eq!(
        row.get(0).expect("title 列"),
        &Value::String(point.title.clone().expect("title")),
        "写出字符串必须经真实 H2 存储往返保真",
    );
    assert_eq!(row.get(1).expect("int 列"), &Value::Int(i64::from(point.normal)));
    assert_eq!(
        row.get(2).expect("price 列"),
        &Value::Decimal(point.price.clone().expect("price")),
    );
    assert_eq!(
        row.get(3).expect("payload 列"),
        &Value::Bytes(point.payload.clone().expect("payload")),
    );

    // SqlData#writeSQL 第二缓冲：into_input 后 14 个标量属性同样逐项保真。
    let mut trait_input = trait_output.into_input();
    assert_eq!(
        trait_input.read_string().await.expect("writeSQL title"),
        point.title
    );
    assert_eq!(
        trait_input.read_n_string().await.expect("writeSQL national"),
        point.national
    );
    assert!(trait_input.read_boolean().await.expect("writeSQL flag"));
    assert_eq!(trait_input.read_byte().await.expect("writeSQL tiny"), 7);
    assert_eq!(trait_input.read_short().await.expect("writeSQL small"), 300);
    assert_eq!(trait_input.read_int().await.expect("writeSQL int"), 42);
    assert_eq!(
        trait_input.read_long().await.expect("writeSQL big"),
        9_007_199_254
    );
    assert_eq!(
        trait_input.read_float().await.expect("writeSQL real"),
        0.25
    );
    assert_eq!(
        trait_input.read_double().await.expect("writeSQL double"),
        2.5
    );
    assert_eq!(
        trait_input.read_big_decimal().await.expect("writeSQL price"),
        point.price
    );
    assert_eq!(
        trait_input.read_bytes().await.expect("writeSQL payload"),
        point.payload
    );
    assert_eq!(
        trait_input.read_date().await.expect("writeSQL day"),
        point.day
    );
    assert_eq!(
        trait_input.read_time().await.expect("writeSQL time"),
        point.moment
    );
    assert_eq!(
        trait_input.read_timestamp().await.expect("writeSQL stamp"),
        point.stamp
    );

    connection.close().await.expect("真实 H2 连接必须关闭");
}

/// 按声明顺序构造 UDT 属性：真实 H2 行值 + typed 身份（驱动 typed attribute
/// 等价物）+ RowId/URL typed 属性与 6 个资源句柄 NULL 槽。
fn h2_udt_attributes(expected: &H2UdtPoint, blob_bytes: &[u8]) -> Vec<RdbcObject> {
    vec![
        RdbcObject::String(expected.title.clone().expect("title")),
        RdbcObject::NString(expected.national.clone().expect("national")),
        RdbcObject::Boolean(expected.flag),
        RdbcObject::Byte(expected.tiny),
        RdbcObject::Short(expected.small),
        RdbcObject::Integer(expected.normal),
        RdbcObject::Long(expected.wide),
        RdbcObject::Float(expected.ratio32),
        RdbcObject::Double(expected.ratio),
        RdbcObject::BigDecimal(expected.price.clone().expect("price")),
        RdbcObject::Bytes(blob_bytes.to_vec()),
        RdbcObject::Date(expected.day.expect("day")),
        RdbcObject::Time(expected.moment.expect("time")),
        RdbcObject::Timestamp(expected.stamp.expect("stamp")),
        RdbcObject::RowId(RdbcRowId::new(blob_bytes.to_vec())),
        RdbcObject::Url(RdbcUrl::new("https://h2.example/batch3-in")),
        // 资源句柄 NULL 槽：驱动侧 NULL UDT 属性等价物。
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
    ]
}

/// SQLInput 全家族：真实 H2 行值按 UDT 声明顺序喂入 canonical BufferedSqlInput，
/// SqlData#readSQL 逐属性读出比对；NULL 属性槽覆盖 wasNull 与资源 getter 的
/// None 语义；耗尽属性返回 SQLState 02000。
#[tokio::test]
async fn h2_real_db_sql_input_family_reads_h2_row_in_declaration_order() {
    let Some(options) = h2_options("h2-batch3-sql-input") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_batch3_sql_input", options).await;
    let values = seed_h2_row(&mut connection).await;
    let expected = H2UdtPoint::from_h2_row(&values);
    let blob_bytes = expected.payload.clone().expect("BLOB 字节必须存在");

    // 声明顺序属性：真实 H2 值 + typed 身份（驱动 typed attribute 等价物）。
    let mut input = BufferedSqlInput::new(h2_udt_attributes(&expected, &blob_bytes));

    // 按声明顺序直读 canonical SQLInput——与真实 H2 行逐项相等。
    assert_eq!(
        input.read_string().await.expect("读 title"),
        expected.title
    );
    assert_eq!(
        input.read_n_string().await.expect("读 national"),
        expected.national
    );
    assert_eq!(
        input.read_boolean().await.expect("读 flag"),
        expected.flag
    );
    assert_eq!(input.read_byte().await.expect("读 tiny"), expected.tiny);
    assert_eq!(input.read_short().await.expect("读 small"), expected.small);
    assert_eq!(input.read_int().await.expect("读 int"), expected.normal);
    assert_eq!(input.read_long().await.expect("读 wide"), expected.wide);
    assert_eq!(
        input.read_float().await.expect("读 real"),
        expected.ratio32
    );
    assert_eq!(
        input.read_double().await.expect("读 double"),
        expected.ratio
    );
    assert_eq!(
        input.read_big_decimal().await.expect("读 price"),
        expected.price
    );
    assert_eq!(
        input.read_bytes().await.expect("读 payload"),
        expected.payload
    );
    assert_eq!(input.read_date().await.expect("读 day"), expected.day);
    assert_eq!(input.read_time().await.expect("读 time"), expected.moment);
    assert_eq!(
        input.read_timestamp().await.expect("读 stamp"),
        expected.stamp
    );
    assert!(!input.was_null().expect("非 NULL 属性 wasNull"));

    // SqlData 合同路径：readSQL 经 trait 读同一声明顺序属性并逐项相等。
    let mut trait_input = BufferedSqlInput::new(h2_udt_attributes(&expected, &blob_bytes));
    let mut actual = H2UdtPoint::default_values();
    actual
        .read_sql(&mut trait_input, "H2_BATCH3_PLANE")
        .await
        .expect("readSQL 必须按声明顺序读完");
    assert_eq!(actual.type_name, "H2_BATCH3_PLANE");
    assert_eq!(actual.title, expected.title);
    assert_eq!(actual.national, expected.national);
    assert_eq!(actual.flag, expected.flag);
    assert_eq!(actual.tiny, expected.tiny);
    assert_eq!(actual.small, expected.small);
    assert_eq!(actual.normal, expected.normal);
    assert_eq!(actual.wide, expected.wide);
    assert_eq!(actual.ratio32, expected.ratio32);
    assert_eq!(actual.ratio, expected.ratio);
    assert_eq!(actual.price, expected.price);
    assert_eq!(actual.payload, expected.payload);
    assert_eq!(actual.day, expected.day);
    assert_eq!(actual.moment, expected.moment);
    assert_eq!(actual.stamp, expected.stamp);

    // RowId/URL：typed 属性直接读出。
    let row_id = input
        .read_row_id()
        .await
        .expect("读 RowId 属性")
        .expect("非 NULL RowId 必须存在");
    assert_eq!(row_id.get_bytes(), blob_bytes);
    assert_eq!(
        input
            .read_url()
            .await
            .expect("读 URL 属性")
            .expect("非 NULL URL 必须存在")
            .external_form()
            .to_owned(),
        "https://h2.example/batch3-in",
    );

    // NULL 资源槽：Blob/Clob/Array/NClob/Ref/SQLXML 全部 None 且 wasNull 报告 true。
    assert!(input.read_blob().await.expect("读 NULL Blob").is_none());
    assert!(input.was_null().expect("NULL Blob wasNull"));
    assert!(input.read_clob().await.expect("读 NULL Clob").is_none());
    assert!(input.read_array().await.expect("读 NULL Array").is_none());
    assert!(input.read_n_clob().await.expect("读 NULL NClob").is_none());
    assert!(input.read_ref().await.expect("读 NULL Ref").is_none());
    assert!(input.read_sql_xml().await.expect("读 NULL SQLXML").is_none());
    // NULL 流属性槽：ascii/binary 入口同样返回 None。
    let mut null_streams = BufferedSqlInput::new(vec![
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
        RdbcObject::Scalar(Value::Null),
    ]);
    assert!(
        null_streams
            .read_ascii_stream()
            .await
            .expect("读 NULL ASCII 流")
            .is_none()
    );
    assert!(
        null_streams
            .read_binary_stream()
            .await
            .expect("读 NULL 二进制流")
            .is_none()
    );
    assert!(
        null_streams
            .read_character_stream()
            .await
            .expect("读 NULL 字符流")
            .is_none()
    );

    // 无类型映射的 readObject 原样透传真实标量。
    let mut passthrough = BufferedSqlInput::new(vec![RdbcObject::Integer(41)]);
    assert_eq!(
        passthrough.read_object().await.expect("透传对象"),
        RdbcObject::Integer(41),
    );

    // 属性耗尽：SQLState 02000，SQLInput 无剩余属性。
    let mut exhausted = BufferedSqlInput::new(vec![RdbcObject::Integer(1)]);
    assert_eq!(exhausted.read_int().await.expect("唯一属性"), 1);
    let error = exhausted.read_int().await.expect_err("耗尽必须报错");
    assert!(
        matches!(error, RdbcError::SqlException(ref sql)
            if sql.sql_state() == Some("02000")),
        "属性耗尽必须报 SQLState 02000，实际 {error:?}"
    );
    connection.close().await.expect("真实 H2 连接必须关闭");
}

/// ConnectionPoolDataSource 家族：真实 H2 DruidPool（经 JDBC Agent）提升为
/// DruidDataSource 后，pooled_connection 真实发放池化连接并完成 H2 建表/插查
/// 往返；凭据重载精确 0A000；login timeout 只读、log writer 本地诊断与父日志
/// 在真实数据源上断言。
#[tokio::test]
async fn h2_real_db_pooled_connection_data_source_family() {
    let Some(options) = h2_options("h2-batch3-cpds") else {
        return;
    };
    let factory: Arc<dyn ConnectionFactory> = Arc::new(JdbcAgentConnectionFactory::new(
        "jdbc:h2:mem:druid_rust_h2_batch3_cpds;DB_CLOSE_DELAY=-1",
        Some("SELECT 1".to_owned()),
        options,
    ));
    let pool = DruidPool::builder()
        .name("jdbc-agent-batch3-cpds")
        .driver_name("h2")
        .factory(factory)
        .max_open(1)
        .max_idle(1)
        .login_timeout(7)
        .build()
        .await
        .expect("真实 H2 DruidPool 必须构建");
    let mut data_source = DruidDataSource::from_pool(pool);

    // getPooledConnection：真实发放池化连接，经逻辑连接完成 H2 建表/插入/查询。
    {
        let mut owner = ConnectionPoolDataSource::pooled_connection(&data_source)
            .await
            .expect("CPDS 必须真实发放池化连接");
        let mut logical = owner
            .connection()
            .await
            .expect("池化 owner 必须发放逻辑连接");
        let inserted = logical
            .exec(
                "CREATE TABLE t_batch3_cpds (id INT PRIMARY KEY, note VARCHAR(30))",
                vec![],
            )
            .await
            .expect("真实 H2 建表必须执行");
        assert_eq!(inserted.rows_affected, 0, "DDL 返回 0 更新计数");
        let updated = logical
            .exec(
                "INSERT INTO t_batch3_cpds VALUES (1, 'h2-cpds-真库')",
                vec![],
            )
            .await
            .expect("真实 H2 插入必须执行");
        assert_eq!(updated.rows_affected, 1, "真实 H2 插入计数必须为 1");
        let rows = logical
            .fetch("SELECT note FROM t_batch3_cpds WHERE id = 1", vec![])
            .await
            .expect("真实 H2 查询必须执行");
        assert_eq!(
            rows[0].get(0).expect("note 列"),
            &Value::String("h2-cpds-真库".to_owned()),
            "池化连接必须真实读写 H2 存储",
        );
        logical.close().await.expect("逻辑连接必须关闭");
        owner.close().await.expect("池化 owner 必须归还");
    }

    // getPooledConnection(String,String)：Druid pool 构建期固定凭据，
    // per-call credentials 在触达 H2 前精确拒绝（SQLState 0A000）。
    let credentials = match ConnectionPoolDataSource::pooled_connection_with_credentials(
        &data_source,
        "sa",
        "not-the-password",
    )
    .await
    {
        Ok(connection) => {
            drop(connection);
            panic!("凭据重载必须精确拒绝，不允许发放池化连接");
        }
        Err(credentials) => credentials,
    };
    assert!(
        matches!(credentials, RdbcError::SqlException(ref sql)
            if sql.sql_state() == Some("0A000")),
        "凭据重载必须返回 0A000，实际 {credentials:?}"
    );

    // getLoginTimeout：读取真实池的登录超时配置（构建期 7 秒）。
    assert_eq!(
        CommonDataSource::try_login_timeout(&data_source)
            .expect("login timeout 必须可读"),
        Some(std::time::Duration::from_secs(7)),
    );
    // setLoginTimeout：构建后禁止改写，精确报告不支持。
    let timeout_error = CommonDataSource::set_login_timeout(
        &mut data_source,
        std::time::Duration::from_secs(3),
    )
    .expect_err("构建后 set login timeout 必须拒绝");
    assert!(matches!(
        timeout_error,
        RdbcError::UnsupportedOperation { .. }
    ));
    assert_eq!(
        CommonDataSource::try_login_timeout(&data_source)
            .expect("拒绝后配置不得变化"),
        Some(std::time::Duration::from_secs(7)),
    );

    // setLogWriter/getLogWriter：真实数据源日志接收器本地状态与安全诊断。
    let sink_bytes = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
    let sink: druid_rdbc::data_source::RdbcLogWriter = Arc::new(parking_lot::Mutex::new(
        Box::new(SharedSink(Arc::clone(&sink_bytes))),
    ));
    CommonDataSource::set_log_writer(&data_source, Some(Arc::clone(&sink)))
        .expect("set log writer 必须受理");
    assert!(
        CommonDataSource::get_log_writer(&data_source).is_some(),
        "get log writer 必须读回已配置接收器"
    );
    let diagnostic_error = RdbcError::InvalidArgument("cpds-probe".to_owned());
    CommonDataSource::write_diagnostic(&data_source, "druid_cpds_probe", &diagnostic_error)
        .expect("诊断写入必须成功");
    let written = String::from_utf8(sink_bytes.lock().clone()).expect("诊断必须为 UTF-8");
    assert!(
        written.contains("operation=druid_cpds_probe"),
        "诊断必须写入稳定操作名，实际 {written:?}"
    );
    assert!(
        !written.contains("cpds-probe"),
        "诊断不得泄漏原始错误消息"
    );
    CommonDataSource::set_log_writer(&data_source, None).expect("禁用日志");
    assert!(CommonDataSource::get_log_writer(&data_source).is_none());

    // getParentLogger：真实数据源返回 Druid 包命名空间。
    assert_eq!(
        CommonDataSource::get_parent_logger(&data_source).expect("父日志命名空间"),
        "druid.pool",
    );

    DruidPoolHandle::close_pool(&data_source).await;
}

/// 资源身份探针：真实 BLOB/CLOB 列经 Agent 协议进入缓冲结果集后保持标量身份，
/// 资源 getter（getBlob/getClob/getArray/getNClob/getRef/getRowId/getSQLXML/getURL）
/// 对非 NULL 值返回 result_set_* 不支持错误，update 族被只读缓冲拒绝——为跳过
/// 清单提供真实 H2 实测依据（非本批登记行，不重复登记已 PASS 的流 getter）。
#[tokio::test]
async fn h2_real_db_resource_getter_identity_stays_scalar_on_h2() {
    let Some(options) = h2_options("h2-batch3-resource-identity") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_batch3_identity", options).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("真实 H2 Statement 必须创建");
    let mut rows = statement
        .execute_query(
            "SELECT CAST('h2-clob' AS CLOB) AS body, CAST(X'41424344' AS BLOB) AS data, \
             CAST(7 AS INT) AS score FROM (VALUES (1))",
        )
        .await
        .expect("真实 H2 查询必须执行");
    assert!(rows.next().await.expect("真实 H2 必须返回一行"));

    // 缓冲列值身份：CLOB→字符串标量、BLOB→base64 解码字节标量（真实 H2 内容）。
    assert_eq!(
        rows.object(ColumnIndex::new(1).expect("clob 列"))
            .expect("clob object"),
        RdbcObject::Scalar(Value::String("h2-clob".to_owned())),
    );
    assert_eq!(
        rows.object(ColumnIndex::new(2).expect("blob 列"))
            .expect("blob object"),
        RdbcObject::Scalar(Value::Bytes(vec![0x41, 0x42, 0x43, 0x44])),
    );

    // 资源 getter：非 NULL 标量值上必须返回精确的 result_set_* 不支持错误。
    let index = ColumnIndex::new(2).expect("blob 列");
    let blob_error = rows.blob(index).expect_err("getBlob 必须拒绝标量身份");
    assert!(
        matches!(blob_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_blob"),
        "getBlob(int) 必须报 result_set_blob，实际 {blob_error:?}"
    );
    let blob_label = rows
        .blob_by_label("data")
        .expect_err("getBlob(String) 必须拒绝标量身份");
    assert!(
        matches!(blob_label, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_blob_by_label"),
    );
    let clob_error = rows
        .clob(ColumnIndex::new(1).expect("clob 列"))
        .expect_err("getClob 必须拒绝标量身份");
    assert!(
        matches!(clob_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_clob"),
    );
    let array_error = rows
        .array(index)
        .expect_err("getArray 必须拒绝标量身份");
    assert!(
        matches!(array_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_array"),
    );
    let n_clob_error = rows
        .n_clob(index)
        .expect_err("getNClob 必须拒绝标量身份");
    assert!(
        matches!(n_clob_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_n_clob"),
    );
    let ref_error = rows.reference(index).expect_err("getRef 必须拒绝标量身份");
    assert!(
        matches!(ref_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_ref"),
    );
    let row_id_error = rows
        .row_id(index)
        .expect_err("getRowId 必须拒绝标量身份");
    assert!(
        matches!(row_id_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_row_id"),
    );
    let sql_xml_error = rows
        .sql_xml(index)
        .expect_err("getSQLXML 必须拒绝标量身份");
    assert!(
        matches!(sql_xml_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_sql_xml"),
    );
    let url_error = rows.url(index).expect_err("getURL 必须拒绝标量身份");
    assert!(
        matches!(url_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_url"),
    );

    // update 族探针：只读缓冲结果集在真实 H2 行上拒绝列更新。
    let update_error = rows
        .update_value(
            ColumnIndex::new(3).expect("int 列"),
            druid_rdbc::result_set::ResultSetUpdate::Int(5),
        )
        .expect_err("updateInt 必须被只读缓冲拒绝");
    assert!(
        matches!(update_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_update_value"),
        "updateInt 必须报 buffered 拒绝，实际 {update_error:?}"
    );
    let update_label_error = rows
        .update_value_by_label(
            "score",
            druid_rdbc::result_set::ResultSetUpdate::Int(5),
        )
        .expect_err("updateInt(String) 必须被只读缓冲拒绝");
    assert!(
        matches!(update_label_error, RdbcError::UnsupportedOperation { operation }
            if operation == "result_set_update_value_by_label"),
    );
    rows.close().await.expect("结果集必须关闭");
    statement.close().await.expect("语句必须关闭");
    connection.close().await.expect("真实 H2 连接必须关闭");
}

/// 共享字节接收器：实现 `Write + Send`，供数据源诊断日志回读断言。
struct SharedSink(Arc<parking_lot::Mutex<Vec<u8>>>);

impl std::io::Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl H2UdtPoint {
    /// 构造全默认应用对象，供 readSQL 填充。
    fn default_values() -> Self {
        Self {
            type_name: String::new(),
            title: None,
            national: None,
            flag: false,
            tiny: 0,
            small: 0,
            normal: 0,
            wide: 0,
            ratio32: 0.0,
            ratio: 0.0,
            price: None,
            payload: None,
            day: None,
            moment: None,
            stamp: None,
        }
    }
}
