//! 三族（sqlx / toasty / jdbc-agent）静态分发接线（migration-completion-roadmap 7.3）。
//!
//! 接线只新增文件：每个驱动族实现 `druid-rdbc::dispatch::StaticDispatchDriver`，
//! 复用其动态路径的同一工厂构造与 `create` 调用，不复制执行逻辑；
//! `crates/druid-wrapper/src/jdbc_agent/`、`sqlx/`、`toasty/` 既有文件不改动。
//! `dispatch!` 宏与 `DriverKind` 定义在 `druid-rdbc`，本 crate 不引入依赖边界例外。

#[cfg(feature = "jdbc-agent")]
mod jdbc_agent_static_dispatch_driver;
#[cfg(feature = "sqlx")]
mod sqlx_static_dispatch_driver;
#[cfg(feature = "toasty")]
mod toasty_static_dispatch_driver;

#[cfg(feature = "jdbc-agent")]
pub use jdbc_agent_static_dispatch_driver::JdbcAgentStaticDispatchDriver;
#[cfg(feature = "sqlx")]
pub use sqlx_static_dispatch_driver::SqlxStaticDispatchDriver;
#[cfg(feature = "toasty")]
pub use toasty_static_dispatch_driver::ToastyStaticDispatchDriver;

use druid_rdbc::dispatch::{DriverKind, StaticDispatchTable};
use std::sync::Arc;

/// 构造包含当前 feature 已启用驱动族的静态分发表。
///
/// 与 `DruidDriverRegistry::builtin` 的动态 provider 安装一一对应：
/// - `sqlx` feature → `DriverKind::Sqlx`
/// - `toasty` feature → `DriverKind::Toasty`
/// - `jdbc-agent` **不在默认表内**：动态路径同样要求显式
///   `with_jdbc_agent(options)` 安装运行时；请使用
///   `builtin_static_dispatch_table_with_jdbc_agent`（需启用 `jdbc-agent` feature）。
#[must_use]
pub fn builtin_static_dispatch_table() -> StaticDispatchTable {
    let mut table = StaticDispatchTable::new();
    #[cfg(feature = "sqlx")]
    table.register(Arc::new(SqlxStaticDispatchDriver::new()));
    #[cfg(feature = "toasty")]
    table.register(Arc::new(ToastyStaticDispatchDriver::new()));
    table
}

/// 构造包含 JDBC Agent 族（显式运行时配置）的静态分发表。
///
/// 与动态路径 `DruidDriverRegistry::builtin()?.with_jdbc_agent(options)` 语义一致：
/// 未显式提供 Agent 运行时配置时，`DriverKind::JdbcAgent` 保持不可解析。
#[cfg(feature = "jdbc-agent")]
#[must_use]
pub fn builtin_static_dispatch_table_with_jdbc_agent(
    options: crate::jdbc_agent::JdbcAgentOptions,
) -> StaticDispatchTable {
    let mut table = builtin_static_dispatch_table();
    table.register(Arc::new(JdbcAgentStaticDispatchDriver::new(options)));
    table
}

/// 返回当前 feature 已启用的内置驱动族（按 builtin 表注册顺序）。
#[must_use]
pub fn enabled_driver_kinds() -> Vec<DriverKind> {
    builtin_static_dispatch_table().registered_kinds()
}

#[cfg(test)]
mod tests {
    use super::{builtin_static_dispatch_table, enabled_driver_kinds};

    /// builtin 表只登记当前 feature 已启用的内置族，表内容确定且顺序稳定。
    #[test]
    fn builtin_table_registers_only_enabled_families() {
        let table = builtin_static_dispatch_table();
        let kinds = table.registered_kinds();
        assert_eq!(kinds, enabled_driver_kinds());
        // 同一 feature 集合下注册顺序稳定：sqlx → toasty（jdbc-agent 需显式配置）。
        let expected_order = [
            (cfg!(feature = "sqlx"), "sqlx"),
            (cfg!(feature = "toasty"), "toasty"),
        ];
        let mut expected = Vec::new();
        for (enabled, name) in expected_order {
            if enabled {
                expected.push(name);
            }
        }
        let actual = kinds
            .iter()
            .map(|kind| kind.provider_id())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}
