//! Java `WallUpdateCheckTest`（`updateCheckColumns` + handler 业务一致性
//! 检查）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallUpdateCheckTest.java
//!
//! 唯一用例全量映射：Java 的匿名 `WallUpdateCheckHandler` 在 Rust 对应
//! 实现 `WallUpdateCheckHandler` trait 的闭包型 struct（语义等价适配）。
//! 断言序列与 Java 一致：默认无违规 → handler 拒绝产生违规 → handler
//! 放行恢复无违规 → 白/黑名单命中为 0 → IN 列表的 filterValues 恰为
//! 2 个。SQL 逐字符照抄 Java 原文。

use std::sync::Arc;

use druid::sql::{MySqlWallProvider, WallUpdateCheckHandler};
use druid_rdbc::types::Value;

/// 固定裁决（可选校验 IN 列表长度）的 UPDATE 检查器。
///
/// 对应 Java: 匿名 `WallUpdateCheckHandler` 实现。
struct FixedVerdictHandler {
    verdict: bool,
    expected_filter_values: Option<usize>,
}

impl WallUpdateCheckHandler for FixedVerdictHandler {
    fn check(
        &self,
        _table: &str,
        _column: &str,
        _set_value: &Value,
        filter_values: &[Value],
    ) -> bool {
        if let Some(expected) = self.expected_filter_values {
            assert_eq!(
                filter_values.len(),
                expected,
                "Java asserts the IN-list filterValues size"
            );
        }
        self.verdict
    }
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUpdateCheckTest#test_update_check_handler
///
/// handler 拒绝/放行切换下的违规序列与计数断言。
#[test]
fn wall_update_check_test_test_update_check_handler() {
    let provider = MySqlWallProvider::new();
    provider
        .config()
        .add_update_check_columns("t_orders.status");

    {
        let result = provider.check("update t_orders set status = 3 where id = 3 and status = 4");
        assert!(
            result.violations().is_empty(),
            "Java asserts no violations before a handler is installed"
        );
    }

    provider
        .config()
        .set_update_check_handler(Some(Arc::new(FixedVerdictHandler {
            verdict: false,
            expected_filter_values: None,
        })));
    {
        let result = provider.check("update t_orders set status = 3 where id = 3 and status = 4");
        assert!(
            !result.violations().is_empty(),
            "Java asserts a rejecting handler produces violations"
        );
    }

    provider
        .config()
        .set_update_check_handler(Some(Arc::new(FixedVerdictHandler {
            verdict: true,
            expected_filter_values: None,
        })));
    {
        let result = provider.check("update t_orders set status = 3 where id = 3 and status = 4");
        assert!(
            result.violations().is_empty(),
            "Java asserts an allowing handler clears violations"
        );
    }
    assert_eq!(
        provider.white_list_hit_count(),
        0,
        "Java asserts no white-list hits"
    );
    assert_eq!(
        provider.black_list_hit_count(),
        0,
        "Java asserts no black-list hits"
    );
    provider
        .config()
        .set_update_check_handler(Some(Arc::new(FixedVerdictHandler {
            verdict: true,
            expected_filter_values: Some(2),
        })));
    {
        let result =
            provider.check("update t_orders set status = 3 where id = 3 and status in (1, 2)");
        assert!(
            result.violations().is_empty(),
            "Java asserts the IN-list UPDATE passes with filterValues asserted to 2"
        );
    }
    {
        let result = provider.check(
            "update t_orders set status = 3 where id = 3 and status = 3 and status in (3, 4)",
        );
        assert!(
            result.violations().is_empty(),
            "Java asserts equality plus IN-list UPDATE passes"
        );
    }
}
