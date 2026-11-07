#![cfg(feature = "sqlx")]
//! 9.7 断连 / 重启 / 超时 / 致命异常 / 资源清理故障矩阵（SQLx 三库）。
//!
//! 对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.7
//! 「执行断连、数据库重启、超时、致命异常和资源清理矩阵；验证恢复证据与
//! 实际错误分类一致」。
//!
//! 矩阵口径（每库 × 每故障类，恢复证据与实际错误分类逐项一致）：
//! - `disconnect_inflight`：建连后在执行中的慢查询上 `docker stop` 容器，
//!   在飞查询必须返回错误，且其错误分类为连接类 SQLState（以真实返回为
//!   准如实记录，不按想象写期望）；
//! - `disconnect_subsequent_connect`：容器停止窗口内的新建连接必须失败
//!   且为连接类；
//! - `restart_persistence`：`docker restart` 后新建连接真实可用，且重启前
//!   服务端写入的种子行持久可读（恢复证据）；
//! - `timeout_query`：语句超时（PG `statement_timeout` + `pg_sleep`、
//!   MySQL `max_execution_time` + `SLEEP()`）在限期墙钟内返回超时类错误，
//!   并实测同连接是否仍可用（不假设）；
//! - `fatal_syntax` / `fatal_constraint`：注入语法错 / 唯一键冲突，断言
//!   精确错误分类并实测连接可继续用还是需重建；
//! - `cleanup_sessions`：故障前后打开/关闭物理连接，容器侧会话计数
//!   （PG `pg_stat_activity` / MySQL `information_schema.processlist`，
//!   排除探针自身会话）必须归零或归因明确。
//!
//! SQLite 对照行：句柄关闭重开（其"断连/重启"语义）+ 语法错/约束错分类；
//! 网络类故障如实标 `N/A`（嵌入式引擎无网络会话/服务进程语义），不伪造。
//!
//! 环境口径（与 8.6/9.3 同一纪律）：
//! 1. 运行时探测 `docker` CLI 与守护进程、本地镜像（缺失时尝试一次 pull）；
//!    任一缺失则以 `FAULT-MATRIX NOT_RUN` 结束（不算失败），不伪造证据。
//! 2. 探测通过时自建一次性容器（随机空闲端口 + PID/毫秒命名），任何退出
//!    路径（含 panic）强制 `docker rm -f`；docker 命令全部带硬超时。
//! 3. NOT_RUN 运行不写任何产物文件；只有真实运行才写 TSV + env JSON 到
//!    `docs/verification/migration-completion-20261102/driver-matrix/fault-matrix/`。
//! 4. 外部实例模式（`DRUID_SQLX_MATRIX_*_URL`）无法注入 stop/restart 故障
//!    （会破坏共享实例），显式 NOT_RUN 并说明原因。
//!
//! profile 晋升纪律：本文件只登记实测事实；单平台/单产品通过不外推。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 的对应证据由真实 JDBC 驱动产生；
//! 本文件是 Rust 侧 SQLx 通道的 per-database 故障证据采集器。

use std::fmt::Write as _;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::{GeneratedKeys, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::sqlx::SqlxConnectionFactory;

/// 故障矩阵产物目录（相对仓库根，9.3 driver-matrix 的兄弟目录）。
const ARTIFACT_DIR: &str =
    "docs/verification/migration-completion-20261102/driver-matrix/fault-matrix";

/// 一次性容器专用测试账号（本地测试值，非真实凭据）。
const MATRIX_USER: &str = "druid_fault";
/// 一次性容器专用测试口令。
const MATRIX_PASSWORD: &str = "druid_fault_pw";
/// 一次性容器专用数据库名。
const MATRIX_DATABASE: &str = "druid_fault";
/// 重启持久性种子行的 payload 值。
const SEED_PAYLOAD: &str = "survives-restart";

/// 在飞慢查询的时长（远大于全部超时与容器操作预算，保证必然被故障打断）。
const SLOW_QUERY_SECONDS: u64 = 30;
/// 服务器语句超时（毫秒）：远小于在飞查询时长、留足墙钟判定余量。
const SERVER_TIMEOUT_MILLIS: u64 = 1500;

// ─── 结果行与报告 ─────────────────────────────────────────────────────

/// 一条故障矩阵结果行。
#[derive(Debug, Clone)]
struct FaultRow {
    /// 故障类（disconnect / restart / timeout / fatal_exception / resource_cleanup）。
    fault_class: &'static str,
    /// 探针名（库内具体场景）。
    probe: &'static str,
    /// `PASS` / `FAIL` / `N/A`（不适用，附说明，不伪造）。
    status: &'static str,
    /// 实际观测到的错误分类（SQLState / 变体名；无错误时为 `-`）。
    observed_error_classification: String,
    /// 恢复证据（可复核的具体事实，非声明）。
    recovery_evidence: String,
    /// 补充证据明细（真实错误文本、观测值、N/A 原因）。
    detail: String,
}

/// 单库故障矩阵汇总。
struct FaultReport {
    /// profile id（sqlite / mysql / postgresql）。
    profile_id: &'static str,
    /// 数据库产品与真实服务器版本（运行时取证）。
    product: String,
    /// feature/provider 标识。
    feature: &'static str,
    /// 运行平台（os/arch）。
    platform: String,
    /// 真实连接 URL（脱敏口令）。
    redacted_url: String,
    /// 环境附加信息（容器 id/镜像/宿主端口/docker 版本等）。
    environment: Vec<(String, String)>,
    /// 全部结果行。
    rows: Vec<FaultRow>,
}

/// 打印单行结果（控制台可复核）。
fn print_row(profile_id: &str, row: &FaultRow) {
    println!(
        "FAULT-MATRIX ROW profile={} class={} probe={} status={} observed={} evidence={} detail={}",
        profile_id,
        row.fault_class,
        row.probe,
        row.status,
        row.observed_error_classification,
        row.recovery_evidence.replace(['\t', '\n', '\r'], " "),
        row.detail.replace(['\t', '\n', '\r'], " "),
    );
}

/// 打印 NOT_RUN 结论（环境缺失显式留因，不写产物）。
fn print_not_run(profile_id: &str, reason: &str) {
    println!("FAULT-MATRIX NOT_RUN profile={profile_id} reason={reason}");
}

// ─── 错误分类（以真实返回为准，分类集合来自实测与供应商文档） ─────────

/// 截断错误文本（TSV/控制台明细保持可读）。
fn truncate_evidence(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// 错误证据文本（真实错误全文，截断）。
fn error_evidence(error: &RdbcError) -> String {
    let text = match error {
        RdbcError::SqlException(exception) => format!(
            "SqlException state={:?} message={exception}",
            exception.sql_state()
        ),
        other => format!("{other}"),
    };
    truncate_evidence(&text, 400)
}

/// 实际观测到的错误分类字符串（SQLState 或稳定变体名）。
fn observed_classification(error: &RdbcError) -> String {
    match error.sql_exception() {
        Some(exception) => match exception.sql_state() {
            Some(state) => format!("SqlException(state={state})"),
            None => "SqlException(state=None)".to_owned(),
        },
        None => error.class_name().to_owned(),
    }
}

/// 是否连接类错误（SQLState 08 系列，或 PG 后端终止类 57Pxx/连接上限 53300）。
///
/// 断连/重启窗口内真实可能的返回：客户端 IO 失败（适配器映射 08006）、
/// PG 服务端主动终止（57P01 admin shutdown 等）、连接拒绝（08001/08003）。
/// 这是**类别**断言；精确观测值记录在明细里，不按想象写精确期望。
fn is_connection_class(error: &RdbcError) -> bool {
    match error.sql_exception() {
        Some(exception) => match exception.sql_state() {
            Some(state) => {
                state.starts_with("08")
                    || matches!(state, "57P01" | "57P02" | "57P03" | "57P05" | "53300")
            }
            None => false,
        },
        None => false,
    }
}

/// 是否超时类错误（PG 57014 statement timeout / 55P03 lock timeout；
/// MySQL HY000 且消息含服务器超时/中断关键词；JDBC HY008）。
fn is_timeout_class(error: &RdbcError) -> bool {
    match error.sql_exception() {
        Some(exception) => match exception.sql_state() {
            Some("57014") | Some("55P03") | Some("HY008") => true,
            Some("HY000") => exception
                .message()
                .map(str::to_lowercase)
                .is_some_and(|message| {
                    message.contains("maximum statement execution time")
                        || message.contains("lock wait timeout")
                        || message.contains("query execution was interrupted")
                        || message.contains("timeout")
                }),
            _ => false,
        },
        None => false,
    }
}

/// 是否语法错误类（PG 42601；MySQL 42000；SQLite 按消息判定）。
///
/// SQLite 实测口径：sqlx 上报的 `code()` 是 **SQLite 结果码**（语法错=1、
/// 唯一键冲突=1555 等），不是 SQLState；数值型代码一律退回消息文本判定，
/// 适配器未做 SQLite→SQLState 映射（见 README 缺陷登记）。
fn is_syntax_class(error: &RdbcError) -> bool {
    let Some(exception) = error.sql_exception() else {
        return false;
    };
    if matches!(exception.sql_state(), Some("42601") | Some("42000")) {
        return true;
    }
    if !is_sqlite_result_code(exception.sql_state()) {
        return false;
    }
    exception
        .message()
        .map(str::to_lowercase)
        .is_some_and(|message| message.contains("syntax error"))
}

/// 是否约束冲突类（PG 23505；MySQL 23000；SQLite 按消息判定）。
fn is_constraint_class(error: &RdbcError) -> bool {
    let Some(exception) = error.sql_exception() else {
        return false;
    };
    if matches!(exception.sql_state(), Some("23505") | Some("23000")) {
        return true;
    }
    if !is_sqlite_result_code(exception.sql_state()) {
        return false;
    }
    exception
        .message()
        .map(str::to_lowercase)
        .is_some_and(|message| message.contains("unique constraint failed"))
}

/// 是否纯数值代码（SQLite 结果码形状；SQLState 是字母开头的 5 字符类码）。
fn is_sqlite_result_code(sql_state: Option<&str>) -> bool {
    sql_state.is_none_or(|state| state.chars().all(|c| c.is_ascii_digit()))
}

// ─── 连接与 SQL 辅助 ──────────────────────────────────────────────────

/// 通过仓库 SQLx 工厂打开物理连接（覆盖 factory → adapter 全链路）。
async fn open_connection(url: &str) -> Result<Box<dyn Connection>, RdbcError> {
    let factory = SqlxConnectionFactory::new(url);
    factory.create().await
}

/// 执行一条无结果 SQL（DDL / SET）。
async fn exec_ddl(connection: &mut dyn Connection, sql: &str) -> Result<(), RdbcError> {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await?;
    let outcome = statement.execute_update(sql, GeneratedKeys::None).await;
    let _ = statement.close().await;
    outcome.map(|_| ())
}

/// 取单行单列标量字符串。
async fn fetch_scalar_string(
    connection: &mut dyn Connection,
    sql: &str,
) -> Result<String, RdbcError> {
    let rows = connection.fetch(sql, Vec::new()).await?;
    match rows.first() {
        Some(row) => match row.values.first() {
            Some(Value::String(text)) => Ok(text.clone()),
            Some(Value::Int(value)) => Ok(value.to_string()),
            Some(other) => Ok(format!("{other:?}")),
            None => Err(RdbcError::Other("scalar row has no column".to_owned())),
        },
        None => Err(RdbcError::Other("scalar query returned no row".to_owned())),
    }
}

/// 心跳探针：断言连接当前可执行 `SELECT 1` 并返回 1。
async fn assert_usable(connection: &mut dyn Connection) -> Result<(), RdbcError> {
    let value = fetch_scalar_string(connection, "SELECT 1").await?;
    if value == "1" {
        Ok(())
    } else {
        Err(RdbcError::Other(format!("SELECT 1 returned {value}")))
    }
}

/// 尽力关闭连接（故障后连接可能已死，关闭错误不影响矩阵）。
async fn close_quietly(mut connection: Box<dyn Connection>) {
    let _ = connection.close().await;
}

/// 尽力执行 DDL（失败只打日志，由后续探针暴露）。
async fn prepare_quietly(connection: &mut dyn Connection, sql: &str) {
    if let Err(error) = exec_ddl(connection, sql).await {
        eprintln!("FAULT-MATRIX WARN: prepare `{sql}` failed: {error}");
    }
}

// ─── Docker 基础设施（与 8.6/9.3 同一口径） ────────────────────────────

/// 带硬超时地运行 docker 命令并收集输出（教训：无超时的 docker exec/run
/// 在高负载下会无限挂起；测试进程绝不允许无限阻塞）。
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
            Err(error) => {
                return Err(format!("wait docker failed: {error}"));
            }
        }
    }
}

/// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器。
struct ContainerGuard {
    /// 容器名。
    container: String,
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        for attempt in 0..3 {
            let removal =
                run_docker_with_timeout(&["rm", "-f", &self.container], Duration::from_secs(15));
            match removal {
                Ok(output) if output.status.success() => return,
                Ok(output) if attempt == 2 => {
                    eprintln!(
                        "FAULT-MATRIX WARN: failed to remove container {}: {}",
                        self.container,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Ok(_) | Err(_) => thread::sleep(Duration::from_secs(2)),
            }
        }
    }
}

/// 挑选一个当前空闲的本地 TCP 端口。
fn pick_free_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    drop(listener);
    Some(port)
}

/// 就绪判定参数（不同库 init 时长差异较大）。
struct Readiness {
    /// 总截止时间。
    deadline: Duration,
    /// 首次成功连接后要求保持稳定的最小时长（MySQL 首启会自动重启一次）。
    settle: Duration,
}

impl Readiness {
    /// PostgreSQL 就绪参数。
    fn postgresql() -> Self {
        Self {
            deadline: Duration::from_secs(120),
            settle: Duration::from_secs(1),
        }
    }

    /// MySQL 就绪参数（首启 initdb + 一次自动重启）。
    fn mysql() -> Self {
        Self {
            deadline: Duration::from_secs(180),
            settle: Duration::from_secs(3),
        }
    }
}

/// 一个已就绪的一次性数据库容器（guard 必须由调用方持有到矩阵结束）。
struct ProvisionedContainer {
    /// 容器守卫（Drop 时强制删除；从不读取，只保留 Drop 副作用）。
    #[allow(dead_code)]
    guard: ContainerGuard,
    /// 后端标识（postgresql / mysql）。
    backend: &'static str,
    /// 宿主侧可连接 URL（凭据为测试本地值）。
    url: String,
    /// 宿主映射端口。
    host_port: u16,
    /// 容器名。
    container: String,
    /// 容器 id（截断）。
    container_id: String,
    /// Docker 守护进程版本。
    docker_version: String,
}

