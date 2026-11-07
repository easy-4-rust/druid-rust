//! 8.6 故障注入矩阵（SQLite 日志 + 真实 SQLite 分支库）。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md
//! 「崩溃恢复矩阵必须验证真实终态」：在 prepare 前、prepare 后、决策前、
//! 部分 commit、恢复中和重复恢复六个崩溃窗口注入故障，验证日志终态、
//! 参与者数据库真实终态、恢复后的清理以及外部效果至多一次。
//!
//! 崩溃模拟口径（比 8.2–8.5 升级）：
//! 1. 每个故障点都把协调日志的**全部句柄关闭后重新打开同一文件**（新
//!    连接、新页缓存、WAL 从磁盘重放），而不是复用进程内句柄；
//! 2. 另有两个用例以**真实子进程 kill**（`std::process::abort()`，析构与
//!    Drop 全部跳过）验证 prepare 投票与恢复重放在进程级崩溃下的持久性；
//! 3. 分支参与者不再是纯 stub：每个分支是独立的 SQLite 分支库文件，写侧
//!    连接持有真实事务，读侧用**独立连接**验证数据库真实终态（提交的行
//!    可见、回滚的行不可见）。
//!
//! 拓扑说明：协调器崩溃（drop 协调日志句柄）不等于参与者崩溃。分支核心
//! （`BranchCore`，持有分支连接）用 `Rc` 提到崩溃块之外存活，模拟"参与
//! 者进程仍在、只有协调进程死了"的真实恢复场景；真子进程用例则连参与者
//! 一起死，用于暴露 SQLite 分支 prepared 态依赖参与进程存活的能力边界。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作，没有跨资源
//! 持久化协调器；XA `recover` 不等于本模块的持久化协调。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    DurableTwoPhaseCoordinator, ExternalEffect, GlobalDecision, ParticipantError, ParticipantState,
    PrepareVote, RecoveryAction, SqliteTwoPhaseLogStore, TransactionDiagnostics, TransactionState,
    TwoPhaseLogStore, TwoPhaseParticipant,
};
use rusqlite::{params, Connection};

/// 生成仅在本测试进程中唯一的临时 SQLite 文件路径。
fn temp_db_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("druid_rdbc_two_phase_fault_injection");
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

/// 外部调用计数：证明"外部效果至多一次"。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CallCounts {
    prepare: usize,
    commit: usize,
    rollback: usize,
}

/// 分支核心：独立 SQLite 分支库文件上的真实分支状态。
///
/// 用 `Rc<RefCell<BranchCore>>` 在"协调器崩溃"前后共享同一份连接，模拟
/// 参与者进程跨协调器崩溃存活。
struct BranchCore {
    path: PathBuf,
    conn: Connection,
    row_key: String,
}

impl BranchCore {
    /// 打开（或创建）分支库文件并建立分支表。
    fn open(path: PathBuf, row_key: &str) -> Rc<RefCell<BranchCore>> {
        let conn = Connection::open(&path).expect("open branch db");
        // WAL：读侧连接不被写侧未提交事务阻塞，能看到已提交快照。
        let _mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .expect("set branch wal mode");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS branch_state (\
                 row_key TEXT PRIMARY KEY, \
                 payload TEXT NOT NULL)",
        )
        .expect("create branch table");
        Rc::new(RefCell::new(BranchCore {
            path,
            conn,
            row_key: row_key.to_string(),
        }))
    }

    /// 分支推进到提交点（XA prepare 的 SQLite 等价物：开启写事务并写入
    /// 业务行，但不提交）。分支的 prepared 态依赖本连接存活。
    fn prepare_branch(&mut self) {
        if self.conn.is_autocommit() {
            self.conn
                .execute_batch("BEGIN IMMEDIATE;")
                .expect("begin branch tx");
            self.conn
                .execute(
                    "INSERT INTO branch_state (row_key, payload) VALUES (?1, ?2)",
                    params![self.row_key, "branch-work"],
                )
                .expect("insert branch row");
        }
        // 已在事务中 = 已 prepare 过：幂等重入，不重复写行。
    }

    /// 提交分支；返回 false 表示分支没有打开的事务且业务行不存在
    /// （分支缺失，与提交指令矛盾）。
    fn commit_branch(&mut self) -> bool {
        if !self.conn.is_autocommit() {
            self.conn.execute_batch("COMMIT;").expect("commit branch");
            return true;
        }
        // 幂等重发检测：分支已提交过 → 视为成功（效果已发生一次）。
        self.committed_row_count_by_reader() > 0
    }

    /// 回滚分支；无事务可回滚（从未 prepare 或已回滚）时视为已 aborted。
    fn rollback_branch(&mut self) {
        if !self.conn.is_autocommit() {
            self.conn
                .execute_batch("ROLLBACK;")
                .expect("rollback branch");
        }
    }

    /// 用**独立读连接**统计已提交业务行数（数据库真实终态的证据）。
    fn committed_row_count_by_reader(&self) -> i64 {
        let reader = Connection::open(&self.path).expect("open branch reader");
        reader
            .query_row(
                "SELECT COUNT(*) FROM branch_state WHERE row_key = ?1",
                params![self.row_key],
                |row| row.get(0),
            )
            .expect("count rows by reader")
    }
}

