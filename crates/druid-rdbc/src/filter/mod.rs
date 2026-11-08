//! Druid Filter 内核侧合同（ADR-CRATE-003 P3.3b / ADR-CRATE-004 方案 B1）。
//!
//! 本模块承载与运行时无关的过滤器上下文值、泛型上下文 trait 与泛型化
//! Filter trait 家族的内核可表达面（[`BeforeFilter`](crate::filter::BeforeFilter)/
//! [`AfterFilter`](crate::filter::AfterFilter)/[`ExtendedFilter`](crate::filter::ExtendedFilter)/
//! [`ResultSetFilter`](crate::filter::ResultSetFilter)）：
//!
//! - 错误与池化连接运行时类型经 [`FilterContext`](crate::filter::FilterContext)
//!   关联类型 `C::Connection`/`C::Error` 抽象，产品错误 taxonomy 不进入内核；
//! - 签名仍引用产品运行时调用链（`*FilterChain`）或产品值类型的成员
//!   （池生命周期四钩子、标准链 around 钩子、Clob 族等）留驻 `druid`
//!   侧完整合同，由 B2 以调用链合同下沉（评审后执行）；
//! - `druid` 侧通过 trait 对象桥接实现把旧 trait 的运行时存储形态映射到
//!   `DruidPooledConnection` 实例，旧路径符号与调用点零改动。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 家族接口。`druid` 侧保留
//! 同名模块 re-export，公共路径不变。

pub mod after_filter;
pub mod before_filter;
pub mod context;
pub mod extended_filter;
pub mod filter_chain_ops;
pub mod filter_context;
pub mod result_set_filter;
pub mod result_set_filter_context;
pub mod result_set_object_read;
pub mod result_set_property_operation;
pub mod result_set_property_value;
pub mod result_set_row_operation;
pub mod statement_mutation;

pub use after_filter::AfterFilter;
pub use before_filter::BeforeFilter;
pub use context::{
    BatchExecContext, BatchExecKind, ClobEvent, ConnectionEvent, ConnectionEventContext,
    DataSourceEvent, ExecContext, ExecOperation, ResultSetEvent, StatementEvent,
    StatementEventContext, StatementPropertyEvent,
};
pub use extended_filter::ExtendedFilter;
pub use filter_chain_ops::FilterChainOps;
pub use filter_context::FilterContext;
pub use result_set_filter::ResultSetFilter;
pub use result_set_filter_context::ResultSetFilterContext;
pub use result_set_object_read::ResultSetObjectRead;
pub use result_set_property_operation::ResultSetPropertyOperation;
pub use result_set_property_value::ResultSetPropertyValue;
pub use result_set_row_operation::ResultSetRowOperation;
pub use statement_mutation::StatementMutation;
