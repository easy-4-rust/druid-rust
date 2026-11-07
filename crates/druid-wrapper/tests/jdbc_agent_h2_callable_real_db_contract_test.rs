//! `druid-wrapper` real_db 分层证据：java.sql.CallableStatement 家族经 JDBC Agent
//! 子进程协议在真实 H2 2.1.214 上执行。OUT/IN 绑定、typed getter、registerOutParameter
//! 重载形态、wasNull 与语句生命周期全部以真实 H2 驱动返回值断言；证据只对被测后端
//! （H2，CREATE ALIAS 模拟存储函数）成立。
//!
//! 运行方式（环境变量缺失时整文件静默跳过）：
//! `DRUID_JDBC_AGENT_JAR=... DRUID_JDBC_DRIVER_JAR=... cargo test -p druid-wrapper
//!   --features jdbc-agent --test jdbc_agent_h2_callable_real_db_contract_test`
//! 注意：agent jar 为 Java 17 编译目标，本机默认 JDK 8 时需将 JDK 17 的 bin 前置到 PATH；
//! 每个测试使用独立 runtime identity 隔离 Agent JVM，避免共享进程排队与关停竞态。
#![cfg(feature = "jdbc-agent")]
#![allow(dead_code, unused_imports, deprecated)]

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::result_set::{ColumnIndex, ResultSet};
use druid_rdbc::statement::{
    CallableInputParameter, CallableOutParameter, CallableParameter, CallableStatement,
    ExecutionResult, FetchDirection, ParameterIndex, PreparedInputParameter, PreparedParameter,
    ResultSetConcurrency, ResultSetHoldability, ResultSetType, Statement, StatementOptions,
};
use druid_rdbc::types::{RdbcBigDecimal, RdbcObject, Value};
use druid_rdbc::wrapper::Wrapper;
use druid_wrapper::jdbc_agent::{JdbcAgentConnectionFactory, JdbcAgentOptions};
use std::any::TypeId;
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

/// 在调用语句上注册 indexed OUT 并绑定 indexed IN 后真实执行。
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

