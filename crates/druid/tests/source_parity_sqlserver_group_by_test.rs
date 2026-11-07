//! Java `SqlserverGroupByTest`（sqlserver GROUP BY 可解析可渲染）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/SqlserverGroupByTest.java
//!
//! Java 用 `SQLServerStatementParser.parseStatement()` 强转 `SQLSelectStatement`
//! 后在 try 块里 `stmt.toString()`（捕获 ClassCastException 即 fail）。无
//! `assert` 语句，可观察契约是"该 SQL 在 sqlserver 方言下解析为 SELECT 且
//! 渲染不抛异常"。Rust 以 `parse_single_statement` + `matches!(.., Select)`
//! + 渲染非空保留同一契约。

use druid::sql::{DbType, SqlUtils};
use sqlparser::ast::Statement;

/// 对应 Java: com.alibaba.druid.sql.parser.SqlserverGroupByTest#testGroupBy
///
/// SQL 逐字符照抄 Java 原文。
#[test]
fn sqlserver_group_by_test_group_by() {
    let sql = "SELECT a.workflowid, COUNT(1) FROM workflow_base a GROUP BY a.workflowid";
    let statement = SqlUtils::parse_single_statement(sql, DbType::SqlServer)
        .expect("Java parses this sqlserver GROUP BY without throwing");
    // Java 强转 SQLSelectStatement：非 SELECT 会 ClassCastException → fail。
    assert!(
        matches!(statement, Statement::Query(_)),
        "Java casts the parsed statement to SQLSelectStatement"
    );
    assert!(
        !SqlUtils::to_sql_string(&[statement]).is_empty(),
        "Java renders the statement without ClassCastException"
    );
}
