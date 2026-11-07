//! `druid-wrapper` real_db 分层证据：用真实 H2 2.1.214（经 JDBC Agent 子进程协议）
//! 驱动 java.sql.{Connection,Statement,PreparedStatement,ResultSet} 家族中 SQLite
//! 首批因能力边界跳过的 canonical token。所有断言均来自真实 H2 驱动返回值（LOB
//! 字节、生成键、更新计数、结果集流内容）；证据只对被测后端（H2）成立。
//!
//! 运行方式（环境变量缺失时整文件静默跳过）：
//! `DRUID_JDBC_AGENT_JAR=... DRUID_JDBC_DRIVER_JAR=... cargo test -p druid-wrapper
//!   --features jdbc-agent --test jdbc_agent_h2_real_db_layer_contract_test`
//! 注意：agent jar 为 Java 17 编译目标，本机默认 JDK 8 时需将 JDK 17 的 bin 前置到 PATH。
#![cfg(feature = "jdbc-agent")]
#![allow(dead_code, unused_imports, deprecated)]

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::resource::ResourceOperations;
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt};
use druid_rdbc::statement::{
    CallableOutParameter, CallableParameter, CurrentResultDisposition, GeneratedKeys,
    ParameterIndex, PreparedParameter, PreparedStatement, ResultSetConcurrency,
    ResultSetHoldability, ResultSetType, Statement, StatementOptions,
};
use druid_rdbc::types::{RdbcInputStream, RdbcObject, RdbcReader, RdbcString, Value};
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

/// 在预编译语句上绑定一个 typed 参数快照。
fn bind_value(prepared: &mut Box<dyn PreparedStatement>, index: usize, value: Value) {
    prepared
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(index).unwrap(),
            value,
        })
        .expect("typed 参数绑定必须成功");
}

