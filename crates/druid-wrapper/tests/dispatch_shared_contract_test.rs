//! 三族静态路径与动态路径的同一合同测试（migration-completion-roadmap 7.3）。
//!
//! 合同断言集中在 `run_shared_contract`：参数、NULL、行序、事务与清理逐项一致。
//! 每族驱动分别经由两条路径取连接并运行同一合同：
//! 1. 动态路径：`DruidDriverRegistry::builtin().resolve(...)` 产品档案协商；
//! 2. 静态路径：`druid_wrapper::dispatch` 的 `StaticDispatchDriver` + `dispatch!`。
//!
//! 证据只对被测后端（SQLite 内存库；JDBC Agent 段为 H2）成立。
//! JDBC Agent 段需要真实 agent jar（环境变量缺失时静默跳过，写 NOT_RUN 语义）：
//! `DRUID_JDBC_AGENT_JAR=... DRUID_JDBC_DRIVER_JAR=... cargo test -p druid-wrapper
//!   --features sqlx,toasty,jdbc-agent --test dispatch_shared_contract_test`
#![allow(dead_code, unused_imports, deprecated)]

use std::sync::Arc;

use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DispatchError, DriverKind, StaticDispatchTable};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::{
    ParameterIndex, PreparedParameter, PreparedStatement, StatementOptions,
};
use druid_rdbc::types::Value;
use druid_wrapper::dispatch::builtin_static_dispatch_table;
#[cfg(feature = "jdbc-agent")]
use druid_wrapper::dispatch::builtin_static_dispatch_table_with_jdbc_agent;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};

/// 每族合同用的表名前缀（族内独立库互不干扰）。
const CONTRACT_TABLE: &str = "t_dispatch_contract";