/// 真实 H2 的 indexed typed OUT getter 家族：registerOutParameter(int,int) 注册
/// 七种 SQL 类型（INTEGER/BIGINT/DOUBLE/BOOLEAN/TINYINT/SMALLINT/VARCHAR）的
/// CREATE ALIAS 函数，execute 后按 out_parameter(object) 与 typed getter 两路断言
/// 真实返回值（getInt/getLong/getDouble/getFloat/getBoolean/getByte/getShort/getString）。
#[tokio::test]
async fn h2_callable_indexed_out_scalar_getters_round_trip() {
    let Some(options) = h2_options("h2-callable-indexed-out") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_indexed_out", options).await;
    create_aliases(
        &mut connection,
        &[
            // H2 2.x 拒绝同参数个数的 FOR 重载别名（90073），数值/字符串函数用源码别名。
            "CREATE ALIAS IF NOT EXISTS alias_abs_long AS 'long absLong(long v) { return v < 0 ? -v : v; }'",
            "CREATE ALIAS IF NOT EXISTS alias_abs_double AS 'double absDouble(double v) { return v < 0 ? -v : v; }'",
            "CREATE ALIAS IF NOT EXISTS alias_value_of AS 'String valueOfLong(long v) { return String.valueOf(v); }'",
            "CREATE ALIAS IF NOT EXISTS alias_parse_bool FOR 'java.lang.Boolean.parseBoolean'",
            "CREATE ALIAS IF NOT EXISTS alias_parse_byte FOR 'java.lang.Byte.parseByte'",
            "CREATE ALIAS IF NOT EXISTS alias_parse_short FOR 'java.lang.Short.parseShort'",
        ],
    )
    .await;

    // getObject(int) → INTEGER：内置 ABS 经真实 H2 计算，out_parameter 发布 Scalar 投影。
    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("真实 H2 prepareCall 必须创建 CallableStatement");
    let results = register_bind_execute(&mut callable, 4, Value::Int(-42)).await;
    // H2 的 CALL 标量函数真实发布单行结果集（函数返回值）；OUT 值经 getObject 并行读取。
    assert!(
        matches!(results.as_slice(), [ExecutionResult::ResultSet(_)]),
        "H2 标量函数调用必须发布结果集段，真实执行序列: {results:?}"
    );
    assert_eq!(
        callable
            .out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getObject(int) 必须读取真实 OUT 值"),
        RdbcObject::Scalar(Value::Int(42)),
        "ABS(-42) 必须由真实 H2 计算返回 42"
    );
    assert_eq!(
        callable
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getInt(int) 必须读取真实 OUT 值"),
        42
    );
    assert!(!callable.was_null().expect("wasNull 必须报告非 NULL"));
    callable.close().await.expect("语句必须关闭");

    // getObject(int)/getLong(int) → BIGINT：setLong 绑定真实传入 Math.abs(long)。
    let mut callable = connection
        .prepare_call("{? = call alias_abs_long(?)}", StatementOptions::default())
        .await
        .expect("BIGINT 别名调用必须真实创建");
    register_bind_execute(&mut callable, -5, Value::Int(-123_456_789)).await;
    assert_eq!(
        callable
            .long_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getLong(int) 必须读取真实 OUT 值"),
        123_456_789,
        "abs(long) 必须由真实 H2 计算"
    );
    assert_eq!(
        callable
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getInt(int) 必须在范围内窄化"),
        123_456_789
    );
    callable.close().await.expect("语句必须关闭");

    // getDouble(int)/getFloat(int) → DOUBLE：setDouble 绑定真实传入 Math.abs(double)。
    let mut callable = connection
        .prepare_call(
            "{? = call alias_abs_double(?)}",
            StatementOptions::default(),
        )
        .await
        .expect("DOUBLE 别名调用必须真实创建");
    register_bind_execute(&mut callable, 8, Value::Float(-2.5)).await;
    assert_eq!(
        callable
            .double_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getDouble(int) 必须读取真实 OUT 值"),
        2.5,
        "abs(double) 必须由真实 H2 计算"
    );
    let narrowed = callable
        .float_out_parameter(&CallableParameter::by_index(1).unwrap())
        .expect("getFloat(int) 必须按 Java narrowing 转换");
    assert!((narrowed - 2.5_f32).abs() < f32::EPSILON);
    callable.close().await.expect("语句必须关闭");

    // getBoolean(int) → BOOLEAN：String 入参经 Boolean.parseBoolean 真实计算。
    let mut callable = connection
        .prepare_call(
            "{? = call alias_parse_bool(?)}",
            StatementOptions::default(),
        )
        .await
        .expect("BOOLEAN 别名调用必须真实创建");
    register_bind_execute(&mut callable, 16, Value::String("true".to_owned())).await;
    assert!(
        callable
            .boolean_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getBoolean(int) 必须读取真实 OUT 值"),
        "parseBoolean('true') 必须真实返回 true"
    );
    callable.close().await.expect("语句必须关闭");

    // getByte(int) → TINYINT：Byte.parseByte 真实解析并按 i8 窄化。
    let mut callable = connection
        .prepare_call(
            "{? = call alias_parse_byte(?)}",
            StatementOptions::default(),
        )
        .await
        .expect("TINYINT 别名调用必须真实创建");
    register_bind_execute(&mut callable, -6, Value::String("7".to_owned())).await;
    assert_eq!(
        callable
            .byte_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getByte(int) 必须读取真实 OUT 值"),
        7_i8
    );
    callable.close().await.expect("语句必须关闭");

    // getShort(int) → SMALLINT：Short.parseShort 真实解析并按 i16 窄化。
    let mut callable = connection
        .prepare_call(
            "{? = call alias_parse_short(?)}",
            StatementOptions::default(),
        )
        .await
        .expect("SMALLINT 别名调用必须真实创建");
    register_bind_execute(&mut callable, 5, Value::String("300".to_owned())).await;
    assert_eq!(
        callable
            .short_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getShort(int) 必须读取真实 OUT 值"),
        300_i16
    );
    callable.close().await.expect("语句必须关闭");

    // getString(int) → VARCHAR：String.valueOf(long) 真实格式化。
    let mut callable = connection
        .prepare_call("{? = call alias_value_of(?)}", StatementOptions::default())
        .await
        .expect("VARCHAR 别名调用必须真实创建");
    register_bind_execute(&mut callable, 12, Value::Int(-4210)).await;
    assert_eq!(
        callable
            .string_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getString(int) 必须读取真实 OUT 值"),
        Some("-4210".to_owned()),
        "String.valueOf 必须真实格式化绑定值"
    );
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 indexed typed IN setter 家族：set_input_parameter 按 PreparedInputParameter
/// variant 绑定 Boolean/Byte/Short/Int/Long/String 六种类型，OUT 注册后 execute_prepared
/// 断言真实计算结果；clearParameters 清空后真实 H2 报未绑定参数错误，重绑后恢复可执行。
#[tokio::test]
async fn h2_callable_indexed_in_typed_setters_round_trip() {
    let Some(options) = h2_options("h2-callable-indexed-in") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_indexed_in", options).await;
    create_aliases(
        &mut connection,
        &[
            "CREATE ALIAS IF NOT EXISTS alias_abs_long AS 'long absLong(long v) { return v < 0 ? -v : v; }'",
            "CREATE ALIAS IF NOT EXISTS alias_parse_int FOR 'java.lang.Integer.parseInt'",
            "CREATE ALIAS IF NOT EXISTS alias_value_of_bool AS 'String valueOfBool(boolean v) { return String.valueOf(v); }'",
        ],
    )
    .await;

    // 数值 typed setter 的 IN 值经 Agent setLong 真实进入 H2，由源码别名 absLong
    // 计算后从 OUT 读回，证明绑定真实生效。
    let cases: Vec<(&str, PreparedInputParameter, i64)> = vec![
        ("byte", PreparedInputParameter::Byte(-5), 5),
        ("short", PreparedInputParameter::Short(-300), 300),
        ("int", PreparedInputParameter::Int(-9), 9),
        (
            "long",
            PreparedInputParameter::Long(-123_456_789),
            123_456_789,
        ),
    ];
    for (label, parameter, expected) in cases {
        let mut callable = connection
            .prepare_call("{? = call alias_abs_long(?)}", StatementOptions::default())
            .await
            .unwrap_or_else(|error| panic!("真实 H2 prepareCall 必须创建: {error}"));
        callable
            .register_out_parameter(
                CallableParameter::by_index(1).unwrap(),
                CallableOutParameter::new(-5),
            )
            .expect("OUT 参数必须真实注册");
        callable
            .set_input_parameter(ParameterIndex::new(2).unwrap(), parameter)
            .unwrap_or_else(|error| panic!("set_input_parameter({label}) 必须受理: {error}"));
        callable.execute_prepared().await.unwrap_or_else(|error| {
            panic!("set_input_parameter({label}) 真实执行必须成功: {error}")
        });
        assert_eq!(
            callable
                .long_out_parameter(&CallableParameter::by_index(1).unwrap())
                .expect("typed OUT 必须可读"),
            expected,
            "set_input_parameter({label}) 的真实计算结果必须匹配"
        );
        callable.close().await.expect("语句必须关闭");
    }

    // setBoolean(int)：Boolean 绑定经 setBoolean 真实进入 String.valueOf(boolean)。
    let mut callable_bool = connection
        .prepare_call(
            "{? = call alias_value_of_bool(?)}",
            StatementOptions::default(),
        )
        .await
        .expect("BOOLEAN 别名调用必须真实创建");
    callable_bool
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(12),
        )
        .expect("OUT 参数必须真实注册");
    callable_bool
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Boolean(false),
        )
        .expect("setBoolean(int) 必须受理");
    callable_bool
        .execute_prepared()
        .await
        .expect("setBoolean(int) 真实执行必须成功");
    assert_eq!(
        callable_bool
            .string_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getString 必须读取真实格式化结果"),
        Some("false".to_owned()),
        "String.valueOf(boolean) 必须真实反映绑定值"
    );
    callable_bool.close().await.expect("语句必须关闭");

    // setString(int)：String 绑定经 Integer.parseInt 真实解析为 INTEGER OUT。
    let mut callable = connection
        .prepare_call("{? = call alias_parse_int(?)}", StatementOptions::default())
        .await
        .expect("INTEGER 别名调用必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(4),
        )
        .expect("OUT 参数必须真实注册");
    callable
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::String(Some("42".to_owned())),
        )
        .expect("setString(int) 必须受理");
    callable
        .execute_prepared()
        .await
        .expect("setString(int) 真实执行必须成功");
    assert_eq!(
        callable
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getInt 必须读取真实解析结果"),
        42
    );

    // clearParameters()：清空后真实 H2 因缺参拒绝执行（真实失败路径），重绑后恢复。
    let mut cleared = connection
        .prepare_call("{? = call alias_abs_long(?)}", StatementOptions::default())
        .await
        .expect("clearParameters 别名调用必须真实创建");
    cleared
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(-5),
        )
        .expect("OUT 参数必须真实注册");
    cleared
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Int(-6),
        )
        .expect("IN 绑定必须受理");
    cleared
        .clear_parameters()
        .expect("clearParameters 必须在真实语句上受理");
    let missing = cleared
        .execute_prepared()
        .await
        .expect_err("清空参数后真实 H2 必须拒绝执行");
    assert!(
        missing.sql_exception().is_some(),
        "未绑定参数错误必须保留 JDBC 异常身份: {missing:?}"
    );
    cleared
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Int(-6),
        )
        .expect("重绑后必须受理");
    cleared
        .execute_prepared()
        .await
        .expect("重绑后真实 H2 必须恢复可执行");
    assert_eq!(
        cleared
            .long_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("重绑后 OUT 必须真实计算"),
        6
    );
    cleared.close().await.expect("语句必须关闭");
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 NULL OUT 语义与 close 生命周期：ABS(NULL) 返回 SQL NULL 且 wasNull
/// 真实翻转；close 后句柄失效、重复 close 幂等；typed getter 的类型不匹配投影
/// 在真实值上返回驱动错误而非伪装值。
#[tokio::test]
async fn h2_callable_was_null_and_close_lifecycle() {
    let Some(options) = h2_options("h2-callable-was-null") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_was_null", options).await;

    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("真实 H2 prepareCall 必须创建 CallableStatement");
    register_bind_execute(&mut callable, 4, Value::Null).await;
    assert_eq!(
        callable
            .out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getObject 必须读取真实 NULL OUT"),
        RdbcObject::Scalar(Value::Null),
        "ABS(NULL) 必须由真实 H2 返回 SQL NULL"
    );
    assert!(
        callable
            .was_null()
            .expect("wasNull 必须在真实 NULL OUT 后报告"),
        "真实 NULL OUT 后 wasNull 必须为 true"
    );
    // 数值 getter 的 Java NULL 语义：getInt/getLong 在真实 NULL 上返回 0。
    assert_eq!(
        callable
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getInt 必须在真实 NULL 上返回 0"),
        0
    );
    assert_eq!(
        callable
            .long_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getLong 必须在真实 NULL 上返回 0"),
        0
    );
    assert_eq!(
        callable
            .double_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getDouble 必须在真实 NULL 上返回 0.0"),
        0.0
    );
    assert!(
        !callable
            .boolean_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getBoolean 必须在真实 NULL 上返回 false"),
        "Java getBoolean 在 NULL 上必须返回 false"
    );

    // 重新执行真实计算后 wasNull 翻回 false。
    register_bind_execute(&mut callable, 4, Value::Int(-3)).await;
    assert_eq!(
        callable
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("重执行后 OUT 必须真实计算"),
        3
    );
    assert!(
        !callable
            .was_null()
            .expect("重执行后 wasNull 必须翻回 false"),
        "非 NULL OUT 后 wasNull 必须为 false"
    );

    // 类型投影错误：String getter 在真实 INTEGER OUT 上必须返回 typed error。
    let mismatch = callable
        .string_out_parameter(&CallableParameter::by_index(1).unwrap())
        .expect_err("INTEGER OUT 上 getString 必须返回类型错误");
    assert!(matches!(mismatch, RdbcError::DriverError(_)));
    callable.close().await.expect("真实 close 必须成功");
    assert!(
        callable
            .is_closed()
            .expect("isClosed 必须在 close 后报告真实状态"),
        "close 后 isClosed 必须为 true"
    );
    assert!(
        callable.out_value(ParameterIndex::new(1).unwrap()).is_err(),
        "close 后读取 OUT 必须失败（句柄失效）"
    );
    callable.close().await.expect("重复 close 必须幂等成功");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 execute_prepared/execute_prepared_query 结果序列：查询型语句经
/// prepareCall 真实返回行集合与无更新计数；标量函数调用发布真实 OUT 值；
/// execute_prepared_update 在真实查询型调用上保留协议错误。
#[tokio::test]
async fn h2_callable_execution_results_and_query_rows() {
    let Some(options) = h2_options("h2-callable-exec-results") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_exec_results", options).await;

    // execute_prepared_query：查询型语句经 prepareCall 真实返回三行连续值。
    let mut callable = connection
        .prepare_call(
            "SELECT X FROM SYSTEM_RANGE(1, 3)",
            StatementOptions::default(),
        )
        .await
        .expect("查询型语句经 prepareCall 必须真实创建");
    let mut rows = callable
        .execute_prepared_query()
        .await
        .expect("executeQuery 必须在真实 H2 上执行");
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
        "SYSTEM_RANGE 查询必须逐行给出真实值"
    );

    // execute_prepared：execute 真实保留结果种类。
    let results = callable
        .execute_prepared()
        .await
        .expect("execute 必须在真实 H2 上执行");
    assert_eq!(results.len(), 1, "单一查询结果必须只有一个结果段");
    assert!(
        matches!(&results[0], ExecutionResult::ResultSet(_)),
        "查询型调用必须发布 ResultSet 段: {:?}",
        results
    );
    assert_eq!(
        callable
            .get_update_count()
            .expect("getUpdateCount 必须读取真实状态"),
        None,
        "查询型执行后 getUpdateCount 必须报告无更新计数"
    );

    // execute_prepared_update：真实查询型调用不构成单一更新计数，保留协议错误。
    let update_error = callable
        .execute_prepared_update()
        .await
        .expect_err("查询型 callable 的 executeUpdate 必须失败");
    assert!(
        update_error.sql_exception().is_some() || matches!(update_error, RdbcError::DriverError(_)),
        "executeUpdate 失败必须保留错误身份: {update_error:?}"
    );
    // 失败路径恢复：语句可关闭重试，标量函数调用仍可真实执行。
    callable.close().await.expect("语句必须关闭");

    // execute_prepared_update：DML 语句经 prepareCall 真实执行，更新计数与落库行数
    // 双路断言（H2 CALL 只产生结果集，真实更新走普通 DML prepareCall）。
    connection
        .exec(
            "CREATE TABLE t_call_exec (id INT PRIMARY KEY, name VARCHAR(32) NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut updater = connection
        .prepare_call(
            "INSERT INTO t_call_exec VALUES (1, 'via-callable')",
            StatementOptions::default(),
        )
        .await
        .expect("DML callable 必须真实创建");
    let updated = updater
        .execute_prepared_update()
        .await
        .expect("executeUpdate 必须在真实 H2 上执行");
    assert_eq!(updated, 1, "executeUpdate 必须报告真实受影响行数");
    assert_eq!(
        updater
            .get_update_count()
            .expect("getUpdateCount 必须读取真实更新计数"),
        Some(1),
        "DML callable 执行后 getUpdateCount 必须报告真实计数"
    );
    updater.close().await.expect("DML callable 必须关闭");
    let stored = connection
        .fetch("SELECT COUNT(*) FROM t_call_exec", Vec::new())
        .await
        .expect("callable 更新后必须可查询");
    assert_eq!(
        stored[0].values[0],
        Value::Int(1),
        "经 callable 的 INSERT 必须真实落库"
    );

    let mut scalar = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("标量调用必须真实创建");
    let scalar_results = register_bind_execute(&mut scalar, 4, Value::Int(-77)).await;
    // 标量调用真实发布单行结果集且无更新计数（H2 CALL 语义）。
    assert!(
        matches!(scalar_results.as_slice(), [ExecutionResult::ResultSet(_)]),
        "标量调用必须发布结果集段: {scalar_results:?}"
    );
    assert_eq!(
        scalar
            .get_update_count()
            .expect("getUpdateCount 必须读取标量调用真实状态"),
        None,
        "标量函数调用后 getUpdateCount 必须报告无更新计数"
    );
    assert_eq!(
        scalar
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("标量调用 OUT 必须真实计算"),
        77
    );
    scalar.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 registerOutParameter 描述符形态：带 scale（int,int,int 重载）与带
/// vendor type name（int,int,String 重载）的真实注册在 H2 上受理并保持 OUT 值
/// 可读；非法索引（0）在 canonical 边界拒绝。
#[tokio::test]
async fn h2_callable_register_out_parameter_descriptor_shapes() {
    let Some(options) = h2_options("h2-callable-register-shapes") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_register_shapes", options).await;

    // registerOutParameter(int,int,int)：带 scale 注册 DECIMAL 别名并真实读回。
    connection
        .exec(
            "CREATE ALIAS IF NOT EXISTS alias_dec_value AS 'BigDecimal decValue(long v) { return BigDecimal.valueOf(v, 2); }'",
            Vec::new(),
        )
        .await
        .expect("DECIMAL 源码别名必须真实创建");
    let mut callable = connection
        .prepare_call("{? = call alias_dec_value(?)}", StatementOptions::default())
        .await
        .expect("DECIMAL 别名调用必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::with_scale(3, 2),
        )
        .expect("带 scale 的 registerOutParameter 必须真实受理");
    callable
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(12345),
        })
        .expect("IN 绑定必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("带 scale 注册的真实调用必须执行");
    assert_eq!(
        callable
            .out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getObject 必须读取真实 DECIMAL OUT"),
        RdbcObject::Scalar(Value::Decimal(
            "123.45"
                .parse::<RdbcBigDecimal>()
                .expect("DECIMAL 必须可解析"),
        )),
        "BigDecimal.valueOf(12345, 2) 必须真实返回 123.45"
    );
    callable.close().await.expect("语句必须关闭");

    // registerOutParameter(int,int,String)：带 vendor type name 注册后真实执行。
    let mut named_type = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("typeName 注册调用必须真实创建");
    named_type
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::with_type_name(4, "INTEGER"),
        )
        .expect("带 typeName 的 registerOutParameter 必须真实受理");
    named_type
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(-8),
        })
        .expect("IN 绑定必须真实受理");
    named_type
        .execute_prepared()
        .await
        .expect("带 typeName 注册的真实调用必须执行");
    assert_eq!(
        named_type
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("typeName 注册后 OUT 必须真实计算"),
        8
    );
    named_type.close().await.expect("语句必须关闭");

    // 非法 OUT 索引：canonical 边界拒绝 0 索引，真实语句未受影响。
    let rejected = CallableParameter::by_index(0).expect_err("0 索引必须在 canonical 边界拒绝");
    assert!(matches!(rejected, RdbcError::InvalidArgument(_)));
    let mut invalid = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("非法索引调用必须真实创建");
    invalid
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(4),
        )
        .expect("恢复合法索引后注册必须受理");
    invalid
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(-2),
        })
        .expect("IN 绑定必须真实受理");
    invalid
        .execute_prepared()
        .await
        .expect("拒绝后语句必须保持可执行");
    assert_eq!(
        invalid
            .int_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("OUT 必须真实计算"),
        2
    );
    invalid.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 Statement 继承状态族在 callable 上：fetch direction/size、max field
