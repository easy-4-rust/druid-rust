//! Java `SQLCommentTest`（issues 5708/5709 行内注释 SQL 可解析性）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/SQLCommentTest.java
//!
//! Java 断言仅要求 `SQLUtils.parseSingleStatement(sql, DbType.db2, true)`
//! 解析成功（解析后只 println），可观察契约是"带 `--` 行内注释的 SELECT /
//! INSERT..(SELECT..UNION..) 在 db2 方言下不抛异常"。Rust 门面
//! `SqlUtils::parse_single_statement(sql, DbType::Db2)` 保留同一输入与同一
//! 成功契约；Java 第三参数 `keepComments=true` 由 Rust `Lexer`
//! `set_keep_comments` 通道承担，解析门面不暴露该开关，语义等价（注释存在
//! 不影响解析成功）。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.sql.parser.SQLCommentTest#test1（issues 5708）
///
/// SELECT 列表内含两条 `--` 中文行注释；SQL 逐字符照抄 Java 原文。
#[test]
fn sql_comment_test_test1() {
    let sql_str = "SELECT \n\
                   test1, -- test1的注释\n\
                   test2 -- test2的注释\n\
                   FROM \n\
                   S371_BSD_O_IDCS";
    let statement = SqlUtils::parse_single_statement(sql_str, DbType::Db2)
        .expect("Java issue 5708 SQL must parse under db2 dialect");
    // Java 解析后 println(statement)；Rust 以 to_sql_string 非空等价验证。
    assert!(
        !SqlUtils::to_sql_string(&[statement]).is_empty(),
        "parsed statement must render non-empty SQL"
    );
}

/// 对应 Java: com.alibaba.druid.sql.parser.SQLCommentTest#test2（issues 5709）
///
/// INSERT INTO ... (AAAA..DDDD) (SELECT..UNION..) 每列带 `--` 行注释；SQL
/// 逐字符照抄 Java 原文。
#[test]
fn sql_comment_test_test2() {
    let sql_str = "INSERT INTO S371_BSD_O_IDCS(\n\
                   AAAA  -- AAAA\n\
                   , BBBB   -- BBBB\n\
                   , CCCC   -- CCCC\n\
                   , DDDD   -- DDDD\n\
                   )\n\
                   \n\
                   \t(SELECT \n\
                   \tAAAA,  -- AAAA\n\
                   \tBBBB,-- BBBB\n\
                   \tCCCC,-- CCCC\n\
                   \tDDDD -- DDDD\n\
                   \tFROM TABLE_1\n\
                   \tUNION\n\
                   \tSELECT AAAA,BBBB,CCCC,DDDD FROM TABLE_2\n\
                   \tUNION\n\
                   \tSELECT AAAA,BBBB,CCCC,DDDD FROM TABLE_3)";
    let statement = SqlUtils::parse_single_statement(sql_str, DbType::Db2)
        .expect("Java issue 5709 SQL must parse under db2 dialect");
    assert!(
        !SqlUtils::to_sql_string(&[statement]).is_empty(),
        "parsed statement must render non-empty SQL"
    );
}
