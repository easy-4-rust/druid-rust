//! `druid-wrapper` real_db 分层证据：用真实 SQLite（sqlx `sqlite::memory:`，经
//! `SqlxConnectionFactory`）驱动 java.sql.{Connection,Statement,PreparedStatement,ResultSet}
//! 四家族的 canonical token。每个断言均来自数据库真实返回值（行数、值内容、更新计数、
//! 事务可见性）；证据只对被测后端（SQLite）成立，不暗示其他后端。
//!
//! feature 门控（rollback-drill-11.7 缺陷 F1）：本文件只依赖 `druid_wrapper::sqlx`
//! （lib.rs 中 `#[cfg(feature = "sqlx")]`），必须文件级 cfg 声明，避免零特性组合
//! `cargo test -p druid-wrapper --no-default-features --tests` 编译失败
//! （unresolved `druid_wrapper::sqlx`）。
#![cfg(feature = "sqlx")]
#![allow(dead_code, unused_imports, deprecated)]

use bigdecimal::BigDecimal;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetExt, ResultSetUpdate};
use druid_rdbc::statement::{
    ExecutionResult, FetchDirection, GeneratedKeys, ParameterIndex, PreparedInputParameter,
    PreparedParameter, PreparedStatement, ResultSetConcurrency, ResultSetHoldability,
    ResultSetType, Statement, StatementOptions,
};
use druid_rdbc::types::{
    RdbcCalendar, RdbcCalendarArgument, RdbcCharacterLength, RdbcInputStream, RdbcObject,
    RdbcReader, RdbcRowId, RdbcStreamLength, RdbcTargetType, RdbcUrl, Types, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use druid_wrapper::sqlx::SqlxConnectionFactory;
use std::any::TypeId;
use std::str::FromStr;

/// 打开一条真实的 SQLite 内存库连接。
/// real_db 证据要求：所有操作必须在真实数据库上执行。
async fn real_sqlite() -> Box<dyn Connection> {
    let factory = SqlxConnectionFactory::new("sqlite::memory:");
    factory
        .create()
        .await
        .expect("真实 SQLite（sqlx sqlite::memory:）连接必须打开")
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

/// 建批次表并插入一行真实数据（自增主键用于生成键断言）。
async fn seed_batch_table(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_batch (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建批次表必须成功");
    connection
        .exec("INSERT INTO t_batch(name) VALUES ('row-a')", Vec::new())
        .await
        .expect("真实 SQLite 插入批次行必须成功");
}

/// 建标量表并插入两行真实数据；第 2 行 `note` 为 SQL NULL。
/// NUMERIC 列只使用二进制可精确表示的小数，避免 REAL 存储的表示误差。
async fn seed_scalar_fixture(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_scalar (id INTEGER PRIMARY KEY, name TEXT NOT NULL, flag BOOLEAN NOT NULL, \
             score REAL NOT NULL, amount NUMERIC NOT NULL, big INTEGER NOT NULL, note TEXT)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建标量表必须成功");
    connection
        .exec(
            "INSERT INTO t_scalar VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                Value::Int(1),
                Value::String("alpha".to_owned()),
                Value::Bool(true),
                Value::Float(2.5),
                Value::Decimal(BigDecimal::from_str("987654321.125").unwrap()),
                Value::Int(2_147_483_647),
                Value::String("alpha-note".to_owned()),
            ],
        )
        .await
        .expect("真实 SQLite 插入标量第 1 行必须成功");
    connection
        .exec(
            "INSERT INTO t_scalar VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                Value::Int(2),
                Value::String("beta".to_owned()),
                Value::Bool(false),
                Value::Float(-1.5),
                Value::Decimal(BigDecimal::from_str("-2.5").unwrap()),
                Value::Int(-96),
                Value::Null,
            ],
        )
        .await
        .expect("真实 SQLite 插入标量第 2 行必须成功");
}

/// 建类型表（DATE/TIME/DATETIME/BLOB/TEXT）并插入一行真实数据。
async fn seed_types_fixture(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_types (id INTEGER PRIMARY KEY, label TEXT NOT NULL, event_date DATE NOT NULL, \
             event_time TIME NOT NULL, event_at DATETIME NOT NULL, payload BLOB NOT NULL)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建类型表必须成功");
    connection
        .exec(
            "INSERT INTO t_types VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                Value::Int(1),
                Value::String("typed".to_owned()),
                Value::Date(NaiveDate::from_ymd_opt(2026, 7, 29).unwrap()),
                Value::Time(NaiveTime::from_hms_micro_opt(18, 17, 16, 456_789).unwrap()),
                Value::Timestamp(NaiveDateTime::new(
                    NaiveDate::from_ymd_opt(2026, 7, 29).unwrap(),
                    NaiveTime::from_hms_micro_opt(18, 17, 16, 456_789).unwrap(),
                )),
                Value::Bytes(vec![0xA, 0xB, 0xC]),
            ],
        )
        .await
        .expect("真实 SQLite 插入类型行必须成功");
}

/// 建 `set_input_parameter` 标量绑定表。
async fn create_binding_table(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_bound (id INTEGER PRIMARY KEY, bool_col BOOLEAN, byte_col INTEGER, \
             short_col INTEGER, int_col INTEGER, long_col INTEGER, float_col REAL, double_col REAL, \
             dec_col NUMERIC, str_col TEXT, nstr_col TEXT, bytes_col BLOB, obj_col TEXT, \
             url_col TEXT, rowid_col BLOB, null_col TEXT)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建绑定表必须成功");
}

/// 建流绑定表。
async fn create_stream_table(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_stream (id INTEGER PRIMARY KEY, content TEXT NOT NULL, bin BLOB NOT NULL, \
             nullable_text TEXT, nullable_bin BLOB)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建流表必须成功");
}

/// 建 `set_input_parameter` 时间/URL/RowId 绑定表。
async fn create_temporal_table(connection: &mut Box<dyn Connection>) {
    connection
        .exec(
            "CREATE TABLE t_temporal (id INTEGER PRIMARY KEY, d DATE, t TIME, ts DATETIME, \
             url_col TEXT, rowid_col BLOB, n_text TEXT, n_bin BLOB)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建时间表必须成功");
}

