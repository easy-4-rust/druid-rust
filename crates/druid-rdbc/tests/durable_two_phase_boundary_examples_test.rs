//! 8.7 边界文档示例：仅公开 API 的编译 + 运行覆盖。
//!
//! 对应文档：`docs/migration/xa-vs-durable-2pc-boundary.md`（XA 资源合同与
//! durable coordinator 的边界）。本文档中的每个外部调用示例代码块都映射到
//! 本文件的一个用例，逐块编译并运行：
//!
//! | 文档示例 | 测试用例 |
//! |---|---|
//! | 6.1 仅用 XA 资源合同 | `xa_resource_contract_demo` |
//! | 6.2 durable coordinator 编排 | `durable_coordinator_orchestrates_branches` |
//! | 6.3 崩溃恢复不误报终态 | `crash_before_decision_is_never_misreported` |
//! | 6.4 Mixed 禁止 commit 探测 | `mixed_evidence_forbids_commit_probe` |
//!
//! 合同边界自证：示例 6.1 只使用 `data_source::XaResource`——它没有协调
//! 日志、没有决策持久化、`recover` 只返回 XID 清单；示例 6.2–6.4 使用
//! `governance::two_phase` 的协调器补齐决策持久化、恢复重放与 Mixed 治理。
//! 两组 API 无任何内部依赖，全部来自公开导出。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use druid_rdbc::data_source::{XaError, XaErrorCode, XaFlags, XaPrepareResult, XaResource, Xid};
use druid_rdbc::governance::two_phase::{
    CoordinatorError, DurableTwoPhaseCoordinator, GlobalDecision, ParticipantError,
    ParticipantState, PrepareVote, RecoveryAction, SqliteTwoPhaseLogStore, TransactionState,
    TwoPhaseParticipant,
};

/// 文档示例 6.1 的最小 XA 资源实现：内存记账，模拟单个资源管理器。
///
/// 只做分支状态迁移与 recover 清单扫描；没有任何跨资源决策或持久化协调
/// 日志——这正是 XA 资源合同的能力上限。
struct InMemoryXaResource {
    /// 资源管理器名称（诊断用）。
    name: String,
    /// XID gtrid → 分支阶段。
    branches: Mutex<HashMap<Vec<u8>, XaBranchPhase>>,
}

/// 内存 XA 资源的分支阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XaBranchPhase {
    /// 已 start，未 end。
    Active,
    /// 已 end，待 prepare/提交。
    Ended,
    /// 已 prepare，等待第二阶段决议（recover 可见）。
    Prepared,
}

impl InMemoryXaResource {
    /// 创建名为 `name` 的内存 XA 资源。
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            branches: Mutex::new(HashMap::new()),
        }
    }

    /// 读取资源管理器诊断名称。
    fn rm_name(&self) -> &str {
        &self.name
    }
}

#[async_trait]
impl XaResource for InMemoryXaResource {
    async fn start(&mut self, xid: &Xid, _flags: i32) -> Result<(), XaError> {
        self.branches
            .lock()
            .expect("lock branches")
            .insert(xid.global_transaction_id().to_vec(), XaBranchPhase::Active);
        Ok(())
    }

    async fn end(&mut self, xid: &Xid, _flags: i32) -> Result<(), XaError> {
        let mut branches = self.branches.lock().expect("lock branches");
        match branches.get_mut(&xid.global_transaction_id().to_vec()) {
            Some(phase @ XaBranchPhase::Active) => *phase = XaBranchPhase::Ended,
            _ => {
                return Err(XaError::new(
                    XaErrorCode::XAER_INVAL,
                    "no active branch for xid",
                ));
            }
        }
        Ok(())
    }

    async fn prepare(&mut self, xid: &Xid) -> Result<XaPrepareResult, XaError> {
        let mut branches = self.branches.lock().expect("lock branches");
        match branches.get_mut(&xid.global_transaction_id().to_vec()) {
            Some(phase @ XaBranchPhase::Ended) => {
                *phase = XaBranchPhase::Prepared;
                Ok(XaPrepareResult::Ok)
            }
            _ => Err(XaError::new(XaErrorCode::XAER_INVAL, "branch not ended")),
        }
    }

    async fn commit(&mut self, xid: &Xid, _one_phase: bool) -> Result<(), XaError> {
        self.branches
            .lock()
            .expect("lock branches")
            .remove(&xid.global_transaction_id().to_vec());
        Ok(())
    }

    async fn rollback(&mut self, xid: &Xid) -> Result<(), XaError> {
        self.branches
            .lock()
            .expect("lock branches")
            .remove(&xid.global_transaction_id().to_vec());
        Ok(())
    }

    async fn forget(&mut self, _xid: &Xid) -> Result<(), XaError> {
        Ok(())
    }