/// 分支参与者：包装共享分支核心，并带故障注入开关。
struct BranchParticipant {
    name: String,
    core: Rc<RefCell<BranchCore>>,
    counts: Rc<Cell<CallCounts>>,
    /// 注入：commit 请求在到达分支**之前**丢失（失联，效果未发生）。
    fail_commit_before_effect_once: bool,
    /// 注入：commit 已在分支真实提交，但**响应丢失**（恢复中经典歧义窗口）。
    fail_commit_after_effect_once: bool,
    /// 注入：commit 在分支真实提交后立即 `abort()` 杀死本进程
    /// （仅子进程 writer 角色使用；协调器来不及记录 Outcome）。
    abort_process_after_commit_effect: bool,
    /// 注入：prepare 响应丢失（投票无法确认）。
    fail_prepare_once: bool,
}

impl TwoPhaseParticipant for BranchParticipant {
    fn name(&self) -> &str {
        &self.name
    }

    fn prepare(&mut self) -> Result<PrepareVote, ParticipantError> {
        let prepare = self.counts.get().prepare + 1;
        self.counts.set(CallCounts {
            prepare,
            ..self.counts.get()
        });
        if self.fail_prepare_once {
            self.fail_prepare_once = false;
            return Err(ParticipantError::Network("prepare response lost".into()));
        }
        self.core.borrow_mut().prepare_branch();
        Ok(PrepareVote::Yes)
    }

    fn commit(&mut self) -> Result<(), ParticipantError> {
        let commit = self.counts.get().commit + 1;
        self.counts.set(CallCounts {
            commit,
            ..self.counts.get()
        });
        if self.fail_commit_before_effect_once {
            self.fail_commit_before_effect_once = false;
            // 请求未到达分支：效果未发生。
            return Err(ParticipantError::Network("commit request lost".into()));
        }
        let effect_landed = self.core.borrow_mut().commit_branch();
        if !effect_landed {
            // 分支不存在且从未提交：与已落盘 commit 决策矛盾。
            return Err(ParticipantError::Refused("no such prepared branch".into()));
        }
        if self.abort_process_after_commit_effect {
            // 真实效果已落库、协调器尚未记录 Outcome：进程级 kill。
            // SAFETY 说明：这是故障注入测试的子进程 writer 角色，目的就是
            // 模拟崩溃（跳过一切析构），父进程随后从持久化日志恢复。
            std::process::abort();
        }
        if self.fail_commit_after_effect_once {
            self.fail_commit_after_effect_once = false;
            // 效果已发生但响应丢失：协调器只能记 unknown，不得视为未提交。
            return Err(ParticipantError::Network(
                "commit response lost after effect".into(),
            ));
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), ParticipantError> {
        let rollback = self.counts.get().rollback + 1;
        self.counts.set(CallCounts {
            rollback,
            ..self.counts.get()
        });
        self.core.borrow_mut().rollback_branch();
        // 无事务可回滚 = 分支从未 prepare 或已回滚：效果等同 aborted。
        Ok(())
    }
}

/// 分支参与者构造器（先编排故障开关，再 `into_participant` 交给协调器）。
struct BranchFixture {
    counts: Rc<Cell<CallCounts>>,
    participant: BranchParticipant,
}

impl BranchFixture {
    /// 在共享分支核心上创建名为 `name` 的参与者（计数器已接好）。
    fn shared(core: &Rc<RefCell<BranchCore>>, name: &str) -> Self {
        let counts = Rc::new(Cell::new(CallCounts::default()));
        let participant = BranchParticipant {
            name: name.to_string(),
            core: Rc::clone(core),
            counts: Rc::clone(&counts),
            fail_commit_before_effect_once: false,
            fail_commit_after_effect_once: false,
            abort_process_after_commit_effect: false,
            fail_prepare_once: false,
        };
        Self {
            counts,
            participant,
        }
    }

