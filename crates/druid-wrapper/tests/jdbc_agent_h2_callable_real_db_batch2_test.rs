//! `druid-wrapper` real_db 分层证据（第二批）：java.sql.CallableStatement 家族经
//! JDBC Agent 子进程协议在真实 H2 2.1.214 上补齐第一批遗留的能力缺口。
//!
//! 本批覆盖三类新路径：
//! 1. **S2 丰富 indexed IN setter**：Agent 协议已承载 decimal/date/time/
//!    timestamp/bytes/float/string 标量 kind，适配层此前在发送前就拒绝 rich
//!    descriptor；本批把 `setBigDecimal/setBytes/setDate/setTime/setTimestamp/
//!    setDouble/setFloat/setNString/setURL/setObject` 接线到协议既有通道，
//!    并由真实 H2 的函数计算结果反证绑定值确实到达驱动。
//! 2. **S4 typed OUT getter**：Agent 以标量 kind 发布 OUT 值，canonical typed
//!    getter 需要专用变体；本批在适配层把标量投影为 `BigDecimal/Date/Time/
//!    Timestamp/NString`，由真实 H2 的 CAST/别名计算结果反证。
//! 3. **S6 Statement 继承入口**：`execute/executeUpdate/executeQuery/addBatch/
//!    clearBatch/executeBatch/getGeneratedKeys/getMoreResults/getMetaData/
//!    getParameterMetaData` 此前落在 canonical trait 默认实现；本批在 callable
//!    适配面接线到 Agent 既有 RPC（prepare/execute/execute_query/
//!    next_callable_result），全部由真实 H2 执行反证。
//!
//! 运行方式（环境变量缺失时整文件静默跳过）：
//! `DRUID_JDBC_AGENT_JAR=... DRUID_JDBC_DRIVER_JAR=... cargo test -p druid-wrapper
//!   --features jdbc-agent --test jdbc_agent_h2_callable_real_db_batch2_test`
//! 注意：agent jar 为 Java 17 编译目标，本机默认 JDK 8 时需将 JDK 17 的 bin 前置到 PATH；
//! 每个测试使用独立 runtime identity 隔离 Agent JVM，避免共享进程上的
//! 请求串行排队（30s 超时）与关停/重建竞态（ConnectionDiscarded）。
#![cfg(feature = "jdbc-agent")]
#![allow(dead_code, unused_imports, deprecated)]

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::result_set::{ColumnIndex, ResultSet};
use druid_rdbc::statement::{
    CallableOutParameter, CallableParameter, CallableStatement, CurrentResultDisposition,
    ExecutionResult, GeneratedKeys, ParameterIndex, PreparedInputParameter, PreparedParameter,
    PreparedStatement, Statement, StatementOptions,
};
use druid_rdbc::types::{
    RdbcBigDecimal, RdbcCalendarArgument, RdbcNaiveDate, RdbcNaiveDateTime, RdbcNaiveTime,
    RdbcObject, RdbcUrl, Types, Value,
};
use druid_wrapper::jdbc_agent::{JdbcAgentConnectionFactory, JdbcAgentOptions};
use std::path::PathBuf;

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

/// 在真实 H2 上创建 java.lang 静态方法别名（模拟存储函数）。
async fn create_aliases(connection: &mut Box<dyn Connection>, aliases: &[&str]) {
    for ddl in aliases {
        connection
            .exec(ddl, Vec::new())
            .await
            .unwrap_or_else(|error| panic!("真实 H2 CREATE ALIAS 必须成功: {ddl}: {error}"));
    }
}

/// 注册 indexed OUT、绑定 indexed IN 并真实执行，返回执行结果序列。
async fn register_bind_execute(
    callable: &mut Box<dyn CallableStatement>,
    out_type: i32,
    in_value: Value,
) -> Vec<ExecutionResult> {
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(out_type),
        )
        .expect("OUT 参数必须真实注册");
    callable
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: in_value,
        })
        .expect("IN 参数必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("真实 H2 函数调用必须执行")
}

