//! 8.5 逐参与者结果与 Mixed 状态治理。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md：
//! - 「部分参与者结果保持显式可区分」：prepared/committed/aborted/unknown/Mixed
//!   分别保存；网络错误记为 unknown，不等同于未提交。
//! - 「Mixed 状态禁止以再次提交探测」：只允许只读核验、重放既有决策、人工或
//!   已批准策略裁决；拒绝再次 commit 并返回可诊断的未决状态和核验步骤。
//!
//! 崩溃模拟 = drop 协调器后重开同一 SQLite 文件；故障注入 = 记录型参与者 stub。
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    CoordinatorError, DurableTwoPhaseCoordinator, GlobalDecision, ParticipantError,
    ParticipantRecord, ParticipantState, PrepareVote, RecoveryAction, SqliteTwoPhaseLogStore,
    TransactionState, TwoPhaseLogStore, TwoPhaseParticipant,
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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CallCounts {
    prepare: usize,
    commit: usize,
    rollback: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepareScript {
    Yes,
    No,
    Network,
    Contradicted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommitScript {
    Ok,
    Network,
    Refused,
    Contradicted,
}

/// 记录型参与者 stub。
struct ParticipantStub {
    name: String,
    prepare_script: VecDeque<PrepareScript>,
    commit_script: VecDeque<CommitScript>,
    counts: Rc<RefCell<CallCounts>>,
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
            Some(PrepareScript::Contradicted) => Err(ParticipantError::Contradicted(
                "branch already committed".into(),
            )),
        }
    }

    fn commit(&mut self) -> Result<(), ParticipantError> {
        self.counts.borrow_mut().commit += 1;
        match self.commit_script.pop_front() {
            None | Some(CommitScript::Ok) => Ok(()),
            Some(CommitScript::Network) => {
                Err(ParticipantError::Network("commit response lost".into()))
            }
            Some(CommitScript::Refused) => {
                Err(ParticipantError::Refused("no such prepared branch".into()))
            }
            Some(CommitScript::Contradicted) => Err(ParticipantError::Contradicted(
                "branch rolled back locally".into(),
            )),
        }
    }

    fn rollback(&mut self) -> Result<(), ParticipantError> {
        // 本文件的场景不触及 rollback 脚本：默认分支存在并成功回滚。
        self.counts.borrow_mut().rollback += 1;
        Ok(())
    }
}

/// 记录型参与者构造器。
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
            counts: Rc::clone(&counts),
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

    fn counts(&self) -> Rc<RefCell<CallCounts>> {
        Rc::clone(&self.counts)
    }

    fn into_participant(self) -> Box<dyn TwoPhaseParticipant> {
        Box::new(self.stub)
    }
}

fn counts_of(counts: &Rc<RefCell<CallCounts>>) -> CallCounts {
    *counts.borrow()
}

fn new_coordinator(
    path: &Path,
    participants: Vec<Box<dyn TwoPhaseParticipant>>,
) -> DurableTwoPhaseCoordinator<SqliteTwoPhaseLogStore> {
    let store = SqliteTwoPhaseLogStore::open(path).expect("open log store");
    DurableTwoPhaseCoordinator::new(store, participants)
}

/// 断言逐参与者状态与预期一致（显式可区分的证据）。
fn assert_participants(
    log: &druid_rdbc::governance::two_phase::TwoPhaseLog,
    expected: &[(&str, ParticipantState)],
) {
    let actual: Vec<ParticipantRecord> = log.participants.clone();
    assert_eq!(actual.len(), expected.len(), "participant count mismatch");
    for (record, (name, state)) in actual.iter().zip(expected.iter()) {
        assert_eq!(record.name, *name, "participant order mismatch");
        assert_eq!(record.state, *state, "participant {name} state mismatch");
    }
}