    fn fail_commit_before_effect(mut self) -> Self {
        self.participant.fail_commit_before_effect_once = true;
        self
    }

    fn fail_commit_after_effect(mut self) -> Self {
        self.participant.fail_commit_after_effect_once = true;
        self
    }

    fn abort_after_commit_effect(mut self) -> Self {
        self.participant.abort_process_after_commit_effect = true;
        self
    }

    fn fail_prepare(mut self) -> Self {
        self.participant.fail_prepare_once = true;
        self
    }

    fn counts(&self) -> Rc<Cell<CallCounts>> {
        Rc::clone(&self.counts)
    }

    fn into_participant(self) -> Box<dyn TwoPhaseParticipant> {
        Box::new(self.participant)
    }
}

/// 读取参与者外部调用计数快照。
fn counts_of(counts: &Rc<Cell<CallCounts>>) -> CallCounts {
    counts.get()
}

/// 用指定参与者集合在 `path` 上构建协调器（每个实例 = 一个"协调进程"）。
fn new_coordinator(
    path: &Path,
    participants: Vec<Box<dyn TwoPhaseParticipant>>,
) -> DurableTwoPhaseCoordinator<SqliteTwoPhaseLogStore> {
    let store = SqliteTwoPhaseLogStore::open(path).expect("open log store");
    DurableTwoPhaseCoordinator::new(store, participants)
}

/// 断言重开后的日志存储仍是 WAL 模式（文件级持久化配置跨"重启"保留）。
fn assert_wal_on_reopen(path: &Path) {
    let store = SqliteTwoPhaseLogStore::open(path).expect("reopen raw");
    assert_eq!(
        store.journal_mode().expect("journal mode"),
        "wal",
        "reopened log store must stay in WAL mode"
    );
}

/// 子进程 writer 入口：仅当注入环境变量存在时才执行真实写入。
///
/// 正常 `cargo test` 收集到本用例时环境变量缺失，立即返回（零开销空转）；
/// 父测试用 `--exact` 显式调用本用例并注入环境变量与共享路径。
#[test]
fn durable_two_phase_fault_writer_child_entrypoint() {
    let Ok(role) = std::env::var("DRUID_2PC_FAULT_WRITER") else {
        return;
    };
    match role.as_str() {
        "prepare_then_kill" => child_prepare_then_kill(),
        "partial_commit_recover_kill" => child_partial_commit_then_recover_kill(),
        other => panic!("unknown fault writer role: {other}"),
    }
}

/// 子进程共享路径集合（由父测试通过环境变量传入）。
struct WriterPaths {
    log: PathBuf,
    branch_a: PathBuf,
    branch_b: PathBuf,
    tx: String,
}

/// 从环境变量读取子进程共享路径；缺失即视为 writer 角色配置错误。
fn writer_paths_from_env() -> WriterPaths {
    let read = |key: &str| -> PathBuf {
        std::env::var(key)
            .unwrap_or_else(|_| panic!("fault writer env {key} missing"))
            .into()
    };
    WriterPaths {
        log: read("DRUID_2PC_WRITER_LOG_PATH"),
        branch_a: read("DRUID_2PC_WRITER_BRANCH_A_PATH"),
        branch_b: read("DRUID_2PC_WRITER_BRANCH_B_PATH"),
        tx: std::env::var("DRUID_2PC_WRITER_TX")
            .unwrap_or_else(|_| panic!("fault writer env DRUID_2PC_WRITER_TX missing")),
    }
}

/// writer 角色 1：begin + prepare（真实分支写入）后立即 abort。
///
/// 验证目标：进程级 kill 下 WAL/FULL 已 fsync 的 Begin 与投票仍可读。
fn child_prepare_then_kill() {
    let paths = writer_paths_from_env();
    let core_a = BranchCore::open(paths.branch_a.clone(), &paths.tx);
    let core_b = BranchCore::open(paths.branch_b.clone(), &paths.tx);
    let mut coordinator = new_coordinator(
        &paths.log,
        vec![
            BranchFixture::shared(&core_a, "resource-a").into_participant(),
            BranchFixture::shared(&core_b, "resource-b").into_participant(),
        ],
    );
    coordinator.begin(&paths.tx).expect("child begin");
    coordinator.prepare(&paths.tx).expect("child prepare");
    // 投票已落盘（synchronous=FULL 已 fsync），此刻杀进程。
    // SAFETY 说明：本子进程的唯一职责就是制造进程级崩溃点。
    std::process::abort();
}

/// writer 角色 2：完整自建"部分 commit"现场，再在恢复重放中途自杀。
///
/// 时序：begin → prepare（两个分支真实开启事务）→ commit（决策落盘、
/// a 真实提交、b 失联记 unknown）→ recover 重放 b → 分支 b 真实 COMMIT
/// → **在 Outcome 落盘之前 abort**。进程死后留下"效果已发生、日志未记"
/// 的真实歧义现场，由父进程从持久化日志恢复。
fn child_partial_commit_then_recover_kill() {
    let paths = writer_paths_from_env();
    let core_a = BranchCore::open(paths.branch_a.clone(), &paths.tx);
    let core_b = BranchCore::open(paths.branch_b.clone(), &paths.tx);
    {
        let mut coordinator = new_coordinator(
            &paths.log,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b")
                    .fail_commit_before_effect()
                    .into_participant(),
            ],
        );
        coordinator.begin(&paths.tx).expect("child begin");
        coordinator.prepare(&paths.tx).expect("child prepare");
        coordinator.commit(&paths.tx).expect("child commit");
    } // 第一阶段"协调器崩溃"：日志句柄关闭，分支核心继续存活。

