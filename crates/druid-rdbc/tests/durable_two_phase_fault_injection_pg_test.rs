//! 8.6 故障注入矩阵（PostgreSQL 分支）。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md
//! 「崩溃恢复矩阵必须验证真实终态」：在 prepare 前、prepare 后、决策前、
//! 部分 commit、恢复中和重复恢复六个崩溃窗口注入故障，并用 **PostgreSQL
//! 原生两阶段提交**（`PREPARE TRANSACTION` / `COMMIT PREPARED` /
//! `ROLLBACK PREPARED`）作为真实分支资源，验证：
//! - 服务端 prepared 事务跨协调器崩溃持久存在（`pg_prepared_xacts`）；
//! - 数据库真实终态（业务行恰好提交一次 / 完全不可见）；
//! - 恢复后的清理（无遗留 prepared 事务）；
//! - 外部效果至多一次（重发 `COMMIT PREPARED` 真实报错 → Mixed → 只读
//!   核验 → 批准裁决，绝不产生第二次提交效果）。
//!
//! PostgreSQL 环境口径（诚实处理）：
//! 1. 运行时探测 `docker` CLI 与守护进程、`postgres:16-alpine` 镜像；
//!    任一缺失则以 `PG-MATRIX NOT_RUN` 结束（不算失败），不在没有真实
//!    PG 的情况下伪造证据。
//! 2. 探测通过时**自建一次性 PostgreSQL 16 容器**（随机空闲端口 +
//!    `max_prepared_transactions=32`；官方镜像默认该值为 0，会直接禁用
//!    `PREPARE TRANSACTION`），测试结束（含 panic）强制删除容器。
//! 3. psql 通过 `docker exec` 在容器内执行；psql 的 stdout/stderr 与退出
//!    码就是分支的"网络响应"。docker-exec 通道失败统一映射为
//!    `ParticipantError::Network`（未确认，不得视为未提交）；SQL 层错误
//!    （如 prepared 事务不存在）映射为 `ParticipantError::Refused`。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作；本文件同时是
//! 「XA 资源能力与协调器能力分别声明」的实证——PG 的 prepared 事务等价
//! 于 XA 分支的 prepared 态，而跨资源协调决策全部由 durable coordinator
//! 的 SQLite 协调日志完成，两者职责不互相替代。

use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use druid_rdbc::governance::two_phase::{
    CoordinatorError, DurableTwoPhaseCoordinator, ExternalEffect, GlobalDecision, ParticipantError,
    ParticipantState, PrepareVote, RecoveryAction, SqliteTwoPhaseLogStore, TransactionState,
    TwoPhaseParticipant,
};

/// 生成仅在本测试进程中唯一的临时 SQLite 协调日志路径。
fn temp_db_path(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("druid_rdbc_two_phase_fault_injection_pg");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_nanos();
    dir.join(format!("{tag}_{}_{nanos}.db", std::process::id()))
}

/// 清理 SQLite 协调日志文件（尽力而为）。
fn remove_db(path: &std::path::Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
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

/// 带硬超时地运行 docker 命令并收集输出。
///
/// 高负载（多个 cargo/容器并发）下 Docker Desktop 的 exec/run 可能无限
/// 挂起；这里 spawn 后轮询 `try_wait`，超时即 kill 并返回错误——测试进程
/// 绝不允许无限阻塞（教训：2026-11-07 两次实跑均卡死在无超时的 exec 上）。
fn run_docker_with_timeout(
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut child = Command::new("docker")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("spawn docker {args:?} failed: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                // 子进程已退出，读取剩余管道数据并回收。
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("collect docker output failed: {error}"))?;
                return Ok(output);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("docker {args:?} timed out after {timeout:?}"));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(format!("wait docker failed: {error}")),
        }
    }
}

/// 一次性 PostgreSQL 容器的连接与执行配置。
#[derive(Debug, Clone)]
struct PgConfig {
    container: String,
    user: String,
    db: String,
}

