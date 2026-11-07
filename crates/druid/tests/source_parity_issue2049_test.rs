//! Java `Issue2049`（逗号多表 FROM 别名解析）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/bug/Issue2049.java
//!
//! Java 将 `select * from emp a,dmp b;` 解析为 SELECT 后，把 FROM 强转
//! `SQLJoinTableSource` 并断言左表别名 `a`、右表别名 `b`。Rust AST 平台按
//! 迁移规划为 sqlparser-rs：逗号多表解析为 FROM 列表中的两个表因子，
//! 别名契约等价保留（同一输入、同一别名、同一顺序）。

use druid::sql::{DbType, SqlUtils};
use sqlparser::ast::{Statement, TableFactor};

/// 从表因子提取别名；Java `getAlias()` 语义。
fn alias_of(factor: &TableFactor) -> Option<&str> {
    match factor {
        TableFactor::Table { alias, .. } => alias.as_ref().map(|a| a.name.value.as_str()),
        _ => None,
    }
}

/// 对应 Java: com.alibaba.druid.bvt.bug.Issue2049#test_0
///
/// SQL 逐字符照抄 Java 原文（含尾分号）；断言解析为 SELECT 且逗号两侧
/// 表别名依次为 `a`、`b`。
#[test]
fn issue2049_test_0() {
    let sql = "select * from emp a,dmp b;";
    let statement = SqlUtils::parse_single_statement(sql, DbType::MySql)
        .expect("Java parses this sql without throwing");

    let Statement::Query(query) = statement else {
        panic!("Java casts the statement to SQLSelectStatement");
    };
    let select = query
        .body
        .as_ref()
        .as_select()
        .expect("Java casts the query to SQLSelectQueryBlock");

    assert_eq!(
        2,
        select.from.len(),
        "Java asserts the comma-separated FROM holds both tables"
    );
    assert_eq!(Some("a"), alias_of(&select.from[0].relation));
    assert_eq!(Some("b"), alias_of(&select.from[1].relation));
}
