//! `SQLx` canonical `Driver` adapter。
//!
//! 对应 Java: `java.sql.Driver` 的驱动实现（如 `org.sqlite.JDBC`）。本对象把
//! [`SqlxConnectionFactory`](super::SqlxConnectionFactory) 的直连能力接入
//! canonical `Driver` 协商协议：`accepts_url` 只声明 SQLx adapter 快速路径覆盖的
//! 三族 scheme（sqlite/mysql/postgresql），`connect` 委托同一工厂创建未池化的
//! canonical 连接，不复制连接逻辑。
//!
//! 合同说明：SQLx 的连接配置（用户、密码、模式等）按 SQLx 惯例放在 URL 内
//! （如 `postgres://user:pass@host/db`）；`connect` 的 `properties` 参数按
//! JDBC 语义接收并保留，不影响 URL 协商（SQLite 等本地库无凭据概念）。

use super::SqlxConnectionFactory;
use druid_rdbc::driver::{ConnectionProperties, Driver, DriverPropertyInfo};
use druid_rdbc::error::RdbcError;

use druid_rdbc::driver::ConnectionFactory as _;

/// `SQLx` canonical 驱动名；registry 与诊断使用。
const DRIVER_NAME: &str = "sqlx";
/// 驱动日志父命名空间；对应 Java `Driver#getParentLogger`。
const PARENT_LOGGER: &str = "druid.sqlx.driver";
/// SQLx 主版本号（sqlx 0.8.x 系列）。
const SQLX_MAJOR_VERSION: u32 = 0;
/// SQLx 次版本号（workspace 锁定 sqlx 0.8）。
const SQLX_MINOR_VERSION: u32 = 8;

/// `SQLx` canonical `Driver`。
///
/// 无内部状态；同一实例可注册进 [`druid_rdbc::driver::DriverManager`] 并被
/// 多线程并发调用（`Driver: Send + Sync`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SqlxDriver;

impl SqlxDriver {
    /// 创建 `SQLx` canonical 驱动实例。
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// 返回 URL 是否落在 SQLx adapter 声明的 scheme 集合内。
    ///
    /// 只匹配 `sqlite:`/`mysql:`/`postgres:`/`postgresql:` 前缀（与
    /// [`SqlxConnectionFactory`] 的原生 backend 快速路径一一对应）；其他 scheme
    /// 不声明接受，避免误协商。
    #[must_use]
    pub fn scheme_accepted(url: &str) -> bool {
        url.starts_with("sqlite:")
            || url.starts_with("mysql:")
            || url.starts_with("postgres:")
            || url.starts_with("postgresql:")
    }

    /// 解析 URL query 与调用方 properties，生成有序 property 描述符。
    ///
    /// 对应 Java `Driver#getPropertyInfo`：返回驱动可以接收的配置项及当前值。
    /// 顺序确定性：先按 URL query 中出现的顺序，再按 properties 的字典序补充。
    fn collect_property_info(
        url: &str,
        properties: &ConnectionProperties,
    ) -> Vec<DriverPropertyInfo> {
        let mut descriptors: Vec<DriverPropertyInfo> = Vec::new();
        let mut declared: Vec<String> = Vec::new();
        let query = url.split_once('?').map_or("", |(_, query)| query);
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            descriptors.push(DriverPropertyInfo::new(name, Some(value.to_owned())));
            declared.push(name.to_owned());
        }
        // properties 中尚未出现在 URL 的项按字典序补充为已提供配置。
        for (name, value) in properties {
            if declared.iter().any(|declared_name| declared_name == name) {
                continue;
            }
            descriptors.push(DriverPropertyInfo::new(name, Some(value.clone())));
        }
        descriptors
    }
}

#[async_trait::async_trait]
impl Driver for SqlxDriver {
    /// 返回稳定驱动名 `sqlx`。
    fn name(&self) -> &str {
        DRIVER_NAME
    }

    /// 判断是否声明接受 URL；该入口用于驱动查找，不作为连接尝试的前置过滤。
    /// 对应 Java: `Driver#acceptsURL`。
    fn accepts_url(&self, url: &str) -> bool {
        Self::scheme_accepted(url)
    }

    /// 尝试建立连接；不理解 URL 时返回 `Ok(None)`。
    ///
    /// 委托 [`SqlxConnectionFactory`] 创建未池化 canonical 连接；SQLx 建连错误
    /// （文件不存在、网络不可达等）保留原 SQL 异常分类。对应 Java: `Driver#connect`。
    async fn connect(
        &self,
        url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Option<Box<dyn druid_rdbc::connection::Connection>>, RdbcError> {
        if !Self::scheme_accepted(url) {
            return Ok(None);
        }
        let factory = SqlxConnectionFactory::new(url);
        factory.create().await.map(Some)
    }

    /// 返回 URL query 与调用方 properties 反映的 property 描述符。
    /// 对应 Java: `Driver#getPropertyInfo`。
    fn property_info(
        &self,
        url: &str,
        properties: &ConnectionProperties,
    ) -> Result<Vec<DriverPropertyInfo>, RdbcError> {
        Ok(Self::collect_property_info(url, properties))
    }

    /// 返回 SQLx 主版本号。
    fn major_version(&self) -> u32 {
        SQLX_MAJOR_VERSION
    }

    /// 返回 SQLx 次版本号。
    fn minor_version(&self) -> u32 {
        SQLX_MINOR_VERSION
    }

    /// 声明通过完整 RDBC API 一致性面。
    ///
    /// SQLx adapter 覆盖 canonical Statement/PreparedStatement/ResultSet/事务/
    /// 元数据全部入口（本仓 canonical conformance 套件覆盖范围），因此声明合规；
    /// 该声明不构成对具体数据库产品的认证。
    fn rdbc_compliant(&self) -> bool {
        true
    }

    /// 返回驱动日志父命名空间 `druid.sqlx.driver`。对应 Java `Driver#getParentLogger`。
    fn parent_logger(&self) -> Result<&str, RdbcError> {
        Ok(PARENT_LOGGER)
    }
}
