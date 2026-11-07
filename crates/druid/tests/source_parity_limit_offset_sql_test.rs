//! Java `LimitOffsetSQLTest`（PG/Oscar LIMIT-OFFSET 解析归一化）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/LimitOffsetSQLTest.java
//!
//! Java 断言 `parseSelect().toString().replace("\n", " ")` 等于
//! `"SELECT * FROM table1 LIMIT 10 OFFSET 20"`：`LIMIT 10 OFFSET 20` 原样
//! 解析输出，`OFFSET 20 LIMIT 10` 归一化为同一输出（注释原文：OFFSET 20
//! LIMIT 20 会被解析成 OFFSET 20 LIMIT 10）。Rust 以
//! `SqlUtils::format(sql, DbType)` 承担同一输入；渲染串同样经过
//! `replace("\n", " ")` 保持同一变换。Java 的 Oscar 方言在 Rust 侧经
//! `DbType::Oscar` 映射到通用方言（与 Java OscarStatementParser 同为
//! LIMIT/OFFSET 兼容方言）。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.sql.parser.LimitOffsetSQLTest#testPGLimitOffsetSQL
#[test]
fn limit_offset_sql_test_pg_limit_offset_sql() {
    let sql1 = "SELECT * FROM table1 LIMIT 10 OFFSET 20";
    let sql2 = "SELECT * FROM table1 OFFSET 20 LIMIT 10 ";
    let expected = sql1;

    let rendered1 = SqlUtils::format(sql1, DbType::PostgreSql)
        .expect("pg parse must succeed")
        .replace('\n', " ");
    assert_eq!(expected, rendered1, "LIMIT 10 OFFSET 20 must round-trip");

    let rendered2 = SqlUtils::format(sql2, DbType::PostgreSql)
        .expect("pg parse must succeed")
        .replace('\n', " ");
    // Java 注释：OFFSET 20 LIMIT 10 会被解析成与 LIMIT 10 OFFSET 20 等价的
    // 归一化输出。
    assert_eq!(expected, rendered2, "OFFSET 20 LIMIT 10 must normalize");
}

/// 对应 Java: com.alibaba.druid.sql.parser.LimitOffsetSQLTest#testOscarLimitOffsetSQL
#[test]
fn limit_offset_sql_test_oscar_limit_offset_sql() {
    let sql1 = "SELECT * FROM table1 LIMIT 10 OFFSET 20";
    let sql2 = "SELECT * FROM table1 OFFSET 20 LIMIT 10 ";
    let expected = sql1;

    let rendered1 = SqlUtils::format(sql1, DbType::Oscar)
        .expect("oscar parse must succeed")
        .replace('\n', " ");
    assert_eq!(
        expected, rendered1,
        "Oscar LIMIT 10 OFFSET 20 must round-trip"
    );

    let rendered2 = SqlUtils::format(sql2, DbType::Oscar)
        .expect("oscar parse must succeed")
        .replace('\n', " ");
    assert_eq!(
        expected, rendered2,
        "Oscar OFFSET 20 LIMIT 10 must normalize"
    );
}
