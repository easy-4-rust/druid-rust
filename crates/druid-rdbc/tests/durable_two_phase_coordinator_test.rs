//! 8.3 协调器 prepare/commit/rollback 持久化边界 + 8.4 恢复重放与幂等键。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md：
//! - 「决策与参与者结果必须持久化」：外部副作用前记录必要决策；prepare 后、
//!   决策前崩溃不得误报终态。
//! - 「重放必须幂等且不重复副作用」：同一日志重复 replay，外部效果至多一次。
//!
//! 崩溃模拟 = drop 协调器（连同 SQLite 句柄）后重开同一文件；故障注入 =
//! 记录型参与者 stub（脚本化成功/网络失败/拒绝/矛盾并统计外部调用次数）。
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    CoordinatorError, DurableTwoPhaseCoordinator, ExternalEffect, GlobalDecision, ParticipantError,
    ParticipantState, PrepareVote, RecoveryAction, SqliteTwoPhaseLogStore, TwoPhaseLogStore,
    TwoPhaseParticipant,
};

/// 生成仅在本测试进程中唯一的临时 SQLite 文件路径。
fn temp_db_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("druid_rdbc_durable_two_phase_tests");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_nanos();
    dir.join(format!("{tag}_{}_{nanos}.db", std::process::id()))
}

/// 清理 SQLite 主文件与 WAL 伴生文件（尽力而为）。
fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        let _ = std::fs::remove_file(file);
    }
}

/// 外部调用计数：用于断言"外部效果至多一次"。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CallCounts {
    prepare: usize,
    commit: usize,
    rollback: usize,
}

/// prepare 阶段脚本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepareScript {
    Yes,
    No,
    Network,
}

/// commit 阶段脚本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommitScript {
    Ok,
    Network,
}

/// rollback 阶段脚本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RollbackScript {
    Ok,
    Refused,
    Network,
    Contradicted,
}

/// 记录型参与者 stub：按序消费脚本，脚本耗尽后回退为成功；统计每次外部调用。
struct ParticipantStub {
    name: String,
    prepare_script: VecDeque<PrepareScript>,
    commit_script: VecDeque<CommitScript>,
    rollback_script: VecDeque<RollbackScript>,
    counts: Rc<RefCell<CallCounts>>,
    /// 收到 commit 时的故障注入探针（检查决策是否已落盘）。
    on_commit: Option<Box<dyn Fn()>>,
    /// 收到 rollback 时的故障注入探针。
    on_rollback: Option<Box<dyn Fn()>>,
}

impl TwoPhaseParticipant for ParticipantStub {
    fn name(&self) -> &str {
        &self.name
    }

    fn prepare(&mut self) -> Result<PrepareVote, ParticipantError> {
        self.counts.borrow_mut().prepare += 1;
        match self.prepare_script.pop_front() {
            None | Some(PrepareScript::Yes) => Ok(PrepareVote::Yes),
            Some(PrepareScript::No) => Err(ParticipantError::Refused("vote no".into())),
            Some(PrepareScript::Network) => {
                Err(ParticipantError::Network("prepare response lost".into()))
            }
        }
    }

    fn commit(&mut self) -> Result<(), ParticipantError> {
        self.counts.borrow_mut().commit += 1;
        if let Some(probe) = &self.on_commit {
            probe();
        }
        match self.commit_script.pop_front() {
            None | Some(CommitScript::Ok) => Ok(()),
            Some(CommitScript::Network) => {
                Err(ParticipantError::Network("commit response lost".into()))
            }
        }
    }

    fn rollback(&mut self) -> Result<(), ParticipantError> {
        self.counts.borrow_mut().rollback += 1;
        if let Some(probe) = &self.on_rollback {
            probe();
        }
        match self.rollback_script.pop_front() {
            None | Some(RollbackScript::Ok) => Ok(()),
            Some(RollbackScript::Refused) => {
                Err(ParticipantError::Refused("no such branch".into()))
            }
            Some(RollbackScript::Network) => {
                Err(ParticipantError::Network("rollback response lost".into()))
            }
            Some(RollbackScript::Contradicted) => Err(ParticipantError::Contradicted(
                "branch committed locally".into(),
            )),
        }
    }
}

/// 记录型参与者构造器：先编排脚本与探针，再 `into_participant` 交给协调器。
struct StubFixture {
    counts: Rc<RefCell<CallCounts>>,
    stub: ParticipantStub,
}

