//! 已登记产品缺陷（4.2 SQL 四列差分 + 4.1 Pool/Filter/Stat）的修复回归测试。
//!
//! 每个用例先以"红"证明缺陷真实存在，修复后必须保持"绿"。判定基准全部
//! 对照 druid-1.2.28 冻结源（`D:/druid-oracle/druid-1.2.28-sources` 与
//! `D:/druid-oracle/druid-1.2.28-tag-crlf`）的 live 行为，禁止"为了绿而改断言"。
//!
//! 缺陷登记：
//! - `.agent-tmp/sql_42_defects.txt`（D1 / D7 / D3）
//! - `.agent-tmp/pfs_41_defects.txt`（PFS-41-DEF-001）

use druid::sql::{DbType, SqlUtils, WallConfig, WallUtils};
use druid::stats::StatsCollector;
use std::time::Duration;

// ---------------------------------------------------------------------------
// D1（HIGH）：恒真条件未被任一方言 Wall 拦截
//
// Java 依据：
// - WallVisitorUtils#getValue(SQLBinaryOpExpr)：BooleanOr 走
//   `getValue_or(visitor, SQLBinaryOpExpr.split(x))`——任一 OR 成员求值为
//   TRUE 即整体 TRUE；SQLName == SQLName 同名比较 Equality → TRUE。
// - checkSelect/checkHaving：`Boolean.TRUE.equals(getConditionValue(...))` 且
//   `selectWhereAlwayTrueCheck=true`（默认）→ ErrorCode.ALWAYS_TRUE 违规，
//   `WallProvider#checkValid=false`。
// - Java 语证：WallHavingTest（`HAVING COUNT(*) OR 1 = 1` 拒绝）、
//   WallSelectWhereTest1（`1 = 1 AND FID = ? OR 1 = 1` 拒绝）、
//   TAEWallTest#test_false（`status = 1 OR 1=1` 拒绝）、
//   TAEWallTest#test_true（`1=1 AND status = 1` 放行，防过拦）。
// ---------------------------------------------------------------------------

#[test]
fn d1_wall_rejects_or_always_true_across_all_five_dialects() {
    let sql = "SELECT * FROM t WHERE id = 1 OR 1 = 1";
    assert!(
        !WallUtils::is_validate_my_sql(sql).unwrap(),
        "mysql wall must reject OR always-true (Java: WallProvider.checkValid=false)"
    );
    assert!(
        !WallUtils::is_validate_oracle(sql).unwrap(),
        "oracle wall must reject OR always-true"
    );
    assert!(
        !WallUtils::is_validate_postgres(sql).unwrap(),
        "postgres wall must reject OR always-true"
    );
    assert!(
        !WallUtils::is_validate_sql_server(sql).unwrap(),
        "sqlserver wall must reject OR always-true"
    );
    assert!(
        !WallUtils::is_validate_db2(sql).unwrap(),
        "db2 wall must reject OR always-true"
    );
}

/// Java `getValue(SQLBinaryOpExpr)`：SQLName == SQLName 同名 → Equality → TRUE，
/// 整条 WHERE 求值为 TRUE → ALWAYS_TRUE 违规。
#[test]
fn d1_wall_rejects_same_name_equality_always_true() {
    let sql = "SELECT * FROM t WHERE id = id";
    assert!(
        !WallUtils::is_validate_my_sql(sql).unwrap(),
        "mysql wall must reject `id = id` always-true"
    );
    assert!(
        !WallUtils::is_validate_oracle(sql).unwrap(),
        "oracle wall must reject `id = id` always-true"
    );
}

/// 相同常量字符串比较恒真（CHAR 变体；Java `SQLValuableExpr` 相等 → TRUE）。
#[test]
fn d1_wall_rejects_same_const_string_equality_always_true() {
    let sql = "SELECT * FROM t WHERE 'a' = 'a'";
    assert!(!WallUtils::is_validate_my_sql(sql).unwrap());
}

