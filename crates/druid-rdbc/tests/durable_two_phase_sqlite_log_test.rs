//! 8.2 SQLite 持久化日志与 WAL/同步语义。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md
//! 「决策与参与者结果必须持久化」：键形如 `2pc:tx:{id}`，保存 schema version、
//! 参与者、准备投票、决策与完成结果；重启（drop 后重开同一 SQLite 文件）后日志可读，
//! 决策顺序不可重排（序列号/单调性约束）。
//!
//! 这是 Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作，没有持久化协调日志。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    fold_events, FoldError, GlobalDecision, LogStoreError, ParticipantState, PrepareVote,
    SqliteTwoPhaseLogStore, TransactionState, TwoPhaseEvent, TwoPhaseLogStore,
    TWO_PHASE_LOG_SCHEMA_VERSION,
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

/// 构造一段完整协议历史：begin → 投票 → commit 决策 → 完成结果。
fn full_commit_history() -> Vec<TwoPhaseEvent> {
    vec![
        TwoPhaseEvent::Begin {
            participants: vec!["resource-a".into(), "resource-b".into()],
        },
        TwoPhaseEvent::PrepareVote {
            participant: "resource-a".into(),
            vote: PrepareVote::Yes,
        },
        TwoPhaseEvent::PrepareVote {
            participant: "resource-b".into(),
            vote: PrepareVote::Yes,
        },
        TwoPhaseEvent::Decision {
            decision: GlobalDecision::Commit,
        },
        TwoPhaseEvent::Outcome {
            participant: "resource-a".into(),
            state: ParticipantState::Committed,
        },
        TwoPhaseEvent::Outcome {
            participant: "resource-b".into(),
            state: ParticipantState::Committed,
        },
    ]
}

#[test]
fn wal_and_full_synchronous_are_enabled_on_open() {
    let path = temp_db_path("pragma");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    assert_eq!(store.journal_mode().expect("journal mode"), "wal");
    // SQLite synchronous 取值：2 = FULL，每次提交强制 fsync WAL。
    assert_eq!(store.synchronous_mode().expect("synchronous mode"), 2);
    drop(store);
    remove_db(&path);
}

#[test]
fn log_survives_restart_with_schema_version_votes_decision_and_outcomes() {
    let path = temp_db_path("restart_roundtrip");
    let history = full_commit_history();
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        // 分两次追加，验证跨批次顺序保持。
        store
            .append("tx-42", &history[..3])
            .expect("append begin and votes");
        store
            .append("tx-42", &history[3..])
            .expect("append decision and outcomes");
    } // drop = 模拟进程崩溃，随后重开同一 SQLite 文件

    let reopened = SqliteTwoPhaseLogStore::open(&path).expect("reopen log store");
    let log = reopened
        .load("tx-42")
        .expect("load log")
        .expect("log must survive restart");
    assert_eq!(log.schema_version, TWO_PHASE_LOG_SCHEMA_VERSION);
    assert_eq!(log.transaction_id, "tx-42");
    assert_eq!(log.log_key(), "2pc:tx:tx-42");
    assert_eq!(log.decision, GlobalDecision::Commit);
    assert_eq!(log.state, TransactionState::Committed);
    let states: Vec<(String, ParticipantState)> = log
        .participants
        .iter()
        .map(|record| (record.name.clone(), record.state))
        .collect();
    assert_eq!(
        states,
        vec![
            ("resource-a".to_string(), ParticipantState::Committed),
            ("resource-b".to_string(), ParticipantState::Committed),
        ]
    );
    // 与纯内存折算结果逐字段一致。
    assert_eq!(log, fold_events("tx-42", &history).expect("fold history"));
    drop(reopened);
    remove_db(&path);
}