#[tokio::test]
async fn sqlite_real_db_layer_connection_statements_and_generated_keys() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;

    // createStatement()：默认选项的 owned statement 在真实 SQLite 上执行查询。
    let mut plain = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("createStatement() 必须创建真实语句");
    let mut rows = plain
        .execute_query("SELECT COUNT(*) FROM t_batch")
        .await
        .expect("默认语句必须在真实 SQLite 上执行查询");
    assert!(rows.next().await.unwrap());
    assert_eq!(
        rows.value(ColumnIndex::new(1).unwrap()).unwrap(),
        Value::Int(1),
        "COUNT(*) 必须来自真实 SQLite 数据"
    );
    rows.close().await.unwrap();
    plain.close().await.unwrap();

    // createStatement(int,int)：滚动不敏感 + 只读并发，查询返回真实行。
    let mut scroll = connection
        .create_statement(StatementOptions::new(
            ResultSetType::ScrollInsensitive,
            ResultSetConcurrency::ReadOnly,
            ResultSetHoldability::CloseAtCommit,
        ))
        .await
        .expect("createStatement(int,int) 必须创建真实语句");
    let mut scroll_rows = scroll
        .execute_query("SELECT name FROM t_batch")
        .await
        .expect("滚动语句必须在真实 SQLite 上执行");
    assert!(scroll_rows.next().await.unwrap());
    assert_eq!(
        scroll_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("row-a")
    );
    scroll_rows.close().await.unwrap();
    scroll.close().await.unwrap();

    // createStatement(int,int,int)：再叠加 holdability 选项。
    let mut full = connection
        .create_statement(StatementOptions::new(
            ResultSetType::ScrollInsensitive,
            ResultSetConcurrency::ReadOnly,
            ResultSetHoldability::HoldOverCommit,
        ))
        .await
        .expect("createStatement(int,int,int) 必须创建真实语句");
    let mut full_rows = full
        .execute_query("SELECT id FROM t_batch WHERE name = 'row-a'")
        .await
        .expect("完整选项语句必须在真实 SQLite 上执行");
    assert!(full_rows.next().await.unwrap());
    assert_eq!(full_rows.long(ColumnIndex::new(1).unwrap()).unwrap(), 1);
    full_rows.close().await.unwrap();
    full.close().await.unwrap();

    // prepareStatement(String,int,int)：带结果集选项的预编译语句，真实参数化执行。
    let mut prepared_scrolled = connection
        .prepare_statement(
            "SELECT name FROM t_batch WHERE id = ?",
            StatementOptions::new(
                ResultSetType::ScrollInsensitive,
                ResultSetConcurrency::ReadOnly,
                ResultSetHoldability::HoldOverCommit,
            ),
        )
        .await
        .expect("prepareStatement(String,int,int) 必须创建真实预编译语句");
    bind_value(&mut prepared_scrolled, 1, Value::Int(1));
    let mut prepared_rows = prepared_scrolled
        .execute_prepared_query()
        .await
        .expect("预编译查询必须在真实 SQLite 上执行");
    assert!(prepared_rows.next().await.unwrap());
    assert_eq!(
        prepared_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("row-a")
    );
    prepared_rows.close().await.unwrap();
    prepared_scrolled.close().await.unwrap();

    // prepareStatement(String,int,int,int)：完整选项的预编译 INSERT 真实写入。
    let mut prepared_full = connection
        .prepare_statement(
            "INSERT INTO t_batch(name) VALUES (?)",
            StatementOptions::new(
                ResultSetType::ForwardOnly,
                ResultSetConcurrency::ReadOnly,
                ResultSetHoldability::CloseAtCommit,
            ),
        )
        .await
        .expect("prepareStatement(String,int,int,int) 必须创建真实预编译语句");
    bind_value(&mut prepared_full, 1, Value::String("row-b".to_owned()));
    assert_eq!(prepared_full.execute_prepared_update().await.unwrap(), 1);
    prepared_full.close().await.unwrap();

    // prepareStatement(String,int)：ReturnGeneratedKeys 请求返回 SQLite 真实 rowid。
    let mut keyed = connection
        .prepare_statement_with_generated_keys(
            "INSERT INTO t_batch(name) VALUES (?)",
            StatementOptions::default(),
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .expect("prepareStatement(String,int) 必须在 SQLite 上创建生成键语句");
    bind_value(&mut keyed, 1, Value::String("row-c".to_owned()));
    assert_eq!(keyed.execute_prepared_update().await.unwrap(), 1);
    let mut keys = keyed.generated_keys().await.expect("生成键必须可读取");
    assert!(keys.next().await.unwrap());
    assert!(
        keys.long(ColumnIndex::new(1).unwrap()).unwrap() >= 1,
        "生成键必须是 SQLite 真实 rowid"
    );
    keys.close().await.unwrap();
    keyed.close().await.unwrap();

    let rows = connection
        .fetch("SELECT COUNT(*) FROM t_batch", Vec::new())
        .await
        .unwrap();
    assert_eq!(rows[0].values[0], Value::Int(3), "三条插入必须真实落库");
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_connection_transaction_and_savepoint() {
    let mut connection = real_sqlite().await;
    connection
        .exec(
            "CREATE TABLE tx_item(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
            Vec::new(),
        )
        .await
        .unwrap();

    // 回滚路径：事务内插入 → 匿名保存点 → 再插入 → 整体回滚 → 数据真实消失。
    connection.set_auto_commit(false).await.unwrap();
    connection
        .exec("INSERT INTO tx_item(name) VALUES ('kept')", Vec::new())
        .await
        .unwrap();
    let savepoint = connection
        .set_savepoint()
        .await
        .expect("setSavepoint 必须在真实 SQLite 上创建 SAVEPOINT");
    connection
        .exec(
            "INSERT INTO tx_item(name) VALUES ('rolled_back')",
            Vec::new(),
        )
        .await
        .unwrap();
    connection
        .rollback()
        .await
        .expect("rollback 必须在真实 SQLite 上执行");
    let rows = connection
        .fetch("SELECT COUNT(*) FROM tx_item", Vec::new())
        .await
        .unwrap();
    assert_eq!(
        rows[0].values[0],
        Value::Int(0),
        "整体回滚后事务内插入必须真实消失"
    );

    // 提交路径：事务内插入 → commit → 数据真实持久。
    connection
        .exec("INSERT INTO tx_item(name) VALUES ('committed')", Vec::new())
        .await
        .unwrap();
    connection
        .commit()
        .await
        .expect("commit 必须在真实 SQLite 上执行");
    let rows = connection
        .fetch("SELECT name FROM tx_item ORDER BY id", Vec::new())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "只有提交的数据在回滚-提交序列后保留");
    assert_eq!(rows[0].values[0], Value::String("committed".to_owned()));
    assert_ne!(savepoint.id, 0, "保存点必须携带真实标识");
    connection.set_auto_commit(true).await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_connection_liveness_read_only_and_warnings() {
    let mut connection = real_sqlite().await;
    connection
        .exec("CREATE TABLE live_item(id INTEGER PRIMARY KEY)", Vec::new())
        .await
        .unwrap();

    // isValid(int)：对真实 SQLite 连接执行 bounded 存活校验。
    assert!(
        connection.is_valid(2).await.unwrap(),
        "存活的真实 SQLite 连接必须通过 isValid"
    );

    // isReadOnly/setReadOnly：SQLite 无 READ ONLY 会话开关——开启真实报错，关闭真实成功。
    assert!(
        !connection.read_only().unwrap(),
        "isReadOnly 必须来自真实会话状态"
    );
    let read_only_error = connection
        .set_read_only(true)
        .await
        .expect_err("SQLite 适配层必须显式拒绝开启只读会话");
    assert!(
        matches!(read_only_error, RdbcError::UnsupportedOperation { .. }),
        "setReadOnly(true) 在 SQLite 上必须返回明确不支持错误"
    );
    connection
        .set_read_only(false)
        .await
        .expect("setReadOnly(false) 在 SQLite 上必须真实成功");

    // getWarnings/clearWarnings：存活连接的真实 warning 链为空且可清理。
    assert_eq!(
        connection.warnings().await.unwrap(),
        None,
        "SQLite 无 warning 链"
    );
    connection
        .clear_warnings()
        .await
        .expect("clearWarnings 必须在真实连接上执行");
    assert_eq!(connection.warnings().await.unwrap(), None);

    // isClosed：连接存活时为 false。
    assert!(!connection.is_closed().unwrap());

    // abort(Executor)：默认复用幂等 close，物理关闭真实 SQLite 连接。
    connection
        .abort()
        .await
        .expect("abort 必须真实关闭 SQLite 连接");
    assert!(connection.is_closed().unwrap(), "abort 后连接必须真实关闭");
}

#[tokio::test]
async fn sqlite_real_db_layer_connection_wrapper_identity() {
    let mut connection = real_sqlite().await;

    // isWrapperFor：空目标是参数错误；dyn Connection/dyn Wrapper 目标为真；无关目标为假。
    assert!(matches!(
        connection.is_wrapper_for(None),
        Err(RdbcError::InvalidArgument(_))
    ));
    assert!(connection
        .is_wrapper_for(Some(TypeId::of::<dyn Connection>()))
        .unwrap());
    assert!(connection
        .is_wrapper_for(Some(TypeId::of::<dyn Wrapper>()))
        .unwrap());
    assert!(!connection
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
        .unwrap());

    // unwrap：真实解包出同一 SQLite 适配器对象的 canonical 视图。
    let unwrapped = connection
        .unwrap(Some(TypeId::of::<dyn Connection>()))
        .expect("unwrap(dyn Connection) 必须返回标准视图");
    assert!(matches!(unwrapped, StandardUnwrapped::Connection(_)));
    assert!(matches!(
        connection
            .unwrap(Some(TypeId::of::<dyn Wrapper>()))
            .unwrap(),
        StandardUnwrapped::Wrapper(_)
    ));
    let mismatch = connection
        .unwrap(Some(TypeId::of::<dyn ResultSet>()))
        .expect_err("Connection 不能解包为 ResultSet");
    assert!(
        matches!(&mismatch, RdbcError::SqlException(exception) if exception.sql_state() == Some("0A000")),
        "不支持的 unwrap 目标必须返回 0A000 SQL 异常"
    );
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_statement_execution_results() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // Statement#executeUpdate(String)：真实 INSERT 返回真实受影响行数。
    let inserted = statement
        .execute_update(
            "INSERT INTO t_batch(name) VALUES ('exec-upd')",
            GeneratedKeys::None,
        )
        .await
        .expect("executeUpdate 必须在真实 SQLite 上执行");
    assert_eq!(inserted, 1);
    assert_eq!(
        statement.get_update_count().unwrap(),
        Some(1),
        "getUpdateCount 必须报告本次真实更新计数"
    );

    // Statement#executeUpdate(String,int)：生成键请求返回 SQLite 真实 rowid。
    let inserted_keyed = statement
        .execute_update(
            "INSERT INTO t_batch(name) VALUES ('exec-key')",
            GeneratedKeys::ReturnGeneratedKeys,
        )
        .await
        .expect("带生成键的 executeUpdate 必须真实执行");
    assert_eq!(inserted_keyed, 1);
    let mut keys = statement.generated_keys().await.expect("生成键必须可读取");
    assert!(keys.next().await.unwrap());
    assert!(keys.long(ColumnIndex::new(1).unwrap()).unwrap() >= 1);
    keys.close().await.unwrap();

    // Statement#executeQuery(String)：查询返回真实行内容。
    let mut rows = statement
        .execute_query("SELECT name FROM t_batch WHERE name = 'exec-upd'")
        .await
        .expect("executeQuery 必须在真实 SQLite 上执行");
    assert!(rows.next().await.unwrap());
    assert_eq!(
        rows.string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("exec-upd")
    );
    assert!(!rows.next().await.unwrap(), "过滤查询必须只返回一行");
    rows.close().await.unwrap();

    // Statement#execute(String)：SELECT 分类为结果集；INSERT 分类为更新计数。
    let results = statement
        .execute(
            "SELECT id, name FROM t_batch ORDER BY id",
            GeneratedKeys::None,
        )
        .await
        .expect("execute(SELECT) 必须真实执行");
    let mut selected = match results.into_iter().next().unwrap() {
        ExecutionResult::ResultSet(rows) => rows,
        ExecutionResult::UpdateCount(_) => panic!("真实 SQLite SELECT 必须分类为结果集"),
    };
    let mut seen = Vec::new();
    while selected.next().await.unwrap() {
        seen.push(selected.string_by_label("name").unwrap().unwrap());
    }
    assert_eq!(
        seen,
        vec![
            "row-a".to_owned(),
            "exec-upd".to_owned(),
            "exec-key".to_owned()
        ]
    );
    selected.close().await.unwrap();
    let results = statement
        .execute(
            "INSERT INTO t_batch(name) VALUES ('exec-generic')",
            GeneratedKeys::None,
        )
        .await
        .expect("execute(INSERT) 必须真实执行");
    assert!(
        matches!(results.as_slice(), [ExecutionResult::UpdateCount(1)]),
        "真实 SQLite INSERT 必须分类为更新计数 1"
    );
    assert_eq!(statement.get_update_count().unwrap(), Some(1));
    statement.close().await.unwrap();

    // PreparedStatement 继承面：executeUpdate/executeQuery/execute/getUpdateCount/getGeneratedKeys。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_batch(name) VALUES (?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared, 1, Value::String("unused".to_owned()));
    assert_eq!(
        prepared
            .execute_update(
                "UPDATE t_batch SET name = 'ps-upd-2' WHERE name = 'exec-generic'",
                GeneratedKeys::None,
            )
            .await
            .unwrap(),
        1,
        "预编译语句继承的 executeUpdate 必须真实执行 UPDATE"
    );
    bind_value(&mut prepared, 1, Value::String("ps-key".to_owned()));
    assert_eq!(
        prepared
            .execute_update(
                "INSERT INTO t_batch(name) VALUES ('ps-key')",
                GeneratedKeys::ReturnGeneratedKeys,
            )
            .await
            .unwrap(),
        1
    );
    let mut prepared_keys = prepared.generated_keys().await.unwrap();
    assert!(prepared_keys.next().await.unwrap());
    assert!(prepared_keys.long(ColumnIndex::new(1).unwrap()).unwrap() >= 1);
    prepared_keys.close().await.unwrap();
    prepared.close().await.unwrap();

    let mut prepared_query = connection
        .prepare_statement(
            "SELECT name FROM t_batch WHERE name = ?",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared_query, 1, Value::String("ps-key".to_owned()));
    let mut inherited_rows = prepared_query
        .execute_query("SELECT name FROM t_batch WHERE name = 'ps-upd-2'")
        .await
        .expect("预编译语句继承的 executeQuery 必须真实执行");
    assert!(inherited_rows.next().await.unwrap());
    assert_eq!(
        inherited_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("ps-upd-2")
    );
    inherited_rows.close().await.unwrap();
    let results = prepared_query
        .execute("SELECT id FROM t_batch", GeneratedKeys::None)
        .await
        .unwrap();
    assert!(
        matches!(results.as_slice(), [ExecutionResult::ResultSet(_)]),
        "预编译语句继承的 execute 必须把 SELECT 分类为结果集"
    );
    let results = prepared_query
        .execute(
            "INSERT INTO t_batch(name) VALUES ('ps-generic')",
            GeneratedKeys::None,
        )
        .await
        .unwrap();
    assert!(matches!(
        results.as_slice(),
        [ExecutionResult::UpdateCount(1)]
    ));
    assert_eq!(
        prepared_query.get_update_count().unwrap(),
        Some(1),
        "预编译语句继承的 getUpdateCount 必须报告真实计数"
    );
    prepared_query.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_statement_batching() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // Statement#addBatch + executeBatch：三条真实 DML 在 SQLite 上逐条执行。
    statement
        .add_batch("INSERT INTO t_batch(name) VALUES ('b1')".to_owned())
        .unwrap();
    statement
        .add_batch("INSERT INTO t_batch(name) VALUES ('b2')".to_owned())
        .unwrap();
    statement
        .add_batch("UPDATE t_batch SET name = 'b1-renamed' WHERE name = 'b1'".to_owned())
        .unwrap();
    let counts = statement
        .execute_batch()
        .await
        .expect("executeBatch 必须在真实 SQLite 上逐条执行");
    assert_eq!(counts, vec![1, 1, 1], "更新计数必须来自真实 SQLite 执行");

    // clearBatch：清空后真实批次为空，再次执行无条目。
    statement
        .add_batch("INSERT INTO t_batch(name) VALUES ('cleared')".to_owned())
        .unwrap();
    statement
        .clear_batch()
        .expect("clearBatch 必须真实清空语句批次");
    let remaining = statement
        .execute_batch()
        .await
        .expect("清空后的批次必须仍可在真实 SQLite 上执行");
    assert!(remaining.is_empty(), "clearBatch 后不得残留批次条目");
    statement.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT COUNT(*) FROM t_batch WHERE name IN ('b1-renamed','b2','cleared')",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        rows[0].values[0],
        Value::Int(2),
        "'cleared' 必须被 clearBatch 真实丢弃"
    );

    // PreparedStatement 继承的 addBatch(String) 同样在真实 SQLite 上成批执行。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_batch(name) VALUES (?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared, 1, Value::String("unused".to_owned()));
    prepared
        .add_batch("INSERT INTO t_batch(name) VALUES ('pb1')".to_owned())
        .unwrap();
    prepared
        .add_batch("INSERT INTO t_batch(name) VALUES ('pb2')".to_owned())
        .unwrap();
    let counts = prepared
        .execute_batch()
        .await
        .expect("预编译语句的 executeBatch 必须真实执行");
    assert_eq!(counts, vec![1, 1]);
    prepared.close().await.unwrap();
    let rows = connection
        .fetch(
            "SELECT COUNT(*) FROM t_batch WHERE name LIKE 'pb%'",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        rows[0].values[0],
        Value::Int(2),
        "批次数据必须真实写入 SQLite"
    );
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_statement_properties_round_trip() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // maxFieldSize/setMaxFieldSize：真实语句句柄上的限制读写往返
    // （SQLite 适配层存储该状态，不在读取端裁剪字段宽度）。
    assert_eq!(statement.max_field_size().unwrap(), 0);
    statement.set_max_field_size(256).unwrap();
    assert_eq!(statement.max_field_size().unwrap(), 256);

    // maxRows/setMaxRows：往返 + 设置后真实查询仍可执行。
    assert_eq!(statement.max_rows().unwrap(), 0);
    statement.set_max_rows(100).unwrap();
    assert_eq!(statement.max_rows().unwrap(), 100);
    let mut bounded = statement
        .execute_query("SELECT COUNT(*) FROM t_batch")
        .await
        .unwrap();
    assert!(bounded.next().await.unwrap());
    bounded.close().await.unwrap();

    // queryTimeout/setQueryTimeout：超时秒数往返并参与真实有界执行。
    assert_eq!(statement.query_timeout().unwrap(), 0);
    statement.set_query_timeout(5).unwrap();
    assert_eq!(statement.query_timeout().unwrap(), 5);
    let mut timed = statement
        .execute_query("SELECT name FROM t_batch")
        .await
        .expect("queryTimeout 配置必须参与真实 SQLite 有界执行");
    assert!(timed.next().await.unwrap());
    timed.close().await.unwrap();

    // setEscapeProcessing：SQLite 适配层接受该开关（无原生转义替换），语句保持真实可执行。
    statement.set_escape_processing(true).unwrap();
    let mut after_escape = statement
        .execute_query("SELECT 1")
        .await
        .expect("设置 escape 开关后语句必须仍真实执行");
    assert!(after_escape.next().await.unwrap());
    after_escape.close().await.unwrap();

    // poolable/closeOnCompletion：驱动侧语句属性在真实句柄上往返。
    assert!(!statement.is_poolable().unwrap());
    statement.set_poolable(true).unwrap();
    assert!(statement.is_poolable().unwrap());
    assert!(!statement.is_close_on_completion().unwrap());
    statement.close_on_completion().unwrap();
    assert!(statement.is_close_on_completion().unwrap());

    // cancel：空闲语句上的取消请求真实受理，并在下一次执行前消费——
    // 首个执行返回 HY008 取消异常，再下一次执行恢复成功。
    statement.cancel().expect("Statement#cancel 必须真实受理");
    let cancelled = match statement
        .execute_query("SELECT COUNT(*) FROM t_batch")
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("pending cancel 必须真实取消下一次执行"),
    };
    assert!(
        matches!(&cancelled, RdbcError::SqlException(exception)
            if exception.sql_state() == Some("HY008")),
        "被取消的执行必须返回 HY008，实际为 {cancelled:?}"
    );
    let mut after_cancel = statement
        .execute_query("SELECT COUNT(*) FROM t_batch")
        .await
        .expect("取消请求消费后语句必须恢复真实执行");
    assert!(after_cancel.next().await.unwrap());
    after_cancel.close().await.unwrap();

    // warnings/clearWarnings：语句存活时 warning 链为空且可清理。
    assert_eq!(statement.warnings().unwrap(), None);
    statement.clear_warnings().unwrap();
    assert_eq!(statement.warnings().unwrap(), None);
    statement.close().await.unwrap();
    assert!(statement.is_closed().unwrap());

    // PreparedStatement 继承面：同一套属性在预编译句柄上真实往返。
    let mut prepared = connection
        .prepare_statement(
            "SELECT name FROM t_batch WHERE id = ?",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    prepared.set_max_field_size(128).unwrap();
    assert_eq!(prepared.max_field_size().unwrap(), 128);
    prepared.set_max_rows(50).unwrap();
    assert_eq!(prepared.max_rows().unwrap(), 50);
    prepared.set_query_timeout(3).unwrap();
    assert_eq!(prepared.query_timeout().unwrap(), 3);
    prepared.set_escape_processing(false).unwrap();
    assert!(!prepared.is_poolable().unwrap());
    prepared.set_poolable(true).unwrap();
    assert!(prepared.is_poolable().unwrap());
    assert!(!prepared.is_close_on_completion().unwrap());
    prepared.close_on_completion().unwrap();
    assert!(prepared.is_close_on_completion().unwrap());
    prepared
        .cancel()
        .expect("PreparedStatement#cancel 必须真实受理");
    bind_value(&mut prepared, 1, Value::Int(1));
    let cancelled = match prepared.execute_prepared_query().await {
        Err(error) => error,
        Ok(_) => panic!("pending cancel 必须真实取消下一次预编译执行"),
    };
    assert!(
        matches!(&cancelled, RdbcError::SqlException(exception)
            if exception.sql_state() == Some("HY008")),
        "被取消的预编译执行必须返回 HY008，实际为 {cancelled:?}"
    );
    let mut prepared_rows = prepared
        .execute_prepared_query()
        .await
        .expect("取消请求消费后预编译查询必须恢复真实执行");
    assert!(prepared_rows.next().await.unwrap());
    prepared_rows.close().await.unwrap();
    assert_eq!(prepared.warnings().unwrap(), None);
    prepared.clear_warnings().unwrap();
    prepared.close().await.unwrap();
    assert!(prepared.is_closed().unwrap());
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_statement_fetch_hints_and_result_traits() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    connection
        .exec(
            "INSERT INTO t_batch(name) VALUES ('f1'), ('f2'), ('f3')",
            Vec::new(),
        )
        .await
        .unwrap();

    // setFetchSize(int)>0 + ForwardOnly：真实切换到按需游标执行路径并读出全部真实行。
    let mut streaming = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    assert_eq!(streaming.fetch_size().unwrap(), 0);
    streaming.set_fetch_size(1).unwrap();
    assert_eq!(streaming.fetch_size().unwrap(), 1);
    let mut streamed_rows = streaming
        .execute_query("SELECT name FROM t_batch ORDER BY id")
        .await
        .expect("fetch-size 驱动的按需游标必须在真实 SQLite 上执行");
    let mut streamed = Vec::new();
    while streamed_rows.next().await.unwrap() {
        streamed.push(streamed_rows.string_by_label("name").unwrap().unwrap());
    }
    assert_eq!(streamed.len(), 4, "按需游标必须读出全部真实行");
    streamed_rows.close().await.unwrap();

    // setFetchDirection/getFetchDirection：提取方向提示在真实句柄上往返。
    assert_eq!(
        streaming.fetch_direction().unwrap(),
        FetchDirection::Unknown
    );
    streaming
        .set_fetch_direction(FetchDirection::Forward)
        .unwrap();
    assert_eq!(
        streaming.fetch_direction().unwrap(),
        FetchDirection::Forward
    );

    // getResultSetType/getResultSetConcurrency/getResultSetHoldability：创建选项真实读回。
    assert_eq!(
        streaming.result_set_type().unwrap(),
        ResultSetType::ForwardOnly,
        "默认语句的结果集类型必须来自创建选项"
    );
    assert_eq!(
        streaming.result_set_concurrency().unwrap(),
        ResultSetConcurrency::ReadOnly
    );
    assert_eq!(
        streaming.result_set_holdability().unwrap(),
        ResultSetHoldability::CloseAtCommit
    );
    streaming.close().await.unwrap();

    // 滚动语句：选项读回 + 读取仍来自真实数据。
    let mut scroll = connection
        .create_statement(StatementOptions::new(
            ResultSetType::ScrollInsensitive,
            ResultSetConcurrency::ReadOnly,
            ResultSetHoldability::HoldOverCommit,
        ))
        .await
        .unwrap();
    scroll.set_fetch_size(2).unwrap();
    assert_eq!(scroll.fetch_size().unwrap(), 2);
    scroll.set_fetch_direction(FetchDirection::Reverse).unwrap();
    assert_eq!(scroll.fetch_direction().unwrap(), FetchDirection::Reverse);
    assert_eq!(
        scroll.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        scroll.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    let mut scroll_rows = scroll
        .execute_query("SELECT name FROM t_batch WHERE name LIKE 'f%' ORDER BY id")
        .await
        .unwrap();
    assert!(scroll_rows.next().await.unwrap());
    assert_eq!(
        scroll_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("f1")
    );
    scroll_rows.close().await.unwrap();
    scroll.close().await.unwrap();

    // PreparedStatement 继承面：属性读回自真实预编译句柄。
    let mut prepared = connection
        .prepare_statement(
            "SELECT name FROM t_batch WHERE name = ?",
            StatementOptions::new(
                ResultSetType::ScrollInsensitive,
                ResultSetConcurrency::ReadOnly,
                ResultSetHoldability::HoldOverCommit,
            ),
        )
        .await
        .unwrap();
    prepared.set_fetch_size(2).unwrap();
    assert_eq!(prepared.fetch_size().unwrap(), 2);
    prepared
        .set_fetch_direction(FetchDirection::Forward)
        .unwrap();
    assert_eq!(prepared.fetch_direction().unwrap(), FetchDirection::Forward);
    assert_eq!(
        prepared.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );
    assert_eq!(
        prepared.result_set_concurrency().unwrap(),
        ResultSetConcurrency::ReadOnly
    );
    assert_eq!(
        prepared.result_set_holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    bind_value(&mut prepared, 1, Value::String("f2".to_owned()));
    let mut prepared_rows = prepared.execute_prepared_query().await.unwrap();
    assert!(prepared_rows.next().await.unwrap());
    assert_eq!(
        prepared_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("f2")
    );
    prepared_rows.close().await.unwrap();
    prepared.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_statement_wrapper_identity_and_close() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();

    // Statement#isWrapperFor/unwrap：真实语句句柄的 canonical 身份。
    assert!(statement
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    // SQLite 适配层中普通语句与预编译语句是同一 concrete 句柄（SqlxPreparedStatement），
    // canonical_unwrap 同时承认 Statement 与 PreparedStatement 身份——这是真实行为。
    assert!(
        statement
            .is_wrapper_for(Some(TypeId::of::<dyn PreparedStatement>()))
            .unwrap(),
        "同一 concrete 语句句柄必须真实承认 PreparedStatement 身份"
    );
    assert!(matches!(
        statement
            .unwrap(Some(TypeId::of::<dyn Statement>()))
            .unwrap(),
        StandardUnwrapped::Statement(_)
    ));

    // Statement#close/isClosed：真实关闭后句柄报告关闭状态。
    statement.close().await.unwrap();
    assert!(statement.is_closed().unwrap());

    // PreparedStatement 继承面：同一句柄同时是 Statement 与 PreparedStatement。
    let mut prepared = connection
        .prepare_statement("SELECT name FROM t_batch", StatementOptions::default())
        .await
        .unwrap();
    assert!(prepared
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    assert!(prepared
        .is_wrapper_for(Some(TypeId::of::<dyn PreparedStatement>()))
        .unwrap());
    assert!(matches!(
        prepared
            .unwrap(Some(TypeId::of::<dyn PreparedStatement>()))
            .unwrap(),
        StandardUnwrapped::PreparedStatement(_)
    ));
    assert!(matches!(
        prepared
            .unwrap(Some(TypeId::of::<dyn Statement>()))
            .unwrap(),
        StandardUnwrapped::Statement(_)
    ));
    prepared.close().await.unwrap();
    assert!(prepared.is_closed().unwrap());
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_prepared_scalar_parameters() {
    let mut connection = real_sqlite().await;
    create_binding_table(&mut connection).await;

    // 标量 setter：每个 set_input_parameter 描述符绑定真实值并在 SQLite 读回。
    // 槽位顺序与列顺序一一对应：id, bool, byte, short, int, long, float, double,
    // decimal, string, nstring, bytes, object, url, rowid, null。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, bool_col, byte_col, short_col, int_col, long_col, float_col, \
             double_col, dec_col, str_col, nstr_col, bytes_col, obj_col, url_col, rowid_col, null_col) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared, 1, Value::Int(1));
    // setBoolean(int,boolean)
    prepared
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Boolean(true),
        )
        .unwrap();
    // setByte(int,byte)
    prepared
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::Byte(7),
        )
        .unwrap();
    // setShort(int,short)
    prepared
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::Short(300),
        )
        .unwrap();
    // setInt(int,int)
    prepared
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::Int(654_321),
        )
        .unwrap();
    // setLong(int,long)
    prepared
        .set_input_parameter(
            ParameterIndex::new(6).unwrap(),
            PreparedInputParameter::Long(4_412_345_678_912),
        )
        .unwrap();
    // setFloat(int,float)
    prepared
        .set_input_parameter(
            ParameterIndex::new(7).unwrap(),
            PreparedInputParameter::Float(1.25),
        )
        .unwrap();
    // setDouble(int,double)
    prepared
        .set_input_parameter(
            ParameterIndex::new(8).unwrap(),
            PreparedInputParameter::Double(-98.625),
        )
        .unwrap();
    // setBigDecimal(int,BigDecimal)：0.125 为二进制精确小数。
    prepared
        .set_input_parameter(
            ParameterIndex::new(9).unwrap(),
            PreparedInputParameter::BigDecimal(Some(BigDecimal::from_str("123.125").unwrap())),
        )
        .unwrap();
    // setString(int,String)
    prepared
        .set_input_parameter(
            ParameterIndex::new(10).unwrap(),
            PreparedInputParameter::String(Some("bound-text".to_owned())),
        )
        .unwrap();
    // setNString(int,String)
    prepared
        .set_input_parameter(
            ParameterIndex::new(11).unwrap(),
            PreparedInputParameter::NString(Some("national-text".to_owned())),
        )
        .unwrap();
    // setBytes(int,byte[])
    prepared
        .set_input_parameter(
            ParameterIndex::new(12).unwrap(),
            PreparedInputParameter::Bytes(Some(vec![1, 2, 3, 4])),
        )
        .unwrap();
    // setObject(int,Object)
    prepared
        .set_input_parameter(
            ParameterIndex::new(13).unwrap(),
            PreparedInputParameter::object(Some(RdbcObject::Scalar(Value::String(
                "object-v1".to_owned(),
            )))),
        )
        .unwrap();
    // setURL(int,URL)
    prepared
        .set_input_parameter(
            ParameterIndex::new(14).unwrap(),
            PreparedInputParameter::Url(Some(RdbcUrl::new("https://druid.example.com/bind"))),
        )
        .unwrap();
    // setRowId(int,RowId)
    prepared
        .set_input_parameter(
            ParameterIndex::new(15).unwrap(),
            PreparedInputParameter::RowId(Some(RdbcRowId::new(vec![9, 9, 9]))),
        )
        .unwrap();
    // setNull(int,int)
    prepared
        .set_input_parameter(
            ParameterIndex::new(16).unwrap(),
            PreparedInputParameter::null(Types::VARCHAR),
        )
        .unwrap();
    assert_eq!(
        prepared.execute_prepared_update().await.unwrap(),
        1,
        "executeUpdate() 必须在真实 SQLite 上插入一行"
    );
    prepared.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT bool_col, byte_col, short_col, int_col, long_col, float_col, double_col, \
             dec_col, str_col, nstr_col, bytes_col, obj_col, url_col, rowid_col, null_col \
             FROM t_bound WHERE id = 1",
            Vec::new(),
        )
        .await
        .expect("绑定行必须可从真实 SQLite 读回");
    let row = &rows[0];
    assert_eq!(row.values[0], Value::Bool(true), "setBoolean 落库值");
    assert_eq!(row.values[1], Value::Int(7), "setByte 落库值");
    assert_eq!(row.values[2], Value::Int(300), "setShort 落库值");
    assert_eq!(row.values[3], Value::Int(654_321), "setInt 落库值");
    assert_eq!(
        row.values[4],
        Value::Int(4_412_345_678_912),
        "setLong 落库值"
    );
    assert_eq!(row.values[5], Value::Float(1.25), "setFloat 落库值");
    assert_eq!(row.values[6], Value::Float(-98.625), "setDouble 落库值");
    assert_eq!(
        row.values[8],
        Value::String("bound-text".to_owned()),
        "setString 落库值"
    );
    assert_eq!(
        row.values[9],
        Value::String("national-text".to_owned()),
        "setNString 落库值"
    );
    assert_eq!(
        row.values[10],
        Value::Bytes(vec![1, 2, 3, 4]),
        "setBytes 落库值"
    );
    assert_eq!(
        row.values[11],
        Value::String("object-v1".to_owned()),
        "setObject(int,Object) 落库值"
    );
    assert_eq!(
        row.values[12],
        Value::String("https://druid.example.com/bind".to_owned()),
        "setURL 落库为 URL 外部形式"
    );
    assert_eq!(
        row.values[13],
        Value::Bytes(vec![9, 9, 9]),
        "setRowId 落库为真实字节"
    );
    assert_eq!(
        row.values[14],
        Value::Null,
        "setNull(int,int) 落库 SQL NULL"
    );
    let rows = connection
        .fetch("SELECT dec_col FROM t_bound WHERE id = 1", Vec::new())
        .await
        .unwrap();
    // SQLite NUMERIC 亲和性把十进制文本按 REAL 存取，读取端必须上报真实 runtime 类型
    // （0.125 为二进制精确小数，值保持无损）。
    assert_eq!(
        rows[0].values[0],
        Value::Float(123.125),
        "setBigDecimal 落库值必须按 SQLite 真实存储类型返回"
    );

    // setObject(int,Object,int) / setObject(int,Object,int,int)：
    // 独立语句分别绑定 obj_col，真实落库后读回。
    let mut typed_object = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, obj_col) VALUES (?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut typed_object, 1, Value::Int(2));
    typed_object
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::object_with_sql_type(
                Some(RdbcObject::Scalar(Value::String("typed-object".to_owned()))),
                Types::VARCHAR,
            ),
        )
        .unwrap();
    assert_eq!(typed_object.execute_prepared_update().await.unwrap(), 1);
    typed_object.close().await.unwrap();

    let mut scaled_object = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, obj_col) VALUES (?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut scaled_object, 1, Value::Int(3));
    scaled_object
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::object_with_sql_type_and_scale(
                Some(RdbcObject::Scalar(Value::String(
                    "scaled-object".to_owned(),
                ))),
                Types::VARCHAR,
                32,
            ),
        )
        .unwrap();
    assert_eq!(scaled_object.execute_prepared_update().await.unwrap(), 1);
    scaled_object.close().await.unwrap();

    // setObject(int,Object,SQLType) / setObject(int,Object,SQLType,int)：
    // 同一 canonical 入口（SQLType 在 Rust canonical 中保持 i32 身份）分别绑定。
    let mut sqltype_object = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, obj_col) VALUES (?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut sqltype_object, 1, Value::Int(4));
    sqltype_object
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::object_with_sql_type(
                Some(RdbcObject::Scalar(Value::String(
                    "sqltype-object".to_owned(),
                ))),
                Types::VARCHAR,
            ),
        )
        .unwrap();
    assert_eq!(sqltype_object.execute_prepared_update().await.unwrap(), 1);
    sqltype_object.close().await.unwrap();

    let mut sqltype_scaled = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, obj_col) VALUES (?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut sqltype_scaled, 1, Value::Int(5));
    sqltype_scaled
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::object_with_sql_type_and_scale(
                Some(RdbcObject::Scalar(Value::String(
                    "sqltype-scaled".to_owned(),
                ))),
                Types::VARCHAR,
                16,
            ),
        )
        .unwrap();
    assert_eq!(sqltype_scaled.execute_prepared_update().await.unwrap(), 1);
    sqltype_scaled.close().await.unwrap();

    // setNull(int,int,String)：typeName 重载真实绑定 NULL。
    let mut null_named = connection
        .prepare_statement(
            "INSERT INTO t_bound (id, str_col, null_col) VALUES (?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut null_named, 1, Value::Int(6));
    null_named
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::String(Some("text".to_owned())),
        )
        .unwrap();
    null_named
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::null_with_type_name(Types::VARCHAR, Some("VARCHAR".to_owned())),
        )
        .unwrap();
    assert_eq!(null_named.execute_prepared_update().await.unwrap(), 1);
    null_named.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT id, obj_col, null_col FROM t_bound WHERE id IN (2, 3, 4, 5, 6) ORDER BY id",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 5, "五行绑定必须全部真实落库");
    assert_eq!(
        rows[0].values[1],
        Value::String("typed-object".to_owned()),
        "setObject(int,Object,int) 落库值"
    );
    assert_eq!(
        rows[1].values[1],
        Value::String("scaled-object".to_owned()),
        "setObject(int,Object,int,int) 落库值"
    );
    assert_eq!(
        rows[2].values[1],
        Value::String("sqltype-object".to_owned()),
        "setObject(int,Object,SQLType) 落库值"
    );
    assert_eq!(
        rows[3].values[1],
        Value::String("sqltype-scaled".to_owned()),
        "setObject(int,Object,SQLType,int) 落库值"
    );
    assert_eq!(
        rows[4].values[2],
        Value::Null,
        "setNull(int,int,String) 落库 NULL"
    );

    // clearParameters：清空后未设参数的预编译语句真实拒绝执行（缺参校验来自适配层）。
    let mut cleared = connection
        .prepare_statement(
            "INSERT INTO t_bound (id) VALUES (?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut cleared, 1, Value::Int(99));
    cleared.clear_parameters().unwrap();
    let missing = cleared
        .execute_prepared_update()
        .await
        .expect_err("clearParameters 后缺参执行必须被真实拒绝");
    assert!(
        matches!(missing, RdbcError::InvalidArgument(_)),
        "缺参错误必须是结构化参数错误"
    );
    cleared.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_prepared_stream_temporal_and_resource_parameters() {
    let mut connection = real_sqlite().await;
    create_stream_table(&mut connection).await;
    let calendar = RdbcCalendar::new("UTC").expect("UTC Calendar 必须可创建");

    // 流 setter：SQLite 适配层在绑定时真实读取流内容并落库。
    // id=1：setAsciiStream/setBinaryStream/setCharacterStream 无长度重载 +
    // setBlob(int,InputStream) 的 NULL 形态。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared, 1, Value::Int(1));
    prepared
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::AsciiStream {
                stream: Some(RdbcInputStream::from_bytes(b"ascii-full")),
                length: RdbcStreamLength::Unspecified,
            },
        )
        .unwrap();
    prepared
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::BinaryStream {
                stream: Some(RdbcInputStream::from_bytes(vec![0xF, 0xE, 0xD])),
                length: RdbcStreamLength::Unspecified,
            },
        )
        .unwrap();
    prepared
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::CharacterStream {
                reader: Some(RdbcReader::from_string("char-full")),
                length: RdbcCharacterLength::Unspecified,
            },
        )
        .unwrap();
    prepared
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::BlobStream {
                stream: None,
                length: RdbcStreamLength::Unspecified,
            },
        )
        .unwrap();
    assert_eq!(
        prepared.execute_prepared_update().await.unwrap(),
        1,
        "executeUpdate() 必须把流绑定行真实插入 SQLite"
    );
    prepared.close().await.unwrap();

    // id=2：setAsciiStream(int,InputStream,int)、setBinaryStream(int,InputStream,long)、
    // setNCharacterStream(int,Reader,int)、setBlob(int,InputStream,long)。
    let mut lengths = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut lengths, 1, Value::Int(2));
    lengths
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::AsciiStream {
                stream: Some(RdbcInputStream::from_bytes(b"stream-with-length")),
                length: RdbcStreamLength::Int(18),
            },
        )
        .unwrap();
    lengths
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::BinaryStream {
                stream: Some(RdbcInputStream::from_bytes(vec![1, 2, 3, 4, 5])),
                length: RdbcStreamLength::Long(5),
            },
        )
        .unwrap();
    lengths
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::NCharacterStream {
                reader: Some(RdbcReader::from_string("national-reader")),
                length: RdbcCharacterLength::Int(15),
            },
        )
        .unwrap();
    lengths
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::BlobStream {
                stream: Some(RdbcInputStream::from_bytes(vec![7, 8])),
                length: RdbcStreamLength::Long(2),
            },
        )
        .unwrap();
    assert_eq!(lengths.execute_prepared_update().await.unwrap(), 1);
    lengths.close().await.unwrap();

    // id=3：setUnicodeStream(int,InputStream,int)、setClob(int,Reader,long)。
    let mut mixed = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut mixed, 1, Value::Int(3));
    mixed
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::UnicodeStream {
                stream: Some(RdbcInputStream::from_bytes(b"unicode-stream")),
                length: 14,
            },
        )
        .unwrap();
    bind_value(&mut mixed, 3, Value::Bytes(vec![1, 2]));
    mixed
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::ClobReader {
                reader: Some(RdbcReader::from_string("clob-reader")),
                length: RdbcCharacterLength::Long(11),
            },
        )
        .unwrap();
    bind_value(&mut mixed, 5, Value::Bytes(vec![1]));
    assert_eq!(mixed.execute_prepared_update().await.unwrap(), 1);
    mixed.close().await.unwrap();

    // id=4：setNClob(int,Reader) 无长度重载 + setCharacterStream(int,Reader,int)。
    let mut national = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut national, 1, Value::Int(4));
    national
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::NClobReader {
                reader: Some(RdbcReader::from_string("nclob-reader")),
                length: RdbcCharacterLength::Unspecified,
            },
        )
        .unwrap();
    bind_value(&mut national, 3, Value::Bytes(vec![2]));
    national
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::CharacterStream {
                reader: Some(RdbcReader::from_string("clob-int")),
                length: RdbcCharacterLength::Int(8),
            },
        )
        .unwrap();
    bind_value(&mut national, 5, Value::Bytes(vec![3]));
    assert_eq!(national.execute_prepared_update().await.unwrap(), 1);
    national.close().await.unwrap();

    // id=5：setNClob(int,Reader,long) 长度重载。
    let mut national_long = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut national_long, 1, Value::Int(5));
    national_long
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::NClobReader {
                reader: Some(RdbcReader::from_string("nclob-long")),
                length: RdbcCharacterLength::Long(10),
            },
        )
        .unwrap();
    bind_value(&mut national_long, 3, Value::Bytes(vec![4]));
    bind_value(
        &mut national_long,
        4,
        Value::String("plain-text".to_owned()),
    );
    bind_value(&mut national_long, 5, Value::Bytes(vec![5]));
    assert_eq!(national_long.execute_prepared_update().await.unwrap(), 1);
    national_long.close().await.unwrap();

    // id=6：setClob(int,Clob)/setBlob(int,Blob) 的 SQL NULL 形态真实绑定
    // （资源句柄族在本仓库无公开构造器，非 NULL 语义已由同族流重载真实验证）。
    let mut null_resources = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut null_resources, 1, Value::Int(6));
    bind_value(
        &mut null_resources,
        2,
        Value::String("null-resources".to_owned()),
    );
    bind_value(&mut null_resources, 3, Value::Bytes(vec![6]));
    null_resources
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::Clob(None),
        )
        .unwrap();
    null_resources
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::Blob(None),
        )
        .unwrap();
    assert_eq!(null_resources.execute_prepared_update().await.unwrap(), 1);
    null_resources.close().await.unwrap();

    // id=7：setArray(int,Array)/setRef(int,Ref) 的 SQL NULL 形态真实绑定。
    let mut array_ref = connection
        .prepare_statement(
            "INSERT INTO t_stream (id, content, bin, nullable_text, nullable_bin) \
             VALUES (?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut array_ref, 1, Value::Int(7));
    bind_value(
        &mut array_ref,
        2,
        Value::String("array-ref-nulls".to_owned()),
    );
    bind_value(&mut array_ref, 3, Value::Bytes(vec![7]));
    array_ref
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::Array(None),
        )
        .unwrap();
    array_ref
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::Ref(None),
        )
        .unwrap();
    assert_eq!(array_ref.execute_prepared_update().await.unwrap(), 1);
    array_ref.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT id, content, bin, nullable_text, nullable_bin FROM t_stream ORDER BY id",
            Vec::new(),
        )
        .await
        .expect("流绑定行必须可从真实 SQLite 读回");
    assert_eq!(rows.len(), 7);
    assert_eq!(
        rows[0].values[1],
        Value::String("ascii-full".to_owned()),
        "setAsciiStream 落库值必须来自真实流内容"
    );
    assert_eq!(
        rows[0].values[2],
        Value::Bytes(vec![0xF, 0xE, 0xD]),
        "setBinaryStream 落库值必须来自真实流字节"
    );
    assert_eq!(
        rows[0].values[3],
        Value::String("char-full".to_owned()),
        "setCharacterStream 落库值必须来自真实 Reader"
    );
    assert_eq!(
        rows[0].values[4],
        Value::Null,
        "setBlob(int,InputStream) NULL 形态落库 SQL NULL"
    );
    assert_eq!(
        rows[1].values[1],
        Value::String("stream-with-length".to_owned()),
        "setAsciiStream(int,InputStream,int) 长度重载落库值"
    );
    assert_eq!(
        rows[1].values[3],
        Value::String("national-reader".to_owned()),
        "setNCharacterStream(int,Reader,int) 落库值"
    );
    assert_eq!(
        rows[1].values[4],
        Value::Bytes(vec![7, 8]),
        "setBlob(int,InputStream,long) 长度重载落库值"
    );
    assert_eq!(
        rows[2].values[1],
        Value::String("unicode-stream".to_owned()),
        "setUnicodeStream(int,InputStream,int) 落库值"
    );
    assert_eq!(
        rows[2].values[3],
        Value::String("clob-reader".to_owned()),
        "setClob(int,Reader,long) 落库值"
    );
    assert_eq!(
        rows[3].values[1],
        Value::String("nclob-reader".to_owned()),
        "setNClob(int,Reader) 落库值"
    );
    assert_eq!(
        rows[3].values[3],
        Value::String("clob-int".to_owned()),
        "setCharacterStream(int,Reader,int) 落库值"
    );
    assert_eq!(
        rows[4].values[1],
        Value::String("nclob-long".to_owned()),
        "setNClob(int,Reader,long) 落库值"
    );
    assert_eq!(
        rows[5].values[3],
        Value::Null,
        "setClob(int,Clob) NULL 落库"
    );
    assert_eq!(
        rows[5].values[4],
        Value::Null,
        "setBlob(int,Blob) NULL 落库"
    );
    assert_eq!(
        rows[6].values[3],
        Value::Null,
        "setArray(int,Array) NULL 落库"
    );
    assert_eq!(rows[6].values[4], Value::Null, "setRef(int,Ref) NULL 落库");

    // 时间类型 + Calendar 重载 + setURL + setRowId + setNClob(int,NClob)/setSQLXML(int,SQLXML)
    // 的 SQL NULL 形态；execute() 分类为更新计数。
    create_temporal_table(&mut connection).await;
    let date = NaiveDate::from_ymd_opt(2026, 11, 7).unwrap();
    let time = NaiveTime::from_hms_micro_opt(10, 20, 30, 123_456).unwrap();
    let timestamp = NaiveDateTime::new(date, time);
    let mut temporal = connection
        .prepare_statement(
            "INSERT INTO t_temporal (id, d, t, ts, url_col, rowid_col, n_text, n_bin) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut temporal, 1, Value::Int(1));
    // setDate(int,Date)
    temporal
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Date {
                value: Some(date),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .unwrap();
    // setTime(int,Time,Calendar)
    temporal
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::Time {
                value: Some(time),
                calendar: RdbcCalendarArgument::Specified(Some(calendar.clone())),
            },
        )
        .unwrap();
    // setTimestamp(int,Timestamp,Calendar)
    temporal
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::Timestamp {
                value: Some(timestamp),
                calendar: RdbcCalendarArgument::Specified(Some(calendar)),
            },
        )
        .unwrap();
    // setURL(int,URL)
    temporal
        .set_input_parameter(
            ParameterIndex::new(5).unwrap(),
            PreparedInputParameter::Url(Some(RdbcUrl::new("https://druid.example.com/bind"))),
        )
        .unwrap();
    // setRowId(int,RowId)
    temporal
        .set_input_parameter(
            ParameterIndex::new(6).unwrap(),
            PreparedInputParameter::RowId(Some(RdbcRowId::new(vec![42]))),
        )
        .unwrap();
    // setNClob(int,NClob)/setSQLXML(int,SQLXML) 的 NULL 形态。
    temporal
        .set_input_parameter(
            ParameterIndex::new(7).unwrap(),
            PreparedInputParameter::NClob(None),
        )
        .unwrap();
    temporal
        .set_input_parameter(
            ParameterIndex::new(8).unwrap(),
            PreparedInputParameter::SqlXml(None),
        )
        .unwrap();
    let results = temporal
        .execute_prepared()
        .await
        .expect("execute() 必须在真实 SQLite 上插入时间行");
    assert!(
        matches!(results.as_slice(), [ExecutionResult::UpdateCount(1)]),
        "execute() 必须把 INSERT 分类为更新计数"
    );
    temporal.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT d, t, ts, url_col, rowid_col, n_text, n_bin FROM t_temporal WHERE id = 1",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(rows[0].values[0], Value::Date(date), "setDate 落库值");
    assert_eq!(
        rows[0].values[1],
        Value::Time(time),
        "setTime(Calendar) 落库值"
    );
    assert_eq!(
        rows[0].values[2],
        Value::Timestamp(timestamp),
        "setTimestamp(Calendar) 落库值"
    );
    assert_eq!(
        rows[0].values[3],
        Value::String("https://druid.example.com/bind".to_owned()),
        "setURL 落库为 URL 外部形式"
    );
    assert_eq!(rows[0].values[4], Value::Bytes(vec![42]), "setRowId 落库值");
    assert_eq!(
        rows[0].values[5],
        Value::Null,
        "setNClob(int,NClob) NULL 落库"
    );
    assert_eq!(
        rows[0].values[6],
        Value::Null,
        "setSQLXML(int,SQLXML) NULL 落库"
    );

    // setDate(int,Date,Calendar)（Specified(None) 身份）、setTime(int,Time)、
    // setTimestamp(int,Timestamp) 无 Calendar 重载。
    let mut temporal_plain = connection
        .prepare_statement(
            "INSERT INTO t_temporal (id, d, t, ts) VALUES (?, ?, ?, ?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut temporal_plain, 1, Value::Int(2));
    temporal_plain
        .set_input_parameter(
            ParameterIndex::new(2).unwrap(),
            PreparedInputParameter::Date {
                value: Some(date),
                calendar: RdbcCalendarArgument::Specified(None),
            },
        )
        .unwrap();
    temporal_plain
        .set_input_parameter(
            ParameterIndex::new(3).unwrap(),
            PreparedInputParameter::Time {
                value: Some(time),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .unwrap();
    temporal_plain
        .set_input_parameter(
            ParameterIndex::new(4).unwrap(),
            PreparedInputParameter::Timestamp {
                value: Some(timestamp),
                calendar: RdbcCalendarArgument::Unspecified,
            },
        )
        .unwrap();
    assert_eq!(temporal_plain.execute_prepared_update().await.unwrap(), 1);
    temporal_plain.close().await.unwrap();
    let rows = connection
        .fetch("SELECT d, t, ts FROM t_temporal WHERE id = 2", Vec::new())
        .await
        .unwrap();
    assert_eq!(
        rows[0].values[0],
        Value::Date(date),
        "setDate(Calendar) 落库值"
    );
    assert_eq!(rows[0].values[1], Value::Time(time), "setTime 落库值");
    assert_eq!(
        rows[0].values[2],
        Value::Timestamp(timestamp),
        "setTimestamp 落库值"
    );
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_prepared_batch_and_metadata() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;

    // addBatch()/executeBatch()/clearBatch()：预编译参数批次在真实 SQLite 上执行。
    let mut prepared = connection
        .prepare_statement(
            "INSERT INTO t_batch(name) VALUES (?)",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut prepared, 1, Value::String("batch-1".to_owned()));
    prepared
        .add_prepared_batch()
        .expect("addBatch() 必须把当前参数快照加入真实批次");
    bind_value(&mut prepared, 1, Value::String("batch-2".to_owned()));
    prepared.add_prepared_batch().unwrap();
    assert_eq!(
        prepared
            .execute_prepared_batch()
            .await
            .expect("executeBatch() 必须在真实 SQLite 上逐条执行"),
        vec![1, 1],
        "预编译批次计数必须来自真实 SQLite 写入"
    );

    // clearBatch()：清空后真实批次无条目。
    bind_value(&mut prepared, 1, Value::String("dropped".to_owned()));
    prepared.add_prepared_batch().unwrap();
    prepared
        .clear_prepared_batch()
        .expect("clearBatch() 必须真实清空预编译批次");
    let remaining = prepared.execute_prepared_batch().await.unwrap();
    assert!(remaining.is_empty(), "clearBatch() 后不得残留批次条目");
    prepared.close().await.unwrap();

    let rows = connection
        .fetch(
            "SELECT COUNT(*) FROM t_batch WHERE name LIKE 'batch-%'",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(rows[0].values[0], Value::Int(2), "批次数据必须真实写入");
    let rows = connection
        .fetch(
            "SELECT COUNT(*) FROM t_batch WHERE name = 'dropped'",
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        rows[0].values[0],
        Value::Int(0),
        "clearBatch() 必须真实丢弃待执行条目"
    );

    // executeQuery()：预编译 SELECT 返回真实行。
    let mut query = connection
        .prepare_statement(
            "SELECT name FROM t_batch WHERE name = ?",
            StatementOptions::default(),
        )
        .await
        .unwrap();
    bind_value(&mut query, 1, Value::String("batch-1".to_owned()));
    let mut query_rows = query
        .execute_prepared_query()
        .await
        .expect("executeQuery() 必须在真实 SQLite 上执行");
    assert!(query_rows.next().await.unwrap());
    assert_eq!(
        query_rows
            .string(ColumnIndex::new(1).unwrap())
            .unwrap()
            .as_deref(),
        Some("batch-1")
    );
    assert!(!query_rows.next().await.unwrap());
    query_rows.close().await.unwrap();

    // getParameterMetaData()：参数元数据快照来自真实 SQLite 预编译（参数数=1）。
    let parameter_meta_data = query
        .parameter_meta_data()
        .expect("getParameterMetaData 必须返回真实参数快照");
    assert_eq!(
        parameter_meta_data.parameter_count(),
        1,
        "参数数量必须来自真实 SQLite 预编译"
    );
    query.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_result_set_cursor_navigation() {
    let mut connection = real_sqlite().await;
    seed_batch_table(&mut connection).await;
    connection
        .exec(
            "INSERT INTO t_batch(name) VALUES ('n1'), ('n2'), ('n3'), ('n4')",
            Vec::new(),
        )
        .await
        .unwrap();
    let mut statement = connection
        .create_statement(StatementOptions::new(
            ResultSetType::ScrollInsensitive,
            ResultSetConcurrency::ReadOnly,
            ResultSetHoldability::HoldOverCommit,
        ))
        .await
        .unwrap();
    let mut rows = statement
        .execute_query("SELECT id, name FROM t_batch WHERE name LIKE 'n%' ORDER BY id")
        .await
        .expect("滚动结果集必须来自真实 SQLite 查询");

    // 游标初始态：before-first。
    assert!(rows.is_before_first().unwrap());
    assert!(!rows.is_after_last().unwrap());
    assert!(!rows.is_first().unwrap());
    assert!(!rows.is_last().unwrap());

    // next + findColumn：正向遍历真实行；find_column 解析真实列标签。
    let name_column = rows
        .find_column("NAME")
        .expect("findColumn 必须解析真实列标签");
    assert_eq!(name_column.get(), 2);
    assert!(rows.next().await.unwrap());
    assert_eq!(rows.row().unwrap(), 1);
    assert!(rows.is_first().unwrap());
    assert_eq!(rows.string_by_label("name").unwrap().as_deref(), Some("n1"));
    assert!(rows.next().await.unwrap());
    assert!(rows.next().await.unwrap());
    assert!(rows.next().await.unwrap());
    assert!(rows.is_last().unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n4"));
    assert!(!rows.next().await.unwrap(), "EOF 必须可观察");
    assert!(rows.is_after_last().unwrap());
    assert_eq!(rows.row().unwrap(), 0, "越界游标 getRow 必须为 0");

    // previous：从 EOF 反向读回真实行。
    assert!(rows.previous().await.unwrap());
    assert_eq!(rows.row().unwrap(), 4);
    assert!(rows.is_last().unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n4"));

    // first/last/absolute/relative：全场景定位真实行。
    assert!(rows.first().await.unwrap());
    assert_eq!(rows.row().unwrap(), 1);
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n1"));
    assert!(rows.last().await.unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n4"));
    assert!(rows.absolute(2).await.unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n2"));
    assert!(rows.relative(1).await.unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n3"));
    assert!(rows.relative(-2).await.unwrap());
    assert_eq!(rows.string(name_column).unwrap().as_deref(), Some("n1"));
    assert!(
        !rows.absolute(9).await.unwrap(),
        "越界 absolute 必须返回 false"
    );

    // beforeFirst/afterLast：游标边界真实复位。
    rows.before_first().await.unwrap();
    assert!(rows.is_before_first().unwrap());
    assert_eq!(rows.row().unwrap(), 0);
    rows.after_last().await.unwrap();
    assert!(rows.is_after_last().unwrap());

    // close/isClosed：真实关闭后游标拒绝推进。
    rows.close().await.unwrap();
    assert!(rows.is_closed().unwrap());
    assert!(rows.next().await.is_err(), "关闭后的游标必须拒绝推进");
    statement.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_result_set_typed_scalars() {
    let mut connection = real_sqlite().await;
    seed_scalar_fixture(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut rows = statement
        .execute_query("SELECT id, name, flag, score, big, note FROM t_scalar ORDER BY id")
        .await
        .expect("类型化读取必须来自真实 SQLite 行");

    let id = ColumnIndex::new(1).unwrap();
    let flag = ColumnIndex::new(3).unwrap();
    let score = ColumnIndex::new(4).unwrap();
    let big = ColumnIndex::new(5).unwrap();
    let note = ColumnIndex::new(6).unwrap();

    assert!(rows.next().await.unwrap());
    // getString(int)/getString(String)：INTEGER/TEXT 列真实字符串表示
    assert_eq!(rows.string(id).unwrap().as_deref(), Some("1"));
    assert_eq!(
        rows.string_by_label("name").unwrap().as_deref(),
        Some("alpha")
    );
    // getNString(int)/getNString(String)
    assert_eq!(
        rows.n_string(ColumnIndex::new(2).unwrap())
            .unwrap()
            .as_deref(),
        Some("alpha")
    );
    assert_eq!(
        rows.n_string_by_label("name").unwrap().as_deref(),
        Some("alpha")
    );
    // getBoolean(int)/getBoolean(String)：BOOLEAN 列真实布尔语义
    assert!(rows.boolean(flag).unwrap());
    assert!(rows.boolean_by_label("flag").unwrap());
    // getByte/getShort/getInt/getLong
    assert_eq!(rows.byte(id).unwrap(), 1);
    assert_eq!(rows.byte_by_label("id").unwrap(), 1);
    assert_eq!(rows.short(id).unwrap(), 1);
    assert_eq!(rows.short_by_label("id").unwrap(), 1);
    assert_eq!(rows.int(id).unwrap(), 1);
    assert_eq!(rows.int_by_label("id").unwrap(), 1);
    assert_eq!(rows.long(big).unwrap(), 2_147_483_647);
    assert_eq!(rows.long_by_label("big").unwrap(), 2_147_483_647);
    // getFloat/getDouble：REAL 列真实浮点值
    assert_eq!(rows.float(score).unwrap(), 2.5);
    assert_eq!(rows.float_by_label("score").unwrap(), 2.5);
    assert_eq!(rows.double(score).unwrap(), 2.5);
    assert_eq!(rows.double_by_label("score").unwrap(), 2.5);
    // getObject(int)/getObject(String)
    assert_eq!(
        rows.object(id).unwrap(),
        RdbcObject::Scalar(Value::Int(1)),
        "getObject(int) 必须返回真实标量"
    );
    assert_eq!(
        rows.object_by_label("name").unwrap(),
        RdbcObject::Scalar(Value::String("alpha".to_owned()))
    );
    // getObject(int,Class)/getObject(String,Class)：目标类型转换真实执行
    assert_eq!(
        rows.object_as(id, &RdbcTargetType::String).unwrap(),
        RdbcObject::String("1".to_owned())
    );
    assert_eq!(
        rows.object_as_by_label("big", &RdbcTargetType::Long)
            .unwrap(),
        RdbcObject::Long(2_147_483_647)
    );

    // wasNull：非 NULL 列读取后为 false。
    assert!(!rows.was_null().unwrap());

    // 第 2 行：note 为 SQL NULL——wasNull 真实翻转。
    assert!(rows.next().await.unwrap());
    assert_eq!(
        rows.string_by_label("name").unwrap().as_deref(),
        Some("beta")
    );
    let _ = rows.value(note).unwrap();
    assert!(
        rows.was_null().unwrap(),
        "读取真实 SQL NULL 后 wasNull 必须为 true"
    );
    assert_eq!(
        rows.string(note).unwrap(),
        None,
        "SQL NULL 的 getString 必须返回 None"
    );
    assert!(!rows.boolean(flag).unwrap(), "第 2 行布尔值来自真实数据");
    assert_eq!(rows.double_by_label("score").unwrap(), -1.5);
    rows.close().await.unwrap();
    statement.close().await.unwrap();

    // getBytes：BLOB 列真实字节。
    seed_types_fixture(&mut connection).await;
    let mut blob_statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut blob_rows = blob_statement
        .execute_query("SELECT payload FROM t_types")
        .await
        .unwrap();
    assert!(blob_rows.next().await.unwrap());
    assert_eq!(
        blob_rows.bytes(ColumnIndex::new(1).unwrap()).unwrap(),
        Some(vec![0xA, 0xB, 0xC]),
        "getBytes 必须返回真实 BLOB 字节"
    );
    assert_eq!(
        blob_rows.bytes_by_label("payload").unwrap(),
        Some(vec![0xA, 0xB, 0xC])
    );
    blob_rows.close().await.unwrap();
    blob_statement.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_result_set_decimal_temporal_streams() {
    let mut connection = real_sqlite().await;
    seed_scalar_fixture(&mut connection).await;
    seed_types_fixture(&mut connection).await;

    // decimal 家族：NUMERIC 列经 SQLite 真实存取后转 BigDecimal。
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut rows = statement
        .execute_query("SELECT amount FROM t_scalar ORDER BY id")
        .await
        .unwrap();
    assert!(rows.next().await.unwrap());
    let decimal = rows
        .big_decimal(ColumnIndex::new(1).unwrap())
        .unwrap()
        .expect("getBigDecimal(int) 必须读出真实 decimal");
    assert_eq!(decimal.to_string(), "987654321.125");
    rows.close().await.unwrap();

    let mut labeled = statement
        .execute_query("SELECT amount FROM t_scalar WHERE name = 'beta'")
        .await
        .unwrap();
    assert!(labeled.next().await.unwrap());
    assert_eq!(
        labeled
            .big_decimal_by_label("amount")
            .unwrap()
            .expect("getBigDecimal(String) 必须读出真实 decimal")
            .to_string(),
        "-2.5"
    );
    labeled.close().await.unwrap();

    // scale 重载：getBigDecimal(int,int)/getBigDecimal(String,int) 真实应用 scale。
    let mut scaled = statement
        .execute_query("SELECT amount FROM t_scalar WHERE id = 1")
        .await
        .unwrap();
    assert!(scaled.next().await.unwrap());
    assert_eq!(
        scaled
            .big_decimal_with_scale(ColumnIndex::new(1).unwrap(), 4)
            .unwrap()
            .expect("getBigDecimal(int,int) 必须读出真实 decimal")
            .to_string(),
        "987654321.1250",
        "scale=4 必须真实扩展小数位"
    );
    assert_eq!(
        scaled
            .big_decimal_by_label_with_scale("amount", 1)
            .unwrap()
            .expect("getBigDecimal(String,int) 必须读出真实 decimal")
            .to_string(),
        "987654321.1",
        "scale=1 必须真实截断小数位"
    );
    scaled.close().await.unwrap();
    statement.close().await.unwrap();

    // temporal 家族：DATE/TIME/DATETIME 列真实解码（含 Calendar 重载身份）。
    let calendar = RdbcCalendar::new("Asia/Shanghai").expect("Calendar 必须可创建");
    let mut temporal = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut typed = temporal
        .execute_query("SELECT event_date, event_time, event_at FROM t_types WHERE id = 1")
        .await
        .unwrap();
    assert!(typed.next().await.unwrap());
    let date = NaiveDate::from_ymd_opt(2026, 7, 29).unwrap();
    let time = NaiveTime::from_hms_micro_opt(18, 17, 16, 456_789).unwrap();
    let timestamp = NaiveDateTime::new(date, time);
    // getDate(int) / getDate(int, Calendar)
    assert_eq!(
        typed
            .date(
                ColumnIndex::new(1).unwrap(),
                &RdbcCalendarArgument::Unspecified
            )
            .unwrap(),
        Some(date)
    );
    assert_eq!(
        typed
            .date(
                ColumnIndex::new(1).unwrap(),
                &RdbcCalendarArgument::Specified(Some(calendar.clone())),
            )
            .unwrap(),
        Some(date)
    );
    // getDate(String) / getDate(String, Calendar)
    assert_eq!(
        typed
            .date_by_label("event_date", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(date)
    );
    assert_eq!(
        typed
            .date_by_label(
                "event_date",
                &RdbcCalendarArgument::Specified(Some(calendar.clone())),
            )
            .unwrap(),
        Some(date)
    );
    // getTime(int) / getTime(int, Calendar)
    assert_eq!(
        typed
            .time(
                ColumnIndex::new(2).unwrap(),
                &RdbcCalendarArgument::Unspecified
            )
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        typed
            .time(
                ColumnIndex::new(2).unwrap(),
                &RdbcCalendarArgument::Specified(Some(calendar.clone())),
            )
            .unwrap(),
        Some(time)
    );
    // getTime(String) / getTime(String, Calendar)
    assert_eq!(
        typed
            .time_by_label("event_time", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(time)
    );
    assert_eq!(
        typed
            .time_by_label(
                "event_time",
                &RdbcCalendarArgument::Specified(Some(calendar)),
            )
            .unwrap(),
        Some(time)
    );
    // getTimestamp(int) / getTimestamp(int, Calendar)
    assert_eq!(
        typed
            .timestamp(
                ColumnIndex::new(3).unwrap(),
                &RdbcCalendarArgument::Unspecified,
            )
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        typed
            .timestamp(
                ColumnIndex::new(3).unwrap(),
                &RdbcCalendarArgument::Specified(None),
            )
            .unwrap(),
        Some(timestamp)
    );
    // getTimestamp(String) / getTimestamp(String, Calendar)
    assert_eq!(
        typed
            .timestamp_by_label("event_at", &RdbcCalendarArgument::Unspecified)
            .unwrap(),
        Some(timestamp)
    );
    assert_eq!(
        typed
            .timestamp_by_label("event_at", &RdbcCalendarArgument::Specified(None))
            .unwrap(),
        Some(timestamp)
    );
    typed.close().await.unwrap();
    temporal.close().await.unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_real_db_layer_result_set_metadata_cursor_state() {
    let mut connection = real_sqlite().await;
    seed_scalar_fixture(&mut connection).await;
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut rows = statement
        .execute_query("SELECT id, name, note FROM t_scalar ORDER BY id")
        .await
        .unwrap();

    // getMetaData()：真实列数与列标签来自 SQLite 查询。
    let meta_data = rows.meta_data().expect("getMetaData 必须返回真实列快照");
    assert_eq!(meta_data.column_count(), 3);
    assert_eq!(
        meta_data
            .column_label(ColumnIndex::new(1).unwrap())
            .unwrap(),
        "id"
    );
    assert_eq!(
        meta_data
            .column_label(ColumnIndex::new(2).unwrap())
            .unwrap(),
        "name"
    );

    // getConcurrency()/getHoldability()/getType()：真实缓冲游标的属性。
    assert_eq!(
        rows.concurrency().unwrap(),
        ResultSetConcurrency::ReadOnly,
        "SQLite 缓冲游标真实并发模式为只读"
    );
    assert_eq!(
        rows.holdability().unwrap(),
        ResultSetHoldability::HoldOverCommit
    );
    assert_eq!(
        rows.result_set_type().unwrap(),
        ResultSetType::ScrollInsensitive
    );

    // getFetchDirection()/setFetchDirection(int)、getFetchSize()/setFetchSize(int)。
    assert_eq!(rows.fetch_direction().unwrap(), FetchDirection::Unknown);
    rows.set_fetch_direction(FetchDirection::Reverse).unwrap();
    assert_eq!(rows.fetch_direction().unwrap(), FetchDirection::Reverse);
    assert_eq!(rows.fetch_size().unwrap(), 0);
    rows.set_fetch_size(8).unwrap();
    assert_eq!(rows.fetch_size().unwrap(), 8);

    // getWarnings/clearWarnings：游标 warning 链真实为空且可清理。
    assert_eq!(rows.warnings().unwrap(), None);
    rows.clear_warnings().unwrap();
    assert_eq!(rows.warnings().unwrap(), None);

    // isWrapperFor/unwrap：真实游标对象的 canonical 身份。
    assert!(rows
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
        .unwrap());
    assert!(matches!(
        rows.unwrap(Some(TypeId::of::<dyn ResultSet>())).unwrap(),
        StandardUnwrapped::ResultSet(_)
    ));
    rows.close().await.unwrap();
    statement.close().await.unwrap();
    connection.close().await.unwrap();
}
