//! 内置驱动族的静态分发标识。

use std::fmt;

/// 内置驱动族的静态分发标识（静态分发原型首批：`sqlx` / `toasty` / `jdbc-agent`）。
///
/// `#[non_exhaustive]`：未来新增内置驱动族不会破坏下游 `match`；下游分支必须保留
/// wildcard 分支，wildcard 语义固定为"该族未注册静态分发，继续走动态注册与协商路径"。
/// 非内置（第三方 / 运行时注册）驱动永远不出现在该枚举中，对应规格
/// `static-driver-dispatch` 的"外部扩展点保留动态注册能力"。
///
/// 所有驱动（无论静态还是动态接入）仍实现同一 RDBC standard
/// （`Connection` / `Statement` / `DatabaseMetaData` 等合同）；`DriverKind` 只是
/// 分发标识，不引入第二套驱动 trait tree。对应 Java: 无（Rust 静态分发原型新增对象）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DriverKind {
    /// SQLx 驱动族（sqlite / mysql / postgresql）。
    ///
    /// 对应动态路径：`DriverRegistry` 的 `sqlx` provider 与
    /// `druid_wrapper::sqlx::SqlxConnectionFactory`。
    Sqlx,
    /// Toasty ORM 驱动族。
    ///
    /// 对应动态路径：`druid_wrapper::toasty::ToastyConnectionFactory`。
    Toasty,
    /// JDBC Agent（JVM 桥）驱动族。
    ///
    /// 对应动态路径：`DriverRegistry` 的 `jdbc-agent` provider 与
    /// `druid_wrapper::jdbc_agent::JdbcAgentConnectionFactory`。
    JdbcAgent,
}

impl DriverKind {
    /// 返回该族的 provider 注册键；与动态路径
    /// `DriverRegistry#register_factory_provider` 使用的键同名，便于诊断比对。
    #[must_use]
    pub const fn provider_id(self) -> &'static str {
        match self {
            Self::Sqlx => "sqlx",
            Self::Toasty => "toasty",
            Self::JdbcAgent => "jdbc-agent",
        }
    }

    /// 返回静态分发原型首批覆盖的全部内置族（按声明顺序）。
    ///
    /// 该列表只描述"原型已知族"；新增内置族不改变第三方驱动的动态路径。
    #[must_use]
    pub const fn built_in_families() -> &'static [DriverKind] {
        &[Self::Sqlx, Self::Toasty, Self::JdbcAgent]
    }
}

impl fmt::Display for DriverKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.provider_id())
    }
}

#[cfg(test)]
mod tests {
    use super::DriverKind;

    /// 首批三族的 provider 键必须与动态注册键同名，保证诊断可比对。
    #[test]
    fn provider_id_matches_dynamic_registration_keys() {
        assert_eq!(DriverKind::Sqlx.provider_id(), "sqlx");
        assert_eq!(DriverKind::Toasty.provider_id(), "toasty");
        assert_eq!(DriverKind::JdbcAgent.provider_id(), "jdbc-agent");
    }

    /// 首批覆盖列表按声明顺序包含三个内置族。
    #[test]
    fn built_in_families_cover_first_batch() {
        assert_eq!(
            DriverKind::built_in_families(),
            &[DriverKind::Sqlx, DriverKind::Toasty, DriverKind::JdbcAgent]
        );
    }

    /// Display 与 provider 键一致。
    #[test]
    fn display_uses_provider_id() {
        assert_eq!(DriverKind::JdbcAgent.to_string(), "jdbc-agent");
    }
}