#[test]
fn decision_order_cannot_be_reordered_after_restart() {
    let path = temp_db_path("ordering");
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        store
            .append("tx-order", &full_commit_history())
            .expect("append full history");
    }

    let reopened = SqliteTwoPhaseLogStore::open(&path).expect("reopen log store");
    let events = reopened.load_events("tx-order").expect("load events");
    // 序列号严格递增且从 1 开始：物理顺序即协议顺序。
    let seqs: Vec<u64> = events.iter().map(|sequenced| sequenced.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);
    // 决策（seq 4）必须先于完成结果（seq 5、6）。
    let decision_seq = events
        .iter()
        .find(|sequenced| matches!(sequenced.event, TwoPhaseEvent::Decision { .. }))
        .map(|sequenced| sequenced.seq)
        .expect("decision event present");
    assert_eq!(decision_seq, 4);
    drop(reopened);
    remove_db(&path);
}

#[test]
fn duplicate_or_retreating_decision_is_rejected() {
    let path = temp_db_path("decision_guard");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    store
        .append("tx-guard", &full_commit_history())
        .expect("append full history");
    // 重复决策（哪怕内容相同）被拒绝：决策顺序不可重排、不可回退。
    assert_eq!(
        store
            .append(
                "tx-guard",
                &[TwoPhaseEvent::Decision {
                    decision: GlobalDecision::Commit,
                }]
            )
            .expect_err("duplicate decision must be rejected"),
        LogStoreError::Fold(FoldError::DuplicateDecision)
    );
    // Commit 之后追加 Rollback 同样被拒绝。
    assert!(matches!(
        store.append(
            "tx-guard",
            &[TwoPhaseEvent::Decision {
                decision: GlobalDecision::Rollback,
            }]
        ),
        Err(LogStoreError::Fold(FoldError::DuplicateDecision))
    ));
    // 终态之后追加完成结果被拒绝。
    assert_eq!(
        store
            .append(
                "tx-guard",
                &[TwoPhaseEvent::Outcome {
                    participant: "resource-a".into(),
                    state: ParticipantState::Aborted,
                }]
            )
            .expect_err("post-terminal outcome must be rejected"),
        LogStoreError::Fold(FoldError::AfterTerminal)
    );
    // 决策之后的投票被拒绝（投票只属于 prepare 阶段）。
    assert_eq!(
        store
            .append(
                "tx-guard",
                &[TwoPhaseEvent::PrepareVote {
                    participant: "resource-a".into(),
                    vote: PrepareVote::Yes,
                }]
            )
            .expect_err("vote after decision must be rejected"),
        LogStoreError::Fold(FoldError::VoteAfterDecision)
    );
    // 决策后无投票参与者直接 commit 决策被拒绝（协议损坏）。
    assert_eq!(
        store
            .append(
                "tx-fresh",
                &[
                    TwoPhaseEvent::Begin {
                        participants: vec!["resource-a".into()],
                    },
                    TwoPhaseEvent::Decision {
                        decision: GlobalDecision::Commit,
                    },
                ]
            )
            .expect_err("commit without full prepare must be rejected"),
        LogStoreError::Fold(FoldError::CommitWithoutPrepare)
    );
    remove_db(&path);
}

#[test]
fn append_after_restart_continues_monotonic_sequence() {
    let path = temp_db_path("monotonic");
    let history = full_commit_history();
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        store
            .append("tx-mono", &history[..3])
            .expect("append begin+votes");
    } // drop = 重启

    let reopened = SqliteTwoPhaseLogStore::open(&path).expect("reopen log store");
    reopened
        .append("tx-mono", &history[3..])
        .expect("append after restart");
    let events = reopened.load_events("tx-mono").expect("load events");
    let seqs: Vec<u64> = events.iter().map(|sequenced| sequenced.seq).collect();
    // 重启后序列号继续单调递增，绝不复用。
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);
    // 决策之后重开的事务处于 Committing，完成结果补齐后收敛为 Committed。
    let log = reopened.load("tx-mono").expect("load").expect("log exists");
    assert_eq!(log.state, TransactionState::Committed);
    drop(reopened);
    remove_db(&path);
}