impl StubFixture {
    fn new(name: &str) -> Self {
        let counts = Rc::new(RefCell::new(CallCounts::default()));
        let stub = ParticipantStub {
            name: name.to_string(),
            prepare_script: VecDeque::new(),
            commit_script: VecDeque::new(),
            rollback_script: VecDeque::new(),
            counts: Rc::clone(&counts),
            on_commit: None,
            on_rollback: None,
        };
        Self { counts, stub }
    }

    fn prepare_script(mut self, steps: &[PrepareScript]) -> Self {
        self.stub.prepare_script.extend(steps.iter().copied());
        self
    }

    fn commit_script(mut self, steps: &[CommitScript]) -> Self {
        self.stub.commit_script.extend(steps.iter().copied());
        self
    }

    fn rollback_script(mut self, steps: &[RollbackScript]) -> Self {
        self.stub.rollback_script.extend(steps.iter().copied());
        self
    }

    fn on_commit_probe(mut self, probe: Box<dyn Fn()>) -> Self {
        self.stub.on_commit = Some(probe);
        self
    }

    fn on_rollback_probe(mut self, probe: Box<dyn Fn()>) -> Self {
        self.stub.on_rollback = Some(probe);
        self
    }

    fn counts(&self) -> Rc<RefCell<CallCounts>> {
        Rc::clone(&self.counts)
    }

    fn into_participant(self) -> Box<dyn TwoPhaseParticipant> {
        Box::new(self.stub)
    }
}

/// 读取 stub 的外部调用计数快照。
fn counts_of(counts: &Rc<RefCell<CallCounts>>) -> CallCounts {
    *counts.borrow()
}

/// 用指定参与者集合在 `path` 上构建协调器（每个协调器实例 = 一个"进程"）。
fn new_coordinator(
    path: &Path,
    participants: Vec<Box<dyn TwoPhaseParticipant>>,
) -> DurableTwoPhaseCoordinator<SqliteTwoPhaseLogStore> {
    let store = SqliteTwoPhaseLogStore::open(path).expect("open log store");
    DurableTwoPhaseCoordinator::new(store, participants)
}

/// 双参与者标准流程：begin → 全部 prepare。
fn prepare_two(coordinator: &mut DurableTwoPhaseCoordinator<SqliteTwoPhaseLogStore>, tx: &str) {
    coordinator.begin(tx).expect("begin");
    coordinator.prepare(tx).expect("prepare");
}

#[test]
fn commit_decision_is_durable_before_any_commit_side_effect() {
    let path = temp_db_path("boundary_commit");
    let violations = Rc::new(Cell::new(false));
    // 探针：参与者在收到 commit 的瞬间打开独立连接，验证决策已落盘。
    let probe_for = |path: PathBuf, violations: Rc<Cell<bool>>| -> Box<dyn Fn()> {
        Box::new(move || {
            let Ok(store) = SqliteTwoPhaseLogStore::open(&path) else {
                violations.set(true);
                return;
            };
            let decided = store
                .load("tx-boundary")
                .ok()
                .flatten()
                .is_some_and(|log| log.decision == GlobalDecision::Commit);
            if !decided {
                violations.set(true);
            }
        })
    };
    let fixture_a = StubFixture::new("resource-a")
        .on_commit_probe(probe_for(path.clone(), Rc::clone(&violations)));
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b")
        .on_commit_probe(probe_for(path.clone(), Rc::clone(&violations)));
    let counts_b = fixture_b.counts();

    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    prepare_two(&mut coordinator, "tx-boundary");
    let log = coordinator.commit("tx-boundary").expect("commit");
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Committed
    );
    // 两个参与者在收到 commit 时决策都已落盘：持久化边界在副作用之前。
    assert!(
        !violations.get(),
        "commit side effect observed before durable decision"
    );
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 1);
    drop(coordinator);
    remove_db(&path);
}

