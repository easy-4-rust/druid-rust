//! Java `SQLServerWallTest_8`（SQL Server 强制参数化）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest_8.java
//!
//! 唯一用例全量映射：`mustParameterized=true` 后字面量 WHERE 条件被拒绝。
//! SQL 逐字符照抄 Java 原文。

use druid::sql::{SqlServerWallProvider, WallConfig};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest_8#test_true
///
/// 强制参数化开启后 `where fid = 1` 被拒绝（Java 用例名为 test_true，
/// 断言实为 checkValid 为 false，照抄断言原文）。Java 基于默认构造
/// （加载内置规则目录）后再置开关，Rust 以
/// `with_config_dir(DEFAULT_CONFIG_DIR)` 等价复刻。
#[test]
fn sql_server_wall_test8_test_true() {
    let mut config = WallConfig::with_config_dir(SqlServerWallProvider::DEFAULT_CONFIG_DIR);
    config.must_parameterized = true;
    let provider = SqlServerWallProvider::with_config(config);

    assert!(!provider
        .check_valid("select * from t where fid = 1")
        .expect("Java asserts literal WHERE is rejected under mustParameterized"));
}
