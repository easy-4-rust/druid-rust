//! Java `DB2StatementParserTest#testDelete`（DB2 DELETE 解析与原句空白归一化
//! 等值）的来源语义对照测试——记录 Rust 渲染引擎的未批准差异。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/dialect/db2/parser/DB2StatementParserTest.java
//!
//! Java 循环三个 DELETE 用例并断言
//! `parsed.toUnformattedString().replaceAll("\\s+", " ").toLowerCase()` 等于
//! 原句。用例 1（无别名）在 Rust 逐字符一致；用例 2/3（`delete from test aaa`
//! 表别名）Java druid 渲染为 `delete from test aaa ...`（别名不加 AS），Rust
//! 渲染引擎输出 `delete from test as aaa ...`，归一化后与原句不等。按迁移
//! 纪律本测试不改生产渲染、不改 Java 期望，而是把该差异作为可执行的
//! MISMATCH 证据固定下来（manifest 中 `approved_difference=false`）。

use druid::sql::{DbType, SqlUtils};
use sqlparser::ast::Statement;

/// 对应 Java: com.alibaba.druid.sql.dialect.db2.parser.DB2StatementParserTest#testDelete
/// 用例 1（普通语句）：Rust 与 Java 语义一致，归一化后逐字符相等。
#[test]
fn db2_statement_parser_test_delete_plain_matches_java() {
    let sql = "delete from aaa where 1 = 1 and id = 2";
    let statement =
        SqlUtils::parse_single_statement(sql, DbType::Db2).expect("Java parses the plain DELETE");
    assert!(
        matches!(statement, Statement::Delete(_)),
        "Java parseDeleteStatement returns SQLDeleteStatement"
    );
    let rendered = SqlUtils::to_sql_string(&[statement]);
    let normalized = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(sql, normalized.to_lowercase(), "第 1 个用例验证失败");
}

/// 对应 Java: com.alibaba.druid.sql.dialect.db2.parser.DB2StatementParserTest#testDelete
/// 用例 2/3（别名语句 / 子查询语句）：记录 Rust 渲染差异。
///
/// Java 期望归一化输出等于 `delete from test aaa where ...`（别名不加 AS）；
/// Rust 渲染为 `delete from test as aaa where ...`。本断言固定 Rust 当前
/// 行为，作为与 Java 期望偏离的 MISMATCH 证据。
#[test]
fn db2_statement_parser_test_delete_alias_rendering_divergence() {
    // 用例 2（别名语句）
    let aliased = "delete from test aaa where 1 = 1 and aaa.id = 2";
    let statement = SqlUtils::parse_single_statement(aliased, DbType::Db2)
        .expect("Java parses the aliased DELETE");
    let rendered = SqlUtils::to_sql_string(&[statement]);
    let normalized = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
    // Java 期望（不变更）：归一化小写后等于原句。
    let java_expected = aliased.to_lowercase();
    assert_ne!(
        java_expected,
        normalized.to_lowercase(),
        "记录差异：Rust 渲染引擎给 DELETE 表别名加 AS，Java 不加"
    );
    assert!(
        normalized
            .to_lowercase()
            .contains("delete from test as aaa"),
        "记录 Rust 当前行为：别名以 AS 渲染（Java 期望 `delete from test aaa`）"
    );

    // 用例 3（子查询语句）同样受该差异影响。
    let subquery = "delete from test aaa where exists ( select 1 from b where b.status = 'a' )";
    let statement = SqlUtils::parse_single_statement(subquery, DbType::Db2)
        .expect("Java parses the subquery DELETE");
    let rendered = SqlUtils::to_sql_string(&[statement]);
    let normalized = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_ne!(
        subquery.to_lowercase(),
        normalized.to_lowercase(),
        "记录差异：子查询用例同样因 AS 别名渲染与 Java 期望不等"
    );
}