    async fn recover(&self, _flags: i32) -> Result<Vec<Xid>, XaError> {
        // XA recover 的全部语义：返回仍处于 prepared（疑似未决）的 XID 清单。
        // 没有决策、没有重放、没有幂等保证——决策在事务管理器侧。
        let branches = self.branches.lock().expect("lock branches");
        let mut xids = Vec::new();
        for (gtrid, phase) in branches.iter() {
            if *phase == XaBranchPhase::Prepared {
                xids.push(Xid::new(1, gtrid.clone(), b"bq-1".to_vec())?);
            }
        }
        Ok(xids)
    }

    async fn is_same_rm(&self, other: &dyn XaResource) -> Result<bool, XaError> {
        // 演示实现：内存资源共享同一进程身份，名称相同即同一 RM。
        let _ = other;
        Ok(true)
    }

    async fn get_transaction_timeout(&self) -> Result<u64, XaError> {
        Ok(0)
    }

    async fn set_transaction_timeout(&mut self, _seconds: u64) -> Result<bool, XaError> {
        Ok(false)
    }
}

/// 文档示例 6.2–6.4 的分支参与者：内存记账，可注入矛盾证据。
struct MemoryBranch {
    name: String,
    /// commit 时报告矛盾证据（分支已本地提交），触发协调器记 Mixed。
    contradict_on_commit: bool,
    prepare_calls: std::cell::RefCell<usize>,
    commit_calls: std::cell::RefCell<usize>,
}

impl MemoryBranch {
    /// 创建名为 `name` 的内存分支参与者。
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            contradict_on_commit: false,
            prepare_calls: std::cell::RefCell::new(0),
            commit_calls: std::cell::RefCell::new(0),
        }
    }
}

impl TwoPhaseParticipant for MemoryBranch {
    fn name(&self) -> &str {
        &self.name
    }

    fn prepare(&mut self) -> Result<PrepareVote, ParticipantError> {
        *self.prepare_calls.borrow_mut() += 1;
        Ok(PrepareVote::Yes)
    }

    fn commit(&mut self) -> Result<(), ParticipantError> {
        *self.commit_calls.borrow_mut() += 1;
        if self.contradict_on_commit {
            // 参与者观察到分支已本地提交，与协调器决策矛盾。
            return Err(ParticipantError::Contradicted(
                "branch committed locally".into(),
            ));
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), ParticipantError> {
        Ok(())
    }
}

/// 生成仅在本测试进程中唯一的临时 SQLite 协调日志路径。
fn temp_log_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("druid_rdbc_boundary_examples");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_nanos();
    dir.join(format!("{tag}_{}_{nanos}.db", std::process::id()))
}

/// 清理 SQLite 主文件与 WAL 伴生文件（尽力而为）。
fn remove_db(path: &std::path::Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        let _ = std::fs::remove_file(file);
    }
}

/// 文档示例 6.1：仅用 XA 资源合同。
///
/// 事务管理器可以驱动 start/end/prepare/commit/recover；`recover` 只返回
/// "疑似未决分支"的 XID 清单——没有任何全局决策记录、决策持久化或重放
/// 语义。这正是"仅有 XA 资源合同不得描述为 durable 2PC"的 API 事实。
#[test]
fn xa_resource_contract_demo() -> Result<(), XaError> {
    let mut resource = InMemoryXaResource::new("rm-demo");
    assert_eq!(resource.rm_name(), "rm-demo");
    let xid = Xid::new(1, b"gt-example".to_vec(), b"bq-1".to_vec())?;
    futures::executor::block_on(async {
        resource.start(&xid, XaFlags::TMNOFLAGS).await?;
        resource.end(&xid, XaFlags::TMSUCCESS).await?;
        let vote = resource.prepare(&xid).await?; // XaPrepareResult::Ok | ReadOnly
        assert_eq!(vote, XaPrepareResult::Ok);
        resource.commit(&xid, false).await?;
        // recover：只是"疑似未决分支"扫描，没有决策、没有重放语义。
        let scan = resource
            .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
            .await?;
        assert!(scan.is_empty());
        Ok::<(), XaError>(())
    })?;
    Ok(())
}

