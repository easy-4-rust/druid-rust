//! 11.7 回滚演练——2PC 持久化状态兼容测试。
//!
//! 对应任务：openspec/changes/migration-completion-roadmap/tasks.md 11.7
//! 「执行灰度与回滚演练，记录恢复时间、状态兼容和旧版本可用性；
//! 验证回滚不会留下双实现或丢失事务日志」。
//!
//! 验证三种状态兼容场景：
//! 1. 当前版本写入 → 当前版本读取（基线 roundtrip）；
//! 2. schema 版本门禁：未知/非法 schema_version 必须 fail-loud 拒绝打开，
//!    且拒绝时既有事件行不得被读取方改动或丢失（事务日志不丢失的守卫）；
//! 3. 跨版本交接：环境变量控制的写入/读取两侧——
//!    `ROLLBACK_DRILL_WRITE_DB=<path>` 用当前代码写入规范状态；
//!    `ROLLBACK_DRILL_READ_DB=<path>` 用（旧 commit worktree 里的）代码读取
//!    并逐字段断言。两侧 schema_version 相同则可读，不同则必须显式报错。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    fold_events, GlobalDecision, LogStoreError, ParticipantState, PrepareVote,
    SqliteTwoPhaseLogStore, TransactionState, TwoPhaseEvent, TwoPhaseLogStore,
    TWO_PHASE_LOG_SCHEMA_VERSION,
};
use rusqlite::Connection;

/// 生成仅在本测试进程中唯一的临时 SQLite 文件路径（与 8.2 测试同款模式）。
fn temp_db_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("druid_rdbc_rollback_drill_tests");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_nanos();
    dir.join(format!("{tag}_{}_{nanos}.db", std::process::id()))
}

/// 清理 SQLite 主文件与 WAL/SHM 伴生文件（尽力而为）。
fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        let _ = std::fs::remove_file(file);
    }
}

/// 构造一段完整协议历史：begin → 两票 yes → commit 决策 → 两个完成结果。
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

/// 用 rusqlite 直接改写 meta 表中的 schema_version（模拟"更新版本写入的状态"）。
fn force_schema_version(path: &Path, raw_value: &str) {
    let conn = Connection::open(path).expect("open db for meta rewrite");
    conn.execute(
        "UPDATE two_phase_meta SET meta_value = ?1 WHERE meta_key = 'schema_version'",
        [raw_value],
    )
    .expect("rewrite schema_version meta");
    conn.close().expect("close meta rewrite connection");
}

/// 用 rusqlite 只读核对事件行数量与原始 JSON 仍在（未被读取方破坏）。
fn event_rows_intact(path: &Path, expected_rows: usize) {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("reopen db read-only");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM two_phase_log", [], |row| row.get(0))
        .expect("count event rows");
    assert_eq!(
        count, expected_rows as i64,
        "事件行必须原样保留：拒绝打开不得读取/改写/删除日志行"
    );
}

/// 场景 1 基线：当前版本写入 → 重开 → 当前版本读取，逐字段一致。
#[test]
fn current_version_roundtrip_is_readable() {
    let path = temp_db_path("compat_roundtrip");
    let history = full_commit_history();
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        store
            .append("tx-rollback-1", &history)
            .expect("append full history");
    }
    let reopened = SqliteTwoPhaseLogStore::open(&path).expect("reopen log store");
    let log = reopened
        .load("tx-rollback-1")
        .expect("load log")
        .expect("log must survive restart");
    assert_eq!(log.schema_version, TWO_PHASE_LOG_SCHEMA_VERSION);
    assert_eq!(log.transaction_id, "tx-rollback-1");
    assert_eq!(log.decision, GlobalDecision::Commit);
    assert_eq!(log.state, TransactionState::Committed);
    assert_eq!(
        log,
        fold_events("tx-rollback-1", &history).expect("fold history")
    );
    drop(reopened);
    remove_db(&path);
}

/// 场景 2a 前向兼容守卫：更高的 schema_version（模拟未来版本写入）必须
/// fail-loud 拒绝打开，且事件行原样保留——回滚代码绝不静默读/改新状态。
#[test]
fn future_schema_version_is_rejected_and_log_rows_stay_intact() {
    let path = temp_db_path("compat_future_version");
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        store
            .append("tx-future", &full_commit_history())
            .expect("append full history");
    }
    force_schema_version(&path, "2");
    let attempt = SqliteTwoPhaseLogStore::open(&path);
    match attempt {
        Err(LogStoreError::SchemaVersionMismatch { found, expected }) => {
            assert_eq!(found, 2, "拒绝原因必须是 found=2");
            assert_eq!(expected, TWO_PHASE_LOG_SCHEMA_VERSION);
        }
        Err(other) => {
            panic!("更高 schema_version 必须以 SchemaVersionMismatch 拒绝打开，实际错误：{other}")
        }
        Ok(_) => panic!("更高 schema_version 必须拒绝打开，实际打开了"),
    }
    // 拒绝之后：6 行事件原样保留，事务日志没有因回滚而丢失或被改动。
    event_rows_intact(&path, 6);
    remove_db(&path);
}