    // 恢复重放：b 的分支真实提交，随即进程被杀（Outcome 未落盘）。
    let mut recovering = new_coordinator(
        &paths.log,
        vec![BranchFixture::shared(&core_b, "resource-b")
            .abort_after_commit_effect()
            .into_participant()],
    );
    let _ = recovering.recover(&paths.tx);
    panic!("child writer should have aborted inside recovery replay");
}

/// 以子进程角色运行 writer，断言其以异常方式退出（abort 而非 panic）。
fn spawn_fault_writer(role: &str, paths: &WriterPaths) {
    let exe = std::env::current_exe().expect("locate current test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "durable_two_phase_fault_writer_child_entrypoint",
            "--test-threads=1",
        ])
        .env("DRUID_2PC_FAULT_WRITER", role)
        .env("DRUID_2PC_WRITER_LOG_PATH", &paths.log)
        .env("DRUID_2PC_WRITER_BRANCH_A_PATH", &paths.branch_a)
        .env("DRUID_2PC_WRITER_BRANCH_B_PATH", &paths.branch_b)
        .env("DRUID_2PC_WRITER_TX", &paths.tx)
        .output()
        .expect("spawn fault writer child");
    // 101 = 测试 panic：writer 逻辑自身出错，必须把 stderr 带回来定位。
    if output.status.code() == Some(101) {
        panic!(
            "fault writer child panicked instead of crashing: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(
        !output.status.success(),
        "fault writer child must die abnormally, got {output:?}"
    );
    // 证据输出：记录子进程的真实退出状态（abort = 非零异常退出）。
    eprintln!(
        "FAULT-WRITER-EVIDENCE role={role} exit={:?} (abnormal crash expected)",
        output.status.code()
    );
}

/// 故障点 1（prepare 前）：begin 后崩溃。
///
/// 预期（对照 8.1 plan_recovery）：Active + Undecided → `Wait`，零外部
/// 效果；分支库无任何业务行；运维显式 rollback 后收敛终态并完成清理。
#[test]
fn fault_point_1_before_prepare_waits_and_never_touches_branches() {
    let log_path = temp_db_path("fp1_log");
    let core_a = BranchCore::open(temp_db_path("fp1_branch_a"), "tx-fp1");
    let core_b = BranchCore::open(temp_db_path("fp1_branch_b"), "tx-fp1");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b").into_participant(),
            ],
        );
        coordinator.begin("tx-fp1").expect("begin");
    } // drop：prepare 前崩溃（日志句柄全部关闭，分支进程存活）

    // 重开同一文件（新连接 + WAL 重放）验证持久化状态与文件级配置。
    assert_wal_on_reopen(&log_path);
    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics: TransactionDiagnostics = reopened.verify("tx-fp1").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Active);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.terminal);

    // plan_recovery 预期动作：Wait（等待协调器继续），且零外部效果。
    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-fp1").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::Wait);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a), CallCounts::default());
    assert_eq!(counts_of(&counts_b), CallCounts::default());
    // 真实终态：分支库中没有任何业务行。
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);

    // 清理：无决策时运维显式回滚是合法路径；分支报告无分支 → 等同 aborted。
    let log = recovered.rollback("tx-fp1").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    let outcome = recovered.recover("tx-fp1").expect("recover after rollback");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(
        counts_of(&counts_a),
        CallCounts {
            rollback: 1,
            ..CallCounts::default()
        }
    );
    assert_eq!(
        counts_of(&counts_b),
        CallCounts {
            rollback: 1,
            ..CallCounts::default()
        }
    );
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);
}

