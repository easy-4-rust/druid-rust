//! prepare 阶段投票。
//!
//! `Unknown` 表示网络失败导致投票无法确认，不得等同于"No"。
//! Rust 扩展：对应规格 durable-two-phase-commit「决策与参与者结果必须持久化」
//! 中的"准备投票"记录。

use serde::{Deserialize, Serialize};

/// 参与者对 prepare 请求的投票。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrepareVote {
    /// 同意进入提交阶段（分支已持久化到提交点）。
    Yes,
    /// 拒绝 prepare；参与者将自行回滚分支。
    No,
    /// 网络失败，投票无法确认；必须保留为待核验证据。
    Unknown,
}