#[test]
fn history_violations_are_rejected_atomically() {
    let path = temp_db_path("atomicity");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    // 无 Begin 直接追加完成结果：整批被拒，不留任何行。
    assert_eq!(
        store
            .append(
                "tx-atomic",
                &[TwoPhaseEvent::Outcome {
                    participant: "resource-a".into(),
                    state: ParticipantState::Committed,
                }]
            )
            .expect_err("outcome without begin must be rejected"),
        LogStoreError::Fold(FoldError::MissingBegin)
    );
    assert!(store.load("tx-atomic").expect("load").is_none());
    // Begin 内参与者为空被拒绝。
    assert_eq!(
        store
            .append(
                "tx-atomic",
                &[TwoPhaseEvent::Begin {
                    participants: vec![]
                }]
            )
            .expect_err("empty participants must be rejected"),
        LogStoreError::Fold(FoldError::EmptyParticipants)
    );
    // 未知参与者被拒绝。
    assert_eq!(
        store
            .append(
                "tx-atomic",
                &[
                    TwoPhaseEvent::Begin {
                        participants: vec!["resource-a".into()],
                    },
                    TwoPhaseEvent::PrepareVote {
                        participant: "resource-ghost".into(),
                        vote: PrepareVote::Yes,
                    },
                ]
            )
            .expect_err("unknown participant must be rejected"),
        LogStoreError::Fold(FoldError::UnknownParticipant {
            name: "resource-ghost".into(),
        })
    );
    assert!(store.load("tx-atomic").expect("load").is_none());
    remove_db(&path);
}

#[test]
fn invalid_transaction_id_is_rejected() {
    let store = SqliteTwoPhaseLogStore::open_in_memory().expect("open in-memory store");
    assert!(matches!(
        store.append(
            "",
            &[TwoPhaseEvent::Begin {
                participants: vec!["a".into()]
            }]
        ),
        Err(LogStoreError::InvalidTransactionId { .. })
    ));
    assert!(matches!(
        store.load(""),
        Err(LogStoreError::InvalidTransactionId { .. })
    ));
}

#[test]
fn unknown_transaction_loads_as_none_and_ids_are_listable() {
    let path = temp_db_path("listing");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    assert!(store.load("tx-missing").expect("load missing").is_none());
    assert!(store.transaction_ids().expect("list ids").is_empty());

    store
        .append("tx-b", &full_commit_history())
        .expect("append tx-b");
    store
        .append(
            "tx-a",
            &[
                TwoPhaseEvent::Begin {
                    participants: vec!["resource-a".into()],
                },
                TwoPhaseEvent::PrepareVote {
                    participant: "resource-a".into(),
                    vote: PrepareVote::No,
                },
            ],
        )
        .expect("append tx-a");
    // 恢复扫描入口：按 key 排序列出全部事务 id。
    assert_eq!(
        store.transaction_ids().expect("list ids"),
        vec!["tx-a".to_string(), "tx-b".to_string()]
    );
    remove_db(&path);
}

#[test]
fn rollback_decision_converges_to_aborted_terminal() {
    let path = temp_db_path("rollback_fold");
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    store
        .append(
            "tx-rollback",
            &[
                TwoPhaseEvent::Begin {
                    participants: vec!["resource-a".into(), "resource-b".into()],
                },
                TwoPhaseEvent::PrepareVote {
                    participant: "resource-a".into(),
                    vote: PrepareVote::Yes,
                },
                // b 投 No：该参与者自行回滚分支，视为已确认 aborted。
                TwoPhaseEvent::PrepareVote {
                    participant: "resource-b".into(),
                    vote: PrepareVote::No,
                },
                TwoPhaseEvent::Decision {
                    decision: GlobalDecision::Rollback,
                },
                TwoPhaseEvent::Outcome {
                    participant: "resource-a".into(),
                    state: ParticipantState::Aborted,
                },
            ],
        )
        .expect("append rollback history");
    let log = store
        .load("tx-rollback")
        .expect("load")
        .expect("log exists");
    assert_eq!(log.decision, GlobalDecision::Rollback);
    assert_eq!(log.state, TransactionState::Aborted);
    assert_eq!(
        log.participants
            .iter()
            .map(|record| record.state)
            .collect::<Vec<_>>(),
        vec![ParticipantState::Aborted, ParticipantState::Aborted]
    );
    remove_db(&path);
}
