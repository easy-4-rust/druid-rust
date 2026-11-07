//! Wall 防火墙内核（ADR-CRATE-003 P3.3b 下沉）。
//!
//! 与 P3.3a 的 [`crate::governance::wall`]（纯值对象）互补，本模块承载
//! 与运行时无关的 SQL 防火墙检查引擎：`Wall` 检查器（[`check`]）、
//! `WallContext` 线程局部上下文、`DbType` 方言枚举与方言解析。
//! 产品错误（`DruidError`）耦合的 `WallProvider`/`WallFilter`/visitor
//! 实现仍留在 `druid`，依赖方向保持 `druid → druid-rdbc` 单向。
//!
//! `druid` 侧保留同名模块 re-export，公共路径
//! （`druid::sql::Wall` / `druid::sql::DbType` 等）不变。

pub mod check;
pub mod db_type;
pub mod dialect;
pub mod wall_context;

pub use check::Wall;
pub use db_type::DbType;
pub use dialect::dialect;
pub use wall_context::WallContext;