impl ProvisionedContainer {
    /// 在容器内执行一段 SQL（psql / mysql 客户端，单次 30 秒硬超时）。
    ///
    /// 返回 stdout；客户端退出码非 0 时返回带 stderr 的错误。
    fn exec_sql(&self, sql: &str) -> Result<String, String> {
        // mysql CLI 的口令参数（独立绑定，保证借用存活到命令执行）。
        let password_arg = format!("-p{MATRIX_PASSWORD}");
        let mut args: Vec<&str> = vec!["exec", &self.container];
        match self.backend {
            "postgresql" => {
                args.extend([
                    "psql",
                    "-U",
                    MATRIX_USER,
                    "-d",
                    MATRIX_DATABASE,
                    "-v",
                    "ON_ERROR_STOP=1",
                    "--no-psqlrc",
                    "-Atq",
                    "-c",
                    sql,
                ]);
            }
            _ => {
                args.extend([
                    "mysql",
                    "-u",
                    MATRIX_USER,
                    &password_arg,
                    "-D",
                    MATRIX_DATABASE,
                    "--batch",
                    "--skip-column-names",
                    "-e",
                    sql,
                ]);
            }
        }
        let output = run_docker_with_timeout(&args, Duration::from_secs(30))?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.status.success() {
            Ok(stdout)
        } else {
            Err(format!(
                "server-side sql exit={:?} stderr={}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    /// 读取真实服务器版本指纹（运行时取证，不是目录声明）。
    fn server_version(&self) -> Result<String, String> {
        let sql = match self.backend {
            "postgresql" => "SELECT version();",
            _ => "SELECT VERSION();",
        };
        self.exec_sql(sql)
    }

    /// 容器侧会话计数（排除探针自身会话；只统计本测试账号的客户端会话）。
    fn session_count(&self) -> Result<u64, String> {
        let sql = match self.backend {
            // PG：只统计 client backend（实测 PG 16 的 logical replication
            // launcher 等后台 worker 会继承 bootstrap 用户名，归因排除），
            // 并排除执行本查询的 psql 会话自身。
            "postgresql" => format!(
                "SELECT COUNT(*) FROM pg_stat_activity \
                 WHERE usename = '{MATRIX_USER}' AND backend_type = 'client backend' \
                 AND pid <> pg_backend_pid();"
            ),
            // MySQL：非特权账号只可见自己的会话；仍显式过滤账号与自身。
            _ => format!(
                "SELECT COUNT(*) FROM information_schema.processlist \
                 WHERE user = '{MATRIX_USER}' AND id <> CONNECTION_ID();"
            ),
        };
        let stdout = self.exec_sql(&sql)?;
        stdout
            .trim()
            .parse::<u64>()
            .map_err(|error| format!("session count `{stdout}` not numeric: {error}"))
    }

    /// 列出本测试账号在容器侧的残余会话（pid/状态/语句片段），用于
    /// 清理失败时的归因诊断。
    fn session_owners(&self) -> Result<String, String> {
        let sql = match self.backend {
            "postgresql" => format!(
                "SELECT pid || ':' || state || ':' || left(query, 50) \
                 FROM pg_stat_activity \
                 WHERE usename = '{MATRIX_USER}' AND backend_type = 'client backend' \
                 AND pid <> pg_backend_pid();"
            ),
            _ => format!(
                "SELECT CONCAT(id, ':', command, ':', LEFT(state, 20)) \
                 FROM information_schema.processlist \
                 WHERE user = '{MATRIX_USER}' AND id <> CONNECTION_ID();"
            ),
        };
        self.exec_sql(&sql)
            .map(|stdout| truncate_evidence(&stdout, 300))
    }

    /// 轮询会话计数直到达到目标值或超时；返回最后一次观测值。
    fn poll_session_count(&self, target: u64, timeout: Duration) -> u64 {
        let deadline = Instant::now() + timeout;
        let mut last = u64::MAX;
        while Instant::now() < deadline {
            match self.session_count() {
                Ok(count) => {
                    last = count;
                    if count == target {
                        return count;
                    }
                }
                Err(error) => eprintln!("FAULT-MATRIX WARN: session count probe failed: {error}"),
            }
            thread::sleep(Duration::from_millis(300));
        }
        last
    }

    /// 产物用的环境键值（不含明文口令）。
    fn environment(&self, image: &str) -> Vec<(String, String)> {
        vec![
            ("source".to_owned(), "docker".to_owned()),
            (
                "docker_server_version".to_owned(),
                self.docker_version.clone(),
            ),
            ("image".to_owned(), image.to_owned()),
            ("container".to_owned(), self.container.clone()),
            ("container_id".to_owned(), self.container_id.clone()),
            ("host_port".to_owned(), self.host_port.to_string()),
        ]
    }
}

/// 通过仓库 SQLx 工厂真实连接判定数据库就绪。
///
/// 要求两次成功连接间隔至少 `settle`，避开 MySQL init 期间短暂应答窗口。
async fn wait_for_database(url: &str, readiness: &Readiness) -> Result<(), String> {
    let start = Instant::now();
    let deadline = start + readiness.deadline;
    let mut first_ok: Option<Instant> = None;
    while Instant::now() < deadline {
        match open_connection(url).await {
            Ok(connection) => {
                drop(connection);
                match first_ok {
                    None => first_ok = Some(Instant::now()),
                    Some(at) if at.elapsed() >= readiness.settle => return Ok(()),
                    Some(_) => {}
                }
            }
            Err(_) => first_ok = None,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(format!(
        "database not ready within {:?}",
        readiness.deadline
    ))
}

/// 环境探测 + 一次性容器自建。
///
/// NOT_RUN 判定顺序：docker CLI/守护进程 → 本地镜像（缺失时尝试一次
/// `docker pull`，网络不可达则放弃）→ 容器启动与就绪。
/// 返回 `Err(reason)` 时调用方必须打印 NOT_RUN 并直接通过，不得伪造。
async fn provision_container(
    backend: &'static str,
    image: &str,
    internal_port: u16,
    readiness: Readiness,
) -> Result<ProvisionedContainer, String> {
    // 1. docker CLI 与守护进程。
    let docker_version = match run_docker_with_timeout(
        &["info", "--format", "{{.ServerVersion}}"],
        Duration::from_secs(20),
    ) {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }
        Ok(_) => return Err("docker daemon not reachable".to_owned()),
        Err(error) => return Err(format!("docker CLI not found or hung: {error}")),
    };

    // 2. 本地镜像（缺失时尝试一次 pull；仍缺失则 NOT_RUN）。
    let inspect = run_docker_with_timeout(&["image", "inspect", image], Duration::from_secs(20))
        .map_err(|error| format!("docker CLI not found or hung: {error}"))?;
    if !inspect.status.success() {
        eprintln!("FAULT-MATRIX: local image {image} missing, trying docker pull");
        let pull = run_docker_with_timeout(&["pull", image], Duration::from_secs(300))
            .map_err(|error| format!("docker pull hung: {error}"))?;
        if !pull.status.success() {
            return Err(format!(
                "local image {image} not present and docker pull failed (network unavailable?)"
            ));
        }
    }

    // 3. 启动一次性容器（随机空闲端口；端口竞态时重试）。
    let (user_env, password_env, db_env) = match backend {
        "postgresql" => ("POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_DB"),
        _ => ("MYSQL_USER", "MYSQL_PASSWORD", "MYSQL_DATABASE"),
    };
    let mut last_error = String::new();
    for _attempt in 0..3 {
        let Some(port) = pick_free_port() else {
            return Err("no free local TCP port available".to_owned());
        };
        let container = format!(
            "druid-sqlx-fault-{backend}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_millis()
        );
        let mut run_args: Vec<String> = vec![
            "run".to_owned(),
            "-d".to_owned(),
            "--name".to_owned(),
            container.clone(),
            "-p".to_owned(),
            format!("127.0.0.1:{port}:{internal_port}"),
            "-e".to_owned(),
            format!("{user_env}={MATRIX_USER}"),
            "-e".to_owned(),
            format!("{password_env}={MATRIX_PASSWORD}"),
            "-e".to_owned(),
            format!("{db_env}={MATRIX_DATABASE}"),
        ];
        match backend {
            "mysql" => {
                // root 口令必填（官方镜像约束）；时区固定避免时间漂移。
                run_args.push("-e".to_owned());
                run_args.push(format!("MYSQL_ROOT_PASSWORD={MATRIX_PASSWORD}"));
                run_args.push(image.to_owned());
                run_args.push("--default-time-zone=+00:00".to_owned());
            }
            _ => {
                run_args.push(image.to_owned());
            }
        }
        let arg_refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
        let run = run_docker_with_timeout(&arg_refs, Duration::from_secs(120))
            .map_err(|error| format!("docker run hung or failed: {error}"))?;
        if !run.status.success() {
            last_error = format!(
                "docker run failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            );
            eprintln!("FAULT-MATRIX: run attempt failed: {last_error}");
            continue;
        }
        let container_id = String::from_utf8_lossy(&run.stdout)
            .trim()
            .chars()
            .take(12)
            .collect();
        let guard = ContainerGuard {
            container: container.clone(),
        };

        // 4. 等待真实接受 SQL（走本仓库 SQLx 工厂全链路连接）。
        let url = format!(
            "{}://{MATRIX_USER}:{MATRIX_PASSWORD}@127.0.0.1:{port}/{MATRIX_DATABASE}",
            match backend {
                "postgresql" => "postgres",
                _ => "mysql",
            }
        );
        if wait_for_database(&url, &readiness).await.is_ok() {
            return Ok(ProvisionedContainer {
                guard,
                backend,
                url,
                host_port: port,
                container,
                container_id,
                docker_version,
            });
        }
        last_error =
            "container started but never accepted SQL within readiness deadline".to_owned();
        eprintln!("FAULT-MATRIX: readiness attempt failed: {last_error}");
        drop(guard);
        thread::sleep(Duration::from_secs(2));
    }
    Err(last_error)
}

/// 脱敏连接 URL：口令替换为 `*****`。
fn redact_url(url: &str) -> String {
    url::Url::parse(url).map_or_else(
        |_| "<redacted connection URL>".to_owned(),
        |mut parsed| {
            let _ = parsed.set_password(Some("*****"));
            parsed.to_string()
        },
    )
}

/// 运行平台（os/arch）。
fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

// ─── 产物写入 ─────────────────────────────────────────────────────────

/// 仓库根目录（`crates/druid-wrapper` 上两级）。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("仓库根目录定位")
        .to_path_buf()
}

/// 转义 JSON 字符串值。
fn escape_json(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            control if control.is_control() => {
                let _ = write!(escaped, "\\u{:04x}", control as u32);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

/// 原子写文件。
fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)
        .map_err(|error| format!("write {} failed: {error}", temporary.display()))?;
    fs::rename(&temporary, path)
        .map_err(|error| format!("rename {} failed: {error}", path.display()))
}

/// 校验矩阵并写产物：存在 FAIL 行则 panic（不写产物，避免失败运行污染证据）。
///
/// `N/A` 行（环境语义不适用）不算失败，但必须带说明。
fn assert_no_failures_and_write(report: &FaultReport) {
    let failures: Vec<String> = report
        .rows
        .iter()
        .filter(|row| row.status == "FAIL")
        .map(|row| format!("{}: {} ({})", row.probe, row.status, row.detail))
        .collect();
    assert!(
        failures.is_empty(),
        "{} 故障矩阵存在失败项: {}",
        report.profile_id,
        failures.join("; ")
    );
    let not_applicable = report.rows.iter().filter(|row| row.status == "N/A").count();
    match write_fault_artifacts(report) {
        Ok((tsv, json)) => {
            println!(
                "FAULT-MATRIX PASS profile={} product={} rows={} N/A={} platform={} tsv={} json={}",
                report.profile_id,
                report.product,
                report.rows.len(),
                not_applicable,
                report.platform,
                tsv.display(),
                json.display()
            );
        }
        Err(error) => panic!("{} 故障矩阵产物写入失败: {error}", report.profile_id),
    }
}

/// 写 TSV + 环境 JSON 产物（原子替换）。
fn write_fault_artifacts(report: &FaultReport) -> Result<(PathBuf, PathBuf), String> {
    let dir = repo_root().join(ARTIFACT_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("create dir failed: {error}"))?;

    let mut tsv = String::from(
        "profile_id\tproduct_version\tfeature\tplatform\tfault_class\tprobe\t\
         status\tobserved_error_classification\trecovery_evidence\tdetail\n",
    );
    for row in &report.rows {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            report.profile_id,
            report.product,
            report.feature,
            report.platform,
            row.fault_class,
            row.probe,
            row.status,
            row.observed_error_classification,
            row.recovery_evidence.replace(['\t', '\n', '\r'], " "),
            row.detail.replace(['\t', '\n', '\r'], " "),
        );
    }
    let tsv_path = dir.join(format!("fault-matrix-{}.tsv", report.profile_id));
    write_atomic(&tsv_path, &tsv)?;

    let mut json = String::from("{\n");
    let mut entries: Vec<(String, String)> = vec![
        ("profile_id".to_owned(), report.profile_id.to_owned()),
        ("product".to_owned(), report.product.clone()),
        ("feature".to_owned(), report.feature.to_owned()),
        ("platform".to_owned(), report.platform.clone()),
        (
            "connection_url_redacted".to_owned(),
            report.redacted_url.clone(),
        ),
    ];
    entries.extend(report.environment.clone());
    for (index, (key, value)) in entries.iter().enumerate() {
        let _ = write!(
            json,
            "  \"{}\": \"{}\"{}",
            escape_json(key),
            escape_json(value),
            if index + 1 < entries.len() { "," } else { "" }
        );
        json.push('\n');
    }
    json.push_str("}\n");
    let json_path = dir.join(format!("fault-matrix-{}-env.json", report.profile_id));
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}

// ─── 方言参数（容器后端共享探针的库间 SQL 差异） ───────────────────────

/// 一次性容器的方言参数（建表/慢查询/超时开关 SQL 的库间差异）。
struct BackendDialect {
    /// 持久性种子表 DDL。
    state_table_ddl: String,
    /// 持久性种子行 INSERT。
    state_seed_insert: String,
    /// 持久性种子行读取。
    state_seed_select: String,
    /// 唯一键约束表 DDL。
    unique_table_ddl: String,
    /// 唯一键约束行 INSERT。
    unique_insert: String,
    /// 在飞慢查询（断连注入对象）。
    slow_query: String,
    /// 超时探针慢查询。
    timeout_query: String,
    /// 会话级语句超时开关（毫秒已内插）。
    set_timeout_sql: String,
    /// 会话级语句超时复位。
    reset_timeout_sql: String,
}

/// PostgreSQL 方言参数。
fn postgresql_dialect() -> BackendDialect {
    BackendDialect {
        state_table_ddl: "CREATE TABLE fault_state(id BIGINT PRIMARY KEY, payload TEXT)".to_owned(),
        state_seed_insert: format!(
            "INSERT INTO fault_state(id, payload) VALUES (1, '{SEED_PAYLOAD}')"
        ),
        state_seed_select: "SELECT payload FROM fault_state WHERE id = 1".to_owned(),
        unique_table_ddl: "CREATE TABLE fault_unique(k BIGINT PRIMARY KEY)".to_owned(),
        unique_insert: "INSERT INTO fault_unique(k) VALUES (1)".to_owned(),
        slow_query: format!("SELECT pg_sleep({SLOW_QUERY_SECONDS})"),
        timeout_query: format!("SELECT pg_sleep({SLOW_QUERY_SECONDS})"),
        set_timeout_sql: format!("SET statement_timeout = {SERVER_TIMEOUT_MILLIS}"),
        reset_timeout_sql: "SET statement_timeout = 0".to_owned(),
    }
}

/// MySQL 方言参数。
fn mysql_dialect() -> BackendDialect {
    BackendDialect {
        state_table_ddl: "CREATE TABLE fault_state(id BIGINT PRIMARY KEY, payload VARCHAR(64))"
            .to_owned(),
        state_seed_insert: format!(
            "INSERT INTO fault_state(id, payload) VALUES (1, '{SEED_PAYLOAD}')"
        ),
        state_seed_select: "SELECT payload FROM fault_state WHERE id = 1".to_owned(),
        unique_table_ddl: "CREATE TABLE fault_unique(k BIGINT PRIMARY KEY)".to_owned(),
        unique_insert: "INSERT INTO fault_unique(k) VALUES (1)".to_owned(),
        slow_query: format!("SELECT SLEEP({SLOW_QUERY_SECONDS})"),
        timeout_query: format!("SELECT SLEEP({SLOW_QUERY_SECONDS})"),
        set_timeout_sql: format!("SET SESSION max_execution_time = {SERVER_TIMEOUT_MILLIS}"),
        reset_timeout_sql: "SET SESSION max_execution_time = 0".to_owned(),
    }
}

// ─── 容器后端故障探针（PG / MySQL 同构流程） ───────────────────────────

/// 致命异常双探针（语法错 + 唯一键冲突）：分类断言 + 连接可用性实测。
async fn fatal_exception_rows(
    profile_id: &'static str,
    url: &str,
    dialect: &BackendDialect,
) -> (FaultRow, FaultRow) {
    // ── fatal_syntax：非法语法 ──
    let syntax_row = {
        let mut connection = open_connection(url)
            .await
            .expect("open connection for syntax probe");
        let syntax_error = exec_ddl(&mut *connection, "SELEXT 1").await.err();
        let usable_after_syntax = assert_usable(&mut *connection).await;
        let row = match syntax_error {
            Some(error) => {
                let reusable = match &usable_after_syntax {
                    Ok(()) => "connection_reusable=yes".to_owned(),
                    Err(reuse_error) => format!(
                        "connection_reusable=no reuse_error={}",
                        error_evidence(reuse_error)
                    ),
                };
                FaultRow {
                    fault_class: "fatal_exception",
                    probe: "fatal_syntax",
                    status: if is_syntax_class(&error) && usable_after_syntax.is_ok() {
                        "PASS"
                    } else {
                        "FAIL"
                    },
                    observed_error_classification: observed_classification(&error),
                    recovery_evidence: reusable.clone(),
                    detail: error_evidence(&error),
                }
            }
            None => FaultRow {
                fault_class: "fatal_exception",
                probe: "fatal_syntax",
                status: "FAIL",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: "-".to_owned(),
                detail: "SELEXT 1 unexpectedly succeeded".to_owned(),
            },
        };
        close_quietly(connection).await;
        row
    };
    print_row(profile_id, &syntax_row);

    // ── fatal_constraint：唯一键冲突 ──
    let constraint_row = {
        let mut connection = open_connection(url)
            .await
            .expect("open connection for constraint probe");
        prepare_quietly(&mut *connection, &dialect.unique_table_ddl).await;
        prepare_quietly(&mut *connection, "DELETE FROM fault_unique").await;
        prepare_quietly(&mut *connection, &dialect.unique_insert).await;
        let constraint_error = exec_ddl(&mut *connection, &dialect.unique_insert)
            .await
            .err();
        let usable_after_constraint = assert_usable(&mut *connection).await;
        let row = match constraint_error {
            Some(error) => {
                let reusable = match &usable_after_constraint {
                    Ok(()) => "connection_reusable=yes".to_owned(),
                    Err(reuse_error) => format!(
                        "connection_reusable=no reuse_error={}",
                        error_evidence(reuse_error)
                    ),
                };
                FaultRow {
                    fault_class: "fatal_exception",
                    probe: "fatal_constraint",
                    status: if is_constraint_class(&error) && usable_after_constraint.is_ok() {
                        "PASS"
                    } else {
                        "FAIL"
                    },
                    observed_error_classification: observed_classification(&error),
                    recovery_evidence: reusable.clone(),
                    detail: error_evidence(&error),
                }
            }
            None => FaultRow {
                fault_class: "fatal_exception",
                probe: "fatal_constraint",
                status: "FAIL",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: "-".to_owned(),
                detail: "duplicate primary key insert unexpectedly succeeded".to_owned(),
            },
        };
        close_quietly(connection).await;
        row
    };
    print_row(profile_id, &constraint_row);
    (syntax_row, constraint_row)
}

/// 超时探针：会话级语句超时 + 慢查询，断言限期墙钟内的超时类错误与
/// 同连接可用性（实测，不假设）。
async fn timeout_row(
    profile_id: &'static str,
    url: &str,
    dialect: &BackendDialect,
    probe: &'static str,
) -> FaultRow {
    let mut connection = open_connection(url)
        .await
        .expect("open connection for timeout probe");
    prepare_quietly(&mut *connection, &dialect.set_timeout_sql).await;

    let started = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(12),
        connection.fetch(&dialect.timeout_query, Vec::new()),
    )
    .await;
    let elapsed = started.elapsed();

    let row = match outcome {
        // 服务器没有在 12 秒内打断查询：超时语义未生效。
        Err(_elapsed_out) => FaultRow {
            fault_class: "timeout",
            probe,
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: format!(
                "server did not interrupt the slow query within 12s (configured {SERVER_TIMEOUT_MILLIS}ms)"
            ),
        },
        Ok(Ok(_rows)) => FaultRow {
            fault_class: "timeout",
            probe,
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: format!(
                "slow query completed successfully after {elapsed:?} (server timeout not enforced)"
            ),
        },
        Ok(Err(error)) => {
            let usable = match assert_usable(&mut *connection).await {
                Ok(()) => "same_connection_reusable=yes".to_owned(),
                Err(reuse_error) => format!(
                    "same_connection_reusable=no reuse_error={}",
                    error_evidence(&reuse_error)
                ),
            };
            let in_budget = elapsed < Duration::from_millis(SERVER_TIMEOUT_MILLIS + 8_500);
            FaultRow {
                fault_class: "timeout",
                probe,
                status: if is_timeout_class(&error) && usable.contains("yes") && in_budget {
                    "PASS"
                } else {
                    "FAIL"
                },
                observed_error_classification: observed_classification(&error),
                recovery_evidence: format!("{usable} elapsed_ms={}", elapsed.as_millis()),
                detail: error_evidence(&error),
            }
        }
    };
    prepare_quietly(&mut *connection, &dialect.reset_timeout_sql).await;
    close_quietly(connection).await;
    print_row(profile_id, &row);
    row
}

/// MySQL 超时探针 A：`max_execution_time` + `SELECT SLEEP(30)`。
///
/// 实测口径（2026-11-08, MySQL 8.4.13）：`max_execution_time` 真实截断了
/// SLEEP（墙钟 ≈ 配置值），但 **不产生服务器错误**——语句以返回值 1
///（实测观测；非文档旧口径的 0）正常完成。因此本行的 PASS 判据是
/// 「限期墙钟内被截断」，错误分类如实记录（有错记错、无错记
/// silent-truncation），不伪造超时错误。
async fn mysql_sleep_truncation_row(profile_id: &'static str, url: &str) -> FaultRow {
    let mut connection = open_connection(url)
        .await
        .expect("open connection for mysql sleep truncation probe");
    prepare_quietly(
        &mut *connection,
        &format!("SET SESSION max_execution_time = {SERVER_TIMEOUT_MILLIS}"),
    )
    .await;

    let started = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(12),
        connection.fetch(&format!("SELECT SLEEP({SLOW_QUERY_SECONDS})"), Vec::new()),
    )
    .await;
    let elapsed = started.elapsed();
    prepare_quietly(&mut *connection, "SET SESSION max_execution_time = 0").await;

    let truncated_in_budget = elapsed
        >= Duration::from_millis(SERVER_TIMEOUT_MILLIS.saturating_sub(500))
        && elapsed < Duration::from_millis(SERVER_TIMEOUT_MILLIS + 2_500);
    let mut row = match outcome {
        Err(_timeout) => FaultRow {
            fault_class: "timeout",
            probe: "timeout_sleep_truncation",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: "SLEEP was not truncated within 12s (max_execution_time not enforced)"
                .to_owned(),
        },
        Ok(Ok(rows)) => {
            let observed_value = rows
                .first()
                .map(|row| format!("{:?}", row.values))
                .unwrap_or_else(|| "<no rows>".to_owned());
            FaultRow {
                fault_class: "timeout",
                probe: "timeout_sleep_truncation",
                status: if truncated_in_budget { "PASS" } else { "FAIL" },
                observed_error_classification:
                    "ok(SELECT SLEEP truncated silently, no server error)".to_owned(),
                recovery_evidence: format!(
                    "same_connection_reusable=pending elapsed_ms={} sleep_return={observed_value}",
                    elapsed.as_millis()
                ),
                detail: format!(
                    "max_execution_time={SERVER_TIMEOUT_MILLIS}ms truncated SLEEP({SLOW_QUERY_SECONDS}) \
                     without raising a server error (observed on MySQL 8.4.13); \
                     error-classified timeout evidence is in timeout_lock_wait row"
                ),
            }
        }
        Ok(Err(error)) => FaultRow {
            fault_class: "timeout",
            probe: "timeout_sleep_truncation",
            status: if is_timeout_class(&error) && truncated_in_budget {
                "PASS"
            } else {
                "FAIL"
            },
            observed_error_classification: observed_classification(&error),
            recovery_evidence: format!("elapsed_ms={}", elapsed.as_millis()),
            detail: error_evidence(&error),
        },
    };
    // 截断后同连接可用性（恢复证据；失败不改变行状态，只记录）。
    let reusable = match assert_usable(&mut *connection).await {
        Ok(()) => "yes".to_owned(),
        Err(reuse_error) => format!("no reuse_error={}", error_evidence(&reuse_error)),
    };
    row.recovery_evidence = row.recovery_evidence.replace("pending", &reusable);
    close_quietly(connection).await;
    print_row(profile_id, &row);
    row
}

/// MySQL 超时探针 B：行锁等待（`innodb_lock_wait_timeout` + FOR UPDATE）。
///
/// 持锁会话 autocommit=0 持有 `fault_unique` 单行 X 锁；等待会话在
/// `innodb_lock_wait_timeout=2` 下请求同一行，必须在限期墙钟内返回
/// 超时类错误（MySQL ER_LOCK_WAIT_TIMEOUT 1205 / SQLState HY000），
/// 并实测等待连接是否仍可用。
async fn mysql_lock_wait_timeout_row(profile_id: &'static str, url: &str) -> FaultRow {
    // 持锁会话：重置种子行 → autocommit=0 → 持有单行 X 锁。
    let mut holder = open_connection(url)
        .await
        .expect("open holder connection for lock wait probe");
    prepare_quietly(&mut *holder, "DELETE FROM fault_unique").await;
    prepare_quietly(&mut *holder, "INSERT INTO fault_unique(k) VALUES (1)").await;
    let holder_tx = holder.set_auto_commit(false).await;
    let holder_lock = holder
        .fetch(
            "SELECT k FROM fault_unique WHERE k = 1 FOR UPDATE",
            Vec::new(),
        )
        .await;

    let row = match (holder_tx, holder_lock) {
        (Ok(()), Ok(_locked_rows)) => {
            // 等待会话：设置锁等待超时 → autocommit=0 → 请求同一行锁。
            let mut waiter = open_connection(url)
                .await
                .expect("open waiter connection for lock wait probe");
            prepare_quietly(&mut *waiter, "SET SESSION innodb_lock_wait_timeout = 2").await;
            let waiter_tx = waiter.set_auto_commit(false).await;
            let started = Instant::now();
            let wait_error: RdbcError = match waiter_tx {
                Ok(()) => match tokio::time::timeout(
                    Duration::from_secs(12),
                    waiter.fetch(
                        "SELECT k FROM fault_unique WHERE k = 1 FOR UPDATE",
                        Vec::new(),
                    ),
                )
                .await
                {
                    // 12 秒墙钟内锁等待仍未返回：超时机制未生效。
                    Err(_bounded_out) => {
                        RdbcError::Other("lock wait did not return within 12s".to_owned())
                    }
                    Ok(Ok(_rows)) => RdbcError::Other(
                        "waiter acquired the lock despite holder holding it (timeout not enforced)"
                            .to_owned(),
                    ),
                    Ok(Err(error)) => error,
                },
                Err(tx_error) => tx_error,
            };
            let elapsed = started.elapsed();
            let reusable = match assert_usable(&mut *waiter).await {
                Ok(()) => "waiter_connection_reusable=yes".to_owned(),
                Err(reuse_error) => format!(
                    "waiter_connection_reusable=no reuse_error={}",
                    error_evidence(&reuse_error)
                ),
            };
            let _ = waiter.rollback().await;
            let _ = waiter.set_auto_commit(true).await;
            close_quietly(waiter).await;

            if is_timeout_class(&wait_error) {
                let in_budget = elapsed >= Duration::from_millis(1_500)
                    && elapsed < Duration::from_millis(8_000);
                FaultRow {
                    fault_class: "timeout",
                    probe: "timeout_lock_wait",
                    status: if in_budget && reusable.contains("yes") {
                        "PASS"
                    } else {
                        "FAIL"
                    },
                    observed_error_classification: observed_classification(&wait_error),
                    recovery_evidence: format!("{reusable} elapsed_ms={}", elapsed.as_millis()),
                    detail: error_evidence(&wait_error),
                }
            } else {
                FaultRow {
                    fault_class: "timeout",
                    probe: "timeout_lock_wait",
                    status: "FAIL",
                    observed_error_classification: observed_classification(&wait_error),
                    recovery_evidence: format!("{reusable} elapsed_ms={}", elapsed.as_millis()),
                    detail: format!(
                        "expected timeout-class lock wait error (ER_LOCK_WAIT_TIMEOUT 1205), got: {}",
                        error_evidence(&wait_error)
                    ),
                }
            }
        }
        (tx_outcome, lock_outcome) => FaultRow {
            fault_class: "timeout",
            probe: "timeout_lock_wait",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: format!(
                "holder setup failed (autocommit={tx_outcome:?} lock={lock_outcome:?}); \
                 waiter never attempted"
            ),
        },
    };
    // 持锁会话回滚释放（无论上方结果如何都必须执行）。
    let _ = holder.rollback().await;
    let _ = holder.set_auto_commit(true).await;
    close_quietly(holder).await;
    print_row(profile_id, &row);
    row
}

/// 资源清理探针：物理连接 open/close 与容器侧会话计数逐项对账。
async fn cleanup_row(profile_id: &'static str, container: &ProvisionedContainer) -> FaultRow {
    // 前置：此前各探针连接均已关闭，容器侧会话必须归零。
    let baseline = container.poll_session_count(0, Duration::from_secs(6));
    if baseline != 0 {
        let leftovers = container
            .session_owners()
            .unwrap_or_else(|error| format!("owner listing probe failed: {error}"));
        let row = FaultRow {
            fault_class: "resource_cleanup",
            probe: "cleanup_sessions",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: format!("baseline_session_count={baseline}"),
            detail: format!(
                "expected 0 server sessions with all client connections closed; leftovers: {leftovers}"
            ),
        };
        print_row(profile_id, &row);
        return row;
    }

    // 打开 3 条物理连接：容器侧必须看到 3 条会话。
    let mut held: Vec<Box<dyn Connection>> = Vec::new();
    for _ in 0..3 {
        match open_connection(&container.url).await {
            Ok(connection) => held.push(connection),
            Err(error) => {
                return FaultRow {
                    fault_class: "resource_cleanup",
                    probe: "cleanup_sessions",
                    status: "FAIL",
                    observed_error_classification: observed_classification(&error),
                    recovery_evidence: format!("baseline_session_count={baseline}"),
                    detail: format!("open connection failed: {}", error_evidence(&error)),
                };
            }
        }
    }
    let peak = container.poll_session_count(3, Duration::from_secs(6));

    // 全部 close：容器侧会话必须归零。
    for connection in held {
        close_quietly(connection).await;
    }
    let after_close = container.poll_session_count(0, Duration::from_secs(6));

    let row = FaultRow {
        fault_class: "resource_cleanup",
        probe: "cleanup_sessions",
        status: if peak == 3 && after_close == 0 {
            "PASS"
        } else {
            "FAIL"
        },
        observed_error_classification: "-".to_owned(),
        recovery_evidence: format!(
            "baseline=0 peak={peak} after_close={after_close} (server-side session ledger)"
        ),
        detail: format!(
            "{} count excluding probe session; poll budget 6s per checkpoint",
            match container.backend {
                "postgresql" => "pg_stat_activity",
                _ => "information_schema.processlist",
            }
        ),
    };
    print_row(profile_id, &row);
    row
}

/// 断连探针：在飞慢查询上 `docker stop`，断言在飞查询与死连接后续查询
/// 都返回连接类错误。
async fn disconnect_inflight_row(
    profile_id: &'static str,
    container: &ProvisionedContainer,
    slow_query: &str,
) -> FaultRow {
    let mut connection = open_connection(&container.url)
        .await
        .expect("open connection for in-flight disconnect probe");

    // 在飞查询放入独立任务（慢查询 SQL 克隆进任务满足 'static）；
    // 短暂等待确保慢查询已真实发出。
    let spawn_started = Instant::now();
    let slow_query_owned = slow_query.to_owned();
    let in_flight = tokio::spawn(async move {
        let query_result = connection.fetch(&slow_query_owned, Vec::new()).await;
        (connection, query_result)
    });
    tokio::time::sleep(Duration::from_millis(700)).await;

    let stop_started = Instant::now();
    let stopped = run_docker_with_timeout(
        &["stop", "-t", "1", &container.container],
        Duration::from_secs(60),
    );
    let stop_elapsed = stop_started.elapsed();
    let (mut connection, query_result) =
        match tokio::time::timeout(Duration::from_secs(60), in_flight).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(join_error)) => {
                let row = FaultRow {
                    fault_class: "disconnect",
                    probe: "disconnect_inflight",
                    status: "FAIL",
                    observed_error_classification: "-".to_owned(),
                    recovery_evidence: "-".to_owned(),
                    detail: format!(
                        "in-flight task panicked (stop took {stop_elapsed:?}): {join_error}"
                    ),
                };
                print_row(profile_id, &row);
                return row;
            }
            Err(_timeout) => {
                let row = FaultRow {
                    fault_class: "disconnect",
                    probe: "disconnect_inflight",
                    status: "FAIL",
                    observed_error_classification: "-".to_owned(),
                    recovery_evidence: "-".to_owned(),
                    detail: format!(
                        "in-flight query did not return within 60s of docker stop \
                         (stop took {stop_elapsed:?})"
                    ),
                };
                print_row(profile_id, &row);
                return row;
            }
        };
    let inflight_elapsed = spawn_started.elapsed();

