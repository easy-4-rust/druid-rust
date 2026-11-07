//! 恢复重放产生的外部效果记录。
//!
//! 用于向调用方与测试证明"这一轮恢复实际发送了哪些外部命令"：
//! 已完成的外部效果绝不再次出现（幂等键）。
//! Rust 扩展：对应规格 durable-two-phase-commit「重放必须幂等且不重复副作用」。

use serde::{Deserialize, Serialize};

/// 一轮恢复重放实际发出的外部命令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalEffect {
    /// 向指定参与者重放了 commit（仅限已落盘 commit 决策的幂等重放）。
    Commit(String),
    /// 向指定参与者重放了 rollback。
    Rollback(String),
}
