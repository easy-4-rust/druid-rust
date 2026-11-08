//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_alter_table`。
//!
//! Java 通过 `provider.getConfig().setAlterTableAllow(true)` 在构造后放开 DDL；
//! Rust 等价地在构造前置位同名字段，断言（checkValid == true 且 alterCount == 1）逐条保留。
//!
//! Java `testOracle` 用例（`alter table t add (fname varchar(50))` Oracle 方括号语法）
//! 在 Rust 侧被拒绝，保留 MISSING；`testPG`/`testSQLServer` 在 Java 源中已被注释。

use druid::sql::{MySqlWallProvider, WallConfig};

/// Java 源句（testMySql 方法局部变量），逐字符照抄。
const SQL: &str = "alter table t add column fname varchar(50)";

/// 对应 Java: WallStatTest_alter_table#testMySql。
#[test]
fn wall_stat_test_alter_table_test_mysql() {
    let mut config = WallConfig::default();
    config.alter_table_allow = true;
    let provider = MySqlWallProvider::with_config(config);
    assert!(provider.check_valid(SQL).unwrap());
    let alter_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.alter_count)
        .unwrap_or_default();
    assert_eq!(alter_count, 1);
}