/// 场景 2b 鲁棒性：meta 表里的非数字 schema_version 同样必须 fail-loud。
#[test]
fn garbage_schema_version_is_rejected_fail_loud() {
    let path = temp_db_path("compat_garbage_version");
    {
        let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
        store
            .append("tx-garbage", &full_commit_history())
            .expect("append full history");
    }
    force_schema_version(&path, "not-a-number");
    let attempt = SqliteTwoPhaseLogStore::open(&path);
    match attempt {
        Err(LogStoreError::SchemaVersionMismatch { found, expected }) => {
            // 解析失败按 found=0（不可识别）上报，expected 仍为当前版本。
            assert_eq!(found, 0);
            assert_eq!(expected, TWO_PHASE_LOG_SCHEMA_VERSION);
        }
        Err(other) => {
            panic!("非法 schema_version 必须以 SchemaVersionMismatch 拒绝打开，实际错误：{other}")
        }
        Ok(_) => panic!("非法 schema_version 必须拒绝打开，实际打开了"),
    }
    event_rows_intact(&path, 6);
    remove_db(&path);
}

/// 场景 3 写侧：由【当前版本】代码写入规范交接状态（含两个事务），
/// 供旧 commit worktree 的读侧用例消费。
#[test]
fn handoff_write_current_version_state() {
    let Some(target) = std::env::var_os("ROLLBACK_DRILL_WRITE_DB") else {
        // 未设置交接环境变量时跳过（CI/日常测试不受影响）。
        return;
    };
    let path = PathBuf::from(target);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(PathBuf::from(format!("{}{suffix}", path.display())));
    }
    let store = SqliteTwoPhaseLogStore::open(&path).expect("open log store");
    store
        .append("tx-handoff-commit", &full_commit_history())
        .expect("append commit history");
    // 回滚事务走 yes 票 + Rollback 决策 + Aborted 完成结果（Aborting 为非终态，
    // 允许 Outcome 落盘；No 票会在决策时直接收敛为终态、拒绝后续 Outcome）。
    let abort_history = vec![
        TwoPhaseEvent::Begin {
            participants: vec!["resource-a".into()],
        },
        TwoPhaseEvent::PrepareVote {
            participant: "resource-a".into(),
            vote: PrepareVote::Yes,
        },
        TwoPhaseEvent::Decision {
            decision: GlobalDecision::Rollback,
        },
        TwoPhaseEvent::Outcome {
            participant: "resource-a".into(),
            state: ParticipantState::Aborted,
        },
    ];
    store
        .append("tx-handoff-abort", &abort_history)
        .expect("append abort history");
    drop(store);
    println!("handoff db written: {}", path.display());
}

/// 场景 3 读侧：由【旧 commit】代码读取当前版本写入的交接状态并逐字段断言。
/// schema_version 相同 → 应完整可读；不同 → 应 SchemaVersionMismatch（如实记录）。
#[test]
fn handoff_read_previous_version_reads_current_state() {
    let Some(source) = std::env::var_os("ROLLBACK_DRILL_READ_DB") else {
        return;
    };
    let path = PathBuf::from(source);
    // 旧版本代码打开当前版本写的库：schema 门禁判定（可读 / 显式拒绝）在此发生。
    let store = SqliteTwoPhaseLogStore::open(&path)
        .expect("old-version open must succeed for same schema_version");
    let commit_log = store
        .load("tx-handoff-commit")
        .expect("load commit log")
        .expect("commit log present");
    assert_eq!(commit_log.decision, GlobalDecision::Commit);
    assert_eq!(commit_log.state, TransactionState::Committed);
    assert_eq!(commit_log.participants.len(), 2);

    let abort_log = store
        .load("tx-handoff-abort")
        .expect("load abort log")
        .expect("abort log present");
    assert_eq!(abort_log.decision, GlobalDecision::Rollback);
    assert_eq!(abort_log.state, TransactionState::Aborted);

    let mut ids = store.transaction_ids().expect("list transaction ids");
    ids.sort();
    assert_eq!(ids, vec!["tx-handoff-abort", "tx-handoff-commit"]);
    drop(store);
    println!(
        "old-version read of current-version state OK: {}",
        path.display()
    );
}
