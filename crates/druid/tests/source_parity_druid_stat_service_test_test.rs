//! Java `DruidStatServiceTest`（管理 JSON 协议服务）可脱离连接池验证子集的
//! 来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/stat/DruidStatServiceTest.java
//!
//! Java 管理服务是单例：setUp 里 `setResetEnable(true)` 并
//! `service("/reset-all.json")` 清空统计。Rust `DruidStatService` 同为无状态
//! 门面 + 全局 facade，测试按同一顺序复位后调用同一 URL。Java 期望经
//! `JSONUtils.parse` 取 `ResultCode` / `Content` 字段；Rust 以 serde_json 保留
//! 同一断言形状。依赖 servlet/Spring mock 与连接池执行流的用例
//! （getSqlList/getSqlById/getDataSourceList/getDataSourceIdList/
//! getActiveConnectionStackTrace/getWebURI*/getWebSession/getSpring*/getResetAll）
//! 及直接断言私有 `getParameters` 的用例不在本批映射，保持 MISSING。
//! URL 字符串逐字符照抄 Java 源码。

use druid::stats::DruidStatService;
use serde_json::Value;

/// 对应 Java: DruidStatServiceTest#test_statService
///
/// Java 断言 `service("/bad.json")` 解析后 `ResultCode == -1`。
#[test]
fn druid_stat_service_test_test_stat_service() {
    DruidStatService.set_reset_enable(true);
    let _ = DruidStatService.service("/reset-all.json");
    let result = DruidStatService.service("/bad.json");
    let parsed: Value = serde_json::from_str(&result)
        .expect("Java JSONUtils.parse must succeed on the service payload");
    assert_eq!(
        Some(-1),
        parsed.get("ResultCode").and_then(Value::as_i64),
        "bad.json must answer ResultCode -1"
    );
}

/// 对应 Java: DruidStatServiceTest#test_statService_getBasic
///
/// Java 断言 Content 的 Version/Drivers 非空且 ResetEnable == true。
#[test]
fn druid_stat_service_test_test_stat_service_get_basic() {
    // Java setUp: DruidStatService.getInstance().setResetEnable(true)
    DruidStatService.set_reset_enable(true);
    let _ = DruidStatService.service("/reset-all.json");
    let result = DruidStatService.service("/basic.json");
    let parsed: Value = serde_json::from_str(&result)
        .expect("Java JSONUtils.parse must succeed on the service payload");
    let content = parsed
        .get("Content")
        .expect("Java expects a non-null Content map");
    assert!(
        content.get("Version").is_some_and(|value| !value.is_null()),
        "Version must be non-null"
    );
    assert!(
        content.get("Drivers").is_some_and(|value| !value.is_null()),
        "Drivers must be non-null"
    );
    assert_eq!(
        Some(true),
        content.get("ResetEnable").and_then(Value::as_bool),
        "ResetEnable must be true"
    );
}

/// 对应 Java: DruidStatServiceTest#test_statService_returnJSONActiveConnectionStackTrace
///
/// Java 断言 `service("/activeConnectionStackTrace-1.json")` 的
/// `ResultCode == -1`（无 removeAbandoned 数据源时返回错误包装）。
#[test]
fn druid_stat_service_test_test_stat_service_return_json_active_connection_stack_trace() {
    DruidStatService.set_reset_enable(true);
    let _ = DruidStatService.service("/reset-all.json");
    let result = DruidStatService.service("/activeConnectionStackTrace-1.json");
    let parsed: Value = serde_json::from_str(&result)
        .expect("Java JSONUtils.parse must succeed on the service payload");
    assert_eq!(
        Some(-1),
        parsed.get("ResultCode").and_then(Value::as_i64),
        "activeConnectionStackTrace-1.json must answer ResultCode -1"
    );
}
