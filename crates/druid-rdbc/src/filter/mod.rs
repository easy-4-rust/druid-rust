//! Druid Filter 内核侧合同（ADR-CRATE-003 P3.3b）。
//!
//! 本模块只承载与运行时无关的过滤器上下文值与泛型上下文 trait；
//! Filter trait 家族与调用链实现仍在 `druid`（见
//! `docs/migration/trait-exception-review-20261023.md` §4 的分期裁决）。
//! `druid` 侧保留同名模块 re-export，公共路径不变。

pub mod context;
pub mod filter_context;

pub use context::{
    BatchExecContext, BatchExecKind, ClobEvent, ConnectionEvent, ConnectionEventContext,
    DataSourceEvent, ExecContext, ExecOperation, ResultSetEvent, StatementEvent,
    StatementEventContext, StatementPropertyEvent,
};

pub use filter_context::FilterContext;
