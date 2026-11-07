//! Java `CommentTest`（Lexer 注释扫描基线）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/CommentTest.java
//!
//! `test_0` 在 Java 侧只循环 println，可观察契约是"带块注释 + 134 个 IN 参数
//! 占位符的 SQL 扫描到 EOF 不抛异常"；Rust 保留同一输入并断言扫描完成与关键
//! token 序列（超集断言，Java 契约不受损）。
//!
//! 不映射的用例（manifest 保持 MISSING）：
//! - `test_1`：依赖 Druid `OracleStatementParser`/`OracleOutputVisitor` AST
//!   输出，Rust 按迁移规划以 sqlparser-rs 替代 AST 平台，无该输出契约；
//! - `test_2`：三条 `assertEquals(<无标记注释文本>, lexer.stringVal())` 断言
//!   在 Java 侧恒失败——Java master `Lexer#scanSingleLineComment` 的
//!   `stringVal = subString(mark, bufPos)` 与 `scanMultiLineComment` 的
//!   `subString(mark - 2, bufPos + 4)` 都包含 `//`、`/*`、`*/` 标记本身，
//!   属 Java 断言破损（已按 Java 算法逐步模拟验证），不凑 MATCH。

use druid::sql::{Lexer, Token};

/// 对应 Java: com.alibaba.druid.sql.parser.CommentTest#test_0
///
/// Java 输入逐字符照抄：`/*mark for picman*/` 块注释 + 134 个 `?` 的 IN 列表，
/// 循环扫描到 EOF。默认 `skipComment=true` 时注释 token 被跳过不返回。
#[test]
fn comment_test_test_0() {
    let sql = "SELECT /*mark for picman*/ * FROM WP_ALBUM WHERE MEMBER_ID = ? AND ID IN (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
    let mut lexer = Lexer::new(sql);

    let mut tokens = Vec::new();
    loop {
        let token = lexer
            .next_token()
            .expect("Java side scans this SQL to EOF without exception");
        tokens.push(token);
        if token == Token::Eof {
            break;
        }
    }

    // Java 打印分支可见的 token 流：注释被跳过，SELECT/STAR/FROM/表名按序出现。
    assert_eq!(
        [
            Token::Select,
            Token::Star,
            Token::From,
            Token::Identifier,
            Token::Where,
            Token::Identifier,
            Token::Eq,
            Token::Ques,
            Token::And,
            Token::Identifier,
            Token::In,
            Token::Lparen
        ],
        tokens[..12],
        "comment is skipped (skipComment=true) and the IN list opens after AND ID IN ("
    );
    let tail = &tokens[12..];
    assert_eq!(Token::Rparen, tail[tail.len() - 2]);
    assert_eq!(Token::Eof, tail[tail.len() - 1]);
    let place_holders = tail[..tail.len() - 2]
        .iter()
        .filter(|token| **token == Token::Ques)
        .count();
    let separators = tail[..tail.len() - 2]
        .iter()
        .filter(|token| **token == Token::Comma)
        .count();
    // SQL 全文 134 个 `?`，其中 1 个是 MEMBER_ID = ?，IN 列表内为 133 个。
    assert_eq!(133, place_holders, "Java IN list has 133 ? placeholders");
    assert_eq!(132, separators, "placeholders are comma separated");
}