impl PgConfig {
    /// 在容器内执行一段 SQL（psql，ON_ERROR_STOP 打开，单次 30 秒硬超时）。
    ///
    /// 返回 stdout；psql 退出码非 0 时返回带 stderr 的错误。
    fn psql(&self, sql: &str) -> Result<String, String> {
        let output = run_docker_with_timeout(
            &[
                "exec",
                &self.container,
                "psql",
                "-U",
                &self.user,
                "-d",
                &self.db,
                "-v",
                "ON_ERROR_STOP=1",
                "--no-psqlrc",
                "-Atq",
                "-c",
                sql,
            ],
            Duration::from_secs(30),
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if output.status.success() {
            Ok(stdout)
        } else {
            Err(format!(
                "psql exit={:?} stderr={}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    /// 查询 `pg_prepared_xacts` 中指定 gid 的服务端 prepared 事务数。
    fn prepared_xact_count(&self, gid: &str) -> i64 {
        self.psql(&format!(
            "SELECT COUNT(*) FROM pg_prepared_xacts WHERE gid = '{gid}';"
        ))
        .expect("query pg_prepared_xacts")
        .parse()
        .expect("parse prepared xact count")
    }

    /// 按事务前缀统计分支表已提交行数（数据库真实终态）。
    ///
    /// 每个分支写自己的业务行（行键 = `{tx}-{branch}`）：PostgreSQL 的
    /// prepared 事务持有行锁，两个分支写同一行会在 prepared 锁上互斥等待
    /// （实测教训），因此分支业务行必须按分支隔离，统计时按事务前缀汇总。
    fn tx_row_count(&self, tx: &str) -> i64 {
        self.psql(&format!(
            "SELECT COUNT(*) FROM branch_state WHERE row_key LIKE '{tx}-%';"
        ))
        .expect("query branch rows")
        .parse()
        .expect("parse branch row count")
    }
}

/// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器。
///
/// 删除失败会重试并最终把 stderr 打到测试输出——绝不允许静默遗留容器。
struct PgGuard {
    container: String,
}

impl Drop for PgGuard {
    fn drop(&mut self) {
        for attempt in 0..3 {
            let removal =
                run_docker_with_timeout(&["rm", "-f", &self.container], Duration::from_secs(15));
            match removal {
                Ok(output) if output.status.success() => return,
                Ok(output) if attempt == 2 => {
                    eprintln!(
                        "PG-MATRIX WARN: failed to remove container {}: {}",
                        self.container,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Ok(_) => thread::sleep(Duration::from_secs(2)),
                Err(error) if attempt == 2 => {
                    eprintln!("PG-MATRIX WARN: docker rm failed: {error}");
                }
                Err(_) => thread::sleep(Duration::from_secs(2)),
            }
        }
    }
}

/// 运行环境探测 + 一次性容器自建；不可用原因以字符串返回。
///
/// NOT_RUN 判定顺序：docker CLI/守护进程 → 本地镜像 → 容器启动与就绪。
fn probe_or_provision() -> Result<(PgConfig, String), String> {
    // 1. docker CLI 与守护进程。
    let docker_info = run_docker_with_timeout(
        &["info", "--format", "{{.ServerVersion}}"],
        Duration::from_secs(20),
    );
    let docker_ok = match docker_info {
        Ok(output) if output.status.success() => true,
        Ok(_) => {
            return Err("docker daemon not reachable".to_string());
        }
        Err(error) => return Err(format!("docker CLI not found or hung: {error}")),
    };
    let _ = docker_ok;
    // 2. 本地必须已有 postgres:16-alpine 镜像（不做网络 pull，保持诚实）。
    let inspect = run_docker_with_timeout(
        &["image", "inspect", "postgres:16-alpine"],
        Duration::from_secs(20),
    )
    .map_err(|error| format!("docker CLI not found or hung: {error}"))?;
    if !inspect.status.success() {
        return Err("local image postgres:16-alpine not present".to_string());
    }
    // 3. 启动一次性容器（名字带 PID + 毫秒时间戳，绝不与残留容器同名；
    //    全部访问走 docker exec，无需端口映射，无端口竞态）。
    let user = "druid2pc";
    let db = "druid2pc";
    for attempt in 0..3 {
        let container = format!(
            "druid-rdbc-2pc-pg-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_millis()
        );
        let run = run_docker_with_timeout(
            &[
                "run",
                "-d",
                "--name",
                &container,
                "-e",
                &format!("POSTGRES_USER={user}"),
                "-e",
                &format!("POSTGRES_PASSWORD={user}"),
                "-e",
                &format!("POSTGRES_DB={db}"),
                "postgres:16-alpine",
                "postgres",
                "-c",
                "max_prepared_transactions=32",
            ],
            Duration::from_secs(90),
        )
        .map_err(|error| format!("docker run hung or failed: {error}"))?;
        if !run.status.success() {
            eprintln!(
                "PG-MATRIX: docker run attempt {attempt} failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            );
            continue;
        }
        let guard = PgGuard {
            container: container.clone(),
        };
        // 4. 等待 PostgreSQL 真实接受 SQL（initdb 最长约 1 分钟）。
        //
        // 不能只用 pg_isready：initdb 的临时实例也会短暂应答，随后真实服
        // 务器还有一段启动窗口；这里用 `SELECT 1` 连续两次成功（间隔 1 秒）
        // 才视为就绪。
        let config = PgConfig {
            container: container.clone(),
            user: user.to_string(),
            db: db.to_string(),
        };
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut first_ok: Option<Instant> = None;
        let mut ready = false;
        while Instant::now() < deadline {
            if config.psql("SELECT 1;").is_ok() {
                match first_ok {
                    None => first_ok = Some(Instant::now()),
                    Some(at) if at.elapsed() >= Duration::from_secs(1) => {
                        ready = true;
                        break;
                    }
                    Some(_) => {}
                }
            } else {
                first_ok = None;
            }
            thread::sleep(Duration::from_millis(500));
        }
        if !ready {
            continue;
        }
        // 5. 关键前提证据：prepared 事务已启用 + 版本指纹。
        let max_prepared = config
            .psql("SHOW max_prepared_transactions;")
            .map_err(|error| format!("provisioned container but could not read config: {error}"))?;
        if max_prepared.parse::<i64>().unwrap_or(0) <= 0 {
            return Err(format!(
                "provisioned container has max_prepared_transactions={max_prepared}"
            ));
        }
        let version = config
            .psql("SELECT version();")
            .map_err(|error| format!("provisioned container but SELECT failed: {error}"))?;
        // 泄漏守卫交给调用方：持有到测试结束才删容器。
        std::mem::forget(guard);
        return Ok((config, version));
    }
    Err("could not start a throwaway postgres:16-alpine container after 3 attempts".to_string())
}

/// PostgreSQL 分支参与者：原生 PREPARE TRANSACTION 分支 + 故障注入开关。
struct PgBranchParticipant {
    name: String,
    config: PgConfig,
    gid: String,
    row_key: String,
    counts: Rc<Cell<CallCounts>>,
    /// 注入：prepare 响应丢失（SQL 根本未发送）。
    fail_prepare_once: bool,
    /// 注入：commit 请求在到达分支之前丢失（失联，效果未发生）。
    fail_commit_before_effect_once: bool,
    /// 注入：COMMIT PREPARED 已真实执行，但响应丢失（恢复中歧义窗口）。
    fail_commit_after_effect_once: bool,
}

impl TwoPhaseParticipant for PgBranchParticipant {
    fn name(&self) -> &str {
        &self.name
    }

    fn prepare(&mut self) -> Result<PrepareVote, ParticipantError> {
        let mut prepare = self.counts.get().prepare;
        prepare += 1;
        self.counts.set(CallCounts {
            prepare,
            ..self.counts.get()
        });
        if self.fail_prepare_once {
            self.fail_prepare_once = false;
            return Err(ParticipantError::Network("prepare request lost".into()));
        }
        let sql = format!(
            "BEGIN; \
             INSERT INTO branch_state (row_key, payload) VALUES ('{0}', 'branch-work'); \
             PREPARE TRANSACTION '{1}';",
            self.row_key, self.gid
        );
        match self.config.psql(&sql) {
            Ok(_) => Ok(PrepareVote::Yes),
            Err(detail) => Err(ParticipantError::Network(format!(
                "prepare branch failed: {detail}"
            ))),
        }
    }

    fn commit(&mut self) -> Result<(), ParticipantError> {
        let mut commit = self.counts.get().commit;
        commit += 1;
        self.counts.set(CallCounts {
            commit,
            ..self.counts.get()
        });
        if self.fail_commit_before_effect_once {
            self.fail_commit_before_effect_once = false;
            // 请求未到达分支：效果未发生。
            return Err(ParticipantError::Network("commit request lost".into()));
        }
        let sql = format!("COMMIT PREPARED '{}';", self.gid);
        match self.config.psql(&sql) {
            Ok(_) => {}
            // 服务端否认存在该 prepared 事务（从未 prepare 或已提交/回滚）：
            // 与已落盘 commit 决策矛盾，由协调器记为 Mixed。
            Err(detail) => {
                return Err(ParticipantError::Refused(format!(
                    "commit prepared rejected: {detail}"
                )));
            }
        }
        if self.fail_commit_after_effect_once {
            self.fail_commit_after_effect_once = false;
            // 效果已真实发生但响应丢失：协调器只能记 unknown。
            return Err(ParticipantError::Network(
                "commit response lost after effect".into(),
            ));
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), ParticipantError> {
        let mut rollback = self.counts.get().rollback;
        rollback += 1;
        self.counts.set(CallCounts {
            rollback,
            ..self.counts.get()
        });
        let sql = format!("ROLLBACK PREPARED '{}';", self.gid);
        match self.config.psql(&sql) {
            Ok(_) => Ok(()),
            // 分支不存在（从未 prepare）或已被回滚：效果等同 aborted，
            // 参与者上报拒绝，由协调器归为 Aborted。
            Err(detail) => Err(ParticipantError::Refused(format!(
                "rollback prepared rejected: {detail}"
            ))),
        }
    }
}

/// PostgreSQL 分支参与者构造器。
struct PgFixture {
    counts: Rc<Cell<CallCounts>>,
    participant: PgBranchParticipant,
}

impl PgFixture {
    /// 创建名为 `name` 的 PG 分支参与者（gid 与业务行键均为 `{tx}-{name}`，
    /// 保证各分支写各自的行，避免 prepared 事务行锁互斥）。
    fn shared(config: &PgConfig, tx: &str, name: &str) -> Self {
        let counts = Rc::new(Cell::new(CallCounts::default()));
        let participant = PgBranchParticipant {
            name: name.to_string(),
            config: config.clone(),
            gid: format!("{tx}-{name}"),
            row_key: format!("{tx}-{name}"),
            counts: Rc::clone(&counts),
            fail_prepare_once: false,
            fail_commit_before_effect_once: false,
            fail_commit_after_effect_once: false,
        };
        Self {
            counts,
            participant,
        }
    }

    fn fail_prepare(mut self) -> Self {
        self.participant.fail_prepare_once = true;
        self
    }

    fn fail_commit_before_effect(mut self) -> Self {
        self.participant.fail_commit_before_effect_once = true;
        self
    }

    fn fail_commit_after_effect(mut self) -> Self {
        self.participant.fail_commit_after_effect_once = true;
        self
    }

    fn counts(&self) -> Rc<Cell<CallCounts>> {
        Rc::clone(&self.counts)
    }

    fn gid(&self) -> String {
        self.participant.gid.clone()
    }

    fn into_participant(self) -> Box<dyn TwoPhaseParticipant> {
        Box::new(self.participant)
    }
}

/// 读取参与者外部调用计数快照。
fn counts_of(counts: &Rc<Cell<CallCounts>>) -> CallCounts {
    counts.get()
}

/// 在指定 SQLite 协调日志上构建协调器（每个实例 = 一个"协调进程"）。
fn new_coordinator(
    path: &std::path::Path,
    participants: Vec<Box<dyn TwoPhaseParticipant>>,
) -> DurableTwoPhaseCoordinator<SqliteTwoPhaseLogStore> {
    let store = SqliteTwoPhaseLogStore::open(path).expect("open log store");
    DurableTwoPhaseCoordinator::new(store, participants)
}

/// 断言"分支已无遗留 prepared 事务且行数符合终态"（恢复完成后的清理）。
fn assert_pg_clean(config: &PgConfig, gid_a: &str, gid_b: &str, tx: &str, rows: i64) {
    assert_eq!(
        config.prepared_xact_count(gid_a),
        0,
        "gid {gid_a} 必须已从 pg_prepared_xacts 清理"
    );
    assert_eq!(
        config.prepared_xact_count(gid_b),
        0,
        "gid {gid_b} 必须已从 pg_prepared_xacts 清理"
    );
    assert_eq!(
        config.tx_row_count(tx),
        rows,
        "事务 {tx} 的已提交分支行数必须等于 {rows}"
    );
}

/// 六个崩溃窗口的 PostgreSQL 故障注入矩阵（单容器、顺序执行）。
///
/// 默认 `#[ignore]`（与本仓其他 live-DB 测试同一惯例）：自建一次性
/// PostgreSQL 容器属于重基础设施操作，不进入默认 `cargo test`；显式执行：
/// `cargo test -p druid-rdbc --test durable_two_phase_fault_injection_pg_test -- --ignored --nocapture`
///
/// 环境缺失时输出 `PG-MATRIX NOT_RUN` 并直接通过（不伪造 PG 证据）；
/// 探测通过则输出 `PG-MATRIX RUN` 并在真实 PostgreSQL 16 上跑完全部窗口。
#[test]
#[ignore = "live PostgreSQL: self-provisions a throwaway docker container (postgres:16-alpine); run explicitly with -- --ignored"]
fn pg_fault_injection_matrix_runs_all_six_points() {
    let (config, version) = match probe_or_provision() {
        Ok(pair) => pair,
        Err(reason) => {
            // 诚实 NOT_RUN：环境缺失不是失败，但必须显式留下原因。
            eprintln!("PG-MATRIX NOT_RUN: {reason}");
            eprintln!(
                "PG-MATRIX NOT_RUN 原因说明: 本矩阵需要 docker CLI + 守护进程 + \
                 本地 postgres:16-alpine 镜像以自建一次性 PostgreSQL（并启用 \
                 max_prepared_transactions）；缺失时按规格要求只在 SQLite 上执行矩阵。"
            );
            return;
        }
    };
    // 本地守卫：容器存活到测试结束（成功/panic 展开都会 Drop 并删容器）。
    let _guard = PgGuard {
        container: config.container.clone(),
    };
    eprintln!("PG-MATRIX RUN: server={version}");
    eprintln!(
        "PG-MATRIX RUN: container={} prepared-xacts-enabled=yes",
        config.container
    );

    config
        .psql(
            "CREATE TABLE IF NOT EXISTS branch_state (\
                 row_key TEXT PRIMARY KEY, \
                 payload TEXT NOT NULL);",
        )
        .expect("create branch table");

    fault_point_1_before_prepare(&config);
    fault_point_2_after_prepare(&config);
    fault_point_3_before_decision_unknown_vote(&config);
    fault_point_4_partial_commit(&config);
    fault_point_5_during_recovery_ambiguous_resend(&config);
    fault_point_6_repeated_recovery_after_terminal(&config);
}

/// 故障点 1（prepare 前）：begin 后崩溃。
///
/// 预期：`Wait`、零外部效果、零参与者调用；PG 无 prepared 事务、无业务行；
/// 运维回滚后分支报告"无分支"（ROLLBACK PREPARED 拒绝）→ 等同 aborted。
fn fault_point_1_before_prepare(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp1_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp1", "resource-a");

    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp1", "resource-b");

    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp1").expect("begin");
    } // drop：prepare 前崩溃（日志句柄全部关闭后重开）

    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-pg-fp1").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Active);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);

    let fresh_a = PgFixture::shared(config, "tx-pg-fp1", "resource-a");
    let fresh_counts_a = fresh_a.counts();
    let fresh_b = PgFixture::shared(config, "tx-pg-fp1", "resource-b");
    let fresh_counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-pg-fp1").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::Wait);
    assert!(outcome.external_effects.is_empty());
    // 恢复阶段零参与者调用（phase-1 计数器也从未被调用过）。
    assert_eq!(counts_of(&fresh_counts_a), CallCounts::default());
    assert_eq!(counts_of(&fresh_counts_b), CallCounts::default());
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp1", 0);

    // 清理：运维回滚；分支从未 prepare → ROLLBACK PREPARED 被拒 → 等同 aborted。
    let finish_a = PgFixture::shared(config, "tx-pg-fp1", "resource-a");
    let finish_counts_a = finish_a.counts();
    let finish_b = PgFixture::shared(config, "tx-pg-fp1", "resource-b");
    let finish_counts_b = finish_b.counts();
    let mut finisher = new_coordinator(
        &log_path,
        vec![finish_a.into_participant(), finish_b.into_participant()],
    );
    let log = finisher.rollback("tx-pg-fp1").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    let outcome = finisher.recover("tx-pg-fp1").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(
        counts_of(&finish_counts_a),
        CallCounts {
            rollback: 1,
            ..CallCounts::default()
        }
    );
    assert_eq!(
        counts_of(&finish_counts_b),
        CallCounts {
            rollback: 1,
            ..CallCounts::default()
        }
    );
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp1", 0);
    drop(finisher);
    remove_db(&log_path);
}

/// 故障点 2（prepare 后）：双分支已真实 `PREPARE TRANSACTION` 后崩溃。
///
/// PostgreSQL 特有关键证据：服务端 prepared 事务**跨协调器崩溃持久存在**
/// （pg_prepared_xacts 可查、业务行不可见）；恢复零探测；运维回滚决策
/// 通过真实 `ROLLBACK PREPARED` 完成清理。
fn fault_point_2_after_prepare(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp2_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp2", "resource-a");

    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp2", "resource-b");

    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp2").expect("begin");
        coordinator.prepare("tx-pg-fp2").expect("prepare");
    } // drop：prepare 后、决策前崩溃

    // 服务端证据：两个 prepared 事务在协调器崩溃后仍然存在。
    assert_eq!(config.prepared_xact_count(&gid_a), 1);
    assert_eq!(config.prepared_xact_count(&gid_b), 1);
    assert_eq!(config.tx_row_count("tx-pg-fp2"), 0, "行未提交不可见");

    let reopened = new_coordinator(&log_path, vec![]);
    let diagnostics = reopened.verify("tx-pg-fp2").expect("verify");
    assert_eq!(diagnostics.state, TransactionState::Prepared);
    assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
    assert!(!diagnostics.commit_retry_allowed);

    let fresh_a = PgFixture::shared(config, "tx-pg-fp2", "resource-a");
    let fresh_counts_a = fresh_a.counts();
    let fresh_b = PgFixture::shared(config, "tx-pg-fp2", "resource-b");
    let fresh_counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-pg-fp2").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
    assert!(outcome.external_effects.is_empty());
    // 恢复阶段零参与者调用（零探测）。
    assert_eq!(counts_of(&fresh_counts_a), CallCounts::default());
    assert_eq!(counts_of(&fresh_counts_b), CallCounts::default());
    // 零探测：prepared 事务原样保留。
    assert_eq!(config.prepared_xact_count(&gid_a), 1);
    assert_eq!(config.prepared_xact_count(&gid_b), 1);

    // 清理：运维回滚 → 真实 ROLLBACK PREPARED → 服务端 prepared 事务消失。
    let finish_a = PgFixture::shared(config, "tx-pg-fp2", "resource-a");
    let finish_counts_a = finish_a.counts();
    let finish_b = PgFixture::shared(config, "tx-pg-fp2", "resource-b");
    let finish_counts_b = finish_b.counts();
    let mut finisher = new_coordinator(
        &log_path,
        vec![finish_a.into_participant(), finish_b.into_participant()],
    );
    let log = finisher.rollback("tx-pg-fp2").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    let outcome = finisher.recover("tx-pg-fp2").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert_eq!(counts_of(&finish_counts_a).rollback, 1);
    assert_eq!(counts_of(&finish_counts_b).rollback, 1);
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp2", 0);
    drop(finisher);
    remove_db(&log_path);
}

/// 故障点 3（决策前、投票部分未知）：a 已 prepare、b 失联时崩溃。
///
/// 预期：`Wait` 零探测；PG 中只有 a 的 prepared 事务；unknown 允许重询；
/// 运维回滚决策后 a 真实回滚、b 无分支等同 aborted。
fn fault_point_3_before_decision_unknown_vote(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp3_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp3", "resource-a");
    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp3", "resource-b").fail_prepare();
    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp3").expect("begin");
        let log = coordinator.prepare("tx-pg-fp3").expect("prepare");
        assert_eq!(
            log.participants
                .iter()
                .map(|record| record.state)
                .collect::<Vec<_>>(),
            vec![ParticipantState::Prepared, ParticipantState::Unknown]
        );
    } // drop：决策前崩溃

    assert_eq!(
        config.prepared_xact_count(&gid_a),
        1,
        "a 的分支已 prepare 且服务端持久"
    );
    assert_eq!(
        config.prepared_xact_count(&gid_b),
        0,
        "b 的请求未发出，服务端不应存在"
    );

    let fresh_a = PgFixture::shared(config, "tx-pg-fp3", "resource-a");
    let fresh_counts_a = fresh_a.counts();
    let fresh_b = PgFixture::shared(config, "tx-pg-fp3", "resource-b");
    let fresh_counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-pg-fp3").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::Wait);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&fresh_counts_a), CallCounts::default());
    assert_eq!(counts_of(&fresh_counts_b), CallCounts::default());

    // unknown ≠ 未提交：允许重询。b 真实 prepare，服务端出现 gid_b。
    let retry_a = PgFixture::shared(config, "tx-pg-fp3", "resource-a");
    let retry_counts_a = retry_a.counts();
    let retry_b = PgFixture::shared(config, "tx-pg-fp3", "resource-b");
    let retry_counts_b = retry_b.counts();
    let mut retrier = new_coordinator(
        &log_path,
        vec![retry_a.into_participant(), retry_b.into_participant()],
    );
    let log = retrier.prepare("tx-pg-fp3").expect("prepare retry");
    assert_eq!(log.state, TransactionState::Prepared);
    // a 已收敛（Prepared）不再被打扰；只有 b 被重询一次。
    assert_eq!(counts_of(&retry_counts_a), CallCounts::default());
    assert_eq!(counts_of(&retry_counts_b).prepare, 1);
    assert_eq!(config.prepared_xact_count(&gid_b), 1);

    // 清理：运维回滚 → 两个分支真实 ROLLBACK PREPARED。
    let fresh_a = PgFixture::shared(config, "tx-pg-fp3", "resource-a");
    let fresh_b = PgFixture::shared(config, "tx-pg-fp3", "resource-b");
    let mut finisher = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let log = finisher.rollback("tx-pg-fp3").expect("operator rollback");
    assert_eq!(log.state, TransactionState::Aborted);
    let outcome = finisher.recover("tx-pg-fp3").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp3", 0);
    drop(finisher);
    remove_db(&log_path);
}

/// 故障点 4（部分 commit）：a 已 `COMMIT PREPARED`、b 失联后崩溃再恢复。
///
/// 预期：恢复只重放 unknown 的 b；a 的 commit 永不重发；两分支行恰好各
/// 1 行；服务端无遗留 prepared 事务；重复恢复零效果。
fn fault_point_4_partial_commit(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp4_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp4", "resource-a");

    let gid_a = fixture_a.gid();
    let fixture_b =
        PgFixture::shared(config, "tx-pg-fp4", "resource-b").fail_commit_before_effect();

    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp4").expect("begin");
        coordinator.prepare("tx-pg-fp4").expect("prepare");
        let log = coordinator.commit("tx-pg-fp4").expect("commit");
        assert_eq!(log.state, TransactionState::Committing);
    } // drop：部分 commit 后崩溃

    // 数据库真实终态：a 已提交（行可见、gid 消失）；b 仍在服务端 prepared。
    assert_eq!(config.tx_row_count("tx-pg-fp4"), 1);
    assert_eq!(config.prepared_xact_count(&gid_a), 0);
    assert_eq!(config.prepared_xact_count(&gid_b), 1);

    let fresh_a = PgFixture::shared(config, "tx-pg-fp4", "resource-a");
    let fresh_counts_a = fresh_a.counts();
    let fresh_b = PgFixture::shared(config, "tx-pg-fp4", "resource-b");
    let fresh_counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    let outcome = recovered.recover("tx-pg-fp4").expect("recover pass 1");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(
        outcome.external_effects,
        vec![ExternalEffect::Commit("resource-b".to_string())]
    );
    assert_eq!(
        counts_of(&fresh_counts_a).commit,
        0,
        "a 已提交分支不得重发 commit"
    );
    assert_eq!(
        counts_of(&fresh_counts_b).commit,
        1,
        "只有 unknown 的 b 被重放一次"
    );
    assert_eq!(
        outcome.log.state,
        TransactionState::Committed,
        "b 补提交后收敛终态"
    );

    for _ in 0..2 {
        let outcome = recovered.recover("tx-pg-fp4").expect("recover repeat");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
    }
    assert_eq!(counts_of(&fresh_counts_b).commit, 1, "b 的效果恰好一次");
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp4", 2);
    drop(recovered);
    remove_db(&log_path);
}

/// 故障点 5（恢复中歧义）：`COMMIT PREPARED` 已真实执行但响应丢失。
///
/// 这是分布式 2PC 的经典歧义窗口：效果已发生而协调器只记 unknown。恢复
/// 重发 `COMMIT PREPARED` 被 PG 真实拒绝（prepared 事务已不存在）→ 协调
/// 器记 Mixed → 拒绝再次 commit 探测 → 只读核验（行已提交、gid 已消失）
/// → 批准裁决收敛终态。全程业务行恰好提交一次。
fn fault_point_5_during_recovery_ambiguous_resend(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp5_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp5", "resource-a");
    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp5", "resource-b").fail_commit_after_effect();
    let counts_b = fixture_b.counts();
    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp5").expect("begin");
        coordinator.prepare("tx-pg-fp5").expect("prepare");
        let log = coordinator.commit("tx-pg-fp5").expect("commit");
        // b 的 COMMIT PREPARED 已真实执行，但协调器只能记 unknown。
        assert_eq!(log.state, TransactionState::Committing);
    } // drop：崩溃

    // 歧义现场：日志说 b=unknown，数据库说 b 的行已提交、gid 已消失。
    assert_eq!(config.tx_row_count("tx-pg-fp5"), 2);
    assert_eq!(config.prepared_xact_count(&gid_b), 0);

    let fresh_a = PgFixture::shared(config, "tx-pg-fp5", "resource-a");
    let fresh_counts_a = fresh_a.counts();
    let fresh_b = PgFixture::shared(config, "tx-pg-fp5", "resource-b");
    let fresh_counts_b = fresh_b.counts();
    let mut recovered = new_coordinator(
        &log_path,
        vec![fresh_a.into_participant(), fresh_b.into_participant()],
    );
    // 重发 COMMIT PREPARED 被 PG 真实拒绝 → Mixed（不得视为未提交）。
    let outcome = recovered.recover("tx-pg-fp5").expect("recover");
    assert_eq!(outcome.action, RecoveryAction::ReplayCommit);
    assert_eq!(outcome.log.state, TransactionState::Mixed);
    let record_b = outcome
        .log
        .participants
        .iter()
        .find(|record| record.name == "resource-b")
        .expect("participant b");
    assert_eq!(record_b.state, ParticipantState::Mixed);
    // 崩溃前 b 的 commit 调用 1 次（效果已发生）+ 恢复重发 1 次 = 共 2 次调用、
    // 恰好 1 次真实效果；a 未被重发。
    assert_eq!(counts_of(&counts_b).commit, 1);
    assert_eq!(counts_of(&fresh_counts_b).commit, 1);
    assert_eq!(counts_of(&fresh_counts_a).commit, 0);

    // Mixed 禁止再次 commit/rollback 探测。
    let probe = recovered.commit("tx-pg-fp5");
    assert!(
        matches!(probe, Err(CoordinatorError::MixedCommitForbidden(_))),
        "Mixed 状态必须拒绝再次 commit"
    );

    // 只读核验 + 批准裁决：行已提交 → 裁决 Committed → 收敛终态。
    let diagnostics = recovered.verify("tx-pg-fp5").expect("verify");
    assert!(diagnostics
        .pending_participants
        .contains(&"resource-b".to_string()));
    assert!(!diagnostics.commit_retry_allowed);
    assert!(!diagnostics.verification_steps.is_empty());
    let log = recovered
        .adjudicate("tx-pg-fp5", &[("resource-b", ParticipantState::Committed)])
        .expect("adjudicate");
    assert_eq!(log.state, TransactionState::Committed);
    let outcome = recovered.recover("tx-pg-fp5").expect("recover final");
    assert_eq!(outcome.action, RecoveryAction::Complete);
    assert!(outcome.external_effects.is_empty());
    assert_eq!(counts_of(&fresh_counts_a).commit, 0);
    assert_eq!(counts_of(&fresh_counts_b).commit, 1);
    assert_eq!(
        config.tx_row_count("tx-pg-fp5"),
        2,
        "每分支外部效果恰好一次"
    );
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp5", 2);
    drop(recovered);
    remove_db(&log_path);
}

/// 故障点 6（重复恢复）：终态之后重复恢复（每次都重开新句柄）。
///
/// 验证 commit 与 rollback 两条终态线：零外部效果、零调用、PG 行数与
/// prepared 事务计数稳定。
fn fault_point_6_repeated_recovery_after_terminal(config: &PgConfig) {
    let log_path = temp_db_path("pg_fp6_commit_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp6c", "resource-a");

    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp6c", "resource-b");

    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp6c").expect("begin");
        coordinator.prepare("tx-pg-fp6c").expect("prepare");
        let log = coordinator.commit("tx-pg-fp6c").expect("commit");
        assert_eq!(log.state, TransactionState::Committed);
    }
    for round in 0..3 {
        let fresh_a = PgFixture::shared(config, "tx-pg-fp6c", "resource-a");
        let round_counts_a = fresh_a.counts();
        let fresh_b = PgFixture::shared(config, "tx-pg-fp6c", "resource-b");
        let round_counts_b = fresh_b.counts();
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fresh_a.into_participant(), fresh_b.into_participant()],
        );
        let outcome = coordinator.recover("tx-pg-fp6c").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete, "round {round}");
        assert!(outcome.external_effects.is_empty());
        // 已提交分支不得重发：每轮恢复零参与者调用。
        assert_eq!(counts_of(&round_counts_a), CallCounts::default());
        assert_eq!(counts_of(&round_counts_b), CallCounts::default());
    }
    assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp6c", 2);
    remove_db(&log_path);