#[test]
fn per_participant_states_are_distinguished_and_persisted() {
    let path = temp_db_path("states_distinct");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b")
                    .prepare_script(&[PrepareScript::No])
                    .into_participant(),
                StubFixture::new("resource-c")
                    .prepare_script(&[PrepareScript::Network])
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-states").expect("begin");
        let log = coordinator.prepare("tx-states").expect("prepare");
        // prepared / aborted（No 投票即自行回滚）/ unknown 三种状态显式分开。
        assert_participants(
            &log,
            &[
                ("resource-a", ParticipantState::Prepared),
                ("resource-b", ParticipantState::Aborted),
                ("resource-c", ParticipantState::Unknown),
            ],
        );
    } // drop = 重启

    let store = SqliteTwoPhaseLogStore::open(&path).expect("reopen");
    let log = store.load("tx-states").expect("load").expect("log exists");
    // 重启后逐参与者证据原样可读。
    assert_participants(
        &log,
        &[
            ("resource-a", ParticipantState::Prepared),
            ("resource-b", ParticipantState::Aborted),
            ("resource-c", ParticipantState::Unknown),
        ],
    );
    drop(store);
    remove_db(&path);
}

#[test]
fn network_error_is_recorded_unknown_and_never_uncommitted() {
    let path = temp_db_path("unknown_not_uncommitted");
    let fixture_a = StubFixture::new("resource-a").commit_script(&[CommitScript::Ok]);
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b").commit_script(&[CommitScript::Network]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    coordinator.begin("tx-unknown").expect("begin");
    coordinator.prepare("tx-unknown").expect("prepare");
    let log = coordinator.commit("tx-unknown").expect("commit");
    // 不伪称全局提交成功：保持 Committing + b=unknown。
    assert_eq!(log.state, TransactionState::Committing);
    drop(coordinator);

    // 重启后：unknown 是持久化的显式参与者结果，绝非“未提交”。
    let store = SqliteTwoPhaseLogStore::open(&path).expect("reopen");
    let log = store.load("tx-unknown").expect("load").expect("log exists");
    assert_eq!(log.decision, GlobalDecision::Commit);
    assert_participants(
        &log,
        &[
            ("resource-a", ParticipantState::Committed),
            ("resource-b", ParticipantState::Unknown),
        ],
    );
    drop(store);

    // 只读核验：给出可诊断状态与核验步骤；已落盘决策允许幂等重放（≠ 探测）。
    let verifier = new_coordinator(&path, vec![]);
    let diagnostics = verifier.verify("tx-unknown").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Committing);
    assert!(!diagnostics.terminal);
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));
    assert!(!diagnostics.verification_steps.is_empty());
    assert!(diagnostics.commit_retry_allowed);
    // 核验不发任何外部命令。
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 1);
    remove_db(&path);
}

#[test]
fn mixed_state_rejects_commit_probe_with_diagnosable_pending_status() {
    let path = temp_db_path("mixed_rejects_probe");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    // b 报告矛盾证据：分支已被本地回滚，与已落盘 commit 决策冲突。
    let fixture_b = StubFixture::new("resource-b").commit_script(&[CommitScript::Contradicted]);
    let counts_b = fixture_b.counts();
    // c 明确否认存在已 prepare 的分支：提交阶段的拒绝同样与决策矛盾。
    let fixture_c = StubFixture::new("resource-c").commit_script(&[CommitScript::Refused]);
    let counts_c = fixture_c.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![
            fixture_a.into_participant(),
            fixture_b.into_participant(),
            fixture_c.into_participant(),
        ],
    );
    coordinator.begin("tx-mixed").expect("begin");
    coordinator.prepare("tx-mixed").expect("prepare");
    let log = coordinator.commit("tx-mixed").expect("commit");
    assert_eq!(log.state, TransactionState::Mixed);
    assert_participants(
        &log,
        &[
            ("resource-a", ParticipantState::Committed),
            ("resource-b", ParticipantState::Mixed),
            ("resource-c", ParticipantState::Mixed),
        ],
    );

    // 再次 commit 被拒绝，返回可诊断的未决状态。
    let error = coordinator
        .commit("tx-mixed")
        .expect_err("mixed commit probe");
    let CoordinatorError::MixedCommitForbidden(diagnostics) = error else {
        panic!("expected MixedCommitForbidden, got {error:?}");
    };
    assert_eq!(diagnostics.state, TransactionState::Mixed);
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-c".to_string()));
    assert!(!diagnostics.commit_retry_allowed);
    assert!(!diagnostics.verification_steps.is_empty());

    // rollback 探测同样被拒绝：Mixed 只允许只读核验或批准裁决。
    assert!(matches!(
        coordinator.rollback("tx-mixed"),
        Err(CoordinatorError::MixedCommitForbidden(_))
    ));

    // recover 走人工裁决路径，不发任何外部命令。
    let outcome = coordinator.recover("tx-mixed").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 1);
    assert_eq!(counts_of(&counts_c).commit, 1);
    assert_eq!(counts_of(&counts_a).rollback, 0);
    assert_eq!(counts_of(&counts_b).rollback, 0);
    assert_eq!(counts_of(&counts_c).rollback, 0);
    remove_db(&path);
}