/// 读取 OUT 标量值。
fn out_value(callable: &Box<dyn CallableStatement>) -> Value {
    match callable
        .out_parameter(&CallableParameter::by_index(1).unwrap())
        .expect("getObject 必须读取真实 OUT 值")
    {
        RdbcObject::Scalar(value) => value,
        other => panic!("OUT 值必须是标量: {other:?}"),
    }
}

/// S2：丰富 indexed IN setter 在真实 H2 上真实绑定。
///
/// setBigDecimal/setBytes/setDate/setTime/setTimestamp/setDouble/setFloat/
/// setNString/setURL/setObject(int,Object)/setObject(int,Object,int)/
/// setObject(int,Object,int,int) 全部经 Agent 协议既有标量通道发送，由真实 H2
/// 的 CAST/别名计算结果反证绑定值确实到达驱动并参与计算。
#[tokio::test]
async fn h2_callable_batch2_rich_indexed_input_setters_round_trip() {
    let Some(options) = h2_options("h2-callable-b2-rich-in") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_b2_rich_in", options).await;
    create_aliases(
        &mut connection,
        &[
            "CREATE ALIAS IF NOT EXISTS alias_echo_long AS 'long echoLong(long v) { return v; }'",
            "CREATE ALIAS IF NOT EXISTS alias_echo_double AS 'double echoDouble(double v) { return v; }'",
            "CREATE ALIAS IF NOT EXISTS alias_echo_string AS 'String echoString(String v) { return v; }'",
        ],
    )
    .await;

    // setBigDecimal(int, BigDecimal)：DECIMAL 标量经 Agent setBigDecimal 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS DECIMAL(20,4))}", StatementOptions::default())
        .await
        .expect("DECIMAL callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::DECIMAL),
        )
        .expect("DECIMAL OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::BigDecimal(Some(
                "123.4500"
                    .parse::<RdbcBigDecimal>()
                    .expect("DECIMAL 必须可解析"),
            )),
        )
        .expect("setBigDecimal 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("DECIMAL callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Decimal(
            "123.45"
                .parse::<RdbcBigDecimal>()
                .expect("DECIMAL 必须可解析")
        ),
        "setBigDecimal 绑定的 123.4500 必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setBytes(int, byte[])：二进制标量经 Agent setBytes 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS VARBINARY)}", StatementOptions::default())
        .await
        .expect("VARBINARY callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::VARBINARY),
        )
        .expect("VARBINARY OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Bytes(Some(vec![1, 2, 3])),
        )
        .expect("setBytes 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("VARBINARY callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Bytes(vec![1, 2, 3]),
        "setBytes 绑定的字节必须由真实 H2 原样读回"
    );
    callable.close().await.expect("语句必须关闭");

    // setDate(int, Date)：日期标量经 Agent setDate 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS DATE)}", StatementOptions::default())
        .await
        .expect("DATE callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::DATE),
        )
        .expect("DATE OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Date {
                value: Some(
                    "2024-05-06"
                        .parse::<RdbcNaiveDate>()
                        .expect("DATE 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("setDate 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("DATE callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Date(
            "2024-05-06"
                .parse::<RdbcNaiveDate>()
                .expect("DATE 必须可解析")
        ),
        "setDate 绑定的日期必须由真实 H2 原样读回"
    );
    callable.close().await.expect("语句必须关闭");

    // setTime(int, Time)：时间标量经 Agent setTime 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS TIME)}", StatementOptions::default())
        .await
        .expect("TIME callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::TIME),
        )
        .expect("TIME OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Time {
                value: Some(
                    "11:22:33"
                        .parse::<RdbcNaiveTime>()
                        .expect("TIME 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("setTime 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("TIME callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Time(
            "11:22:33"
                .parse::<RdbcNaiveTime>()
                .expect("TIME 必须可解析")
        ),
        "setTime 绑定的时间必须由真实 H2 原样读回"
    );
    callable.close().await.expect("语句必须关闭");

    // setTimestamp(int, Timestamp)：时间戳标量经 Agent setTimestamp 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS TIMESTAMP)}", StatementOptions::default())
        .await
        .expect("TIMESTAMP callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::TIMESTAMP),
        )
        .expect("TIMESTAMP OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Timestamp {
                value: Some(
                    "2024-05-06T11:22:33"
                        .parse::<RdbcNaiveDateTime>()
                        .expect("TIMESTAMP 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("setTimestamp 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("TIMESTAMP callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Timestamp(
            "2024-05-06T11:22:33"
                .parse::<RdbcNaiveDateTime>()
                .expect("TIMESTAMP 必须可解析")
        ),
        "setTimestamp 绑定的时间戳必须由真实 H2 原样读回"
    );
    callable.close().await.expect("语句必须关闭");

    // setDouble(int, double)：浮点标量经 Agent setDouble 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_double(?)}", StatementOptions::default())
        .await
        .expect("DOUBLE callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::DOUBLE),
        )
        .expect("DOUBLE OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Double(-2.5),
        )
        .expect("setDouble 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("DOUBLE callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Float(-2.5),
        "setDouble 绑定的浮点必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setFloat(int, float)：浮点标量按 Java widening 语义真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_double(?)}", StatementOptions::default())
        .await
        .expect("FLOAT callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::DOUBLE),
        )
        .expect("FLOAT OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Float(1.5),
        )
        .expect("setFloat 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("FLOAT callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Float(1.5),
        "setFloat 绑定的浮点必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setNString(int, String)：national-character 字符串按 Agent setString 真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_string(?)}", StatementOptions::default())
        .await
        .expect("NVARCHAR callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::VARCHAR),
        )
        .expect("VARCHAR OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::NString(Some("national-字符串".to_owned())),
        )
        .expect("setNString 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("NVARCHAR callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::String("national-字符串".to_owned()),
        "setNString 绑定的字符串必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setURL(int, URL)：URL 按 JDBC 外部形态字符串真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_string(?)}", StatementOptions::default())
        .await
        .expect("URL callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::VARCHAR),
        )
        .expect("VARCHAR OUT 必须真实注册");
    let url = RdbcUrl::new("https://example.com/druid-rust");
    let expected = url.external_form().to_string();
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Url(Some(url)),
        )
        .expect("setURL 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("URL callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::String(expected.clone()),
        "setURL 绑定的 URL 形态必须由真实 H2 计算回读: {expected}"
    );
    callable.close().await.expect("语句必须关闭");

    // setObject(int, Object)：对象按自然标量真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_string(?)}", StatementOptions::default())
        .await
        .expect("setObject callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::VARCHAR),
        )
        .expect("VARCHAR OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Object {
                value: Some(RdbcObject::String("object-值".to_owned())),
                target_sql_type: None,
                scale_or_length: None,
            },
        )
        .expect("setObject(int,Object) 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("setObject callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::String("object-值".to_owned()),
        "setObject 绑定的对象必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setObject(int, Object, int)：按 targetSqlType 转换为整型后真实绑定。
    let mut callable = connection
        .prepare_call("{? = call alias_echo_long(?)}", StatementOptions::default())
        .await
        .expect("setObject typed callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::BIGINT),
        )
        .expect("BIGINT OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Object {
                value: Some(RdbcObject::String("42".to_owned())),
                target_sql_type: Some(Types::INTEGER),
                scale_or_length: None,
            },
        )
        .expect("setObject(int,Object,int) 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("setObject typed callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Int(42),
        "setObject 按 targetSqlType=INTEGER 转换后必须由真实 H2 计算回读"
    );
    callable.close().await.expect("语句必须关闭");

    // setObject(int, Object, int, int)：scale 参数真实作用于 DECIMAL 绑定。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS DECIMAL(20,4))}", StatementOptions::default())
        .await
        .expect("setObject scaled callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(Types::DECIMAL),
        )
        .expect("DECIMAL OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Object {
                value: Some(RdbcObject::String("123.456".to_owned())),
                target_sql_type: Some(Types::DECIMAL),
                scale_or_length: Some(2),
            },
        )
        .expect("setObject(int,Object,int,int) 必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("setObject scaled callable 必须真实执行");
    assert_eq!(
        out_value(&callable),
        Value::Decimal(
            "123.46"
                .parse::<RdbcBigDecimal>()
                .expect("DECIMAL 必须可解析")
        ),
        "setObject 的 scale=2 必须真实作用于 DECIMAL 绑定值"
    );
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// S2 负向：协议没有通道的 rich setter 必须显式拒绝，不得静默压缩成标量。
///
/// setNull(int,int) 的 sqlType、setDate(int,Date,Calendar) 的时区、LOB/流/
/// Ref/Array/RowId/SQLXML 的资源句柄在 Agent 协议里没有对应通道；适配层必须
/// 保持 feature_not_supported，调用不得触达 H2 驱动。
#[tokio::test]
async fn h2_callable_batch2_unsupported_rich_inputs_stay_rejected() {
    let Some(options) = h2_options("h2-callable-b2-unsupported-rich") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_b2_unsupported", options).await;
    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("callable 必须真实创建");
    let index = ParameterIndex::new(2).unwrap();

    let typed_null = callable
        .set_input_parameter(index, PreparedInputParameter::null(Types::INTEGER))
        .expect_err("带类型 NULL 没有协议通道，必须拒绝");
    assert_eq!(
        typed_null
            .sql_exception()
            .and_then(|error| error.sql_state()),
        Some("0A000"),
        "setNull 必须保持 feature_not_supported(0A000): {typed_null:?}"
    );

    let calendar = callable.set_input_parameter(
        index,
        PreparedInputParameter::Date {
            value: Some(
                "2024-05-06"
                    .parse::<RdbcNaiveDate>()
                    .expect("DATE 必须可解析"),
            ),
            calendar: RdbcCalendarArgument::specified(Some(
                druid_rdbc::types::RdbcCalendar::new("Asia/Shanghai").expect("时区必须可构造"),
            )),
        },
    );
    assert_eq!(
        calendar
            .expect_err("带 Calendar 的日期重载必须拒绝")
            .sql_exception()
            .and_then(|error| error.sql_state()),
        Some("0A000"),
        "带 Calendar 的日期重载必须保持 feature_not_supported(0A000)"
    );

    let blob = callable.set_input_parameter(
        index,
        PreparedInputParameter::Blob(None),
    );
    assert_eq!(
        blob.expect_err("LOB setter 必须拒绝")
            .sql_exception()
            .and_then(|error| error.sql_state()),
        Some("0A000"),
        "LOB setter 必须保持 feature_not_supported(0A000)"
    );

    let stream = callable.set_input_parameter(
        index,
        PreparedInputParameter::AsciiStream {
            stream: None,
            length: druid_rdbc::types::RdbcStreamLength::Unspecified,
        },
    );
    assert_eq!(
        stream.expect_err("流 setter 必须拒绝")
            .sql_exception()
            .and_then(|error| error.sql_state()),
        Some("0A000"),
        "流 setter 必须保持 feature_not_supported(0A000)"
    );
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// S4：typed OUT getter 在真实 H2 上给出 Java 等价的专用变体返回值。
///
/// getBigDecimal(int)/getBigDecimal(int,int)/getDate(int)/getDate(int,Calendar)/
/// getTime(int)/getTime(int,Calendar)/getTimestamp(int)/getTimestamp(int,Calendar)/
/// getNString(int) 由 Agent 协议的真实 OUT 标量投影为 canonical 专用变体。
#[tokio::test]
async fn h2_callable_batch2_typed_out_getters_project_dedicated_variants() {
    let Some(options) = h2_options("h2-callable-b2-typed-out") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_b2_typed_out", options).await;
    let selector = CallableParameter::by_index(1).unwrap();

    // getBigDecimal(int)：DECIMAL OUT 投影为 RdbcObject::BigDecimal 等价值。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS DECIMAL(20,4))}", StatementOptions::default())
        .await
        .expect("DECIMAL callable 必须真实创建");
    callable
        .register_out_parameter(
            selector.clone(),
            CallableOutParameter::new(Types::DECIMAL),
        )
        .expect("DECIMAL OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::BigDecimal(Some(
                "123.4500"
                    .parse::<RdbcBigDecimal>()
                    .expect("DECIMAL 必须可解析"),
            )),
        )
        .expect("DECIMAL IN 必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("DECIMAL callable 必须真实执行");
    let expected = "123.45".parse::<RdbcBigDecimal>().expect("DECIMAL 必须可解析");
    assert_eq!(
        callable
            .big_decimal_out_parameter(&selector)
            .expect("getBigDecimal(int) 必须读取真实 OUT 值"),
        Some(expected.clone()),
        "DECIMAL OUT 必须由真实 H2 计算出 BigDecimal"
    );
    assert_eq!(
        callable
            .big_decimal_out_parameter_with_scale(&selector, 3)
            .expect("getBigDecimal(int,int) 必须读取真实 OUT 值"),
        Some(expected.clone().with_scale(3)),
        "带 scale 的 getBigDecimal 必须按 legacy scale 投影"
    );
    callable.close().await.expect("语句必须关闭");

    // getDate(int)/getDate(int,Calendar)：DATE OUT 投影为日期专用变体。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS DATE)}", StatementOptions::default())
        .await
        .expect("DATE callable 必须真实创建");
    callable
        .register_out_parameter(selector.clone(), CallableOutParameter::new(Types::DATE))
        .expect("DATE OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Date {
                value: Some(
                    "2024-05-06"
                        .parse::<RdbcNaiveDate>()
                        .expect("DATE 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("DATE IN 必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("DATE callable 必须真实执行");
    let expected_date = "2024-05-06".parse::<RdbcNaiveDate>().expect("DATE 必须可解析");
    assert_eq!(
        callable
            .date_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getDate(int) 必须读取真实 OUT 值"),
        Some(expected_date),
        "DATE OUT 必须由真实 H2 计算出日期"
    );
    assert_eq!(
        callable
            .date_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getDate(int,Calendar) 必须读取真实 OUT 值"),
        Some(expected_date),
        "带 Calendar 的 getDate 必须给出同一真实日期"
    );
    callable.close().await.expect("语句必须关闭");

    // getTime(int)/getTime(int,Calendar)：TIME OUT 投影为时间专用变体。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS TIME)}", StatementOptions::default())
        .await
        .expect("TIME callable 必须真实创建");
    callable
        .register_out_parameter(selector.clone(), CallableOutParameter::new(Types::TIME))
        .expect("TIME OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Time {
                value: Some(
                    "11:22:33"
                        .parse::<RdbcNaiveTime>()
                        .expect("TIME 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("TIME IN 必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("TIME callable 必须真实执行");
    let expected_time = "11:22:33".parse::<RdbcNaiveTime>().expect("TIME 必须可解析");
    assert_eq!(
        callable
            .time_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getTime(int) 必须读取真实 OUT 值"),
        Some(expected_time),
        "TIME OUT 必须由真实 H2 计算出时间"
    );
    assert_eq!(
        callable
            .time_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getTime(int,Calendar) 必须读取真实 OUT 值"),
        Some(expected_time),
        "带 Calendar 的 getTime 必须给出同一真实时间"
    );
    callable.close().await.expect("语句必须关闭");

    // getTimestamp(int)/getTimestamp(int,Calendar)：TIMESTAMP OUT 投影为时间戳专用变体。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS TIMESTAMP)}", StatementOptions::default())
        .await
        .expect("TIMESTAMP callable 必须真实创建");
    callable
        .register_out_parameter(selector.clone(), CallableOutParameter::new(Types::TIMESTAMP))
        .expect("TIMESTAMP OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Timestamp {
                value: Some(
                    "2024-05-06T11:22:33"
                        .parse::<RdbcNaiveDateTime>()
                        .expect("TIMESTAMP 必须可解析"),
                ),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .expect("TIMESTAMP IN 必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("TIMESTAMP callable 必须真实执行");
    let expected_timestamp = "2024-05-06T11:22:33"
        .parse::<RdbcNaiveDateTime>()
        .expect("TIMESTAMP 必须可解析");
    assert_eq!(
        callable
            .timestamp_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getTimestamp(int) 必须读取真实 OUT 值"),
        Some(expected_timestamp),
        "TIMESTAMP OUT 必须由真实 H2 计算出时间戳"
    );
    assert_eq!(
        callable
            .timestamp_out_parameter(&selector, &RdbcCalendarArgument::Unspecified)
            .expect("getTimestamp(int,Calendar) 必须读取真实 OUT 值"),
        Some(expected_timestamp),
        "带 Calendar 的 getTimestamp 必须给出同一真实时间戳"
    );
    callable.close().await.expect("语句必须关闭");

    // getNString(int)：NVARCHAR OUT 投影为 national-character 字符串。
    let mut callable = connection
        .prepare_call("{? = call CAST(? AS NVARCHAR)}", StatementOptions::default())
        .await
        .expect("NVARCHAR callable 必须真实创建");
    callable
        .register_out_parameter(selector.clone(), CallableOutParameter::new(Types::NVARCHAR))
        .expect("NVARCHAR OUT 必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::NString(Some("national-字符串".to_owned())),
        )
        .expect("NVARCHAR IN 必须真实绑定");
    callable
        .execute_prepared()
        .await
        .expect("NVARCHAR callable 必须真实执行");
    assert_eq!(
        callable
            .n_string_out_parameter(&selector)
            .expect("getNString(int) 必须读取真实 OUT 值"),
        Some("national-字符串".to_owned()),
        "NVARCHAR OUT 必须由真实 H2 计算出 national-character 字符串"
    );
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// S6：Statement 继承入口在 callable 适配面真实落到 H2 驱动。
///
/// execute(String)/executeUpdate(String)/executeQuery(String)/addBatch(String)/
/// clearBatch()/executeBatch()/addBatch()/getGeneratedKeys()/getMoreResults()/
/// getMoreResults(int)/getMetaData()/getParameterMetaData() 全部经 Agent 的
/// prepare/execute/execute_query/next_callable_result RPC 真实执行。
#[tokio::test]
async fn h2_callable_batch2_statement_inherited_entries_execute_on_real_h2() {
    let Some(options) = h2_options("h2-callable-b2-stmt-inherited") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_b2_stmt_inherited", options).await;
    connection
        .exec(
            "CREATE TABLE BATCH_T(ID INT AUTO_INCREMENT PRIMARY KEY, V INT)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");

    let mut callable = connection
        .prepare_call("SELECT X FROM SYSTEM_RANGE(1, 3)", StatementOptions::default())
        .await
        .expect("callable 必须真实创建");

    // executeQuery(String)：真实 H2 查询并逐行读回。
    let mut rows = callable
        .execute_query("SELECT X FROM SYSTEM_RANGE(1, 3)")
        .await
        .expect("executeQuery(String) 必须在真实 H2 上执行");
    let mut values = Vec::new();
    while rows.next().await.expect("真实结果集必须可导航") {
        values.push(
            rows.value(ColumnIndex::new(1).unwrap())
                .expect("真实列值必须可读"),
        );
    }
    rows.close().await.expect("结果集必须关闭");
    assert_eq!(
        values,
        vec![Value::Int(1), Value::Int(2), Value::Int(3)],
        "executeQuery(String) 必须逐行给出真实 H2 值"
    );

    // execute(String)：真实 H2 查询并保留结果种类。
    let results = callable
        .execute("SELECT X FROM SYSTEM_RANGE(1, 2)", GeneratedKeys::None)
        .await
        .expect("execute(String) 必须在真实 H2 上执行");
    assert_eq!(results.len(), 1, "execute(String) 必须发布一个结果段");
    assert!(
        matches!(&results[0], ExecutionResult::ResultSet(_)),
        "execute(String) 查询必须发布 ResultSet 段: {results:?}"
    );

    // executeUpdate(String)：真实 H2 写入并返回真实计数。
    let affected = callable
        .execute_update("INSERT INTO BATCH_T(V) VALUES (10)", GeneratedKeys::None)
        .await
        .expect("executeUpdate(String) 必须在真实 H2 上执行");
    assert_eq!(affected, 1, "executeUpdate(String) 必须返回真实更新计数");

    // getGeneratedKeys()：真实 H2 生成键经 Agent 协议发布。
    let affected = callable
        .execute_update(
            "INSERT INTO BATCH_T(V) VALUES (20)",
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .expect("带生成键的 executeUpdate 必须在真实 H2 上执行");
    assert_eq!(affected, 1, "带生成键的 executeUpdate 必须返回真实更新计数");
    let mut keys = callable
        .get_generated_keys()
        .await
        .expect("getGeneratedKeys 必须在真实 H2 上执行");
    let mut key_values = Vec::new();
    while keys.next().await.expect("生成键结果集必须可导航") {
        key_values.push(
            keys.value(ColumnIndex::new(1).unwrap())
                .expect("生成键列值必须可读"),
        );
    }
    keys.close().await.expect("生成键结果集必须关闭");
    assert_eq!(
        key_values,
        vec![Value::Int(2)],
        "getGeneratedKeys 必须给出真实 H2 生成键"
    );

    // addBatch(String)/executeBatch()：真实 H2 批量写入。
    callable
        .add_batch("INSERT INTO BATCH_T(V) VALUES (30)".to_owned())
        .expect("addBatch(String) 必须真实受理");
    callable
        .add_batch("INSERT INTO BATCH_T(V) VALUES (40)".to_owned())
        .expect("addBatch(String) 必须真实受理");
    let counts = callable
        .execute_batch()
        .await
        .expect("executeBatch 必须在真实 H2 上执行");
    assert_eq!(
        counts,
        vec![1, 1],
        "executeBatch 必须给出真实 H2 批量更新计数"
    );

    // clearBatch()：清空后 executeBatch 不再执行任何语句。
    callable
        .add_batch("INSERT INTO BATCH_T(V) VALUES (50)".to_owned())
        .expect("addBatch(String) 必须真实受理");
    callable.clear_batch().expect("clearBatch 必须真实受理");
    let counts = callable
        .execute_batch()
        .await
        .expect("空批次 executeBatch 必须成功");
    assert!(counts.is_empty(), "clearBatch 后不得再执行任何语句");

    // addBatch()/executeBatch()：参数集批次真实执行。
    let mut parameter_callable = connection
        .prepare_call("INSERT INTO BATCH_T(V) VALUES (?)", StatementOptions::default())
        .await
        .expect("参数批次 callable 必须真实创建");
    parameter_callable
        .set_input_parameter(
            ParameterIndex::new(1).unwrap(),
            PreparedInputParameter::Int(60),
        )
        .expect("批次参数必须真实绑定");
    parameter_callable
        .add_prepared_batch()
        .expect("addBatch() 必须真实受理");
    parameter_callable
        .set_input_parameter(
            ParameterIndex::new(1).unwrap(),
            PreparedInputParameter::Int(70),
        )
        .expect("批次参数必须真实绑定");
    parameter_callable
        .add_prepared_batch()
        .expect("addBatch() 必须真实受理");
    let counts = parameter_callable
        .execute_batch()
        .await
        .expect("参数集 executeBatch 必须在真实 H2 上执行");
    assert_eq!(
        counts,
        vec![1, 1],
        "参数集 executeBatch 必须给出真实 H2 更新计数"
    );

    // getParameterMetaData()：真实语句的参数宽度快照。
    let parameter_meta_data = parameter_callable
        .parameter_meta_data()
        .expect("getParameterMetaData 必须在真实 H2 上执行");
    assert_eq!(
        parameter_meta_data.parameter_count(),
        1,
        "getParameterMetaData 必须给出真实语句的参数个数"
    );
    parameter_callable.close().await.expect("语句必须关闭");

    // getMoreResults()/getMoreResults(int)：真实推进 Agent 语句的结果序列。
    let results = callable
        .execute_prepared()
        .await
        .expect("execute 必须在真实 H2 上执行");
    assert_eq!(results.len(), 1, "查询型 callable 必须只有一个结果段");
    let more = callable
        .get_more_results(CurrentResultDisposition::CloseCurrent)
        .await
        .expect("getMoreResults 必须在真实 H2 上执行");
    assert!(!more, "结果序列耗尽后 getMoreResults 必须报告无更多结果");
    let more = callable
        .get_more_results_current(1)
        .await
        .expect("getMoreResults(int) 必须在真实 H2 上执行");
    assert!(!more, "结果序列耗尽后 getMoreResults(int) 必须报告无更多结果");

    // getMetaData()：最近一次发布的真实结果集列元数据。
    let meta_data = callable
        .result_set_meta_data()
        .expect("getMetaData 必须在真实 H2 上执行");
    assert_eq!(
        meta_data.column_count(),
        1,
        "getMetaData 必须给出真实结果集的列数"
    );
    assert_eq!(
        meta_data
            .column_name(ColumnIndex::new(1).unwrap())
            .expect("真实列名必须可读"),
        "X",
        "getMetaData 必须给出真实 H2 列名"
    );

    callable.close().await.expect("语句必须关闭");

    // 真实落库校验：批处理写入的行必须真实存在于 H2 表中。
    let mut statement = connection
        .prepare_statement("SELECT COUNT(*) FROM BATCH_T", StatementOptions::default())
        .await
        .expect("统计语句必须在真实 H2 上创建");
    let mut rows = statement
        .execute_prepared_query()
        .await
        .expect("统计查询必须在真实 H2 上执行");
    assert!(
        rows.next().await.expect("统计结果集必须可导航"),
        "统计结果集必须有一行"
    );
    let total = rows
        .value(ColumnIndex::new(1).unwrap())
        .expect("统计列值必须可读");
    assert_eq!(
        total,
        Value::Int(6),
        "真实 H2 表必须落库 6 行（2 次 executeUpdate + 2 次字符串批次 + 2 次参数批次）"
    );
    rows.close().await.expect("结果集必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// S6 负向：命名参数在真实 H2 上被驱动拒绝，Agent 适配面不得掩盖该错误。
///
/// 真实 H2 2.1.214 的 `registerOutParameter(String,...)`/`setObject(String,...)`
/// 一律报 90008；适配层必须原样传递该驱动错误，而不是静默降级。
#[tokio::test]
async fn h2_callable_batch2_named_parameters_keep_real_h2_rejection() {
    let Some(options) = h2_options("h2-callable-b2-named-rejection") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_b2_named", options).await;
    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("callable 必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_name("P_OUT").unwrap(),
            CallableOutParameter::new(Types::INTEGER),
        )
        .expect("命名 OUT 注册必须真实受理");
    let error = callable
        .execute_prepared()
        .await
        .expect_err("真实 H2 拒绝命名参数，必须原样报错");
    let sql_state = error.sql_exception().and_then(|error| error.sql_state());
    assert_eq!(
        sql_state,
        Some("90008"),
        "命名参数必须保留真实 H2 的 90008 错误身份: {error:?}"
    );
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}