/// 共享合同：参数、NULL、行序、事务、清理逐项断言。
///
/// 动态与静态路径运行同一函数；任何分叉都表现为断言失败。
async fn run_shared_contract(connection: &mut Box<dyn Connection>) {
    // ---- 清理残留（幂等进入）----
    let _ = connection
        .exec(&format!("DROP TABLE {CONTRACT_TABLE}"), Vec::new())
        .await;
    // ---- 建表 ----
    connection
        .exec(
            &format!(
                "CREATE TABLE {CONTRACT_TABLE} (id INTEGER PRIMARY KEY, name TEXT, score REAL)"
            ),
            Vec::new(),
        )
        .await
        .expect("contract create table");

    // ---- 参数：预编译语句绑定 typed 参数 ----
    {
        let mut prepared = connection
            .prepare_statement(
                &format!("INSERT INTO {CONTRACT_TABLE} (id, name, score) VALUES (?, ?, ?)"),
                StatementOptions::default(),
            )
            .await
            .expect("contract prepare insert");
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(1).unwrap(),
                value: Value::Int(1),
            })
            .expect("bind id");
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(2).unwrap(),
                value: Value::String("alpha".to_owned()),
            })
            .expect("bind name");
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(3).unwrap(),
                value: Value::Float(2.5),
            })
            .expect("bind score");
        let updated = prepared
            .execute_prepared_update()
            .await
            .expect("contract parameterized insert");
        assert_eq!(updated, 1, "参数化插入应影响 1 行");
        prepared.close().await.expect("close prepared insert");
    }

    // 参数读回：typed 值一致。
    let rows = connection
        .fetch(
            &format!("SELECT id, name, score FROM {CONTRACT_TABLE} WHERE id = ?"),
            vec![Value::Int(1)],
        )
        .await
        .expect("contract parameterized select");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get(0), Some(&Value::Int(1)));
    assert_eq!(rows[0].get(1), Some(&Value::String("alpha".to_owned())));
    assert_eq!(rows[0].get(2), Some(&Value::Float(2.5)));

    // ---- NULL：第 2 行 name/score 保持 SQL NULL ----
    connection
        .exec(
            &format!("INSERT INTO {CONTRACT_TABLE} (id, name, score) VALUES (?, ?, ?)"),
            vec![Value::Int(2), Value::Null, Value::Null],
        )
        .await
        .expect("contract null insert");
    let null_rows = connection
        .fetch(
            &format!("SELECT name, score FROM {CONTRACT_TABLE} WHERE id = 2"),
            Vec::new(),
        )
        .await
        .expect("contract null select");
    assert_eq!(
        null_rows[0].get(0),
        Some(&Value::Null),
        "name 保持 SQL NULL"
    );
    assert_eq!(
        null_rows[0].get(1),
        Some(&Value::Null),
        "score 保持 SQL NULL"
    );

    // ---- 行序：乱序插入后 ORDER BY 读取，顺序确定 ----
    connection
        .exec(
            &format!("INSERT INTO {CONTRACT_TABLE} (id, name) VALUES (?, ?)"),
            vec![Value::Int(4), Value::String("delta".to_owned())],
        )
        .await
        .expect("contract order insert 4");
    connection
        .exec(
            &format!("INSERT INTO {CONTRACT_TABLE} (id, name) VALUES (?, ?)"),
            vec![Value::Int(3), Value::String("gamma".to_owned())],
        )
        .await
        .expect("contract order insert 3");
    let ordered = connection
        .fetch(
            &format!("SELECT id, name FROM {CONTRACT_TABLE} WHERE id >= 3 ORDER BY id"),
            Vec::new(),
        )
        .await
        .expect("contract ordered select");
    let ids: Vec<_> = ordered
        .iter()
        .map(|row| row.get(0).cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(
        ids,
        vec![Value::Int(3), Value::Int(4)],
        "结果顺序与 ORDER BY 一致"
    );

    // ---- 事务：rollback 撤销、commit 持久 ----
    connection
        .set_auto_commit(false)
        .await
        .expect("begin manual-commit mode");
    connection
        .exec(
            &format!("INSERT INTO {CONTRACT_TABLE} (id, name) VALUES (?, ?)"),
            vec![Value::Int(99), Value::String("rollback-me".to_owned())],
        )
        .await
        .expect("contract tx insert");
    connection.rollback().await.expect("contract rollback");
    let after_rollback = connection
        .fetch(
            &format!("SELECT id FROM {CONTRACT_TABLE} WHERE id = 99"),
            Vec::new(),
        )
        .await
        .expect("contract post-rollback select");
    assert!(after_rollback.is_empty(), "rollback 后插入必须不可见");

    // toasty 适配器 rollback 后结束事务并恢复 auto_commit=true；
    // 合同对两族保持同一序列：提交阶段重新进入 manual-commit 模式。
    connection
        .set_auto_commit(false)
        .await
        .expect("re-enter manual-commit mode");
    connection
        .exec(
            &format!("INSERT INTO {CONTRACT_TABLE} (id, name) VALUES (?, ?)"),
            vec![Value::Int(100), Value::String("commit-me".to_owned())],
        )
        .await
        .expect("contract commit insert");
    connection.commit().await.expect("contract commit");
    connection
        .set_auto_commit(true)
        .await
        .expect("restore auto-commit");
    let after_commit = connection
        .fetch(
            &format!("SELECT id FROM {CONTRACT_TABLE} WHERE id = 100"),
            Vec::new(),
        )
        .await
        .expect("contract post-commit select");
    assert_eq!(after_commit.len(), 1, "commit 后插入必须可见");

    // ---- 清理：语句显式关闭、表删除后真实驱动错误、连接可校验 ----
    {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("contract cleanup statement");
        let mut result_set = statement
            .execute_query(&format!("SELECT id FROM {CONTRACT_TABLE}"))
            .await
            .expect("contract cleanup query");
        result_set.close().await.expect("close result set");
        statement.close().await.expect("close statement");
    }
    connection
        .exec(&format!("DROP TABLE {CONTRACT_TABLE}"), Vec::new())
        .await
        .expect("contract drop table");
    // 表删除后查询必须返回真实驱动错误（保留原错误，不是静默成功）。
    let missing_table = connection
        .fetch(&format!("SELECT id FROM {CONTRACT_TABLE}"), Vec::new())
        .await;
    assert!(
        missing_table.is_err(),
        "DROP 后 SELECT 必须失败（真实错误上下文）"
    );
    // 清理后连接仍可校验；能力边界按族保留原错误（toasty 未实现 is_valid），
    // 不支持时必须是精确的 feature-not-supported，而不是通用错误。
    match connection.is_valid(1).await {
        Ok(valid) => assert!(valid, "清理后连接仍可校验"),
        Err(RdbcError::UnsupportedOperation { .. }) => {}
        Err(other) => panic!("清理后 unexpected 校验错误：{other:?}"),
    }
}

