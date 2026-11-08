//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_select_2`。
//!
//! 反引号引用 + CONCAT + IN 组合语句必须放行且表 `t` selectCount == 1。
//! Java `testOracle`/`testPG`/`testSQLServer` 用例未纳入（Rust 对应方言拒绝该
//! MySQL 专用反引号语法，属未批准分歧），保留 MISSING。

use druid::sql::MySqlWallProvider;

/// Java 源句，逐字符照抄（含换行与缩进）。
const SQL: &str = "SELECT *\nFROM `t`\nWHERE `t`.`col1` = '1'\n    AND `t`.`col2` = 0\n    AND CONCAT(t.col3, '_', t.col4) IN ('abc_def')";

/// 对应 Java: WallStatTest_select_2#testMySql。
#[test]
fn wall_stat_test_select_2_test_mysql() {
    let provider = MySqlWallProvider::new();
    assert!(provider.check_valid(SQL).unwrap());
    let select_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.select_count)
        .unwrap_or_default();
    assert_eq!(select_count, 1);
}
