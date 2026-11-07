//! `java.sql.SQLPermission` 构造器的 Rust 合同。
//!
//! 对应 Java: java.sql.SQLPermission#<init>(String) 与
//! java.sql.SQLPermission#<init>(String, String)
//!
//! Java 语义要点：单参构造 `SQLPermission(String name)` 只保存权限名，动作串为空；
//! 双参构造 `SQLPermission(String name, String actions)` 同时保存权限名与动作串。
//! Rust 侧两个构造器折叠为 [`SqlPermission::new`]，用 `Option<String>` 的 `None`
//! 表达 Java 单参构造中"没有动作串"的状态。

use druid::sql::SqlPermission;

#[test]
fn sql_permission_name_constructor_defaults_actions() {
    // 对应 Java: SQLPermission(String name)
    let permission = SqlPermission::new("java.sql.Statement.setMaxRows", None);

    // Java 单参构造保留权限名原文。
    assert_eq!(permission.name(), "java.sql.Statement.setMaxRows");
    // Java 单参构造没有动作串，Rust 侧用 None 表达。
    assert_eq!(permission.actions(), None);
}

#[test]
fn sql_permission_name_actions_constructor_keeps_both() {
    // 对应 Java: SQLPermission(String name, String actions)
    let permission = SqlPermission::new(
        "java.sql.Connection.setNetworkTimeout",
        Some("setNetworkTimeout".to_owned()),
    );

    // 双参构造逐字保留权限名与动作串。
    assert_eq!(permission.name(), "java.sql.Connection.setNetworkTimeout");
    assert_eq!(permission.actions(), Some("setNetworkTimeout"));
    // 动作串为空串时仍视为"提供了动作"，与 None 区分。
    let empty_actions = SqlPermission::new("java.sql.Connection.abort", Some(String::new()));
    assert_eq!(empty_actions.name(), "java.sql.Connection.abort");
    assert_eq!(empty_actions.actions(), Some(""));
    assert_ne!(empty_actions.actions(), None);
}