    if let Err(stop_error) = &stopped {
        let row = FaultRow {
            fault_class: "disconnect",
            probe: "disconnect_inflight",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: format!(
                "docker stop failed after {stop_elapsed:?}: {stop_error} (in-flight outcome: {query_result:?})"
            ),
        };
        print_row(profile_id, &row);
        return row;
    }

    // 断连的核心证据：停机窗口后同一连接上的后续查询必须失败（连接类）。
    // 实测库间差异（如实记录，不按单一想象写期望）：
    // - PG 16：服务端 fast shutdown 主动终止在飞语句（57P01）或 TCP EOF；
    // - MySQL 8.4：mysqld 优雅关停会把在飞 SELECT SLEEP **中断并成功返回**
    //   （截断行，elapsed << 正常时长），随后才断 TCP——在飞结果不报错。
    // 因此在飞结果的判据是「错误为连接类」或「早于正常时长被截断」，
    // 而连接确实断开的判据落在死连接后续查询上。
    let inflight_detail = match &query_result {
        Ok(rows) => format!(
            "in-flight truncated-success rows={} first_row={:?} elapsed_ms={} \
             (server interrupted the statement during shutdown and returned before TCP death)",
            rows.len(),
            rows.first().map(|row| &row.values),
            inflight_elapsed.as_millis()
        ),
        Err(error) => format!(
            "in-flight error {} elapsed_ms={}",
            observed_classification(error),
            inflight_elapsed.as_millis()
        ),
    };
    let inflight_interrupted = match &query_result {
        Err(error) => is_connection_class(error),
        Ok(_rows) => inflight_elapsed < Duration::from_secs(SLOW_QUERY_SECONDS),
    };