/// 文档示例 6.1 的补充证据：XA recover 只暴露 XID 清单。
///
/// prepare 之后即使"事务管理器崩溃"，资源侧能给出的全部信息就是
/// `Vec<Xid>`——没有决策、没有投票历史、没有恢复动作规划。
#[test]
fn xa_recover_exposes_only_xid_list_without_decision_semantics() -> Result<(), XaError> {
    let mut resource = InMemoryXaResource::new("rm-demo");
    let xid = Xid::new(1, b"gt-in-doubt".to_vec(), b"bq-1".to_vec())?;
    futures::executor::block_on(async {
        resource.start(&xid, XaFlags::TMNOFLAGS).await?;
        resource.end(&xid, XaFlags::TMSUCCESS).await?;
        assert_eq!(resource.prepare(&xid).await?, XaPrepareResult::Ok);
        // 事务管理器崩溃后重新扫描：只有清单，没有"该提交还是回滚"。
        let scan = resource
            .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
            .await?;
        assert_eq!(scan.len(), 1);
        assert_eq!(scan[0].global_transaction_id(), b"gt-in-doubt");
        // 清理：演示用途，手动回滚分支。
        resource.rollback(&xid).await?;
        Ok::<(), XaError>(())
    })?;
    Ok(())
}

/// 文档示例 6.2：durable coordinator 编排两个分支。
///
/// begin/prepare/commit 全程遵守持久化边界：参与者名单、每张投票、全局
/// 决策都先于对应外部副作用落盘（此处用内存存储演示编排顺序本身）。
#[test]
fn durable_coordinator_orchestrates_branches() {
    // 参与者按 TwoPhaseParticipant 合同接入（XA 资源可包一层适配器接入）。
    let store = SqliteTwoPhaseLogStore::open_in_memory().expect("open in-memory store");
    let mut coordinator = DurableTwoPhaseCoordinator::new(
        store,
        vec![
            Box::new(MemoryBranch::new("rm-a")),
            Box::new(MemoryBranch::new("rm-b")),
        ],
    );
    coordinator.begin("tx-demo").expect("begin"); // 参与者名单先落盘
    coordinator.prepare("tx-demo").expect("prepare"); // 每张投票独立落盘
    let log = coordinator.commit("tx-demo").expect("commit"); // 决策先落盘（不可逆点）再发送
    assert_eq!(log.state, TransactionState::Committed);
}

/// 文档示例 6.3：崩溃恢复——prepare 后、决策前崩溃绝不误报终态。
#[test]
fn crash_before_decision_is_never_misreported() {
    let log_path = temp_log_path("recovery");
    {
        // 第一阶段：begin + prepare 后"崩溃"（丢弃协调器与日志句柄）。
        let store = SqliteTwoPhaseLogStore::open(&log_path).expect("open store");
        let mut coordinator = DurableTwoPhaseCoordinator::new(
            store,
            vec![
                Box::new(MemoryBranch::new("rm-a")),
                Box::new(MemoryBranch::new("rm-b")),
            ],
        );
        coordinator.begin("tx-recovery").expect("begin");
        coordinator.prepare("tx-recovery").expect("prepare");
        // drop：决策前崩溃。
    }
    // 第二阶段：重开同一日志文件。in-doubt 事务显式可辨：
    let store = SqliteTwoPhaseLogStore::open(&log_path).expect("reopen store");
    let mut coordinator = DurableTwoPhaseCoordinator::new(store, Vec::new());
    let diagnostics = coordinator.verify("tx-recovery").expect("verify");
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.terminal);
    // 恢复规划：无落盘决策 → 只允许人工/策略裁决，绝不猜测提交或回滚。
    let outcome = coordinator.recover("tx-recovery").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    remove_db(&log_path);
}

/// 文档示例 6.4：Mixed 治理——禁止以再次 commit 探测。
#[test]
fn mixed_evidence_forbids_commit_probe() {
    let mut branch_b = MemoryBranch::new("rm-b");
    branch_b.contradict_on_commit = true;
    let store = SqliteTwoPhaseLogStore::open_in_memory().expect("open in-memory store");
    let mut coordinator = DurableTwoPhaseCoordinator::new(
        store,
        vec![Box::new(MemoryBranch::new("rm-a")), Box::new(branch_b)],
    );
    coordinator.begin("tx-mixed").expect("begin");
    coordinator.prepare("tx-mixed").expect("prepare");
    // rm-a 提交成功、rm-b 报告矛盾证据 → 协调器记 Mixed（不伪称成功）。
    let log = coordinator.commit("tx-mixed").expect("first commit");
    assert_eq!(log.state, TransactionState::Mixed);
    // 再次 commit 被拒绝并携带可诊断状态；只读核验后按批准裁决收敛。
    let error = coordinator.commit("tx-mixed").unwrap_err();
    let CoordinatorError::MixedCommitForbidden(diagnostics) = error else {
        panic!("expected MixedCommitForbidden");
    };
    assert!(!diagnostics.commit_retry_allowed);
    assert!(!diagnostics.verification_steps.is_empty());
    // 运维只读核验确认 b 实际已提交 → 录入批准裁决（不发任何外部命令）。
    let log = coordinator
        .adjudicate("tx-mixed", &[("rm-b", ParticipantState::Committed)])
        .expect("adjudicate");
    assert_eq!(log.state, TransactionState::Committed);
}
