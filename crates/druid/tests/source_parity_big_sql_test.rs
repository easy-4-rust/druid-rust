//! Java `BigSqlTest`（10000 段条件的超长 SQL）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/BigSqlTest.java
//!
//! 两个用例全量映射：`SELECT c from sbtest where id=0` 追加 10000 段
//! ` or id=0` / ` and id=0` 后仍合法。Rust 递归解析深 AST 需要更大线程
//! 栈，测试体在 512 MiB 栈的派生线程中执行（Java 深递归由 JVM 动态扩栈，
//! 语义等价的运行环境适配），SQL 逐字符照抄 Java 原文。

use druid::sql::{WallConfig, WallUtils};

/// 在加大栈的派生线程中执行断言，规避 Rust 深递归 AST 的默认线程栈限制。
fn with_big_stack(action: impl FnOnce() + Send + 'static) {
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(action)
        .expect("spawn big-stack worker thread");
    handle.join().expect("big-stack worker panicked");
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BigSqlTest#test_true
///
/// 10000 段 ` or id=0` 追加后整体合法。
#[test]
fn big_sql_test_test_true() {
    with_big_stack(|| {
        let mut sql = String::from("SELECT c from sbtest where id=0");
        for _ in 0..10000 {
            sql.push_str(" or id=0");
        }
        let config = WallConfig::builder().build();
        assert!(WallUtils::is_validate_my_sql_with_config(&sql, config)
            .expect("Java asserts the 10000-clause OR chain passes validation"));
    });
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BigSqlTest#test_true2
///
/// 10000 段 ` and id=0` 追加后整体合法。
#[test]
fn big_sql_test_test_true2() {
    with_big_stack(|| {
        let mut sql = String::from("SELECT c from sbtest where id=0");
        for _ in 0..10000 {
            sql.push_str(" and id=0");
        }
        let config = WallConfig::builder().build();
        assert!(WallUtils::is_validate_my_sql_with_config(&sql, config)
            .expect("Java asserts the 10000-clause AND chain passes validation"));
    });
}