#[test]
fn prepare_phase_contradiction_is_mixed_evidence_before_decision() {
    let path = temp_db_path("prepare_contradiction");
    let fixture_a = StubFixture::new("resource-a").prepare_script(&[PrepareScript::Yes]);
    let counts_a = fixture_a.counts();
    // b 在 prepare 阶段就报告矛盾证据（分支已提交）。
    let fixture_b = StubFixture::new("resource-b").prepare_script(&[PrepareScript::Contradicted]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    coordinator.begin("tx-prepare-mixed").expect("begin");
    let log = coordinator.prepare("tx-prepare-mixed").expect("prepare");
    // 决策尚未落盘，但矛盾证据已经显式落盘为 Mixed。
    assert_eq!(log.decision, GlobalDecision::Undecided);
    assert_eq!(log.state, TransactionState::Mixed);
    assert_participants(
        &log,
        &[
            ("resource-a", ParticipantState::Prepared),
            ("resource-b", ParticipantState::Mixed),
        ],
    );
    // Mixed 证据存在：commit 与再次 prepare 都被拒绝。
    assert!(matches!(
        coordinator.commit("tx-prepare-mixed"),
        Err(CoordinatorError::MixedCommitForbidden(_))
    ));
    assert!(matches!(
        coordinator.prepare("tx-prepare-mixed"),
        Err(CoordinatorError::MixedCommitForbidden(_))
    ));
    // recover 只允许人工裁决，零外部效果、零探测。
    let outcome = coordinator.recover("tx-prepare-mixed").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a).prepare, 1);
    assert_eq!(counts_of(&counts_b).prepare, 1);
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 0);
    remove_db(&path);
}

#[test]
fn verify_is_read_only_over_log_and_participants() {
    let path = temp_db_path("verify_read_only");
    let fixture_b = StubFixture::new("resource-b").commit_script(&[CommitScript::Contradicted]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![
            StubFixture::new("resource-a").into_participant(),
            fixture_b.into_participant(),
        ],
    );
    coordinator.begin("tx-verify").expect("begin");
    coordinator.prepare("tx-verify").expect("prepare");
    coordinator.commit("tx-verify").expect("commit");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("reopen");
    let events_before = store.load_events("tx-verify").expect("load events").len();
    drop(store);

    // 多次只读核验：日志事件数与参与者调用计数都不变。
    let verifier = new_coordinator(&path, vec![]);
    for _ in 0..3 {
        let diagnostics = verifier.verify("tx-verify").expect("verify");
        assert_eq!(diagnostics.state, TransactionState::Mixed);
    }
    let store = SqliteTwoPhaseLogStore::open(&path).expect("reopen");
    let events_after = store.load_events("tx-verify").expect("load events").len();
    assert_eq!(events_before, events_after);
    drop(store);
    assert_eq!(counts_of(&counts_b).commit, 1);
    remove_db(&path);
}