/// 故障点 2（prepare 后）：双分支已真实 prepare 后崩溃。
///
/// 预期：Prepared + Undecided → `ManualAdjudication`，绝不以 commit/rollback
/// 探测分支；分支业务行在未决期间对读连接不可见；运维回滚决策后两个分支
/// 真实 ROLLBACK 并收敛终态。
#[test]
fn fault_point_2_after_prepare_manual_adjudication_then_operator_abort() {
    let log_path = temp_db_path("fp2_log");
    let core_a = BranchCore::open(temp_db_path("fp2_branch_a"), "tx-fp2");
    let core_b = BranchCore::open(temp_db_path("fp2_branch_b"), "tx-fp2");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b").into_participant(),
            ],
        );
        coordinator.begin("tx-fp2").expect("begin");
        coordinator.prepare("tx-fp2").expect("prepare");
    } // drop：prepare 后、决策前崩溃（分支事务在存活的核心里保持打开）

    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-fp2").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Prepared);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.terminal);
    assert!(!diagnostics.commit_retry_allowed);
    // 真实分支终态：事务仍打开、行未提交（读连接不可见）。
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);

    // 恢复：人工裁决路径，零探测、零外部效果。
    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-fp2").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a), CallCounts::default());
    assert_eq!(counts_of(&counts_b), CallCounts::default());

    // 清理：运维裁决回滚 → 两个分支真实 ROLLBACK，数据库行不可见。
    let log = recovered.rollback("tx-fp2").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 1);
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);
    let outcome = recovered.recover("tx-fp2").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);
}

/// 故障点 3（决策前、投票部分未知）：a 已投票、b prepare 失联时崩溃。
///
/// 预期：Prepared/Unknown 证据分别持久化；恢复走 `Wait`（Preparing +
/// Undecided）零探测；unknown 允许重询（≠ 未提交）；运维回滚后清理完成。
#[test]
fn fault_point_3_before_decision_unknown_vote_stays_pending_and_retries() {
    let log_path = temp_db_path("fp3_log");
    let core_a = BranchCore::open(temp_db_path("fp3_branch_a"), "tx-fp3");
    let core_b = BranchCore::open(temp_db_path("fp3_branch_b"), "tx-fp3");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b")
                    .fail_prepare()
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-fp3").expect("begin");
        let log = coordinator.prepare("tx-fp3").expect("prepare");
        assert_eq!(
            log.participants
                .iter()
                .map(|record| record.state)
                .collect::<Vec<_>>(),
            vec![ParticipantState::Prepared, ParticipantState::Unknown]
        );
    } // drop：决策前崩溃

    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-fp3").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Preparing);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    // unknown 分支保留为持久化待核验证据。
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));

    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-fp3").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::Wait);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a), CallCounts::default());
    assert_eq!(counts_of(&counts_b), CallCounts::default());

    // unknown ≠ 未提交：允许重询投票。a 已收敛不再被打扰。
    let log = recovered.prepare("tx-fp3").expect("prepare retry");
    assert_eq!(log.state, TransactionState::Prepared);
    assert_eq!(counts_of(&counts_a).prepare, 0);
    assert_eq!(counts_of(&counts_b).prepare, 1);

    // 清理：运维回滚 → a 真实 ROLLBACK；b 从未 prepare（无分支）等同 aborted。
    let log = recovered.rollback("tx-fp3").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    assert_eq!(counts_of(&counts_a).rollback, 1);
    assert_eq!(counts_of(&counts_b).rollback, 1);
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 0);
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);
}

