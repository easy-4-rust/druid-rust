//! Java `FirstCommentTest`（Lexer 首注释捕获）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/sql/FirstCommentTest.java
//!
//! Java 用 `MySqlLexer` + `setKeepComments(true)`，首个 `nextToken()` 后
//! `readAndResetComments()` 首元素为带标记的 `/*test sql*/`。Rust 以
//! `Lexer::with_db_type(MySql)` + `set_keep_comments(true)` 保留同一契约：
//! 注释在下一 token 读取时清空，因此必须在第二次 `next_token()` 之前读取。

use druid::sql::{DbType, Lexer};

/// 对应 Java: com.alibaba.druid.bvt.sql.FirstCommentTest#test_first_commnet
///
/// SQL 逐字符照抄 Java 原文；断言首注释按原文（含 `/*` `*/` 标记）捕获。
#[test]
fn first_comment_test_test_first_commnet() {
    let sql = "/*test sql*/select age from user where name = 'xx';";
    let mut lexer = Lexer::with_db_type(sql, DbType::MySql);
    lexer.set_keep_comments(true);
    let token = lexer
        .next_token()
        .expect("Java scans past the leading comment to the first real token");
    let comments = lexer
        .comments()
        .expect("keepComments must capture the leading comment");

    // Java 期望值："/*test sql*/"（scanMultiLineComment 的 stringVal 含标记）。
    assert_eq!(
        1,
        comments.len(),
        "Java asserts comments.get(0) is the leading comment"
    );
    assert_eq!(
        "/*test sql*/",
        comments[0]
            .to_rust_string()
            .expect("comment is valid UTF-8")
    );
    let _ = token; // Java 不断言首个 token 类型，仅消费之。
}
