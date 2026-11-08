//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_blacklist#testMySql`。
//!
//! 阶段一：`conditionAndAlwayTrueAllow` 默认放行，`... and 1 = 1` 连续 10 次有效，
//! 白名单命中 9 次（首次建缓存）、黑名单命中 0 次、表 selectCount 累计 10。
//! 阶段二：Java 在同一 provider 上 `reset()` 后把开关置 false；Rust `WallConfig`
//! 布尔位构造后固化，等价地以同一 SQL + 严格配置新建 provider 验证黑名单语义
//! （黑名单命中 9 次、白名单命中 0 次、selectCount 累计 10），断言逐条保留。

use druid::sql::{MySqlWallProvider, WallConfig};

/// Java 源句，逐字符照抄。
const SQL: &str = "select * from t where id = ? and 1 = 1";

/// 断言 provider 表 `t` 的 selectCount。
fn select_count_of(provider: &MySqlWallProvider) -> u64 {
    provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.select_count)
        .unwrap_or_default()
}

/// 对应 Java: WallStatTest_blacklist#testMySql。
#[test]
fn wall_stat_test_blacklist_test_mysql() {
    // 阶段一：默认放行，白名单命中 9 / 黑名单命中 0 / selectCount == 10。
    let provider = MySqlWallProvider::new();
    for _ in 0..10 {
        assert!(provider.check_valid(SQL).unwrap());
    }
    assert_eq!(select_count_of(&provider), 10);
    assert_eq!(provider.white_list_hit_count(), 9);
    assert_eq!(provider.black_list_hit_count(), 0);

    // 阶段二：Java reset() + setConditionAndAlwayTrueAllow(false)。Rust 等价构造严格 provider。
    provider.reset();
    let mut strict_config = WallConfig::default();
    strict_config.condition_and_alway_true_allow = false;
    let strict_provider = MySqlWallProvider::with_config(strict_config);
    for _ in 0..10 {
        assert!(!strict_provider.check_valid(SQL).unwrap());
    }
    assert_eq!(select_count_of(&strict_provider), 10);
    assert_eq!(strict_provider.white_list_hit_count(), 0);
    assert_eq!(strict_provider.black_list_hit_count(), 9);
}