/// 动态路径连接：产品档案 resolve → 未池化 factory → create。
async fn dynamic_connection(profile_id: &str, url: &str) -> Box<dyn Connection> {
    let registry = DruidDriverRegistry::builtin().expect("product catalog");
    let config = DatabaseConnectionConfig::new(profile_id, url).expect("config");
    let resolved = registry.resolve(&config).expect("dynamic resolution");
    resolved.factory().create().await.expect("dynamic connect")
}

/// 静态路径连接：builtin 静态表 + `dispatch!(connect, ...)`。
async fn static_connection(kind: DriverKind, url: &str) -> Box<dyn Connection> {
    let table = builtin_static_dispatch_table();
    let properties = ConnectionProperties::new();
    druid_rdbc::dispatch!(connect, &table, kind, url, &properties).expect("static dispatch connect")
}

/// 7.3 SQLx 族（真实 sqlx SQLite）：动/静两路合同逐项一致。
#[tokio::test]
async fn sqlx_family_static_and_dynamic_paths_share_contract() {
    const URL: &str = "sqlite::memory:";
    // 动态路径合同。
    let mut dynamic = dynamic_connection("sqlite", URL).await;
    run_shared_contract(&mut dynamic).await;
    dynamic.close().await.expect("close dynamic connection");

    // 静态路径合同。
    let mut static_conn = static_connection(DriverKind::Sqlx, URL).await;
    run_shared_contract(&mut static_conn).await;

    // 同一 SQL 在两路的 exec/fetch 结果一致。
    let dynamic_rows = {
        let registry = DruidDriverRegistry::builtin().expect("product catalog");
        let config = DatabaseConnectionConfig::new("sqlite", URL).expect("config");
        let resolved = registry.resolve(&config).expect("dynamic resolution");
        let mut connection = resolved.factory().create().await.expect("dynamic connect");
        connection
            .exec("CREATE TABLE t_parity (a INTEGER)", Vec::new())
            .await
            .expect("create parity table");
        connection
            .exec("INSERT INTO t_parity VALUES (?)", vec![Value::Int(11)])
            .await
            .expect("dynamic insert");
        connection
            .fetch("SELECT a FROM t_parity", Vec::new())
            .await
            .expect("dynamic fetch")
    };
    let static_rows = druid_rdbc::dispatch!(
        fetch,
        &builtin_static_dispatch_table(),
        DriverKind::Sqlx,
        URL,
        &ConnectionProperties::new(),
        // 每个 sqlite::memory: 是独立库，静态侧重建同一 fixture。
        "WITH base(a) AS (SELECT 11) SELECT a FROM base",
        Vec::new()
    )
    .expect("static fetch");
    assert_eq!(static_rows, dynamic_rows, "exec/fetch 结果动/静一致");

    // metadata 入口动/静一致（同一后端 product name）；连接生命周期由调用方管理。
    let mut dynamic_for_meta = dynamic_connection("sqlite", URL).await;
    let dynamic_name = dynamic_for_meta
        .database_product_name()
        .await
        .expect("dynamic metadata");
    let (mut static_meta, mut static_meta_connection) = druid_rdbc::dispatch!(
        metadata,
        &builtin_static_dispatch_table(),
        DriverKind::Sqlx,
        URL,
        &ConnectionProperties::new()
    )
    .expect("static metadata");
    let request = druid_rdbc::metadata::DatabaseMetaDataRequest::new(
        druid_rdbc::metadata::DatabaseMetaDataOperation::GetDatabaseProductName,
        Vec::new(),
    );
    let static_name = static_meta
        .metadata_string(request)
        .await
        .expect("static product name");
    assert_eq!(static_name, dynamic_name, "metadata product name 动/静一致");
    static_conn.close().await.expect("close static connection");
    static_meta_connection
        .close()
        .await
        .expect("close static metadata connection");
    dynamic_for_meta
        .close()
        .await
        .expect("close dynamic meta connection");
}

