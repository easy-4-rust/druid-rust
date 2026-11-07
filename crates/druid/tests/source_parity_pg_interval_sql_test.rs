//! Java `PGIntervalSQLTest`（PG INTERVAL 表达式大写归一化输出）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/PGIntervalSQLTest.java
//!
//! Java 用 `PGSQLStatementParser.parseSelect()` 后断言 `toString()` 精确等于
//! 关键字大写归一化的期望串。仅映射 `testIntervalSQL`（三个期望串在 Rust
//! 渲染下逐字符一致）。`testIntervalSQL_OracleToPg` 需要 oracle→pg 跨方言
//! 改写器，Rust 门面无对应能力，manifest 保持 MISSING。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.sql.parser.PGIntervalSQLTest#testIntervalSQL
///
/// 三个子断言（timestamp + interval、interval - interval、
/// date_part(month, interval)）的期望串逐字符照抄 Java 原文。
#[test]
fn pg_interval_sql_test_interval_sql() {
    let sql1 = "select timestamp '2001-09-28 01:00' + interval '23 hours'";
    let sql1_result = "SELECT TIMESTAMP '2001-09-28 01:00' + INTERVAL '23 hours'";
    let got1 = SqlUtils::format(sql1, DbType::PostgreSql).expect("pg parse must succeed");
    assert_eq!(sql1_result, got1);

    let sql2 = "select interval '1 day' - interval '1 hour'";
    let sql2_result = "SELECT INTERVAL '1 day' - INTERVAL '1 hour'";
    let got2 = SqlUtils::format(sql2, DbType::PostgreSql).expect("pg parse must succeed");
    assert_eq!(sql2_result, got2);

    let sql3 = "select date_part('month', interval '2 years 3 months')";
    let sql3_result = "SELECT date_part('month', INTERVAL '2 years 3 months')";
    let got3 = SqlUtils::format(sql3, DbType::PostgreSql).expect("pg parse must succeed");
    assert_eq!(sql3_result, got3);
}