/// 故障点 4（部分 commit）：a 已真实提交、b 失联后崩溃再恢复。
///
/// 预期：决策 Commit 与 a=Committed/b=Unknown 分别持久化；恢复只重放
/// unknown 的 b（ReplayCommit）；a 的 commit 永不重发；两分支行数各恰好
/// 1 行；重复恢复收敛 Complete 且零新增事件。
#[test]
fn fault_point_4_partial_commit_replays_only_unknown_branch() {
    let log_path = temp_db_path("fp4_log");
    let core_a = BranchCore::open(temp_db_path("fp4_branch_a"), "tx-fp4");
    let core_b = BranchCore::open(temp_db_path("fp4_branch_b"), "tx-fp4");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b")
                    .fail_commit_before_effect()
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-fp4").expect("begin");
        coordinator.prepare("tx-fp4").expect("prepare");
        let log = coordinator.commit("tx-fp4").expect("commit");
        assert_eq!(log.state, TransactionState::Committing);
    } // drop：部分 commit 后崩溃（a 已提交、b 失联；分支核心存活）

    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-fp4").expect("verify");
    assert_eq!(diagnostics.decision, GlobalDecision::Commit);
    assert_eq!(diagnostics.state, TransactionState::Committing);
    assert!(diagnostics.commit_retry_allowed);
    // 真实数据库终态：a 的行已持久可见；b 的 prepare 事务仍打开（读连接
    // 不可见），行尚未提交。
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 1);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);

    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-fp4").expect("recover pass 1");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(counts_of(&counts_a).commit, 0, "a 已提交分支不得重发");
    assert_eq!(counts_of(&counts_b).commit, 1);
    assert_eq!(
        outcome.log.state,
        TransactionState::Committed,
        "b 补提交后收敛终态"
    );

    // 重复恢复：终态之后零效果、零调用、零新增事件。
    let events_before = {
        let store = SqliteTwoPhaseLogStore::open(&log_path).expect("reopen raw");
        store.load_events("tx-fp4").expect("load events").len()
    };
    for _ in 0..2 {
        let outcome = recovered.recover("tx-fp4").expect("recover repeat");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
    }
    let events_after = {
        let store = SqliteTwoPhaseLogStore::open(&log_path).expect("reopen raw");
        store.load_events("tx-fp4").expect("load events").len()
    };
    assert_eq!(events_before, events_after, "终态后不得追加日志事件");
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 1);
    // 数据库清理终局：恰好各 1 行，无重复副作用。
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 1);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 1);
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);
}

/// 故障点 5a（恢复中，进程内等价）：分支已真实提交但响应丢失。
///
/// 预期：效果已发生而协调器只记 unknown；崩溃重开后日志证据不变；恢复
/// 重发 commit 命中幂等分支（检测已提交 → 成功），真实效果恰好一次。
#[test]
fn fault_point_5a_during_recovery_effect_landed_but_response_lost() {
    let log_path = temp_db_path("fp5a_log");
    let core_a = BranchCore::open(temp_db_path("fp5a_branch_a"), "tx-fp5a");
    let core_b = BranchCore::open(temp_db_path("fp5a_branch_b"), "tx-fp5a");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b")
                    .fail_commit_after_effect()
                    .into_participant(),
            ],
        );
        coordinator.begin("tx-fp5a").expect("begin");
        coordinator.prepare("tx-fp5a").expect("prepare");
        let log = coordinator.commit("tx-fp5a").expect("commit");
        // b 的行已真实提交，但协调器只能记 unknown（响应丢失）。
        assert_eq!(log.state, TransactionState::Committing);
    } // drop：崩溃

    // 重开后：日志证据（b=unknown）与数据库真实状态（b 行已提交）并存，
    // 这正是"unknown 不得视为未提交"的真实场景。
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 1);
    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let diagnostics = recovered.verify("tx-fp5a").expect("verify");
    assert_eq!(diagnostics.decision, GlobalDecision::Commit);
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));

    // 恢复：b 重发 commit 命中幂等分支（行已存在 → 成功），真实效果仍一次。
    let outcome = recovered.recover("tx-fp5a").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(
        outcome.log.state,
        TransactionState::Committed,
        "幂等重发确认后收敛终态"
    );
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 1);
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 1);
    assert_eq!(
        core_b.borrow().committed_row_count_by_reader(),
        1,
        "外部效果至多一次"
    );
    let outcome = recovered.recover("tx-fp5a").expect("recover repeat");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);
}