#[test]
fn rollback_decision_is_durable_before_any_rollback_side_effect() {
    let path = temp_db_path("boundary_rollback");
    let violations = Rc::new(Cell::new(false));
    let probe_for = |path: PathBuf, violations: Rc<Cell<bool>>| -> Box<dyn Fn()> {
        Box::new(move || {
            let Ok(store) = SqliteTwoPhaseLogStore::open(&path) else {
                violations.set(true);
                return;
            };
            let decided = store
                .load("tx-rollback-boundary")
                .ok()
                .flatten()
                .is_some_and(|log| log.decision == GlobalDecision::Rollback);
            if !decided {
                violations.set(true);
            }
        })
    };
    let fixture_a = StubFixture::new("resource-a")
        .on_rollback_probe(probe_for(path.clone(), Rc::clone(&violations)));
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b").prepare_script(&[PrepareScript::No]);
    let counts_b = fixture_b.counts();

    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    prepare_two(&mut coordinator, "tx-rollback-boundary");
    let log = coordinator
        .rollback("tx-rollback-boundary")
        .expect("rollback");
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Aborted
    );
    assert!(
        !violations.get(),
        "rollback side effect observed before durable decision"
    );
    // b 投 No 后已确认 aborted，rollback 不会重复打扰。
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 0);
    drop(coordinator);
    remove_db(&path);
}

#[test]
fn crash_after_prepare_before_decision_is_never_reported_terminal() {
    let path = temp_db_path("crash_in_doubt");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b").into_participant(),
            ],
        );
        prepare_two(&mut coordinator, "tx-in-doubt");
    } // drop = prepare 后、决策前崩溃

    // 重启后：日志可重建，但绝不误报为已提交/已回滚。
    let mut reopened = new_coordinator(&path, vec![]);
    let diagnostics = reopened.verify("tx-in-doubt").expect("verify");
    assert_eq!(
        diagnostics.state,
        druid_rdbc::governance::two_phase::TransactionState::Prepared
    );
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(
        !diagnostics.terminal,
        "in-doubt transaction must not be reported terminal"
    );
    assert!(!diagnostics.commit_retry_allowed);
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-a".to_string()));

    let outcome = reopened.recover("tx-in-doubt").expect("recover");
    // 冻结模型决策顺序：无决策的 prepared 事务必须人工/策略裁决，不得猜测。
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    remove_db(&path);
}

#[test]
fn crash_mid_prepare_keeps_partial_votes_as_durable_evidence() {
    let path = temp_db_path("crash_mid_prepare");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b")
                    .prepare_script(&[PrepareScript::Network])
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-mid-prepare").expect("begin");
        let log = coordinator.prepare("tx-mid-prepare").expect("prepare");
        // 每张投票单独落盘：a 已确认 prepared，b 网络失败记为 unknown。
        assert_eq!(
            log.participants
                .iter()
                .map(|record| record.state)
                .collect::<Vec<_>>(),
            vec![ParticipantState::Prepared, ParticipantState::Unknown]
        );
    } // drop = prepare 阶段中途崩溃

    let reopened = new_coordinator(&path, vec![]);
    let diagnostics = reopened.verify("tx-mid-prepare").expect("verify");
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.terminal);
    assert!(
        diagnostics
            .pending_participants
            .contains(&"resource-b".to_string()),
        "network failure must stay pending evidence, not be forgotten"
    );
    remove_db(&path);
}

#[test]
fn commit_requires_full_prepare_and_undecided_log() {
    let path = temp_db_path("commit_preconditions");
    let mut coordinator = new_coordinator(
        &path,
        vec![
            StubFixture::new("resource-a").into_participant(),
            StubFixture::new("resource-b")
                .prepare_script(&[PrepareScript::Network, PrepareScript::Yes])
                .into_participant(),
        ],
    );
    coordinator.begin("tx-precond").expect("begin");
    // 未 prepare 直接 commit：拒绝。
    assert!(matches!(
        coordinator.commit("tx-precond"),
        Err(CoordinatorError::NotPrepared { .. })
    ));
    // b prepare 网络失败 → 存在 unknown 参与者，仍不得 commit。
    coordinator.prepare("tx-precond").expect("prepare");
    assert!(matches!(
        coordinator.commit("tx-precond"),
        Err(CoordinatorError::NotPrepared { .. })
    ));
    // 重试 prepare（unknown ≠ 未提交，允许重询）后全部 prepared → commit 成功。
    coordinator.prepare("tx-precond").expect("prepare retry");
    let log = coordinator
        .commit("tx-precond")
        .expect("commit after retry");
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Committed
    );
    // 决策已落盘后再次 commit：走 recover 重放，不允许直接再 commit。
    assert_eq!(
        coordinator.commit("tx-precond").expect_err("second commit"),
        CoordinatorError::AlreadyDecided {
            decision: GlobalDecision::Commit,
        }
    );
    // commit 决策落盘后 rollback 也被拒绝（不能推翻不可逆决策）。
    assert_eq!(
        coordinator
            .rollback("tx-precond")
            .expect_err("rollback after commit"),
        CoordinatorError::AlreadyDecided {
            decision: GlobalDecision::Commit,
        }
    );
    remove_db(&path);
}