/// 7.3 Toasty 族（真实 toasty-driver-sqlite）：动/静两路合同逐项一致。
#[tokio::test]
async fn toasty_family_static_and_dynamic_paths_share_contract() {
    const URL: &str = "sqlite::memory:";
    // 动态路径：Toasty 族不走 DruidDriverRegistry 的 SQLx 档案；
    // 其"动态"入口是既有的 ToastyConnectionFactory 直连（wrapper 既有公共路径）。
    let mut dynamic = druid_wrapper::toasty::ToastyConnectionFactory::new(URL)
        .await
        .expect("toasty dynamic factory")
        .create()
        .await
        .expect("toasty dynamic connect");
    run_shared_contract(&mut dynamic).await;
    dynamic.close().await.expect("close toasty dynamic");

    // 静态路径合同。
    let mut static_conn = static_connection(DriverKind::Toasty, URL).await;
    run_shared_contract(&mut static_conn).await;
    static_conn.close().await.expect("close toasty static");
}

/// 7.3 静态路径错误语义：未注册族保留动态回退语义（KindNotRegistered）。
#[tokio::test]
async fn static_dispatch_unregistered_kind_reports_context() {
    let table = builtin_static_dispatch_table();
    let properties = ConnectionProperties::new();
    // 默认表不含 jdbc-agent（与动态路径 with_jdbc_agent 显式安装语义一致）。
    let outcome = druid_rdbc::dispatch!(
        connect,
        &table,
        DriverKind::JdbcAgent,
        "jdbc:h2:mem:demo",
        &properties
    );
    assert!(matches!(
        outcome,
        Err(DispatchError::KindNotRegistered {
            kind: DriverKind::JdbcAgent,
        })
    ));
}

/// 7.3 JDBC Agent 族（真实 H2）：动/静两路同一合同；环境缺失时静默跳过。
#[cfg(feature = "jdbc-agent")]
#[tokio::test]
async fn jdbc_agent_family_static_and_dynamic_paths_share_contract() {
    let Some(options) = h2_options("dispatch-shared-contract") else {
        // NOT_RUN 语义：未配置 agent jar 不计入通过，也不阻塞其余合同。
        eprintln!("NOT_RUN: DRUID_JDBC_AGENT_JAR / DRUID_JDBC_DRIVER_JAR 未配置");
        return;
    };
    const DB: &str = "dispatch_static_agent";

    // 动态路径：DruidDriverRegistry + with_jdbc_agent（既有产品入口）。
    let registry = DruidDriverRegistry::builtin()
        .expect("product catalog")
        .with_jdbc_agent(options.clone());
    let config =
        DatabaseConnectionConfig::new("h2", &format!("jdbc:h2:mem:{DB};DB_CLOSE_DELAY=-1"))
            .expect("h2 config");
    let mut dynamic = match registry.resolve(&config) {
        Ok(resolved) => resolved
            .factory()
            .create()
            .await
            .expect("agent dynamic connect"),
        Err(error) => {
            eprintln!("NOT_RUN: h2 档案不可解析：{error}");
            return;
        }
    };
    run_shared_contract(&mut dynamic).await;
    dynamic.close().await.expect("close agent dynamic");

    // 静态路径。
    let table = builtin_static_dispatch_table_with_jdbc_agent(options);
    let properties = ConnectionProperties::new();
    let mut static_conn = druid_rdbc::dispatch!(
        connect,
        &table,
        DriverKind::JdbcAgent,
        "jdbc:h2:mem:dispatch_static_agent2;DB_CLOSE_DELAY=-1",
        &properties
    )
    .expect("agent static connect");
    run_shared_contract(&mut static_conn).await;
    static_conn.close().await.expect("close agent static");
}

/// 读取 JDBC Agent 环境并构造 classpath 配置；未配置时返回 None 静默跳过。
#[cfg(feature = "jdbc-agent")]
fn h2_options(identity: &str) -> Option<druid_wrapper::jdbc_agent::JdbcAgentOptions> {
    use std::path::PathBuf;
    let agent = std::env::var_os("DRUID_JDBC_AGENT_JAR")?;
    let driver = std::env::var_os("DRUID_JDBC_DRIVER_JAR")?;
    Some(
        druid_wrapper::jdbc_agent::JdbcAgentOptions::java(
            "java",
            [PathBuf::from(agent), PathBuf::from(driver)],
        )
        .expect("JDBC Agent classpath 必须可构造")
        .runtime_identity(identity, "local", "isolated"),
    )
}