    let subsequent = assert_usable(&mut *connection).await;
    let subsequent_detail = match &subsequent {
        Err(error) => format!("dead-connection SELECT 1 error: {}", error_evidence(error)),
        Ok(()) => "dead-connection SELECT 1 unexpectedly succeeded".to_owned(),
    };
    close_quietly(connection).await;

    let subsequent_ok = match &subsequent {
        Err(error) => is_connection_class(error),
        Ok(()) => false,
    };
    let row = FaultRow {
        fault_class: "disconnect",
        probe: "disconnect_inflight",
        status: if inflight_interrupted && subsequent_ok {
            "PASS"
        } else {
            "FAIL"
        },
        observed_error_classification: match &query_result {
            Err(error) => observed_classification(error),
            Ok(_) => "ok(statement truncated by shutdown, no server error)".to_owned(),
        },
        recovery_evidence: format!(
            "dead_connection_subsequent_failed={subsequent_ok} stop_took_ms={}",
            stop_elapsed.as_millis()
        ),
        detail: format!(
            "in-flight {slow_query} under docker stop; {inflight_detail}; {subsequent_detail}"
        ),
    };
    print_row(profile_id, &row);
    row
}

/// 停机窗口探针：容器停止时新建连接必须失败且为连接类。
async fn disconnect_subsequent_row(
    profile_id: &'static str,
    container: &ProvisionedContainer,
) -> FaultRow {
    let outcome =
        tokio::time::timeout(Duration::from_secs(15), open_connection(&container.url)).await;
    let row = match outcome {
        Err(_timeout) => FaultRow {
            fault_class: "disconnect",
            probe: "disconnect_subsequent_connect",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: "connect attempt hung 15s while container stopped".to_owned(),
        },
        Ok(Ok(connection)) => {
            close_quietly(connection).await;
            FaultRow {
                fault_class: "disconnect",
                probe: "disconnect_subsequent_connect",
                status: "FAIL",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: "-".to_owned(),
                detail: "connect unexpectedly succeeded while container stopped".to_owned(),
            }
        }
        Ok(Err(error)) => {
            let status = if is_connection_class(&error) {
                "PASS"
            } else {
                "FAIL"
            };
            FaultRow {
                fault_class: "disconnect",
                probe: "disconnect_subsequent_connect",
                status,
                observed_error_classification: observed_classification(&error),
                recovery_evidence: "-".to_owned(),
                detail: error_evidence(&error),
            }
        }
    };
    print_row(profile_id, &row);
    row
}