    // 回滚终态线。
    let log_path = temp_db_path("pg_fp6_abort_log");
    let fixture_a = PgFixture::shared(config, "tx-pg-fp6a", "resource-a");
    let gid_a = fixture_a.gid();
    let fixture_b = PgFixture::shared(config, "tx-pg-fp6a", "resource-b");
    let gid_b = fixture_b.gid();
    {
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fixture_a.into_participant(), fixture_b.into_participant()],
        );
        coordinator.begin("tx-pg-fp6a").expect("begin");
        coordinator.prepare("tx-pg-fp6a").expect("prepare");
        let log = coordinator.rollback("tx-pg-fp6a").expect("rollback");
        assert_eq!(log.state, TransactionState::Aborted);
    }
    for _ in 0..3 {
        let fresh_a = PgFixture::shared(config, "tx-pg-fp6a", "resource-a");
        let fresh_b = PgFixture::shared(config, "tx-pg-fp6a", "resource-b");
        let mut coordinator = new_coordinator(
            &log_path,
            vec![fresh_a.into_participant(), fresh_b.into_participant()],
        );
        let outcome = coordinator.recover("tx-pg-fp6a").expect("recover");
        assert_eq!(outcome.action, RecoveryAction::Complete);
        assert!(outcome.external_effects.is_empty());
        assert_pg_clean(config, &gid_a, &gid_b, "tx-pg-fp6a", 0);
    }
    remove_db(&log_path);
}
