//! JDBC Agent（JVM 桥）驱动族的静态分发入口。
//!
//! 复用动态路径的同一 `JdbcAgentConnectionFactory` 构造与 `create` 调用，
//! 不复制任何执行逻辑；返回 canonical `Box<dyn Connection>`。
//! 对应动态路径：`DruidDriverRegistry#with_jdbc_agent` 安装的 `jdbc-agent` provider。

use crate::jdbc_agent::{JdbcAgentConnectionFactory, JdbcAgentOptions};
use druid_rdbc::connection::Connection;
use druid_rdbc::dispatch::{DriverKind, StaticDispatchDriver};
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::RdbcError;

/// JDBC Agent 驱动族的静态分发驱动入口。
///
/// 持有 Agent 运行时配置（JVM 命令、classpath、运行时标识等），与动态路径
/// `with_jdbc_agent(options)` 携带的配置一一对应；URL 与验证语句由调用方传入。
#[derive(Clone)]
pub struct JdbcAgentStaticDispatchDriver {
    options: JdbcAgentOptions,
    validation_query: Option<String>,
}

impl std::fmt::Debug for JdbcAgentStaticDispatchDriver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JdbcAgentStaticDispatchDriver")
            .field("options", &self.options)
            .field(
                "validation_query",
                &self.validation_query.as_deref().unwrap_or("<none>"),
            )
            .finish()
    }
}

impl JdbcAgentStaticDispatchDriver {
    /// 使用 Agent 运行时配置创建静态分发入口。
    #[must_use]
    pub fn new(options: JdbcAgentOptions) -> Self {
        Self {
            options,
            validation_query: None,
        }
    }

    /// 设置连接验证语句；与动态路径 `validation_query` 参数语义一致。
    #[must_use]
    pub fn validation_query(mut self, validation_query: Option<String>) -> Self {
        self.validation_query = validation_query;
        self
    }
}

#[async_trait::async_trait]
impl StaticDispatchDriver for JdbcAgentStaticDispatchDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::JdbcAgent
    }

    fn name(&self) -> &str {
        // 与动态路径 provider 注册键一致（`with_jdbc_agent` 注册 "jdbc-agent"）。
        "jdbc-agent"
    }

    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        // 与动态路径完全同一工厂构造与 create 调用；静态分支只分派，不复制执行逻辑。
        // 动态 provider 通过 factory.property 注入连接属性；静态入口保持同一默认
        // （JDBC 连接属性由 URL 参数承载）。
        let factory = JdbcAgentConnectionFactory::new(
            url,
            self.validation_query.clone(),
            self.options.clone(),
        );
        factory.create().await
    }
}
