//! Java `Issue2876`（LEFT JOIN 两侧别名解析）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/bug/Issue2876.java
//!
//! Java 将多行 SELECT（含 CONCAT 与 LEFT JOIN ... ON）解析后，把 FROM
//! 强转 `SQLJoinTableSource` 并断言左表别名 `a`、右表别名 `b`。Rust AST
//! 平台为 sqlparser-rs：JOIN 解析为首表因子 + joins 中的关联表因子，
//! 别名契约等价保留。

use druid::sql::{DbType, SqlUtils};
use sqlparser::ast::{Statement, TableFactor};

/// 从表因子提取别名；Java `getAlias()` 语义。
fn alias_of(factor: &TableFactor) -> Option<&str> {
    match factor {
        TableFactor::Table { alias, .. } => alias.as_ref().map(|a| a.name.value.as_str()),
        _ => None,
    }
}

/// 对应 Java: com.alibaba.druid.bvt.bug.Issue2876#test_0
///
/// SQL 逐字符照抄 Java 原文（含换行与尾随空格）；断言 LEFT JOIN 两侧
/// 别名依次为 `a`、`b`。
#[test]
fn issue2876_test_0() {
    let sql = "SELECT CONCAT(\"'\",b.PRIMARY_ID,\"'\") \nFROM s_user_session_attributes a \nLEFT JOIN s_user_session b ON a.SESSION_PRIMARY_ID=b.PRIMARY_ID \nWHERE a.ATTRIBUTE_NAME='KAPTCHA_SESSION_KEY' AND b.LAST_ACCESS_TIME <= 1540429945459";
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
        1,
        select.from.len(),
        "Java casts FROM to a single SQLJoinTableSource"
    );
    let first = &select.from[0];
    assert_eq!(Some("a"), alias_of(&first.relation), "left side alias");
    assert_eq!(
        1,
        first.joins.len(),
        "Java's join source holds the LEFT JOIN relation"
    );
    assert_eq!(
        Some("b"),
        alias_of(&first.joins[0].relation),
        "right side alias"
    );
}
