//! Filter 扩展（extended）合同的内核泛型定义（ADR-CRATE-004 方案 B1）。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 中语句属性事件、Clob 事件、
//! 数据源事件、可变配置装载与 Wrapper 识别方法族；Rust 侧拆分为
//! [`ExtendedFilter`] 及同模块的 [`super::BeforeFilter`]/[`super::AfterFilter`]/
//! [`super::ResultSetFilter`]。
//!
//! 本 trait 是 `druid` 侧 `druid::core::filter::ExtendedFilter` 的内核化投影；
//! 全部五个成员签名均可由内核类型表达，故完整搬移（`DruidError` 经
//! [`FilterContext`] 关联类型 `C::Error` 抽象）。

use super::filter_context::FilterContext;
use super::{ClobEvent, DataSourceEvent, StatementPropertyEvent};
use std::collections::HashMap;

/// 语句属性、Clob 与数据源事件监听及 Wrapper 识别的内核过滤合同。
#[async_trait::async_trait]
pub trait ExtendedFilter<C: FilterContext>: Send + Sync {
    /// 语句属性事件通知；默认无操作。
    /// 对应 Java: Filter#statement_getMaxRows 等属性事件。
    async fn on_statement_property_event(
        &self,
        _event: &StatementPropertyEvent,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Clob 事件通知；默认无操作。
    /// 对应 Java: Filter#clob_* 事件族。
    async fn on_clob_event(&self, _event: &ClobEvent) -> Result<(), C::Error> {
        Ok(())
    }

    /// 数据源事件通知；默认无操作。
    /// 对应 Java: Filter#dataSource_* 事件族。
    async fn on_datasource_event(&self, _event: &DataSourceEvent) -> Result<(), C::Error> {
        Ok(())
    }

    /// 从连接属性装载配置（可变 self）；默认无操作。
    /// 对应 Java: Filter#configFromProperties 可变形态。
    async fn config_from_properties(
        &mut self,
        _properties: &HashMap<String, String>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Wrapper 识别；默认不识别任何类型名。
    /// 对应 Java: Filter#isWrapperFor。
    fn is_wrapper_for(&self, _type_name: &str) -> bool {
        false
    }
}
