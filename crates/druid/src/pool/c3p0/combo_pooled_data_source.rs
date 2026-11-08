//! 对应 Java 类：`com.mchange.v2.c3p0.ComboPooledDataSource`
//! （druid 1.2.28 `druid-wrapper/src/main/java/com/mchange/v2/c3p0/`）。
//!
//! Java 版 `ComboPooledDataSource extends DruidDataSourceC3P0Adapter` 且零新增
//! 成员——继承意味着全部 89 个 c3p0 访问器都落在 `ComboPooledDataSource` 上。
//! Rust 以「组合 + Deref」建模 `extends`：[`ComboPooledDataSource`] 是独立
//! 结构体（提供 c3p0 命名构造入口），并通过
//! [`Deref`](std::ops::Deref)/[`DerefMut`](std::ops::DerefMut) 把适配器的
//! 完整访问器面透传出来，而不是纯类型别名。
//!
//! 差异登记：`druid-wrapper` crate 的 `c3p0::ComboPooledDataSource` 仍是指向
//! canonical `DruidDataSource` 的类型别名（4.5 报告 N1 的历史事实）；本类型
//! 是补齐 c3p0 方法面后的真实实现入口，两者并存。

use std::ops::{Deref, DerefMut};

use crate::pool::druid_data_source_c3p0_adapter::DruidDataSourceC3P0Adapter;

/// c3p0 `ComboPooledDataSource` 的组合实现。
///
/// 对应 Java: `com.mchange.v2.c3p0.ComboPooledDataSource`（继承
/// `DruidDataSourceC3P0Adapter`，零新增状态与方法）。
pub struct ComboPooledDataSource {
    adapter: DruidDataSourceC3P0Adapter,
}

impl Default for ComboPooledDataSource {
    fn default() -> Self {
        Self::new()
    }
}

impl ComboPooledDataSource {
    /// 构造 c3p0 数据源，继承 Java 构造函数默认值。
    ///
    /// 对应 Java: `ComboPooledDataSource()` → `DruidDataSourceC3P0Adapter()`
    /// （initialPoolSize=3、minPoolSize=3、maxPoolSize=15、acquireIncrement=3、
    /// acquireRetryDelay=1000ms、autoCommitOnClose=true）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            adapter: DruidDataSourceC3P0Adapter::new(),
        }
    }

    /// c3p0 主路径便捷构造：`new()` + `setJdbcUrl`/`setUser`/`setPassword`。
    ///
    /// 对应 Java: c3p0 配置注入主路径（`ComboPooledDataSource` 经 Bean setter
    /// 注入 jdbcUrl/user/password 后 `getConnection()`）。
    #[must_use]
    pub fn with_jdbc_url(
        jdbc_url: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        let source = Self::new();
        let _ = source.set_jdbc_url(Some(jdbc_url.into()));
        let _ = source.set_user(Some(user.into()));
        source.set_password(Some(password.into()));
        source
    }

    /// 返回内部适配器引用。
    ///
    /// 与 Java `ComboPooledDataSource` 向上转型为
    /// `DruidDataSourceC3P0Adapter` 等价的显式入口。
    #[must_use]
    pub fn adapter(&self) -> &DruidDataSourceC3P0Adapter {
        &self.adapter
    }

    /// 消费包装并返回内部适配器。
    #[must_use]
    pub fn into_adapter(self) -> DruidDataSourceC3P0Adapter {
        self.adapter
    }
}

/// Java `extends` 的方法解析镜像：`ComboPooledDataSource` 上可直接调用全部
/// c3p0 访问器。这是继承关系的刻意建模（对应 Java IS-A），不引入池中池。
impl Deref for ComboPooledDataSource {
    type Target = DruidDataSourceC3P0Adapter;

    fn deref(&self) -> &Self::Target {
        &self.adapter
    }
}

impl DerefMut for ComboPooledDataSource {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.adapter
    }
}