/// HAVING 的 OR 恒真同样拦截。
/// Java 语证：WallHavingTest#testMySql / #testORACLE（assertFalse）。
#[test]
fn d1_wall_rejects_having_or_always_true() {
    let sql = "SELECT F1, COUNT(*) FROM T GROUP BY F1 HAVING COUNT(*) OR 1 = 1";
    assert!(
        !WallUtils::is_validate_my_sql(sql).unwrap(),
        "Java WallHavingTest asserts isValidateMySql=false"
    );
    assert!(
        !WallUtils::is_validate_oracle(sql).unwrap(),
        "Java WallHavingTest asserts isValidateOracle=false"
    );
}

/// WHERE 中 AND 首位恒真 + 绑定参数放行 + OR 恒真拦截。
/// Java 语证：WallSelectWhereTest1（前半 assertTrue / 加 OR 1 = 1 后 assertFalse）。
#[test]
fn d1_wall_bound_condition_allowed_but_or_always_true_rejected() {
    let bounded = "SELECT F1, F2 from t WHERE 1 = 1 AND FID = ?";
    assert!(
        WallUtils::is_validate_my_sql(bounded).unwrap(),
        "Java WallSelectWhereTest1 asserts isValidateMySql=true"
    );
    let bypass = "SELECT F1, F2 from t WHERE 1 = 1 AND FID = ? OR 1 = 1";
    assert!(
        !WallUtils::is_validate_my_sql(bypass).unwrap(),
        "Java WallSelectWhereTest1 asserts isValidateMySql=false"
    );
    assert!(
        !WallUtils::is_validate_oracle(bypass).unwrap(),
        "Java WallSelectWhereTest1 asserts isValidateOracle=false"
    );
}

/// DELETE 尾注释形式的 OR 恒真：check 开启拒绝、关闭放行。
/// Java 语证：WallDeleteWhereTest2#test_check_true / #test_check_false。
#[test]
fn d1_wall_delete_or_always_true_follows_delete_where_check_toggle() {
    let sql = "DELETE FROM T WHERE id = 0 or 1 = 1 --";
    let mut config = WallConfig::default();
    config.delete_where_alway_true_check = true;
    config.comment_allow = true;
    assert!(
        !WallUtils::is_validate_my_sql_with_config(sql, config.clone()).unwrap(),
        "Java WallDeleteWhereTest2 asserts isValidateMySql=false with check on"
    );

    config.delete_where_alway_true_check = false;
    assert!(
        WallUtils::is_validate_my_sql_with_config(sql, config).unwrap(),
        "Java WallDeleteWhereTest2 asserts isValidateMySql=true with check off"
    );
}

/// 防过拦（Java TAEWallTest#test_true）：AND 首位恒真 + 非常量条件仍放行；
/// AND 首位恒真 + OR 首位恒真（`1 = 1 OR id = 2`，Java getValue_or 首位短路
/// 返回 TRUE 但 isSimpleConstExpr 命中 → 拒绝）。
#[test]
fn d1_wall_and_first_position_always_true_with_real_condition_stays_valid() {
    let sql = "select * from t where 1=1 AND status = 1";
    assert!(
        WallUtils::is_validate_my_sql(sql).unwrap(),
        "Java TAEWallTest#test_true asserts isValidateMySql=true"
    );
}

// ---------------------------------------------------------------------------
// D7（HIGH）：sqlparser 宽于 Java，`TOP 5 PERCENT WITH TIES` wall 放行
//
// Java 依据：
// - SQLExprParser#parseTop 只消费 `TOP n [PERCENT]`；SQLServer 方言
//   （SQLServerStatementParser/SQLServerSelectParser）无 WITH TIES 产生式，
//   `SELECT TOP 5 PERCENT WITH TIES a FROM t ORDER BY a` 抛
//   ParserException（"not supported ... token IDENTIFIER a"）。
// - WallProvider#checkInternal 捕获 ParserException → strictSyntaxCheck=true
//   （默认）→ SyntaxErrorViolation → checkValid=false。
// - live 差分证据：sql-differential/comparison.tsv
//   `mssql_top_percent_ties wall DIFFERENT sqlserver=false / sqlserver=true`。
// ---------------------------------------------------------------------------

