//! Java `SQLLexerTest2`（Lexer 基线扫描）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/SQLLexerTest2.java
//!
//! `test_lexer` / `test_lexer2` 在 Java 侧只循环 println，可观察契约是"整段
//! SQL 扫描到 EOF 不抛异常、token 流符合 Lexer 语义"；Rust 侧保留同一输入并
//! 以完整 token 序列断言（超集断言，Java 契约不受损）。
//!
//! 不映射的用例（manifest 保持 MISSING）：
//! - `test_lexer_error_info`：断言 Druid `MySqlStatementParser` 的
//!   `"not supported. " + lexer.info()` 错误文案；Rust 解析门面按迁移规划
//!   委托 sqlparser-rs，无法复现该 JVM 侧错误模板；
//! - `test_lexer_computePos`：需要 `lexer.getPosLine()/getPosColumn()`，
//!   Rust `compute_row_and_column` 为 `pub(crate)` 且未暴露行/列访问器。

use druid::sql::{Lexer, Token};

/// 扫描至 EOF 并逐步收集 `(token, 当前 stringVal)`。
///
/// 对应 Java 测试循环里 `lexer.token()` 与 `lexer.stringVal()` 的同步读取：
/// stringVal 只在 token 尚未推进时有效。
fn scan_to_eof(lexer: &mut Lexer) -> Vec<(Token, Option<String>)> {
    let mut tokens = Vec::new();
    loop {
        let token = lexer
            .next_token()
            .expect("Java side scans this SQL to EOF without exception");
        let string_val = lexer
            .string_val()
            .and_then(|value| value.to_rust_string().ok());
        tokens.push((token, string_val));
        if token == Token::Eof {
            return tokens;
        }
    }
}

/// 对应 Java: com.alibaba.druid.sql.parser.SQLLexerTest2#test_lexer
///
/// Java 以 `"SELECT * FROM T WHERE F1 = ? ORDER BY F2"` 循环扫描打印到 EOF，
/// IDENTIFIER 打印 stringVal；Rust 断言同一输入的完整 token 序列与标识符
/// stringVal。
#[test]
fn sql_lexer_test2_test_lexer() {
    let sql = "SELECT * FROM T WHERE F1 = ? ORDER BY F2";
    let mut lexer = Lexer::new(sql);
    let tokens = scan_to_eof(&mut lexer);

    let kinds: Vec<Token> = tokens.iter().map(|(token, _)| *token).collect();
    assert_eq!(
        vec![
            Token::Select,
            Token::Star,
            Token::From,
            Token::Identifier,
            Token::Where,
            Token::Identifier,
            Token::Eq,
            Token::Ques,
            Token::Order,
            Token::By,
            Token::Identifier,
            Token::Eof,
        ],
        kinds
    );
    // Java 对 IDENTIFIER 打印 stringVal：T / F1 / F2。
    assert_eq!(Some("T"), tokens[3].1.as_deref());
    assert_eq!(Some("F1"), tokens[5].1.as_deref());
    assert_eq!(Some("F2"), tokens[10].1.as_deref());
}

/// 对应 Java: com.alibaba.druid.sql.parser.SQLLexerTest2#test_lexer2
///
/// Java 以 `"SELECT substr('''a''bc',0,3) FROM dual"` 循环扫描打印到 EOF，
/// LITERAL_CHARS 打印 stringVal；Java `scanString` 对 `'''a''bc'` 的
/// stringVal 为 `'a'bc`（`''` 转义为 `'`）。Rust 断言同一 token 序列与字面量
/// stringVal。
#[test]
fn sql_lexer_test2_test_lexer2() {
    let sql = "SELECT substr('''a''bc',0,3) FROM dual";
    let mut lexer = Lexer::new(sql);
    let tokens = scan_to_eof(&mut lexer);

    let kinds: Vec<Token> = tokens.iter().map(|(token, _)| *token).collect();
    assert_eq!(
        vec![
            Token::Select,
            Token::Identifier,
            Token::Lparen,
            Token::LiteralChars,
            Token::Comma,
            Token::LiteralInt,
            Token::Comma,
            Token::LiteralInt,
            Token::Rparen,
            Token::From,
            // Java Keywords.DEFAULT_KEYWORDS（108 项）不含 dual，两侧都按
            // IDENTIFIER 返回。
            Token::Identifier,
            Token::Eof,
        ],
        kinds
    );
    assert_eq!(Some("substr"), tokens[1].1.as_deref());
    assert_eq!(
        Some("'a'bc"),
        tokens[3].1.as_deref(),
        "Java scanString collapses '' escapes: '''a''bc' -> 'a'bc"
    );
    assert_eq!(Some("dual"), tokens[10].1.as_deref());
}