#[test]
fn approved_adjudication_resolves_mixed_without_commit_probe() {
    let path = temp_db_path("adjudication_resolves");
    let fixture_a = StubFixture::new("resource-a");
    let counts_a = fixture_a.counts();
    let fixture_b = StubFixture::new("resource-b").commit_script(&[CommitScript::Contradicted]);
    let counts_b = fixture_b.counts();
    let mut coordinator = new_coordinator(
        &path,
        vec![fixture_a.into_participant(), fixture_b.into_participant()],
    );
    coordinator.begin("tx-adjudicate").expect("begin");
    coordinator.prepare("tx-adjudicate").expect("prepare");
    coordinator.commit("tx-adjudicate").expect("commit");

    // 运维只读核验后确认 b 实际已提交：录入已批准裁决，不发送 commit 探测。
    let log = coordinator
        .adjudicate(
            "tx-adjudicate",
            &[("resource-b", ParticipantState::Committed)],
        )
        .expect("adjudicate");
    assert_eq!(log.state, TransactionState::Committed);

    // 裁决后日志收敛为终态，重复 recover 零外部效果。
    for _ in 0..2 {
        let outcome = coordinator.recover("tx-adjudicate").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
    }
    // 全程 commit 各只发生一次（首次协调时），从未重发。
    assert_eq!(counts_of(&counts_a).commit, 1);
    assert_eq!(counts_of(&counts_b).commit, 1);
    remove_db(&path);
}

#[test]
fn adjudication_rejects_confirmed_overwrite_and_bad_targets() {
    let path = temp_db_path("adjudication_guard");
    let fixture_b = StubFixture::new("resource-b").commit_script(&[CommitScript::Contradicted]);
    let mut coordinator = new_coordinator(
        &path,
        vec![
            StubFixture::new("resource-a").into_participant(),
            fixture_b.into_participant(),
        ],
    );
    coordinator.begin("tx-guard").expect("begin");
    coordinator.prepare("tx-guard").expect("prepare");
    coordinator.commit("tx-guard").expect("commit");
    // a=Committed（已确认）、b=Mixed。

    // 已确认状态不可被裁决覆盖。
    assert!(matches!(
        coordinator.adjudicate("tx-guard", &[("resource-a", ParticipantState::Aborted)]),
        Err(CoordinatorError::InvalidAdjudication { .. })
    ));
    // 裁决目标必须是收敛结论（committed/aborted/mixed），unknown/其他拒绝。
    assert!(matches!(
        coordinator.adjudicate("tx-guard", &[("resource-b", ParticipantState::Unknown)]),
        Err(CoordinatorError::InvalidAdjudication { .. })
    ));
    assert!(matches!(
        coordinator.adjudicate("tx-guard", &[("resource-b", ParticipantState::Prepared)]),
        Err(CoordinatorError::InvalidAdjudication { .. })
    ));
    // 不属于本事务的参与者拒绝。
    assert!(matches!(
        coordinator.adjudicate(
            "tx-guard",
            &[("resource-ghost", ParticipantState::Committed)]
        ),
        Err(CoordinatorError::InvalidAdjudication { .. })
    ));
    // 非法裁决不落盘：b 仍是 Mixed。
    let diagnostics = coordinator.verify("tx-guard").expect("verify");
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));
    remove_db(&path);
}

#[test]
fn committed_and_aborted_outcomes_stay_distinguishable_across_restart() {
    let path = temp_db_path("committed_aborted_distinct");
    {
        let mut coordinator = new_coordinator(
            &path,
            vec![
                StubFixture::new("resource-a").into_participant(),
                StubFixture::new("resource-b")
                    .prepare_script(&[PrepareScript::No])
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-distinct").expect("begin");
        coordinator.prepare("tx-distinct").expect("prepare");
        // a 已确认 aborted、b 已确认 aborted → 终态 aborted，且各自证据独立保存。
        let log = coordinator.rollback("tx-distinct").expect("rollback");
        assert_eq!(log.state, TransactionState::Aborted);
    }
    let store = SqliteTwoPhaseLogStore::open(&path).expect("reopen");
    let log = store
        .load("tx-distinct")
        .expect("load")
        .expect("log exists");
    assert_participants(
        &log,
        &[
            ("resource-a", ParticipantState::Aborted),
            ("resource-b", ParticipantState::Aborted),
        ],
    );
    assert_eq!(log.decision, GlobalDecision::Rollback);
    drop(store);
    remove_db(&path);
}