/// 重启探针：`docker restart` 后新建连接真实可用 + 种子行持久性断言。
async fn restart_persistence_row(
    profile_id: &'static str,
    container: &ProvisionedContainer,
    seed_select: &str,
) -> FaultRow {
    let restarted =
        run_docker_with_timeout(&["restart", &container.container], Duration::from_secs(120));
    if let Err(error) = restarted {
        return FaultRow {
            fault_class: "restart",
            probe: "restart_persistence",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: "-".to_owned(),
            detail: format!("docker restart failed: {error}"),
        };
    }

    // 轮询新建连接直到真实可用（90 秒截止；首个失败分类如实记录）。
    let started = Instant::now();
    let mut first_error: Option<RdbcError> = None;
    let mut connection = None;
    while started.elapsed() < Duration::from_secs(90) {
        match open_connection(&container.url).await {
            Ok(fresh) => {
                connection = Some(fresh);
                break;
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let Some(mut connection) = connection else {
        return FaultRow {
            fault_class: "restart",
            probe: "restart_persistence",
            status: "FAIL",
            observed_error_classification: first_error
                .as_ref()
                .map(observed_classification)
                .unwrap_or_else(|| "-".to_owned()),
            recovery_evidence: "-".to_owned(),
            detail: "no fresh connection succeeded within 90s after docker restart".to_owned(),
        };
    };
    let downtime = started.elapsed();

    // 持久性：重启前服务端写入的种子行必须仍可读。
    let first_error_text = first_error.as_ref().map_or_else(
        || "none (restart finished before first poll)".to_owned(),
        error_evidence,
    );
    let persisted = fetch_scalar_string(&mut *connection, seed_select).await;
    let row = match persisted {
        Ok(payload) if payload == SEED_PAYLOAD => FaultRow {
            fault_class: "restart",
            probe: "restart_persistence",
            status: "PASS",
            observed_error_classification: first_error
                .as_ref()
                .map(observed_classification)
                .unwrap_or_else(|| "-".to_owned()),
            recovery_evidence: format!(
                "fresh_connection_ok=yes downtime_ms={} seed_payload_persisted={payload}",
                downtime.as_millis()
            ),
            detail: format!("first post-restart connect error: {first_error_text}"),
        },
        Ok(payload) => FaultRow {
            fault_class: "restart",
            probe: "restart_persistence",
            status: "FAIL",
            observed_error_classification: "-".to_owned(),
            recovery_evidence: format!("seed payload mismatch: {payload}"),
            detail: format!("expected `{SEED_PAYLOAD}` after restart"),
        },
        Err(error) => FaultRow {
            fault_class: "restart",
            probe: "restart_persistence",
            status: "FAIL",
            observed_error_classification: observed_classification(&error),
            recovery_evidence: "-".to_owned(),
            detail: format!(
                "fresh connection opened but seed row unreadable: {}",
                error_evidence(&error)
            ),
        },
    };
    close_quietly(connection).await;
    print_row(profile_id, &row);
    row
}

/// 容器后端完整矩阵（PG / MySQL 同构流程）。
async fn run_container_fault_matrix(
    profile_id: &'static str,
    container: &ProvisionedContainer,
    dialect: &BackendDialect,
) -> Vec<FaultRow> {
    // 服务端预置持久性种子（跨重启持久的业务表 + 种子行）。
    let mut seeding = open_connection(&container.url)
        .await
        .expect("open connection for server-side seeding");
    prepare_quietly(&mut *seeding, &dialect.state_table_ddl).await;
    prepare_quietly(&mut *seeding, "DELETE FROM fault_state").await;
    prepare_quietly(&mut *seeding, &dialect.state_seed_insert).await;
    close_quietly(seeding).await;

    let mut rows: Vec<FaultRow> = Vec::new();
    let (syntax_row, constraint_row) =
        fatal_exception_rows(profile_id, &container.url, dialect).await;
    rows.push(syntax_row);
    rows.push(constraint_row);
    // 超时探针按库分发：PG 用 statement_timeout + pg_sleep（返回 57014
    // 超时类错误）；MySQL 的 max_execution_time 对 SELECT SLEEP 只做静默
    // 截断（实测无服务器错误），因此补充行锁等待探针取回超时类错误。
    if container.backend == "postgresql" {
        rows.push(timeout_row(profile_id, &container.url, dialect, "timeout_query").await);
    } else {
        rows.push(mysql_sleep_truncation_row(profile_id, &container.url).await);
        rows.push(mysql_lock_wait_timeout_row(profile_id, &container.url).await);
    }
    rows.push(cleanup_row(profile_id, container).await);
    rows.push(disconnect_inflight_row(profile_id, container, &dialect.slow_query).await);
    rows.push(disconnect_subsequent_row(profile_id, container).await);
    rows.push(restart_persistence_row(profile_id, container, &dialect.state_seed_select).await);
    rows
}

/// 运行容器后端矩阵并写产物；guard 持有到矩阵结束才释放容器。
async fn run_and_record_container(
    profile_id: &'static str,
    backend: &'static str,
    image: &'static str,
    internal_port: u16,
    readiness: Readiness,
    dialect: BackendDialect,
) {
    // 外部实例模式无法注入 stop/restart 故障（会破坏共享实例），诚实 NOT_RUN。
    let external_env = match backend {
        "postgresql" => "DRUID_SQLX_MATRIX_PG_URL",
        _ => "DRUID_SQLX_MATRIX_MYSQL_URL",
    };
    if std::env::var(external_env)
        .ok()
        .is_some_and(|url| !url.is_empty())
    {
        print_not_run(
            profile_id,
            &format!(
                "{external_env} is set: cannot inject docker stop/restart faults against a \
                 shared external instance; unset it to self-provision a throwaway container"
            ),
        );
        return;
    }
    let container = match provision_container(backend, image, internal_port, readiness).await {
        Ok(container) => container,
        Err(reason) => {
            print_not_run(profile_id, &reason);
            return;
        }
    };
    let server_version = container.server_version().unwrap_or_else(|error| {
        eprintln!("FAULT-MATRIX WARN: server version probe failed: {error}");
        "unknown".to_owned()
    });
    println!(
        "FAULT-MATRIX RUN profile={profile_id} source=docker container={} server={server_version}",
        container.container
    );
    let environment = container.environment(image);
    let redacted = redact_url(&container.url);
    // PG 的 version() 已含产品名（"PostgreSQL 16.15 ..."）；MySQL 的
    // VERSION() 只返回版本号，需要补产品前缀。
    let product = match backend {
        "postgresql" => server_version.clone(),
        _ => format!("MySQL {server_version}"),
    };

    let rows = run_container_fault_matrix(profile_id, &container, &dialect).await;
    let report = FaultReport {
        profile_id,
        product,
        feature: "sqlx",
        platform: platform(),
        redacted_url: redacted,
        environment,
        rows,
    };
    assert_no_failures_and_write(&report);
    drop(container);
}

/// PostgreSQL：自建一次性容器（postgres:16-alpine）执行全故障矩阵；
/// 环境缺失时 NOT_RUN 通过，不伪造证据。
#[tokio::test]
async fn postgresql_fault_matrix() {
    run_and_record_container(
        "postgresql",
        "postgresql",
        "postgres:16-alpine",
        5432,
        Readiness::postgresql(),
        postgresql_dialect(),
    )
    .await;
}

/// MySQL：自建一次性容器（mysql:8）执行全故障矩阵；
/// 环境缺失时 NOT_RUN 通过，不伪造证据。
#[tokio::test]
async fn mysql_fault_matrix() {
    run_and_record_container(
        "mysql",
        "mysql",
        "mysql:8",
        3306,
        Readiness::mysql(),
        mysql_dialect(),
    )
    .await;
}

// ─── SQLite 对照行 ────────────────────────────────────────────────────

/// 构造一个独立的一次性 SQLite 文件库 URL（句柄关闭重开语义的载体）。
fn sqlite_control_url(tag: &str) -> (String, PathBuf) {
    let dir = std::env::temp_dir().join("druid_sqlx_fault_matrix_sqlite");
    fs::create_dir_all(&dir).expect("create sqlite control dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_nanos();
    let path = dir.join(format!("{tag}_{}_{nanos}.db", std::process::id()));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    (url, path)
}

/// 尽力清理 SQLite 控制库文件（含 -wal/-shm）。
fn remove_sqlite_file(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        let _ = fs::remove_file(file);
    }
}

/// SQLite 控制行：句柄关闭重开 + 语法错/约束错分类；网络类故障标 N/A。
#[tokio::test]
async fn sqlite_fault_matrix_control_row() {
    let (url, path) = sqlite_control_url("control");
    let mut rows: Vec<FaultRow> = Vec::new();

    // ── 断连类：嵌入式引擎无网络会话语义 → N/A（不伪造网络故障） ──
    rows.push(FaultRow {
        fault_class: "disconnect",
        probe: "disconnect_inflight",
        status: "N/A",
        observed_error_classification: "-".to_owned(),
        recovery_evidence: "-".to_owned(),
        detail: "不适用：SQLite 为嵌入式引擎，无网络连接可被服务端断开；\
                 其断连语义等价于句柄关闭，由 restart_handle_reopen 行覆盖"
            .to_owned(),
    });
    rows.push(FaultRow {
        fault_class: "disconnect",
        probe: "disconnect_subsequent_connect",
        status: "N/A",
        observed_error_classification: "-".to_owned(),
        recovery_evidence: "-".to_owned(),
        detail: "不适用：无服务进程/端口，不存在停机窗口连接失败语义".to_owned(),
    });

    // ── 重启对照：句柄关闭重开 + 数据持久性 ──
    let reopen_row = {
        let mut connection = open_connection(&url).await.expect("open sqlite connection");
        prepare_quietly(
            &mut *connection,
            "CREATE TABLE fault_state(id BIGINT PRIMARY KEY, payload TEXT)",
        )
        .await;
        prepare_quietly(&mut *connection, "DELETE FROM fault_state").await;
        prepare_quietly(
            &mut *connection,
            &format!("INSERT INTO fault_state(id, payload) VALUES (1, '{SEED_PAYLOAD}')"),
        )
        .await;
        close_quietly(connection).await;
        let mut reopened = open_connection(&url)
            .await
            .expect("reopen sqlite connection");
        let persisted = fetch_scalar_string(
            &mut *reopened,
            "SELECT payload FROM fault_state WHERE id = 1",
        )
        .await;
        let row = match persisted {
            Ok(payload) if payload == SEED_PAYLOAD => FaultRow {
                fault_class: "restart",
                probe: "restart_handle_reopen",
                status: "PASS",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: format!("reopen_ok=yes payload_persisted={payload}"),
                detail: "句柄 close 后重开（SQLite 的重启语义）数据真实持久".to_owned(),
            },
            Ok(payload) => FaultRow {
                fault_class: "restart",
                probe: "restart_handle_reopen",
                status: "FAIL",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: format!("payload mismatch: {payload}"),
                detail: format!("expected `{SEED_PAYLOAD}` after close/reopen"),
            },
            Err(error) => FaultRow {
                fault_class: "restart",
                probe: "restart_handle_reopen",
                status: "FAIL",
                observed_error_classification: observed_classification(&error),
                recovery_evidence: "-".to_owned(),
                detail: format!("reopen failed: {}", error_evidence(&error)),
            },
        };
        close_quietly(reopened).await;
        row
    };
    print_row("sqlite", &reopen_row);
    rows.push(reopen_row);

    // ── 超时：无服务器语句超时语义 → N/A ──
    rows.push(FaultRow {
        fault_class: "timeout",
        probe: "timeout_query",
        status: "N/A",
        observed_error_classification: "-".to_owned(),
        recovery_evidence: "-".to_owned(),
        detail: "不适用：SQLite 无服务器端语句超时/锁等待排队语义（进程内直连）".to_owned(),
    });

    // ── 致命异常：语法错 + 唯一键冲突（真实分类断言） ──
    let control_dialect = BackendDialect {
        state_table_ddl: String::new(),
        state_seed_insert: String::new(),
        state_seed_select: String::new(),
        unique_table_ddl: "CREATE TABLE fault_unique(k BIGINT PRIMARY KEY)".to_owned(),
        unique_insert: "INSERT INTO fault_unique(k) VALUES (1)".to_owned(),
        slow_query: String::new(),
        timeout_query: String::new(),
        set_timeout_sql: String::new(),
        reset_timeout_sql: String::new(),
    };
    let (syntax_row, constraint_row) = fatal_exception_rows("sqlite", &url, &control_dialect).await;
    rows.push(syntax_row);
    rows.push(constraint_row);

    // ── 资源清理对照：close 后重开可用；服务端计数 N/A（说明归因） ──
    let cleanup_row = {
        let mut connection = open_connection(&url)
            .await
            .expect("open sqlite for cleanup");
        let closed = connection.close().await;
        let mut reopened = open_connection(&url)
            .await
            .expect("reopen sqlite for cleanup");
        let usable = assert_usable(&mut *reopened).await;
        let row = match (closed, usable) {
            (Ok(()), Ok(())) => FaultRow {
                fault_class: "resource_cleanup",
                probe: "cleanup_handle",
                status: "PASS",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: "close_ok=yes reopen_usable=yes".to_owned(),
                detail: "嵌入式引擎无服务端会话台账（N/A），客户端侧句柄关闭+重开可用即清理证据"
                    .to_owned(),
            },
            (close_outcome, usable_outcome) => FaultRow {
                fault_class: "resource_cleanup",
                probe: "cleanup_handle",
                status: "FAIL",
                observed_error_classification: "-".to_owned(),
                recovery_evidence: "-".to_owned(),
                detail: format!("close={close_outcome:?} reopen usable={usable_outcome:?}"),
            },
        };
        close_quietly(reopened).await;
        row
    };
    print_row("sqlite", &cleanup_row);
    rows.push(cleanup_row);

    // SQLite 真实引擎版本（运行时取证）。
    let mut version_probe = open_connection(&url)
        .await
        .expect("open sqlite for version");
    let version = fetch_scalar_string(&mut *version_probe, "SELECT sqlite_version()")
        .await
        .unwrap_or_else(|_| "unknown".to_owned());
    close_quietly(version_probe).await;

    let report = FaultReport {
        profile_id: "sqlite",
        product: format!("SQLite {version}"),
        feature: "sqlx",
        platform: platform(),
        redacted_url: "<local sqlite file, credentials n/a>".to_owned(),
        environment: vec![
            ("source".to_owned(), "embedded-sqlite".to_owned()),
            (
                "url_scheme".to_owned(),
                "sqlite://<temp-file>?mode=rwc".to_owned(),
            ),
        ],
        rows,
    };
    assert_no_failures_and_write(&report);
    remove_sqlite_file(&path);
}