/// 故障点 5b（恢复中，真子进程 kill）：恢复重放期间进程被杀。
///
/// 口径升级：子进程完整自建"部分 commit"现场后进入恢复重放，对分支 b
/// 真实 COMMIT 之后立即 `abort()`（Outcome 未落盘）。父进程重开后验证：
/// 已 fsync 的日志证据（决策 Commit、a=Committed、b=Unknown）完好；分支
/// a/b 的行都已提交（效果已发生）；再次恢复只做幂等重发，真实效果跨进程
/// kill 恰好一次。
#[test]
fn fault_point_5b_true_process_kill_during_recovery_replay() {
    let log_path = temp_db_path("fp5b_log");
    let branch_a = temp_db_path("fp5b_branch_a");
    let branch_b = temp_db_path("fp5b_branch_b");
    let paths = WriterPaths {
        log: log_path.clone(),
        branch_a: branch_a.clone(),
        branch_b: branch_b.clone(),
        tx: "tx-fp5b".to_string(),
    };
    // 子进程：自建部分 commit 现场 → 恢复重放 b → 真实提交 → kill。
    spawn_fault_writer("partial_commit_recover_kill", &paths);

    // 父进程：重开验证进程级 kill 下的持久化证据。
    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-fp5b").expect("verify");
    assert_eq!(diagnostics.decision, GlobalDecision::Commit);
    assert_eq!(diagnostics.state, TransactionState::Committing);
    let record_b = diagnostics
        .participants
        .iter()
        .find(|record| record.name == "resource-b")
        .expect("participant b");
    assert_eq!(
        record_b.state,
        ParticipantState::Unknown,
        "子进程 kill 时 Outcome 未落盘，b 仍是 unknown"
    );
    // 数据库真实终态：子进程 kill 前分支 a 与 b 的 COMMIT 都已落库。
    let count_a = {
        let reader = Connection::open(&branch_a).expect("open branch a reader");
        reader
            .query_row(
                "SELECT COUNT(*) FROM branch_state WHERE row_key = 'tx-fp5b'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count branch a rows")
    };
    let count_b = {
        let reader = Connection::open(&branch_b).expect("open branch b reader");
        reader
            .query_row(
                "SELECT COUNT(*) FROM branch_state WHERE row_key = 'tx-fp5b'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count branch b rows")
    };
    assert_eq!(count_a, 1, "阶段 1 中 a 的提交效果已持久");
    assert_eq!(count_b, 1, "恢复中被 kill 的那次 commit 效果已发生");

    // 父进程恢复：幂等重发（行已存在 → 成功），真实效果不重复。
    let core_a = BranchCore::open(branch_a.clone(), "tx-fp5b");
    let core_b = BranchCore::open(branch_b.clone(), "tx-fp5b");
    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-fp5b").expect("recover after kill");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(
        outcome.log.state,
        TransactionState::Committed,
        "幂等重发确认后收敛终态"
    );
    assert_eq!(counts_of(&counts_a).commit, 0);
    assert_eq!(counts_of(&counts_b).commit, 1);
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 1);
    assert_eq!(
        core_b.borrow().committed_row_count_by_reader(),
        1,
        "跨进程 kill 前后，外部效果恰好一次"
    );
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a);
    remove_db(&branch_b);
}

/// 真·进程 kill（prepare 后）：子进程写入 Begin 与投票后自杀。
///
/// 验证 WAL/FULL 在进程级崩溃下的持久性：投票证据完好；同时如实记录
/// SQLite 分支能力边界——分支事务随子进程死亡被回滚（prepared 态依赖
/// 参与进程存活，与 PostgreSQL 服务端 prepared 事务不同，见 PG 矩阵）。
#[test]
fn true_process_kill_after_prepare_preserves_durable_votes() {
    let log_path = temp_db_path("kill_log");
    let branch_a = temp_db_path("kill_branch_a");
    let branch_b = temp_db_path("kill_branch_b");
    let paths = WriterPaths {
        log: log_path.clone(),
        branch_a: branch_a.clone(),
        branch_b: branch_b.clone(),
        tx: "tx-kill".to_string(),
    };
    spawn_fault_writer("prepare_then_kill", &paths);

    // 重开：Begin + 两张 Yes 投票在进程级 kill 后仍然可读。
    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-kill").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Prepared);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.terminal);
    assert!(!diagnostics.commit_retry_allowed);
    // SQLite 分支能力边界：子进程死亡 → 打开的事务被回滚，行不可见。
    let count_a = {
        let reader = Connection::open(&branch_a).expect("open branch a reader");
        reader
            .query_row(
                "SELECT COUNT(*) FROM branch_state WHERE row_key = 'tx-kill'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count branch a rows")
    };
    let count_b = {
        let reader = Connection::open(&branch_b).expect("open branch b reader");
        reader
            .query_row(
                "SELECT COUNT(*) FROM branch_state WHERE row_key = 'tx-kill'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count branch b rows")
    };
    assert_eq!(count_a, 0);
    assert_eq!(count_b, 0);

    // 恢复：无决策 → ManualAdjudication，零探测。
    let core_a = BranchCore::open(branch_a.clone(), "tx-kill");
    let core_b = BranchCore::open(branch_b.clone(), "tx-kill");
    let fresh_a = BranchFixture::shared(&core_a, "resource-a");
    let counts_a = fresh_a.counts();
    let fresh_b = BranchFixture::shared(&core_b, "resource-b");
    let counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-kill").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&counts_a), CallCounts::default());
    assert_eq!(counts_of(&counts_b), CallCounts::default());

    // 清理：运维回滚（分支无事务可回滚 → 等同 aborted）→ 终态零残留。
    let log = recovered.rollback("tx-kill").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    let outcome = recovered.recover("tx-kill").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    drop(recovered);
    remove_db(&log_path);
    remove_db(&branch_a);
    remove_db(&branch_b);
}

