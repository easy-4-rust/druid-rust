#![allow(deprecated)]
//! Java `JdbcTraceManagerTest`（trace 管理器单例）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/stat/JdbcTraceManagerTest.java
//!
//! Java `test_instance` 只调用 `JdbcTraceManager.getInstance()`（无断言，
//! 可观察契约是单例获取不抛异常）。Rust 对应单例入口为
//! `RdbcTraceManager::global()`（工程统一把 JDBC 前缀映射为 RDBC）。

use druid::stats::RdbcTraceManager;

/// 对应 Java: JdbcTraceManagerTest#test_instance
#[test]
fn jdbc_trace_manager_test_test_instance() {
    // Java: JdbcTraceManager.getInstance()
    let _trace_manager = RdbcTraceManager::global();
}
