//! Java `SQLParserRefactorRegressionTest`（重构回归：往返幂等与错误消息 locality）
//! 的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/SQLParserRefactorRegressionTest.java
//!
//! `test_round_trip_behavior_equivalence` 断言 `parse→toString→parse→toString`
//! 两次输出相等（往返幂等）；`test_error_locality_contains_token_context`
//! 断言残缺 SQL 抛 `ParserException` 且消息非空。Java 侧的"消息含 token
//! 上下文"由 druid 错误模板承担，Rust 错误模板不同（sqlparser 文案），故
//! 只保留"抛错且消息非空"这一可跨实现比较的断言。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.sql.parser.SQLParserRefactorRegressionTest#test_round_trip_behavior_equivalence
///
/// SQL 逐字符照抄 Java 原文；断言解析→渲染→再解析→再渲染完全一致。
#[test]
fn sql_parser_refactor_regression_test_round_trip_behavior_equivalence() {
    let sql = "select id from t where k between 1 and 3 order by id";
    let first = SqlUtils::parse_statements(sql, DbType::MySql)
        .map(|statements| SqlUtils::to_sql_string(&statements))
        .expect("first parse must succeed");
    let second = SqlUtils::parse_statements(&first, DbType::MySql)
        .map(|statements| SqlUtils::to_sql_string(&statements))
        .expect("re-parse of rendered SQL must succeed");
    assert_eq!(first, second, "parse/render must be idempotent");
}

/// 对应 Java: com.alibaba.druid.sql.parser.SQLParserRefactorRegressionTest#test_error_locality_contains_token_context
///
/// Java 断言 `ParserException` 消息非空；Rust 保留同一断言（错误消息因
/// 解析引擎不同而文案不同，非空性与"必须抛错"语义一致）。
#[test]
fn sql_parser_refactor_regression_test_error_locality_contains_token_context() {
    let sql = "select * from t where";
    let got = SqlUtils::parse_single_statement(sql, DbType::MySql);
    match got {
        Err(error) => {
            let message = error.to_string();
            assert!(
                !message.is_empty(),
                "Java asserts ParserException message is non-empty"
            );
        }
        Ok(_) => panic!("Java expects ParserException for the truncated where clause"),
    }
}
