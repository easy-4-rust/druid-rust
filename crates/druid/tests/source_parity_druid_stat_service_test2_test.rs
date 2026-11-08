//! Java `DruidStatServiceTest2`（多数据源管理服务）可脱离连接池验证子集的
//! 来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/stat/DruidStatServiceTest2.java
//!
//! Java `test_getWallStatMap` 只冒烟调用
//! `DruidStatService.getWallStatMap(emptyMap())`（无断言，可观察契约是调用
//! 不抛异常）。Rust 同一语义由全局 facade 的 `wall_stat_data(None)` 承担，
//! 调用成功即契约成立。依赖两个 mock 数据源执行流的用例
//! （getSqlList/getSqlById/getDataSourceList）不在本批映射，保持 MISSING。

use druid::stats::DruidStatManagerFacade;

/// 对应 Java: DruidStatServiceTest2#test_getWallStatMap
#[test]
fn druid_stat_service_test2_test_test_get_wall_stat_map() {
    // Java: DruidStatService.getInstance().getWallStatMap(Collections.emptyMap())
    let _wall_stat = DruidStatManagerFacade::global().wall_stat_data(None);
}
