//! Java `SQLServerWallTest_6`（UPDATE 拒绝 + 表统计）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest_6.java
//!
//! 唯一用例全量映射：含 `HOST_NAME()` 永真比较的 UPDATE 被拒绝，同时
//! provider 表统计记录 1 张表 `t`（对应 Java `getTableStats()` 断言）。
//! Java 基于默认构造（加载内置规则目录）后再置开关，Rust 以
//! `with_config_dir(DEFAULT_CONFIG_DIR)` 等价复刻。SQL 逐字符照抄 Java 原文。

use druid::sql::{SqlServerWallProvider, WallConfig};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest_6#test_true
///
/// 拒绝 UPDATE + 表统计恰好记录 `t` 一张表。
#[test]
fn sql_server_wall_test6_test_true() {
    let mut config = WallConfig::with_config_dir(SqlServerWallProvider::DEFAULT_CONFIG_DIR);
    config.select_having_alway_true_check = true;
    let provider = SqlServerWallProvider::with_config(config);

    assert!(!provider
        .check_valid("update t set fid = 1 where LEN(HOST_NAME()) > 0")
        .expect("Java asserts HOST_NAME() always-true UPDATE is rejected"));

    let stats = provider.table_stat_values(false);
    assert_eq!(
        stats.len(),
        1,
        "Java asserts exactly one table stat is recorded"
    );
    assert_eq!(stats[0].name, "t", "Java asserts the recorded table is t");
}
