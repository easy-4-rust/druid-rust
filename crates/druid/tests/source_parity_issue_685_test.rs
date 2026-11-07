//! Java `Issue_685`（oracle 聚合入参 `upper(*)` 可解析并输出）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/bug/Issue_685.java
//!
//! Java 用 `OracleStatementParser("select upper(*) from aa order by now()")`
//! `parseStatement()` 后直接 `st.toString()`，无显式断言；可观察契约是
//! "该 SQL 在 oracle 方言下可解析且渲染不抛异常"。Rust 解析门面保留同一
//! 输入与同一成功契约。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.bvt.bug.Issue_685#test_for_issue
///
/// SQL 逐字符照抄 Java 原文；解析成功且非空渲染即等价于 Java 的
/// "parse + toString 不抛异常"。
#[test]
fn issue_685_test_for_issue() {
    let sql = "select upper(*) from aa order by now()";
    let statement = SqlUtils::parse_single_statement(sql, DbType::Oracle)
        .expect("Java parses and renders this oracle SQL without throwing");
    assert!(
        !SqlUtils::to_sql_string(&[statement]).is_empty(),
        "parsed statement must render non-empty SQL"
    );
}