/// size、poolable、close-on-completion、escape processing、cursor name、query
/// timeout 与 result set type/concurrency/holdability 真实往返；maxRows 经真实
/// H2 setLargeMaxRows 截断查询行数；warnings 真实为空且可清。
#[tokio::test]
async fn h2_callable_statement_state_round_trip_and_real_limits() {
    let Some(options) = h2_options("h2-callable-state") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_state", options).await;

    let scroll = StatementOptions::new(
        ResultSetType::ScrollInsensitive,
        ResultSetConcurrency::ReadOnly,
        ResultSetHoldability::CloseAtCommit,
    );
    let mut callable = connection
        .prepare_call("SELECT X FROM SYSTEM_RANGE(1, 40)", scroll)
        .await
        .expect("状态往返调用必须真实创建");

    // getResultSetType/getResultSetConcurrency/getResultSetHoldability：prepareCall
    // 时真实传给 H2 的 options 读回一致。
    assert_eq!(
        callable
            .result_set_type()
            .expect("getResultSetType 必须可读"),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        callable
            .result_set_concurrency()
            .expect("getResultSetConcurrency 必须可读"),
        ResultSetConcurrency::ReadOnly
    );
    assert_eq!(
        callable
            .result_set_holdability()
            .expect("getResultSetHoldability 必须可读"),
        ResultSetHoldability::CloseAtCommit
    );

    // setFetchDirection/getFetchDirection：真实语句句柄受理并读回。
    callable
        .set_fetch_direction(FetchDirection::Forward)
        .expect("setFetchDirection 必须受理");
    assert_eq!(
        callable
            .fetch_direction()
            .expect("getFetchDirection 必须读回真实方向"),
        FetchDirection::Forward
    );

    // setFetchSize/getFetchSize：真实受理并读回。
    callable.set_fetch_size(17).expect("setFetchSize 必须受理");
    assert_eq!(
        callable.fetch_size().expect("getFetchSize 必须读回真实值"),
        17
    );

    // setMaxFieldSize/getMaxFieldSize：真实受理并读回。
    callable
        .set_max_field_size(256)
        .expect("setMaxFieldSize 必须受理");
    assert_eq!(
        callable
            .max_field_size()
            .expect("getMaxFieldSize 必须读回真实值"),
        256
    );

    // setPoolable/isPoolable：真实语句句柄上受理并读回。
    callable.set_poolable(true).expect("setPoolable 必须受理");
    assert!(
        callable.is_poolable().expect("isPoolable 必须读回真实值"),
        "setPoolable(true) 后 isPoolable 必须为 true"
    );

    // closeOnCompletion/isCloseOnCompletion：真实语句句柄上受理并读回。
    callable
        .close_on_completion()
        .expect("closeOnCompletion 必须受理");
    assert!(
        callable
            .is_close_on_completion()
            .expect("isCloseOnCompletion 必须读回真实值"),
        "closeOnCompletion 后 isCloseOnCompletion 必须为 true"
    );

    // setEscapeProcessing：真实语句句柄上受理（无返回值）。
    callable
        .set_escape_processing(false)
        .expect("setEscapeProcessing 必须受理");
    callable
        .set_escape_processing(true)
        .expect("恢复 escape processing 必须受理");

    // setCursorName：真实语句句柄上受理命名游标提示。
    callable
        .set_cursor_name("h2_callable_state_cursor")
        .expect("setCursorName 必须受理");

    // setQueryTimeout/getQueryTimeout：真实值随后随执行发送到 H2。
    callable
        .set_query_timeout(15)
        .expect("setQueryTimeout 必须受理");
    assert_eq!(
        callable
            .query_timeout()
            .expect("getQueryTimeout 必须读回真实值"),
        15
    );

    // getWarnings/clearWarnings：真实执行前无警告且清理幂等。
    assert!(
        callable
            .warnings()
            .expect("getWarnings 必须真实读取")
            .is_none(),
        "未执行前真实语句不应有警告"
    );
    callable
        .clear_warnings()
        .expect("clearWarnings 必须在真实语句上幂等受理");

    // setMaxRows/maxRows：执行载荷真实携带 maxRows，H2 setLargeMaxRows 真实截断。
    callable.set_max_rows(5).expect("setMaxRows 必须受理");
    assert_eq!(callable.max_rows().expect("getMaxRows 必须读回真实值"), 5);
    let results = callable
        .execute_prepared()
        .await
        .expect("带 maxRows 的真实执行必须成功");
    let ExecutionResult::ResultSet(mut rows) = results.into_iter().next().expect("必须有结果段")
    else {
        panic!("查询型调用必须发布 ResultSet");
    };
    let mut count = 0;
    while rows.next().await.expect("真实结果集必须可导航") {
        count += 1;
    }
    rows.close().await.expect("结果集必须关闭");
    assert_eq!(count, 5, "真实 H2 maxRows 必须把 40 行截断为 5 行");

    // 失败路径：负数上限必须在 canonical 边界拒绝。
    let negative = callable
        .set_max_rows(-1)
        .expect_err("负数 maxRows 必须拒绝");
    assert!(matches!(negative, RdbcError::InvalidArgument(_)));
    let negative_timeout = callable
        .set_query_timeout(-3)
        .expect_err("负数 queryTimeout 必须拒绝");
    assert!(matches!(negative_timeout, RdbcError::InvalidArgument(_)));
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 BINARY OUT：源码别名返回 byte[]，getBytes(int) 读回真实字节。
#[tokio::test]
async fn h2_callable_bytes_out_round_trip() {
    let Some(options) = h2_options("h2-callable-bytes-out") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_bytes_out", options).await;
    connection
        .exec(
            "CREATE ALIAS IF NOT EXISTS alias_bytes_of AS 'byte[] bytesOf(String s) { return s.getBytes(java.nio.charset.StandardCharsets.UTF_8); }'",
            Vec::new(),
        )
        .await
        .expect("byte[] 源码别名必须真实创建");
    let mut callable = connection
        .prepare_call("{? = call alias_bytes_of(?)}", StatementOptions::default())
        .await
        .expect("BINARY 别名调用必须真实创建");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(-3),
        )
        .expect("VARBINARY OUT 注册必须真实受理");
    callable
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::String("h2-bytes".to_owned()),
        })
        .expect("IN 绑定必须真实受理");
    callable
        .execute_prepared()
        .await
        .expect("BINARY 真实执行必须成功");
    assert_eq!(
        callable
            .bytes_out_parameter(&CallableParameter::by_index(1).unwrap())
            .expect("getBytes(int) 必须读取真实 OUT"),
        Some(b"h2-bytes".to_vec()),
        "getBytes 必须逐字节保真读回真实 BINARY OUT"
    );
    assert!(!callable.was_null().expect("wasNull 必须报告非 NULL"));
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 callable 上的 Wrapper 身份：isWrapper_for 对 CallableStatement/
/// PreparedStatement/Statement 层级返回 true、对无关接口返回 false；unwrap 返回
/// 同一对象的 canonical 视图。
#[tokio::test]
async fn h2_callable_wrapper_identity() {
    let Some(options) = h2_options("h2-callable-wrapper") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_callable_wrapper", options).await;
    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("Wrapper 探测调用必须真实创建");

    // isWrapperFor(Class)：接口层级真实判定。
    assert!(
        callable
            .is_wrapper_for(Some(TypeId::of::<dyn CallableStatement>()))
            .expect("isWrapperFor(CallableStatement) 必须真实判定"),
        "callable 必须真实实现 CallableStatement 层级"
    );
    assert!(
        callable
            .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
            .expect("isWrapperFor(Statement) 必须真实判定"),
        "callable 必须真实实现继承的 Statement 层级"
    );
    assert!(
        !callable
            .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
            .expect("isWrapperFor(ResultSet) 必须真实判定"),
        "callable 不实现 ResultSet 层级"
    );

    // unwrap(Class)：返回同一对象的 canonical 视图。
    assert!(
        callable
            .unwrap(Some(TypeId::of::<dyn CallableStatement>()))
            .is_ok(),
        "unwrap(CallableStatement) 必须成功"
    );
    let unsupported = callable
        .unwrap(Some(TypeId::of::<dyn ResultSet>()))
        .expect_err("unwrap(ResultSet) 必须报告 0A000");
    assert_eq!(
        unsupported
            .sql_exception()
            .and_then(|error| error.sql_state()),
        Some("0A000"),
        "unwrap 不支持的层级必须报告 SQLFeatureNotSupported(0A000): {unsupported:?}"
    );
    let null_target = callable.unwrap(None).expect_err("null 目标必须参数错误");
    assert!(matches!(null_target, RdbcError::InvalidArgument(_)));
    callable.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}