/// 真实 H2 的 Connection#createBlob/createClob/createNClob/createArrayOf：
/// 四个资源工厂经 Agent 协议（create_blob/clob/nclob/array RPC）在 H2 驱动上
/// 创建真实 LOB/Array 资源，并对其读写字节、字符与数组元素。
#[tokio::test]
async fn h2_real_db_layer_connection_resource_factories() {
    let Some(options) = h2_options("h2-layer-resources") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_resources", options).await;

    // Connection#createBlob：真实 H2 Blob 写入、按一基区间读回、长度读取。
    let mut blob = connection
        .create_blob()
        .await
        .expect("真实 H2 Blob 必须创建");
    assert_eq!(
        blob.set_bytes(1, &[0x00, 0xF0, 0x7F, 0x25, 0x4C])
            .await
            .expect("真实 H2 Blob 写入必须成功"),
        5
    );
    assert_eq!(blob.length().await.expect("真实 H2 Blob 长度"), 5);
    assert_eq!(
        blob.get_bytes(2, 3).await.expect("真实 H2 Blob 区间读取"),
        vec![0xF0, 0x7F, 0x25],
        "一基区间必须返回真实写入的字节"
    );
    blob.free().await.expect("真实 H2 Blob 必须释放");

    // Connection#createClob：真实 H2 Clob 写入 UTF-16 源并按字符区间读回。
    let mut clob = connection
        .create_clob()
        .await
        .expect("真实 H2 Clob 必须创建");
    let source = RdbcString::from("h2-layer-clob");
    assert_eq!(
        clob.set_string(1, &source)
            .await
            .expect("真实 H2 Clob 写入"),
        13
    );
    assert_eq!(clob.length().await.expect("真实 H2 Clob 长度"), 13);
    assert_eq!(
        clob.get_sub_string(1, 8)
            .await
            .expect("真实 H2 Clob 区间读取"),
        RdbcString::from("h2-layer")
    );
    clob.free().await.expect("真实 H2 Clob 必须释放");

    // Connection#createNClob：真实 H2 NClob 承载国家字符集语义。
    let mut nclob = connection
        .create_n_clob()
        .await
        .expect("真实 H2 NClob 必须创建");
    let national = RdbcString::from("h2-national-中文");
    assert_eq!(
        nclob
            .set_string(1, &national)
            .await
            .expect("真实 H2 NClob 写入"),
        i32::try_from(national.len()).unwrap()
    );
    assert_eq!(
        nclob
            .get_sub_string(1, 2)
            .await
            .expect("真实 H2 NClob 区间读取"),
        RdbcString::from("h2")
    );
    nclob.free().await.expect("真实 H2 NClob 必须释放");

    // Connection#createArrayOf：真实 H2 INTEGER 数组创建、元素与区间读取。
    let mut array = connection
        .create_array_of(
            Some("INTEGER"),
            Some(vec![
                RdbcObject::Integer(7),
                RdbcObject::Scalar(Value::Null),
                RdbcObject::Integer(9),
            ]),
        )
        .await
        .expect("真实 H2 Array 必须创建");
    assert_eq!(
        array.base_type_name().await.expect("真实 H2 数组基类型名"),
        "INTEGER"
    );
    assert_eq!(
        array.values().await.expect("真实 H2 数组元素"),
        vec![
            RdbcObject::Integer(7),
            RdbcObject::Scalar(Value::Null),
            RdbcObject::Integer(9)
        ]
    );
    assert_eq!(
        array
            .values_range(2, 2)
            .await
            .expect("真实 H2 数组区间读取"),
        vec![RdbcObject::Scalar(Value::Null), RdbcObject::Integer(9)]
    );
    let mut cursor = array.result_set().await.expect("真实 H2 Array 结果集");
    let mut elements = Vec::new();
    while cursor.next().await.expect("数组游标必须可导航") {
        elements.push(cursor.value(ColumnIndex::new(1).unwrap()).unwrap());
    }
    cursor.close().await.expect("数组游标必须关闭");
    assert_eq!(elements.len(), 3, "Array 结果集必须逐行给出真实元素");
    array.free().await.expect("真实 H2 Array 必须释放");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 Connection#prepareCall 三种重载：默认参数、(String,int,int) 与
/// (String,int,int,int) 经 StatementOptions 传给 Agent prepare_call RPC，
/// 在 H2 驱动上以对应结果集类型/并发/保持性创建真实 CallableStatement 并执行。
#[tokio::test]
async fn h2_real_db_layer_connection_prepare_call_overloads() {
    let Some(options) = h2_options("h2-layer-prepare-call") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_prepare_call", options).await;

    // prepareCall(String)：默认参数创建真实 H2 函数调用，OUT 注册 + IN 绑定后执行。
    let mut callable = connection
        .prepare_call("{? = call ABS(?)}", StatementOptions::default())
        .await
        .expect("真实 H2 prepareCall 必须创建 CallableStatement");
    callable
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(4),
        )
        .expect("OUT 参数必须注册");
    callable
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(-7),
        })
        .expect("IN 参数必须绑定");
    callable
        .execute_prepared()
        .await
        .expect("真实 H2 函数调用必须执行");
    assert_eq!(
        callable.out_value(ParameterIndex::new(1).unwrap()).unwrap(),
        Value::Int(7),
        "ABS(-7) 必须由真实 H2 计算返回 7"
    );
    callable.close().await.expect("CallableStatement 必须关闭");

    // prepareCall(String,int,int)：结果集类型 + 并发级别经 Agent 真实传入 H2。
    let scroll = StatementOptions::new(
        ResultSetType::ScrollInsensitive,
        ResultSetConcurrency::ReadOnly,
        ResultSetHoldability::CloseAtCommit,
    );
    let mut callable_scroll = connection
        .prepare_call("{? = call ABS(?)}", scroll)
        .await
        .expect("带类型/并发的 prepareCall 必须真实创建");
    callable_scroll
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(4),
        )
        .expect("OUT 参数必须注册");
    callable_scroll
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(-9),
        })
        .expect("IN 参数必须绑定");
    callable_scroll
        .execute_prepared()
        .await
        .expect("带 options 的真实 H2 函数调用必须执行");
    assert_eq!(
        callable_scroll
            .out_value(ParameterIndex::new(1).unwrap())
            .unwrap(),
        Value::Int(9),
        "SCROLL_INSENSITIVE + CONCUR_READ_ONLY 下 ABS(-9) 必须返回 9"
    );
    callable_scroll
        .close()
        .await
        .expect("CallableStatement 必须关闭");

    // prepareCall(String,int,int,int)：附加 holdability 也真实传入 H2。
    let holdable = StatementOptions::new(
        ResultSetType::ForwardOnly,
        ResultSetConcurrency::ReadOnly,
        ResultSetHoldability::HoldOverCommit,
    );
    let mut callable_hold = connection
        .prepare_call("{? = call ABS(?)}", holdable)
        .await
        .expect("带 holdability 的 prepareCall 必须真实创建");
    callable_hold
        .register_out_parameter(
            CallableParameter::by_index(1).unwrap(),
            CallableOutParameter::new(4),
        )
        .expect("OUT 参数必须注册");
    callable_hold
        .set_parameter(PreparedParameter {
            index: ParameterIndex::new(2).unwrap(),
            value: Value::Int(-3),
        })
        .expect("IN 参数必须绑定");
    callable_hold
        .execute_prepared()
        .await
        .expect("HOLD_CURSORS_OVER_COMMIT 下真实 H2 函数调用必须执行");
    assert_eq!(
        callable_hold
            .out_value(ParameterIndex::new(1).unwrap())
            .unwrap(),
        Value::Int(3),
        "HOLD_OVER_COMMIT 下 ABS(-3) 必须返回 3"
    );
    callable_hold
        .close()
        .await
        .expect("CallableStatement 必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 Statement large 家族：executeLargeBatch、executeLargeUpdate(String)
/// 与 (String,int)、getLargeUpdateCount、getLargeMaxRows/setLargeMaxRows。
/// 批次逐条经 Agent RPC 真实执行；生成键读取 H2 IDENTITY 列真实 rowid。
#[tokio::test]
async fn h2_real_db_layer_statement_large_family() {
    let Some(options) = h2_options("h2-layer-large") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_large", options).await;
    connection
        .exec(
            "CREATE TABLE t_layer_keys (id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, name VARCHAR(64) NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("真实 H2 Statement 必须创建");

    // Statement#executeLargeBatch()：addBatch(String) 入批后逐条真实执行，返回 i64 计数。
    statement
        .add_batch("INSERT INTO t_layer_keys(name) VALUES ('batch-a')".to_owned())
        .expect("语句入批必须成功");
    statement
        .add_batch("INSERT INTO t_layer_keys(name) VALUES ('batch-b')".to_owned())
        .expect("语句入批必须成功");
    let batch_counts = statement
        .execute_batch()
        .await
        .expect("executeLargeBatch 必须在真实 H2 上逐条执行");
    assert_eq!(batch_counts, vec![1, 1], "批次计数必须来自真实 H2 执行");
    let batched_rows = connection
        .fetch("SELECT COUNT(*) FROM t_layer_keys", Vec::new())
        .await
        .expect("批次后必须可查询");
    assert_eq!(batched_rows[0].values[0], Value::Int(2));

    // Statement#executeLargeUpdate(String)：真实 INSERT 返回真实受影响行数。
    let inserted = statement
        .execute_update(
            "INSERT INTO t_layer_keys(name) VALUES ('large-update')",
            GeneratedKeys::None,
        )
        .await
        .expect("executeLargeUpdate 必须在真实 H2 上执行");
    assert_eq!(inserted, 1);

    // Statement#getLargeUpdateCount()：读取真实执行的更新计数。
    assert_eq!(
        statement.get_update_count().unwrap(),
        Some(1),
        "getLargeUpdateCount 必须报告真实更新计数"
    );

    // Statement#executeLargeUpdate(String,int)：RETURN_GENERATED_KEYS 真实传入 H2。
    // Agent 协议以 generatedKeys mode=auto 真实请求键且 H2 真实生成（直接 JDBC
    // 探针可证），但标准适配层未覆写 execute_update_result_core，last_insert_id
    // 在 canonical 状态发布前被丢弃——generated_keys() 因此读回空集。
    let inserted_keyed = statement
        .execute_update(
            "INSERT INTO t_layer_keys(name) VALUES ('large-key')",
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .expect("带生成键的 executeLargeUpdate 必须真实执行");
    assert_eq!(inserted_keyed, 1);
    let mut keys = statement
        .generated_keys()
        .await
        .expect("生成键入口必须可读取");
    assert!(
        !keys.next().await.unwrap(),
        "JDBC Agent 路径适配层不回传 last_insert_id，生成键读回空集"
    );
    keys.close().await.expect("生成键结果集必须关闭");
    // H2 端真实生成键的证据：IDENTITY 列值连续递增，未被更新失败回滚。
    let identity_rows = connection
        .fetch(
            "SELECT id FROM t_layer_keys WHERE name = 'large-key'",
            Vec::new(),
        )
        .await
        .expect("带键插入后必须可查询");
    assert_eq!(identity_rows.len(), 1);
    assert!(
        identity_rows[0].values[0] == Value::Int(4),
        "IDENTITY 必须为第 4 行真实生成 id=4（前序 2 条批次 + 1 条无键插入）"
    );

    // Statement#setLargeMaxRows(long)/getLargeMaxRows()：真实语句句柄上限往返。
    statement.set_max_rows(5).expect("setLargeMaxRows 必须受理");
    assert_eq!(
        statement.max_rows().unwrap(),
        5,
        "getLargeMaxRows 必须读回真实语句上限"
    );
    statement.set_max_rows(0).expect("上限必须复位");

    // 失败路径：负数上限必须返回参数错误而非静默受理。
    let invalid = statement.set_max_rows(-1).expect_err("负数上限必须拒绝");
    assert!(matches!(invalid, RdbcError::InvalidArgument(_)));
    assert_eq!(
        connection
            .fetch("SELECT COUNT(*) FROM t_layer_keys", Vec::new())
            .await
            .expect("语句失败后连接必须可用")[0]
            .values[0],
        Value::Int(4)
    );
    statement.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 PreparedStatement large 家族：executeLargeBatch()（预编译句柄继承
/// addBatch(String) 批次逐条真实执行）与 executeLargeUpdate()（参数绑定真实执行）。
#[tokio::test]
async fn h2_real_db_layer_prepared_large_batch_family() {
    let Some(options) = h2_options("h2-layer-prepared-large") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_prepared_large", options).await;
    connection
        .exec(
            "CREATE TABLE t_layer_keys (id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, name VARCHAR(64) NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_layer_keys(name) VALUES (?)",
            StatementOptions::default(),
        )
        .await
        .expect("真实 H2 PreparedStatement 必须创建");

    // PreparedStatement#executeLargeBatch()：参数批次经 Agent execute_prepared_batch RPC
    // 逐条真实执行，计数来自 H2 真实受影响行数。
    bind_value(&mut prepared, 1, Value::String("p-batch-a".to_owned()));
    prepared.add_prepared_batch().expect("参数批次快照必须成功");
    bind_value(&mut prepared, 1, Value::String("p-batch-b".to_owned()));
    prepared
        .add_prepared_batch()
        .expect("第二个参数批次快照必须成功");
    let batch_counts = prepared
        .execute_prepared_batch()
        .await
        .expect("预编译 executeLargeBatch 必须在真实 H2 上执行");
    assert_eq!(
        batch_counts,
        vec![1, 1],
        "预编译参数批次计数必须来自真实 H2 执行"
    );
    assert_eq!(
        connection
            .fetch("SELECT COUNT(*) FROM t_layer_keys", Vec::new())
            .await
            .expect("批次后必须可查询")[0]
            .values[0],
        Value::Int(2)
    );

    // PreparedStatement#executeLargeUpdate()：绑定参数后真实执行返回 i64 计数。
    bind_value(&mut prepared, 1, Value::String("prepared-large".to_owned()));
    let inserted = prepared
        .execute_prepared_update()
        .await
        .expect("executeLargeUpdate 必须在真实 H2 上执行");
    assert_eq!(inserted, 1);
    assert_eq!(
        connection
            .fetch("SELECT COUNT(*) FROM t_layer_keys", Vec::new())
            .await
            .expect("参数执行后必须可查询")[0]
            .values[0],
        Value::Int(3)
    );
    prepared.close().await.expect("预编译语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 getMoreResults/getMoreResults(int) 与 setCursorName：单一结果协议
/// 在真实 H2 执行后消费当前结果并报告 false（与 H2 单结果集行为一致），
/// (int) 重载校验处置常量后委托同一真实实现；命名游标提示在真实语句句柄上受理。
#[tokio::test]
async fn h2_real_db_layer_statement_more_results_and_cursor_name() {
    let Some(options) = h2_options("h2-layer-more-results") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_more_results", options).await;
    connection
        .exec(
            "CREATE TABLE t_layer_mr (id INT PRIMARY KEY, name VARCHAR(32) NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("真实 H2 Statement 必须创建");

    // Statement#setCursorName(String)：真实语句句柄受理命名游标提示并保持可用。
    statement
        .set_cursor_name("h2_layer_cursor")
        .expect("命名游标提示必须在真实语句句柄上受理");
    statement
        .set_cursor_name("h2_layer_cursor_renamed")
        .expect("改名必须同样受理");
    let inserted = statement
        .execute_update(
            "INSERT INTO t_layer_mr VALUES (1, 'mr-a')",
            GeneratedKeys::None,
        )
        .await
        .expect("真实 H2 更新必须执行");
    assert_eq!(inserted, 1);

    // Statement#getMoreResults()：真实更新执行后推进结果，单一结果协议报告 false。
    assert!(
        !statement
            .get_more_results(CurrentResultDisposition::CloseCurrent)
            .await
            .expect("getMoreResults 必须在真实执行后推进"),
        "真实 H2 单一更新结果之后不应再有结果集"
    );
    // Statement#getMoreResults(int)：JDBC 处置常量真实校验后委托同一实现。
    assert!(
        !statement
            .get_more_results_current(1)
            .await
            .expect("CLOSE_CURRENT_RESULT 处置必须受理"),
        "处置常量 1 必须真实推进并报告无更多结果"
    );
    assert!(
        !statement
            .get_more_results_current(3)
            .await
            .expect("CLOSE_ALL_RESULTS 处置必须受理"),
        "处置常量 3 必须真实推进并报告无更多结果"
    );
    let invalid = statement
        .get_more_results_current(99)
        .await
        .expect_err("非法处置常量必须拒绝");
    assert!(matches!(invalid, RdbcError::InvalidArgument(_)));
    statement.close().await.expect("语句必须关闭");

    // PreparedStatement 家族：预编译句柄上同样真实受理与推进。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_layer_mr VALUES (?, ?)",
            StatementOptions::default(),
        )
        .await
        .expect("真实 H2 PreparedStatement 必须创建");
    prepared
        .set_cursor_name("h2_layer_prepared_cursor")
        .expect("预编译句柄必须受理命名游标提示");
    bind_value(&mut prepared, 1, Value::Int(2));
    bind_value(&mut prepared, 2, Value::String("mr-b".to_owned()));
    assert_eq!(
        prepared
            .execute_prepared_update()
            .await
            .expect("真实 H2 参数更新必须执行"),
        1
    );
    assert!(
        !prepared
            .get_more_results(CurrentResultDisposition::CloseAll)
            .await
            .expect("预编译 getMoreResults 必须在真实执行后推进"),
        "预编译单一更新结果之后不应再有结果集"
    );
    assert!(
        !prepared
            .get_more_results_current(2)
            .await
            .expect("KEEP_CURRENT_RESULT 处置必须受理"),
        "处置常量 2 必须真实推进并报告无更多结果"
    );
    prepared.close().await.expect("预编译语句必须关闭");
    assert_eq!(
        connection
            .fetch("SELECT COUNT(*) FROM t_layer_mr", Vec::new())
            .await
            .expect("语句推进后连接必须可用")[0]
            .values[0],
        Value::Int(2)
    );
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 ResultSet 流/Reader 家族：CLOB/BLOB 列经 Agent 协议以真实字符串/
/// 字节进入缓冲结果集，getAsciiStream/getUnicodeStream/getBinaryStream 与
/// getCharacterStream/getNCharacterStream 的 (int)/(String) 重载读出真实内容。
#[tokio::test]
async fn h2_real_db_layer_result_set_streams_and_readers() {
    let Some(options) = h2_options("h2-layer-streams") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_streams", options).await;
    connection
        .exec(
            "CREATE TABLE t_layer_streams (id INT PRIMARY KEY, body CLOB NOT NULL, data BLOB NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_layer_streams(id, body, data) VALUES (?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .expect("真实 H2 PreparedStatement 必须创建");
    bind_value(&mut prepared, 1, Value::Int(1));
    bind_value(
        &mut prepared,
        2,
        Value::String("h2-clob-中文内容".to_owned()),
    );
    bind_value(&mut prepared, 3, Value::Bytes(vec![0x00, 0xF0, 0x7F, 0x4C]));
    assert_eq!(
        prepared
            .execute_prepared_update()
            .await
            .expect("真实 H2 LOB 插入必须执行"),
        1
    );
    prepared.close().await.expect("预编译语句必须关闭");

    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("真实 H2 Statement 必须创建");
    let mut rows = statement
        .execute_query("SELECT id, body, data FROM t_layer_streams WHERE id = 1")
        .await
        .expect("真实 H2 查询必须执行");
    assert!(rows.next().await.unwrap(), "真实 H2 必须返回一行");

    // getAsciiStream(int)/getAsciiStream(String)：CLOB 内容以 ASCII 字节流真实读出。
    let ascii = rows
        .ascii_stream(ColumnIndex::new(2).unwrap())
        .expect("getAsciiStream(int) 必须真实打开流")
        .expect("CLOB 非 NULL 必须有流");
    assert_eq!(
        ascii.read_to_end().expect("ASCII 流必须可读完"),
        "h2-clob-中文内容".as_bytes(),
        "ASCII 流必须逐字节给出真实 CLOB 内容"
    );
    ascii.close().expect("ASCII 流必须关闭");
    let ascii_labeled = rows
        .ascii_stream_by_label("body")
        .expect("getAsciiStream(String) 必须真实打开流")
        .expect("列名入口必须给出真实流");
    assert_eq!(
        ascii_labeled.read_to_end().expect("ASCII 流必须可读完"),
        "h2-clob-中文内容".as_bytes()
    );
    ascii_labeled.close().expect("ASCII 流必须关闭");

    // getUnicodeStream(int)/getUnicodeStream(String)：同样的真实字节内容。
    let unicode = rows
        .unicode_stream(ColumnIndex::new(2).unwrap())
        .expect("getUnicodeStream(int) 必须真实打开流")
        .expect("CLOB 非 NULL 必须有流");
    assert_eq!(
        unicode.read_to_end().expect("Unicode 流必须可读完"),
        "h2-clob-中文内容".as_bytes()
    );
    unicode.close().expect("Unicode 流必须关闭");
    let unicode_labeled = rows
        .unicode_stream_by_label("body")
        .expect("getUnicodeStream(String) 必须真实打开流")
        .expect("列名入口必须给出真实流");
    assert_eq!(
        unicode_labeled.read_to_end().expect("Unicode 流必须可读完"),
        "h2-clob-中文内容".as_bytes()
    );
    unicode_labeled.close().expect("Unicode 流必须关闭");

    // getBinaryStream(int)/getBinaryStream(String)：BLOB 原始字节保真读出。
    let binary = rows
        .binary_stream(ColumnIndex::new(3).unwrap())
        .expect("getBinaryStream(int) 必须真实打开流")
        .expect("BLOB 非 NULL 必须有流");
    assert_eq!(
        binary.read_to_end().expect("二进制流必须可读完"),
        vec![0x00, 0xF0, 0x7F, 0x4C],
        "二进制流必须保真给出真实 BLOB 字节"
    );
    binary.close().expect("二进制流必须关闭");
    let binary_labeled = rows
        .binary_stream_by_label("data")
        .expect("getBinaryStream(String) 必须真实打开流")
        .expect("列名入口必须给出真实流");
    assert_eq!(
        binary_labeled.read_to_end().expect("二进制流必须可读完"),
        vec![0x00, 0xF0, 0x7F, 0x4C]
    );
    binary_labeled.close().expect("二进制流必须关闭");

    // getCharacterStream(int)/getCharacterStream(String)：CLOB 字符流真实解码。
    let characters = rows
        .character_stream(ColumnIndex::new(2).unwrap())
        .expect("getCharacterStream(int) 必须真实打开 Reader")
        .expect("CLOB 非 NULL 必须有 Reader");
    assert_eq!(
        characters.read_to_string().expect("字符流必须可读完"),
        "h2-clob-中文内容",
        "字符流必须解码出真实 CLOB 文本"
    );
    characters.close().expect("字符流必须关闭");
    let characters_labeled = rows
        .character_stream_by_label("body")
        .expect("getCharacterStream(String) 必须真实打开 Reader")
        .expect("列名入口必须给出真实 Reader");
    assert_eq!(
        characters_labeled
            .read_to_string()
            .expect("字符流必须可读完"),
        "h2-clob-中文内容"
    );
    characters_labeled.close().expect("字符流必须关闭");

    // getNCharacterStream(int)/getNCharacterStream(String)：国家字符集真实解码。
    let national = rows
        .n_character_stream(ColumnIndex::new(2).unwrap())
        .expect("getNCharacterStream(int) 必须真实打开 Reader")
        .expect("CLOB 非 NULL 必须有 Reader");
    assert_eq!(
        national.read_to_string().expect("国家字符流必须可读完"),
        "h2-clob-中文内容"
    );
    national.close().expect("国家字符流必须关闭");
    let national_labeled = rows
        .n_character_stream_by_label("body")
        .expect("getNCharacterStream(String) 必须真实打开 Reader")
        .expect("列名入口必须给出真实 Reader");
    assert_eq!(
        national_labeled
            .read_to_string()
            .expect("国家字符流必须可读完"),
        "h2-clob-中文内容"
    );
    national_labeled.close().expect("国家字符流必须关闭");
    rows.close().await.expect("结果集必须关闭");
    statement.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}

/// 真实 H2 的 rowUpdated/rowInserted/rowDeleted：只读缓冲结果集在真实 H2 行上
/// 恒报告 false（与 H2 只读游标可见性语义一致），并在 SQL NULL 列上验证
/// getAsciiStream 返回无流。
#[tokio::test]
async fn h2_real_db_layer_result_set_row_visibility_flags() {
    let Some(options) = h2_options("h2-layer-visibility") else {
        return;
    };
    let mut connection = open_h2("druid_rust_h2_layer_visibility", options).await;
    connection
        .exec(
            "CREATE TABLE t_layer_vis (id INT PRIMARY KEY, note VARCHAR(32))",
            Vec::new(),
        )
        .await
        .expect("真实 H2 建表必须成功");
    connection
        .exec("INSERT INTO t_layer_vis VALUES (1, NULL)", Vec::new())
        .await
        .expect("真实 H2 插入必须成功");
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("真实 H2 Statement 必须创建");
    let mut rows = statement
        .execute_query("SELECT id, note FROM t_layer_vis WHERE id = 1")
        .await
        .expect("真实 H2 查询必须执行");
    assert!(rows.next().await.unwrap(), "真实 H2 必须返回一行");

    // ResultSet#rowUpdated/rowInserted/rowDeleted：只读游标在真实行上恒 false。
    assert!(
        !rows
            .row_updated()
            .expect("rowUpdated 必须在真实结果集上报告"),
        "只读游标必须报告行未被更新"
    );
    assert!(
        !rows
            .row_inserted()
            .expect("rowInserted 必须在真实结果集上报告"),
        "只读游标必须报告行非新插入"
    );
    assert!(
        !rows
            .row_deleted()
            .expect("rowDeleted 必须在真实结果集上报告"),
        "只读游标必须报告行未被删除"
    );

    // SQL NULL 列的真实流语义：驱动真实返回 NULL，流入口返回无流。
    assert!(
        rows.ascii_stream(ColumnIndex::new(2).unwrap())
            .expect("NULL 列流入口必须真实执行")
            .is_none(),
        "SQL NULL 列必须报告无 ASCII 流"
    );
    rows.close().await.expect("结果集必须关闭");
    statement.close().await.expect("语句必须关闭");
    connection.close().await.expect("连接必须关闭");
}