/// 故障点 6（重复恢复）：终态之后重复恢复（每次都重开新句柄）。
///
/// 验证 commit 终态与 rollback 终态两条线：零外部效果、零参与者调用、
/// 零新增日志事件、数据库行数稳定（提交=1 行、回滚=0 行）。
#[test]
fn fault_point_6_repeated_recovery_after_terminal_is_effect_free() {
    let log_path = temp_db_path("fp6_commit_log");
    let core_a = BranchCore::open(temp_db_path("fp6_commit_a"), "tx-fp6c");
    let core_b = BranchCore::open(temp_db_path("fp6_commit_b"), "tx-fp6c");
    let branch_a_path = core_a.borrow().path.clone();
    let branch_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b").into_participant(),
            ],
        );
        coordinator.begin("tx-fp6c").expect("begin");
        coordinator.prepare("tx-fp6c").expect("prepare");
        let log = coordinator.commit("tx-fp6c").expect("commit");
        assert_eq!(log.state, TransactionState::Committed);
    }

    // 三轮重复恢复，每轮都用全新句柄 + 全新参与者（计数从零开始）。
    for round in 0..3 {
        let fresh_a = BranchFixture::shared(&core_a, "resource-a");
        let counts_a = fresh_a.counts();
        let fresh_b = BranchFixture::shared(&core_b, "resource-b");
        let counts_b = fresh_b.counts();
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fresh_a.into_participant(), fresh_b.into_participant()],
        );
        let outcome = coordinator.recover("tx-fp6c").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete, "round {round}");
        assert!(outcome.external_effects.is_empty());
        assert_eq!(counts_of(&counts_a), CallCounts::default());
        assert_eq!(counts_of(&counts_b), CallCounts::default());
    }
    assert_eq!(core_a.borrow().committed_row_count_by_reader(), 1);
    assert_eq!(core_b.borrow().committed_row_count_by_reader(), 1);
    remove_db(&log_path);
    remove_db(&branch_a_path);
    remove_db(&branch_b_path);

    // 回滚终态线：rollback 后重复恢复同样零效果。
    let log_path = temp_db_path("fp6_abort_log");
    let core_a = BranchCore::open(temp_db_path("fp6_abort_a"), "tx-fp6a");
    let core_b = BranchCore::open(temp_db_path("fp6_abort_b"), "tx-fp6a");
    let abort_a_path = core_a.borrow().path.clone();
    let abort_b_path = core_b.borrow().path.clone();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![
                BranchFixture::shared(&core_a, "resource-a").into_participant(),
                BranchFixture::shared(&core_b, "resource-b").into_participant(),
            ],
        );
        coordinator.begin("tx-fp6a").expect("begin");
        coordinator.prepare("tx-fp6a").expect("prepare");
        let log = coordinator.rollback("tx-fp6a").expect("rollback");
        assert_eq!(log.state, TransactionState::Aborted);
    }
    for _ in 0..3 {
        let fresh_a = BranchFixture::shared(&core_a, "resource-a");
        let counts_a = fresh_a.counts();
        let fresh_b = BranchFixture::shared(&core_b, "resource-b");
        let counts_b = fresh_b.counts();
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fresh_a.into_participant(), fresh_b.into_participant()],
        );
        let outcome = coordinator.recover("tx-fp6a").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
        assert_eq!(counts_of(&counts_a), CallCounts::default());
        assert_eq!(counts_of(&counts_b), CallCounts::default());
        assert_eq!(core_a.borrow().committed_row_count_by_reader(), 0);
        assert_eq!(core_b.borrow().committed_row_count_by_reader(), 0);
    }
    remove_db(&log_path);
    remove_db(&abort_a_path);
    remove_db(&abort_b_path);
}