#[test]
fn repeated_replay_never_repeats_completed_commit_effects() {
    let path = temp_db_path("replay_completed");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b");
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    prepare_two(&mut coordinator, "tx-replay-done");
    coordinator.commit("tx-replay-done").expect("commit");

    // 同一日志重复 replay：全部已完成 → Complete，零外部效果。
    for _ in 0..3 {
        let outcome = coordinator.recover("tx-replay-done").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
    }
    assert_eq!(
        counts_of(&counts_a).commit,
        1,
        "committed branch must never be re-sent"
    );
    assert_eq!(
        counts_of(&counts_b).commit,
        1,
        "committed branch must never be re-sent"
    );
    assert_eq!(counts_of(&counts_a).rollback, 0);
    assert_eq!(counts_of(&counts_b).rollback, 0);
    remove_db(&path);
}

#[test]
fn partial_commit_recovery_skips_committed_and_retries_unknown() {
    let path = temp_db_path("replay_partial");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    // b：首次 commit 网络失败，第二次仍失败，第三次成功。
    let fixture_b = StubFixture::new("resource-b").commit_script(&[
        CommitScript::Network,
        CommitScript::Network,
        CommitScript::Ok,
    ]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    prepare_two(&mut coordinator, "tx-partial");
    coordinator.commit("tx-partial").expect("commit");
    // 已提交分支（a）此后任何 replay 都不得重发 commit。
    assert_eq!(counts_of(&counts_a).commit, 1);

    // 恢复第 1 轮：只重试 unknown 的 b，a 被幂等跳过。
    let outcome = coordinator.recover("tx-partial").expect("recover pass 1");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 2);

    // 恢复第 2 轮：b 仍未确认（第二次网络失败），继续按已落盘决策重放。
    let outcome = coordinator.recover("tx-partial").expect("recover pass 2");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 3);

    // b 本次成功：全部完成 → 终态。
    let outcome = coordinator.recover("tx-partial").expect("recover pass 3");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(
        outcome.log.state,
        druid_rdbc::governance::two_phase::TransactionState::Committed
    );
    // 终态之后第 4 轮 replay：零外部效果（外部效果至多一次）。
    let outcome = coordinator.recover("tx-partial").expect("recover pass 4");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 3);
    remove_db(&path);
}

#[test]
fn rollback_replay_is_idempotent_and_skips_confirmed_abort() {
    let path = temp_db_path("replay_rollback");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b").prepare_script(&[PrepareScript::No]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    prepare_two(&mut coordinator, "tx-replay-abort");
    let log = coordinator.rollback("tx-replay-abort").expect("rollback");
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Aborted
    );
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(
        counts_of(&counts_b).rollback,
        0,
        "no-vote participant already aborted"
    );

    for _ in 0..2 {
        let outcome = coordinator.recover("tx-replay-abort").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
    }
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 0);
    remove_db(&path);
}

#[test]
fn rollback_replay_retries_unknown_branches_only() {
    let path = temp_db_path("replay_rollback_unknown");
    let fixture_a = StubFixture::new("resource-a")
        .rollback_script(&[RollbackScript::Network, RollbackScript::Ok]);
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b");
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    // 决策前回滚：begin 后立即 rollback（无参与者 prepared，回滚是安全的清理）。
    coordinator.begin("tx-abort-unknown").expect("begin");
    let log = coordinator.rollback("tx-abort-unknown").expect("rollback");
    assert_eq!(
        log.participants
            .iter()
            .map(|record| record.state)
            .collect::<Vec<_>>(),
        vec![ParticipantState::Unknown, ParticipantState::Aborted]
    );
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Aborting
    );

    // 第 1 轮恢复：只重试 unknown 的 a，已 aborted 的 b 跳过。
    let outcome = coordinator
        .recover("tx-abort-unknown")
        .expect("recover pass 1");
    assert_eq!(outcome.action, RecoveryAction::ReplayRollback);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Rollback("resource-a".to_string())]
    );
    assert_eq!(counts_of(&counts_a).rollback, 2);
    assert_eq!(counts_of(&counts_b).rollback, 1);

    // 第 2 轮：全部 aborted → Complete，零效果。
    let outcome = coordinator
        .recover("tx-abort-unknown")
        .expect("recover pass 2");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(
        outcome.log.state,
        druid_rdbc::governance::two_phase::TransactionState::Aborted
    );
    remove_db(&path);
}