#[test]
fn d7_wall_rejects_top_percent_with_ties_like_java() {
    // live 探针（druid-1.2.28 jar，TopTiesProbe）：
    //   `TOP 5 PERCENT WITH TIES` → ParserException, wall=false
    //   `TOP 5 WITH TIES`        → ParserException, wall=false
    //   `TOP (5) WITH TIES`      → ParserException, wall=false
    for sql in [
        "SELECT TOP 5 PERCENT WITH TIES a FROM t ORDER BY a",
        "SELECT TOP 5 WITH TIES a FROM t ORDER BY a",
        "SELECT TOP (5) WITH TIES a FROM t ORDER BY a",
    ] {
        assert!(
            !WallUtils::is_validate_sql_server(sql).unwrap(),
            "Java sqlserver parser rejects `{sql}`; wall must not pass it"
        );
    }
}

/// 防过拦：`TOP n`、`TOP n PERCENT`（无 WITH TIES）在 Java 可解析（parseTop
/// 支持 PERCENT），wall 必须继续放行。
#[test]
fn d7_wall_still_allows_top_and_top_percent() {
    assert!(
        WallUtils::is_validate_sql_server("SELECT TOP 10 * FROM t").unwrap(),
        "plain TOP must stay valid (frozen matrix mssql_top wall MATCH)"
    );
    assert!(
        WallUtils::is_validate_sql_server("SELECT TOP 10 PERCENT * FROM t ORDER BY a").unwrap(),
        "TOP n PERCENT without WITH TIES must stay valid (Java parseTop supports PERCENT)"
    );
}

// ---------------------------------------------------------------------------
// D3（HIGH）：Doris `BUCKETS AUTO` format 回写丢失
//
// Java 依据：
// - StarRocksCreateTableParser#parseDistributedBy：`BUCKETS LITERAL_INT` →
//   setBuckets(n)；`BUCKETS AUTO` → setAutoBucket(true)。
// - StarRocksOutputVisitor#printDistributedBy：`HASH (cols)` 后
//   isAutoBucket() → 输出 ` BUCKETS AUTO`，否则 buckets>0 → ` BUCKETS n`。
// - live 差分证据：comparison.tsv `doris_create_buckets_auto format DIFFERENT`：
//   Java 保留 `... DISTRIBUTED BY HASH (k1) BUCKETS AUTO`，Rust 丢失 AUTO。
//   修复后 Rust format 必须保留 `BUCKETS AUTO`（布局差异另属格式合同，
//   不在本缺陷范围）。
// ---------------------------------------------------------------------------

#[test]
fn d3_doris_format_preserves_buckets_auto() {
    let sql = "CREATE TABLE t (k1 INT) DISTRIBUTED BY HASH(k1) BUCKETS AUTO";
    let formatted = SqlUtils::format(sql, DbType::Doris).expect("parse must succeed");
    assert!(
        formatted.contains("BUCKETS AUTO"),
        "format must preserve `BUCKETS AUTO`, got: {formatted}"
    );
    // 往返保真：AST 表示不可静默吞掉子句。
    let reparsed = SqlUtils::format(&formatted, DbType::Doris).expect("re-parse must succeed");
    assert!(
        reparsed.contains("BUCKETS AUTO"),
        "round-trip must keep `BUCKETS AUTO`, got: {reparsed}"
    );
}

/// 防回归：`BUCKETS 10` 数值桶数保持既有回写行为。
#[test]
fn d3_doris_format_still_preserves_numeric_buckets() {
    let sql = "CREATE TABLE t (k1 INT) DISTRIBUTED BY HASH(k1) BUCKETS 10";
    let formatted = SqlUtils::format(sql, DbType::Doris).expect("parse must succeed");
    assert!(
        formatted.contains("BUCKETS 10"),
        "format must preserve `BUCKETS 10`, got: {formatted}"
    );
}