#[test]
fn recover_without_decision_never_sends_external_commands() {
    let path = temp_db_path("no_probe_without_decision");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b").into_participant(),
            ],
        );
        prepare_two(&mut coordinator, "tx-undecided");
    } // drop = 决策前崩溃；重启后使用全新 stub（计数从零开始）。

    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b");
    let counts_b = fixture_b.counts();
    let mut reopened = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    let outcome = reopened.recover("tx-undecided").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    // 没有落盘决策：绝不通过发送 commit/rollback 探测参与者。
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 0);
    assert_eq!(counts_of(&counts_a).rollback, 0);
    assert_eq!(counts_of(&counts_b).rollback, 0);
    remove_db(&path);
}

#[test]
fn replay_reports_missing_participant_connection() {
    let path = temp_db_path("missing_participant");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b")
                    .commit_script(&[CommitScript::Network])
                    .into_participant(),
            ],
        );
        prepare_two(&mut coordinator, "tx-disconnected");
        coordinator.commit("tx-disconnected").expect("commit");
    } // drop：a 已提交、b unknown。

    // 重启后只重连了 a：重放 b 时必须显式报错，而不是静默跳过。
    let mut reopened = new_coordinator(
        &path,
        vec![StubFixture::new("resource-a").into_participant()],
    );
    assert!(matches!(
        reopened.recover("tx-disconnected"),
        Err(CoordinatorError::ParticipantNotConnected { .. })
    ));
    remove_db(&path);
}

#[test]
fn rollback_refusal_means_abort_equivalent_and_stays_idempotent() {
    let path = temp_db_path("rollback_refused_abort");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    // b 声明"分支不存在"：rollback 拒绝 = abort 等价结果，不是 unknown。
    let fixture_b = StubFixture::new("resource-b").rollback_script(&[RollbackScript::Refused]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    coordinator.begin("tx-refused-abort").expect("begin");
    let log = coordinator.rollback("tx-refused-abort").expect("rollback");
    assert_eq!(
        log.participants
            .iter()
            .map(|record| record.state)
            .collect::<Vec<_>>(),
        vec![ParticipantState::Aborted, ParticipantState::Aborted]
    );
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Aborted
    );
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 1);
    // 终态之后 recover 零外部效果。
    let outcome = coordinator.recover("tx-refused-abort").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    remove_db(&path);
}

#[test]
fn rollback_contradiction_is_recorded_mixed_and_blocks_probes() {
    let path = temp_db_path("rollback_contradicted");
    let fixture_a = StubFixture::new("resource-a").rollback_script(&[RollbackScript::Contradicted]);
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b");
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    coordinator.begin("tx-rollback-mixed").expect("begin");
    // a 报告分支已提交，与 rollback 决策矛盾：必须记 Mixed，不得伪称回滚成功。
    let log = coordinator.rollback("tx-rollback-mixed").expect("rollback");
    assert_eq!(
        log.state,
        druid_rdbc::governance::two_phase::TransactionState::Mixed
    );
    assert_eq!(
        log.participants
            .iter()
            .map(|record| record.state)
            .collect::<Vec<_>>(),
        vec![ParticipantState::Mixed, ParticipantState::Aborted]
    );
    // Mixed 之后 commit/rollback 探测均被拒绝。
    assert!(matches!(
        coordinator.commit("tx-rollback-mixed"),
        Err(CoordinatorError::MixedCommitForbidden(_))
    ));
    assert!(matches!(
        coordinator.rollback("tx-rollback-mixed"),
        Err(CoordinatorError::MixedCommitForbidden(_))
    ));
    // recover 只走人工裁决，零外部效果。
    let outcome = coordinator.recover("tx-rollback-mixed").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 1);
    remove_db(&path);
}