/// 一致性合同：format 与 parameterize 对 `BUCKETS AUTO` 必须同保同弃，
/// 不得出现"一个保留一个丢失"的自相矛盾。
#[test]
fn d3_doris_format_and_parameterize_agree_on_buckets_auto() {
    let sql = "CREATE TABLE t (k1 INT) DISTRIBUTED BY HASH(k1) BUCKETS AUTO";
    let formatted = SqlUtils::format(sql, DbType::Doris).expect("parse must succeed");
    let parameterized = SqlUtils::parameterize(sql);
    assert_eq!(
        formatted.contains("BUCKETS AUTO"),
        parameterized.contains("BUCKETS AUTO"),
        "format({formatted:?}) and parameterize({parameterized:?}) must agree on BUCKETS AUTO"
    );
}

// ---------------------------------------------------------------------------
// PFS-41-DEF-001（Medium）：慢 SQL 把失败执行计入
//
// Java 依据（druid-1.2.28 com/alibaba/druid/filter/stat/StatFilter.java）：
// - 慢 SQL 判定块（`millis >= slowSqlMillis → handleSlowSql`）只在成功路径
//   internalAfterStatementExecute（先 incrementExecuteSuccessCount）；
// - 错误路径 statementExecuteErrorAfter 只做 error 计数，不做任何慢 SQL
//   判定 / 慢日志 / lastSlowParameters。
// ---------------------------------------------------------------------------

#[test]
fn pfs41_failed_execution_is_not_counted_as_slow_sql() {
    let collector =
        std::sync::Arc::new(StatsCollector::new("defect-pfs41", Duration::from_secs(10)));
    assert_eq!(collector.slow_sql_count(), 0);

    // 成功 + 超阈值 → 计慢。
    collector.record_sql_with_merge_and_slow_millis(
        "select slow-ok",
        Duration::from_millis(300),
        true,
        true,
        200,
    );
    // 成功 + 未达阈值 / 边界相等。
    collector.record_sql_with_merge_and_slow_millis(
        "select fast",
        Duration::from_millis(100),
        true,
        true,
        200,
    );
    collector.record_sql_with_merge_and_slow_millis(
        "select edge",
        Duration::from_millis(200),
        true,
        true,
        200,
    );
    assert_eq!(
        collector.slow_sql_count(),
        2,
        "300/100/200ms 成功序列应计 2 次"
    );

    // 失败 + 超阈值 → Java 语义不计慢。
    collector.record_sql_with_merge_and_slow_millis(
        "select slow-error",
        Duration::from_millis(500),
        false,
        true,
        200,
    );
    assert_eq!(
        collector.slow_sql_count(),
        2,
        "Java StatFilter 仅在成功路径计慢：失败执行不得计入 slow_sql_count"
    );
}

/// 同语义的第二入口（`_stat` 变体）也必须按 ok 门控。
#[test]
fn pfs41_failed_execution_stat_entry_is_not_counted_as_slow_sql() {
    let collector = std::sync::Arc::new(StatsCollector::new(
        "defect-pfs41-stat",
        Duration::from_secs(10),
    ));
    collector.record_sql_with_merge_and_slow_millis_stat(
        "select ok-slow",
        Duration::from_millis(300),
        true,
        true,
        200,
    );
    let stat = collector.record_sql_with_merge_and_slow_millis_stat(
        "select err-slow",
        Duration::from_millis(900),
        false,
        true,
        200,
    );
    // 失败执行本身仍要落 error 统计，但不得计慢。
    assert_eq!(
        collector.slow_sql_count(),
        1,
        "only the successful slow execution may count"
    );
    assert_eq!(
        stat.error_count(),
        1,
        "failed execution must still record error count"
    );
}
