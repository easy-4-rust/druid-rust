#![cfg(all(feature = "sqlx-bb8", feature = "sqlx-deadpool"))]
//! 9.6 外部池统一合同（bb8 / deadpool 连接、关闭、错误与生命周期）。
//!
//! 对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.6。
//! 规格事实源：`specs/driver-evidence-matrix/spec.md`（「矩阵覆盖正向和负向合同」
//! 与「真实宿主结果不得被忽略替代」）。
//!
//! 与 9.3/9.4 的纪律一致：
//! - 全部探针连**真实 SQLite 引擎**（sqlx-sqlite 0.8.6 内嵌驱动），使用命名共享
//!   内存库 `sqlite:file:<name>?mode=memory&cache=shared` 保证多连接同库可复用
//!   （sqlx 的裸 `sqlite::memory:` 每次解析生成独立 seqno 文件名，多物理连接不
//!   共享同一库，只适用于单连接复用探针）；
//! - 断言分成**两组分别记录**：
//!   `own:*` 行 = 外部池**自有行为**（经 bb8 0.8.6 / deadpool 0.12.3 原生 API
//!   `inner()` 直接观测：`Pool::builder().max_size()`、`RunError::TimedOut`、
//!   `State`/`Statistics`、deadpool `Timeouts`/`Status`/`PoolError`）；
//!   `canonical:*` 行 = **canonical RDBC 行为**（经 `druid::core::Pool` trait 与
//!   `DruidPooledConnection` 观测，两池应表现统一合同）。两组不混同为"都是 PASS"，
//!   外部池之间的行为差异按 9.3 边界约定记录（`UNSUPPORTED_CONFIRMED` / `boundary`）；
//! - 容量/创建计数断言一律使用**探针前快照做相对比较**（bb8/deadpool 的补池
//!   时机不同，绝对计数会随前面的探针漂移）；
//! - 真实运行写入可复核 TSV + 环境 JSON 产物到
//!   `docs/verification/migration-completion-20261102/driver-matrix/`；
//!   缺陷只登记 `.agent-tmp/external_pool_defects.txt`，本文件不修改生产代码。
//!
//! profile 晋升纪律：本文件只登记实测事实（sqlx-bb8 / sqlx-deadpool ×
//! windows/x86_64）；单平台通过不外推，supportStatus 晋升由 9.8 统一处理。

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bb8::RunError;
use deadpool::managed::{Pool as NativeDeadpoolPool, PoolError, TimeoutType, Timeouts};
use druid::core::DruidPooledConnection;
use druid::core::Pool as DruidPool;
use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::{RdbcError, RdbcErrorKind};
use druid_rdbc::result_set::ColumnIndex;
use druid_rdbc::statement::{GeneratedKeys, Statement, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::sqlx::bb8::SqlxBb8ConnectionManager;
use druid_wrapper::sqlx::bb8::SqlxBb8Pool;
use druid_wrapper::sqlx::deadpool::SqlxDeadpoolConnectionManager;
use druid_wrapper::sqlx::deadpool::SqlxDeadpoolPool;
use druid_wrapper::sqlx::SqlxConnectionFactory;

/// 矩阵产物目录（相对仓库根，与 9.3/9.4 同目录）。
const ARTIFACT_DIR: &str = "docs/verification/migration-completion-20261102/driver-matrix";
/// bb8 桥接 profile id。
const BB8_PROFILE_ID: &str = "sqlx-bb8";
/// deadpool 桥接 profile id。
const DEADPOOL_PROFILE_ID: &str = "sqlx-deadpool";
/// 统一池容量：耗尽探针需要 > 1 个可持有租约。
const POOL_MAX_OPEN: usize = 2;
/// 池等待默认上限（native 耗尽探针依赖 bb8 builder connection_timeout）。
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(1);
/// canonical 耗尽探针的短超时（wrapper 截止时间先于 native 等待到期）。
const SHORT_TIMEOUT: Duration = Duration::from_millis(50);

/// 与 `ACQUIRE_TIMEOUT` 同构的 deadpool 原生 Timeouts。
fn native_timeouts() -> Timeouts {
    Timeouts {
        wait: Some(ACQUIRE_TIMEOUT),
        create: Some(ACQUIRE_TIMEOUT),
        recycle: Some(ACQUIRE_TIMEOUT),
    }
}

/// 数据库 URL 序列号，保证同进程内命名共享内存库互不冲突。
static URL_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 一次合同探针的结果行。
#[derive(Debug)]
struct ContractRow {
    /// `own:*` = 外部池自有行为；`canonical:*` = canonical RDBC 统一行为。
    capability: &'static str,
    /// `PASS` / `FAIL` / `UNSUPPORTED_CONFIRMED`。
    status: &'static str,
    detail: String,
}

impl ContractRow {
    fn pass(capability: &'static str, detail: impl Into<String>) -> Self {
        Self {
            capability,
            status: "PASS",
            detail: detail.into(),
        }
    }

    fn unsupported(capability: &'static str, detail: impl Into<String>) -> Self {
        Self {
            capability,
            status: "UNSUPPORTED_CONFIRMED",
            detail: detail.into(),
        }
    }

    fn fail(capability: &'static str, detail: impl Into<String>) -> Self {
        Self {
            capability,
            status: "FAIL",
            detail: detail.into(),
        }
    }
}

/// 单次运行的合同报告。
struct ContractReport {
    profile_id: &'static str,
    feature: &'static str,
    /// 运行时真实取证的后端引擎版本（`select sqlite_version()`）。
    engine_version: String,
    /// 脱敏连接 URL（共享内存库命名 + 参数，无凭据）。
    redacted_url: String,
    /// 外部池 crate 及锁定版本（Cargo.lock 核对）。
    pool_crate: &'static str,
    rows: Vec<ContractRow>,
}

/// 当前平台事实（单平台，不外推）。
fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// 命名共享内存库 URL：多物理连接共享同一进程内 SQLite 库。
fn shared_memory_url(label: &str) -> String {
    let sequence = URL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "sqlite:file:druid96_{label}_{}_{nanos}_{sequence}?mode=memory&cache=shared",
        std::process::id()
    )
}

/// 无法打开的数据库 URL（父目录不存在，mode=rw 不建目录）。
fn unopenable_url(label: &str) -> String {
    let sequence = URL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("sqlite:file:druid96_missing_dir_{label}_{sequence}/db.sqlite?mode=rw")
}

/// 文件库句柄（deadpool 脏连接探针专用；进程内临时文件，Drop 清理）。
///
/// 共享缓存内存库在 dirty-drop 场景会死锁（缺陷 E2），文件库走 rollback
/// journal（RESERVED 锁不阻塞读者），合同语义可正常验证。
struct FileDatabase {
    path: std::path::PathBuf,
    url: String,
}

impl FileDatabase {
    fn new(label: &str) -> Self {
        let sequence = URL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "druid96-{label}-{}-{nanos}-{sequence}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}?mode=rwc", path.display());
        Self { path, url }
    }
}

impl Drop for FileDatabase {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 错误分类串（SqlException 明细或稳定 kind 名）。
fn classification(error: &RdbcError) -> String {
    match error.sql_exception() {
        Some(exception) => format!(
            "SqlException sql_state={:?} code={} message={:?}",
            exception.sql_state(),
            exception.error_code(),
            exception.message()
        ),
        None => format!("{:?}", error.kind()),
    }
}

// ─── canonical RDBC 探针共用 helper（与既有合同测试同款路径）──────────────

async fn execute_update(connection: &mut DruidPooledConnection, sql: &str) {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    statement
        .execute_update(sql, GeneratedKeys::None)
        .await
        .unwrap();
    Statement::close(statement.as_mut()).await.unwrap();
}

/// 执行必失败的 SQL，返回池化连接观察到的原始 RDBC 错误。
async fn probe_update_error(connection: &mut DruidPooledConnection, sql: &str) -> RdbcError {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let error = statement
        .execute_update(sql, GeneratedKeys::None)
        .await
        .unwrap_err();
    Statement::close(statement.as_mut()).await.unwrap();
    error
}

async fn scalar_i64(connection: &mut DruidPooledConnection, sql: &str) -> Option<i64> {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut rows = statement.execute_query(sql).await.unwrap();
    let value = if rows.next().await.unwrap() {
        match rows.value(ColumnIndex::new(1).unwrap()).unwrap() {
            Value::Int(value) => Some(value),
            value => panic!("expected integer scalar, got {value:?}"),
        }
    } else {
        None
    };
    rows.close().await.unwrap();
    Statement::close(statement.as_mut()).await.unwrap();
    value
}

async fn scalar_string(connection: &mut DruidPooledConnection, sql: &str) -> String {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let mut rows = statement.execute_query(sql).await.unwrap();
    assert!(rows.next().await.unwrap());
    let value = match rows.value(ColumnIndex::new(1).unwrap()).unwrap() {
        Value::String(value) => value,
        value => panic!("expected string scalar, got {value:?}"),
    };
    rows.close().await.unwrap();
    Statement::close(statement.as_mut()).await.unwrap();
    value
}

/// 直连 adapter 的物理建连错误（不经任何池），用于创建失败分类对照。
async fn direct_create_error(url: &str) -> RdbcError {
    match SqlxConnectionFactory::new(url).create().await {
        Ok(connection) => {
            drop(connection);
            panic!("expected direct create error for unopenable URL");
        }
        Err(error) => error,
    }
}

/// 直连 adapter 连接，执行必失败 SQL 返回分类对照错误。
async fn direct_statement_error(url: &str, sql: &str) -> RdbcError {
    let mut connection = SqlxConnectionFactory::new(url).create().await.unwrap();
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .unwrap();
    let error = statement
        .execute_update(sql, GeneratedKeys::None)
        .await
        .unwrap_err();
    Statement::close(statement.as_mut()).await.unwrap();
    error
}

/// bb8 原生 get_owned 的错误提取（`PooledConnection` 无 `Debug`，不能用 `unwrap_err`）。
async fn bb8_get_owned_error(pool: &bb8::Pool<SqlxBb8ConnectionManager>) -> RunError<RdbcError> {
    match pool.get_owned().await {
        Ok(lease) => {
            drop(lease);
            panic!("expected native RunError, got an Ok lease");
        }
        Err(error) => error,
    }
}

/// deadpool 原生 timeout_get 的错误提取（`Object` 无 `Debug`，不能用 `unwrap_err`）。
async fn deadpool_timeout_get_error(
    pool: &NativeDeadpoolPool<SqlxDeadpoolConnectionManager>,
    timeouts: &Timeouts,
) -> PoolError<RdbcError> {
    match pool.timeout_get(timeouts).await {
        Ok(lease) => {
            drop(lease);
            panic!("expected native PoolError, got an Ok lease");
        }
        Err(error) => error,
    }
}

// ─── bb8 统一合同 ────────────────────────────────────────────────────────

/// bb8：外部池自有行为（own:*）与 canonical RDBC 统一行为（canonical:*）。
#[tokio::test]
async fn bb8_unified_contract_external_pool_own_and_canonical_rows() {
    let url = shared_memory_url("bb8");
    let pool = SqlxBb8Pool::connect(BB8_PROFILE_ID, &url, POOL_MAX_OPEN, ACQUIRE_TIMEOUT, None)
        .await
        .unwrap();
    // 构建期快照（在任何探针之前，记录 bb8 0.8.6 的惰性建连事实）。
    let built_state = pool.inner().state();
    let mut rows: Vec<ContractRow> = Vec::new();

    // ── own:capacity_status：bb8 原生 State/Statistics 形状 ──
    {
        let lease_a = pool.inner().get_owned().await.unwrap();
        let lease_b = pool.inner().get_owned().await.unwrap();
        let held = pool.inner().state();
        let detail = format!(
            "bb8 State right after build: connections={} idle={} created={} (lazy: Builder \
             min_idle defaults to 0, no eager connect); while holding 2 leases: connections={} \
             idle={} created={}",
            built_state.connections,
            built_state.idle_connections,
            built_state.statistics.connections_created,
            held.connections,
            held.idle_connections,
            held.statistics.connections_created
        );
        let ok =
            built_state.connections == 0 && held.connections == 2 && held.idle_connections == 0;
        drop(lease_a);
        drop(lease_b);
        rows.push(if ok {
            ContractRow::pass("own:capacity_status", detail)
        } else {
            ContractRow::fail("own:capacity_status", detail)
        });
    }

    // ── own:exhaust_timeout_native_error：bb8 原生 RunError::TimedOut ──
    {
        let lease_a = pool.inner().get_owned().await.unwrap();
        let lease_b = pool.inner().get_owned().await.unwrap();
        let started = std::time::Instant::now();
        let native_error = bb8_get_owned_error(pool.inner()).await;
        let elapsed = started.elapsed();
        // bb8 原生错误枚举（wrapper 未做任何 RDBC 映射）：RunError::TimedOut。
        let detail = format!(
            "bb8 native RunError::TimedOut observed after {elapsed:?} (builder \
             connection_timeout=1s); native variant returned unmapped by wrapper"
        );
        drop(lease_a);
        drop(lease_b);
        rows.push(if matches!(native_error, RunError::TimedOut) {
            ContractRow::pass("own:exhaust_timeout_native_error", detail)
        } else {
            ContractRow::fail(
                "own:exhaust_timeout_native_error",
                format!("{detail}; got {native_error:?}"),
            )
        });
    }

    // ── own:health_check_recycle：归还经 is_valid 校验后复用，不重建 ──
    {
        let created_before = pool.inner().state().statistics.connections_created;
        let lease_a = pool.inner().get_owned().await.unwrap();
        let lease_b = pool.inner().get_owned().await.unwrap();
        drop(lease_a);
        drop(lease_b);
        let state = pool.inner().state();
        let detail = format!(
            "after return: idle={} created {created_before}->{} (recycled via \
             ManageConnection::is_valid, not recreated)",
            state.idle_connections, state.statistics.connections_created
        );
        let ok =
            state.idle_connections == 2 && state.statistics.connections_created == created_before;
        rows.push(if ok {
            ContractRow::pass("own:health_check_recycle", detail)
        } else {
            ContractRow::fail("own:health_check_recycle", detail)
        });
    }

    // ── own:close_semantics：bb8 0.8 无 close API（负能量精确边界）──
    // bb8 0.8.6 `Pool` 未提供 close/is_closed（源码核对 bb8-0.8.6/src/api.rs
    // 公开 API 仅 get/get_owned/state）；「pool close 后新请求错误」在 bb8 桥上
    // 不可表达。如实记录 UNSUPPORTED_CONFIRMED，不以 close_pool() 默认 no-op
    // 蒙混成成功。
    rows.push(ContractRow::unsupported(
        "own:close_semantics",
        "bb8 0.8.6 Pool exposes no close/is_closed API (source-verified, compile-time fact); \
         lifecycle is close-by-drop only; wrapper cannot forward any close",
    ));

    // ── own:acquire_create_failure_lazy：惰性建连，首次获取观察失败形态 ──
    // 实测 bb8 0.8.6 build() 惰性（Builder min_idle 默认 None->0）：不可打开的
    // URL 构建成功。首次获取的失败形态按 bb8 自有语义观测：bb8 默认
    // retry_connection=true + NopErrorSink——驱动建连错误进 error sink（默认
    // 丢弃），获取方只看到等待至 connection_timeout 后的 RunError::TimedOut
    // -> RdbcError::AcquireTimeout（boundary，登记缺陷 E1）；若观测到与直连
    // 一致的驱动分类（RunError::User 透传路径）同样记录。
    {
        let bad_url = unopenable_url("bb8");
        let direct_error = direct_create_error(&bad_url).await;
        let constructed = SqlxBb8Pool::connect(
            "bb8-create-failure",
            &bad_url,
            1,
            Duration::from_millis(500),
            None,
        )
        .await;
        match constructed {
            Err(_) => rows.push(ContractRow::fail(
                "own:acquire_create_failure_lazy",
                "bb8 connect unexpectedly failed at construction (observed lazy in 0.8.6)",
            )),
            Ok(lazy_pool) => {
                let acquired = DruidPool::get_timeout(&lazy_pool, Duration::from_millis(500)).await;
                match acquired {
                    Err(error) => {
                        let observed = classification(&error);
                        let detail = format!(
                            "bb8 constructs lazily (Ok at build); first get observed={} \
                             direct-create=[{}]; outcome={} (boundary: retry+NopErrorSink \
                             hides driver create classification from getters, defect E1)",
                            observed,
                            classification(&direct_error),
                            if error.kind() == RdbcErrorKind::AcquireTimeout {
                                "AcquireTimeout after retry window (driver error swallowed)"
                            } else {
                                "driver classification passed through"
                            }
                        );
                        let ok = error.kind() == RdbcErrorKind::AcquireTimeout
                            || observed == classification(&direct_error);
                        rows.push(if ok {
                            ContractRow::pass("own:acquire_create_failure_lazy", detail)
                        } else {
                            ContractRow::fail("own:acquire_create_failure_lazy", detail)
                        });
                    }
                    Ok(_) => rows.push(ContractRow::fail(
                        "own:acquire_create_failure_lazy",
                        "bb8 get unexpectedly succeeded for unopenable URL",
                    )),
                }
            }
        }
    }

    // 引擎版本取证：经 bb8 池化连接查询真实 SQLite 版本（9.3 口径）。
    let engine_version = {
        let mut connection = DruidPool::get(&pool).await.unwrap();
        scalar_string(&mut connection, "select sqlite_version()").await
    };

    // ── canonical:acquire_return_reuse：获取/归还/健康回收后再用 ──
    {
        let created_before = pool.state().create_count;
        let recycle_before = pool.state().recycle_count;
        let mut connection = DruidPool::get(&pool).await.unwrap();
        execute_update(
            &mut connection,
            "CREATE TABLE bb8_unified(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        )
        .await;
        execute_update(
            &mut connection,
            "INSERT INTO bb8_unified(id, name) VALUES (1, 'druid')",
        )
        .await;
        connection.close().await.unwrap();
        let recycle_count = pool.state().recycle_count;
        let mut reused = DruidPool::get(&pool).await.unwrap();
        // 归还的连接经健康检查复用：同一物理连接可见已写入数据，未重建。
        let reused_count = scalar_i64(&mut reused, "SELECT COUNT(*) FROM bb8_unified").await;
        let created_after = pool.state().create_count;
        reused.close().await.unwrap();
        let detail = format!(
            "get->DDL/DML/query->close->get: recycle_count {recycle_before}->{recycle_count} \
             reused_count={} create_count {created_before}->{created_after} (unchanged = \
             health-checked reuse; shared named memory DB keeps data across recycle)",
            reused_count.unwrap_or_default()
        );
        let ok = recycle_count == recycle_before + 1
            && reused_count == Some(1)
            && created_before == created_after;
        rows.push(if ok {
            ContractRow::pass("canonical:acquire_return_reuse", detail)
        } else {
            ContractRow::fail("canonical:acquire_return_reuse", detail)
        });
    }

    // ── canonical:exhaust_timeout_classification：统一 AcquireTimeout 分类 ──
    {
        let held_a = DruidPool::get(&pool).await.unwrap();
        let held_b = DruidPool::get(&pool).await.unwrap();
        let error = DruidPool::get_timeout(&pool, SHORT_TIMEOUT)
            .await
            .unwrap_err();
        let detail = format!(
            "held 2/{POOL_MAX_OPEN} leases via trait get(); get_timeout({SHORT_TIMEOUT:?}) \
             classification={} (native RunError::TimedOut -> RdbcError::AcquireTimeout)",
            classification(&error)
        );
        let ok = error.kind() == RdbcErrorKind::AcquireTimeout
            && matches!(error, RdbcError::AcquireTimeout);
        drop(held_a);
        drop(held_b);
        rows.push(if ok {
            ContractRow::pass("canonical:exhaust_timeout_classification", detail)
        } else {
            ContractRow::fail("canonical:exhaust_timeout_classification", detail)
        });
    }

    // ── canonical:error_passthrough_sqlstate：驱动错误分类经池保持 ──
    {
        let bad_sql = "SELECT * FROM missing_unified_contract_table";
        let mut connection = DruidPool::get(&pool).await.unwrap();
        let pooled_error = probe_update_error(&mut connection, bad_sql).await;
        // 失败 SQL 不应污染连接：同一连接继续可用（错误可恢复）。
        let recovery = scalar_i64(&mut connection, "SELECT 1").await;
        connection.close().await.unwrap();
        let direct_error = direct_statement_error(&url, bad_sql).await;
        let detail = format!(
            "invalid SQL via pooled connection: pooled=[{}] direct=[{}] \
             same-lease-after-error usable={}",
            classification(&pooled_error),
            classification(&direct_error),
            recovery.is_some()
        );
        let ok =
            classification(&pooled_error) == classification(&direct_error) && recovery.is_some();
        rows.push(if ok {
            ContractRow::pass("canonical:error_passthrough_sqlstate", detail)
        } else {
            ContractRow::fail("canonical:error_passthrough_sqlstate", detail)
        });
    }

    // ── canonical:dirty_drop_discard：脏连接丢弃 + 替换连接健康 ──
    {
        let mut connection = DruidPool::get(&pool).await.unwrap();
        connection.set_auto_commit(false).await.unwrap();
        execute_update(
            &mut connection,
            "INSERT INTO bb8_unified(id, name) VALUES (2, 'dirty')",
        )
        .await;
        drop(connection);
        let state = pool.state();
        let mut replacement = DruidPool::get(&pool).await.unwrap();
        let rollback_count = scalar_i64(&mut replacement, "SELECT COUNT(*) FROM bb8_unified").await;
        replacement.close().await.unwrap();
        let detail = format!(
            "dirty drop (open tx + insert, no commit): discard_count={} destroy_count={} \
             rows_after_return={} (dirty row rolled back, druid row intact; replacement served \
             from idle or fresh physical connection)",
            state.discard_count,
            state.destroy_count,
            rollback_count.unwrap_or_default()
        );
        let ok = state.discard_count == 1 && state.destroy_count == 1 && rollback_count == Some(1);
        rows.push(if ok {
            ContractRow::pass("canonical:dirty_drop_discard", detail)
        } else {
            ContractRow::fail("canonical:dirty_drop_discard", detail)
        });
    }

    // ── canonical:close_semantics：trait close_pool() 默认 no-op（边界）──
    {
        DruidPool::close_pool(&pool).await;
        let mut connection = DruidPool::get(&pool).await.unwrap();
        let still_usable = scalar_i64(&mut connection, "SELECT 1").await;
        connection.close().await.unwrap();
        let detail = format!(
            "trait close_pool() is documented no-op for external pools and pool stays usable \
             (probe={}); bb8 wrapper has no inherent close: unified close-after-close error \
             cannot be exercised on bb8 (close-by-drop only)",
            still_usable.is_some()
        );
        rows.push(if still_usable.is_some() {
            ContractRow::unsupported("canonical:close_semantics", detail)
        } else {
            ContractRow::fail("canonical:close_semantics", detail)
        });
    }

    let report = ContractReport {
        profile_id: BB8_PROFILE_ID,
        feature: "sqlx-bb8",
        engine_version,
        redacted_url: url,
        pool_crate: "bb8/0.8.6",
        rows,
    };
    finish_report(&report, "BB8-UNIFIED-CONTRACT");
}

// ─── deadpool 统一合同 ──────────────────────────────────────────────────

/// deadpool：外部池自有行为（own:*）与 canonical RDBC 统一行为（canonical:*）。
#[tokio::test]
async fn deadpool_unified_contract_external_pool_own_and_canonical_rows() {
    let url = shared_memory_url("deadpool");
    let pool = SqlxDeadpoolPool::connect(
        DEADPOOL_PROFILE_ID,
        &url,
        POOL_MAX_OPEN,
        ACQUIRE_TIMEOUT,
        None,
    )
    .unwrap();
    // 构建期快照（在任何探针之前，记录 deadpool 的惰性建连事实）。
    let built_status = pool.inner().status();
    let mut rows: Vec<ContractRow> = Vec::new();

    // ── own:timeouts_config：deadpool 原生 Timeouts 配置可见 ──
    {
        let timeouts = pool.inner().timeouts();
        let detail = format!(
            "deadpool Timeouts wait={:?} create={:?} recycle={:?} (runtime=Tokio1 from builder)",
            timeouts.wait, timeouts.create, timeouts.recycle
        );
        let ok = timeouts.wait == Some(ACQUIRE_TIMEOUT)
            && timeouts.create == Some(ACQUIRE_TIMEOUT)
            && timeouts.recycle == Some(ACQUIRE_TIMEOUT);
        rows.push(if ok {
            ContractRow::pass("own:timeouts_config", detail)
        } else {
            ContractRow::fail("own:timeouts_config", detail)
        });
    }

    // ── own:capacity_status：deadpool 惰性建连 + 原生 Status 形状 ──
    {
        let lease_a = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        let lease_b = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        let held = pool.inner().status();
        let detail = format!(
            "deadpool Status right after build: size={} available={} max_size={} (lazy, no \
             eager connect); while holding 2 leases: size={} available={} waiting={}",
            built_status.size,
            built_status.available,
            built_status.max_size,
            held.size,
            held.available,
            held.waiting
        );
        let ok = built_status.size == 0 && held.size == 2 && held.available == 0;
        drop(lease_a);
        drop(lease_b);
        rows.push(if ok {
            ContractRow::pass("own:capacity_status", detail)
        } else {
            ContractRow::fail("own:capacity_status", detail)
        });
    }

    // ── own:exhaust_timeout_native_error：deadpool 原生 PoolError::Timeout ──
    {
        let lease_a = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        let lease_b = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        let short = Timeouts {
            wait: Some(SHORT_TIMEOUT),
            create: Some(SHORT_TIMEOUT),
            recycle: Some(SHORT_TIMEOUT),
        };
        let native_error = deadpool_timeout_get_error(pool.inner(), &short).await;
        let detail = "deadpool native PoolError::Timeout(TimeoutType::Wait) observed; native \
                      variant returned unmapped by wrapper"
            .to_owned();
        drop(lease_a);
        drop(lease_b);
        rows.push(
            if matches!(native_error, PoolError::Timeout(TimeoutType::Wait)) {
                ContractRow::pass("own:exhaust_timeout_native_error", detail)
            } else {
                ContractRow::fail(
                    "own:exhaust_timeout_native_error",
                    format!("{detail}; got {native_error:?}"),
                )
            },
        );
    }

    // ── own:health_check_recycle：Manager::recycle 校验后复用，不重建 ──
    {
        let created_before = pool.inner().manager().create_count();
        let lease_a = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        let lease_b = pool.inner().timeout_get(&native_timeouts()).await.unwrap();
        drop(lease_a);
        drop(lease_b);
        let status = pool.inner().status();
        let created_after = pool.inner().manager().create_count();
        let detail = format!(
            "after return: available={} manager.create_count {created_before}->{created_after} \
             (recycled via Manager::recycle validate, not recreated)",
            status.available
        );
        let ok = status.available == 2 && created_after == created_before;
        rows.push(if ok {
            ContractRow::pass("own:health_check_recycle", detail)
        } else {
            ContractRow::fail("own:health_check_recycle", detail)
        });
    }

    // ── own:close_semantics：deadpool 原生 close/is_closed/Closed ──
    // 用独立小池验证原生 close，不影响主池后续 canonical 探针。
    {
        let close_pool_url = shared_memory_url("deadpool-own-close");
        let close_pool = SqlxDeadpoolPool::connect(
            "deadpool-own-close",
            &close_pool_url,
            1,
            ACQUIRE_TIMEOUT,
            None,
        )
        .unwrap();
        let lease = close_pool
            .inner()
            .timeout_get(&native_timeouts())
            .await
            .unwrap();
        close_pool.inner().close();
        let closed_now = close_pool.inner().is_closed();
        // 已借出对象不受 close 影响（resize(0)+semaphore close 只影响获取）。
        let in_flight_usable = lease.as_ref().as_ref().is_closed() == Ok(false);
        let next_get = deadpool_timeout_get_error(close_pool.inner(), &native_timeouts()).await;
        let detail = format!(
            "native close(): is_closed={closed_now} in_flight_usable={in_flight_usable} \
             next get=PoolError::Closed ({}); checked-out object returned after close is \
             slotted back by return_object and only dropped when the pool itself drops",
            matches!(next_get, PoolError::Closed)
        );
        drop(lease);
        let ok = closed_now && in_flight_usable && matches!(next_get, PoolError::Closed);
        rows.push(if ok {
            ContractRow::pass("own:close_semantics", detail)
        } else {
            ContractRow::fail("own:close_semantics", detail)
        });
    }

    // ── own:acquire_create_failure_lazy：惰性建连，首次获取透传驱动分类 ──
    {
        let bad_url = unopenable_url("deadpool");
        let direct_error = direct_create_error(&bad_url).await;
        let constructed = SqlxDeadpoolPool::connect(
            "deadpool-create-failure",
            &bad_url,
            1,
            Duration::from_millis(500),
            None,
        );
        match constructed {
            Err(_) => rows.push(ContractRow::fail(
                "own:acquire_create_failure_lazy",
                "deadpool connect unexpectedly failed at construction (expected lazy)",
            )),
            Ok(lazy_pool) => {
                let acquired = DruidPool::get_timeout(&lazy_pool, Duration::from_millis(500)).await;
                match acquired {
                    Err(error) => {
                        let detail = format!(
                            "deadpool constructs lazily (Ok at build); first get surfaces create \
                             classification preserved vs direct adapter: pool=[{}] direct=[{}]",
                            classification(&error),
                            classification(&direct_error)
                        );
                        let ok = classification(&error) == classification(&direct_error);
                        rows.push(if ok {
                            ContractRow::pass("own:acquire_create_failure_lazy", detail)
                        } else {
                            ContractRow::fail("own:acquire_create_failure_lazy", detail)
                        });
                    }
                    Ok(_) => rows.push(ContractRow::fail(
                        "own:acquire_create_failure_lazy",
                        "deadpool get unexpectedly succeeded for unopenable URL",
                    )),
                }
            }
        }
    }

    // 引擎版本取证：经 deadpool 池化连接查询真实 SQLite 版本（9.3 口径）。
    let engine_version = {
        let mut connection = DruidPool::get(&pool).await.unwrap();
        scalar_string(&mut connection, "select sqlite_version()").await
    };

    // ── canonical:acquire_return_reuse：获取/归还/健康回收后再用 ──
    {
        let created_before = pool.state().create_count;
        let recycle_before = pool.state().recycle_count;
        let mut connection = DruidPool::get(&pool).await.unwrap();
        execute_update(
            &mut connection,
            "CREATE TABLE deadpool_unified(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        )
        .await;
        execute_update(
            &mut connection,
            "INSERT INTO deadpool_unified(id, name) VALUES (1, 'druid')",
        )
        .await;
        connection.close().await.unwrap();
        let recycle_count = pool.state().recycle_count;
        let mut reused = DruidPool::get(&pool).await.unwrap();
        let reused_count = scalar_i64(&mut reused, "SELECT COUNT(*) FROM deadpool_unified").await;
        let created_after = pool.state().create_count;
        reused.close().await.unwrap();
        let detail = format!(
            "get->DDL/DML/query->close->get: recycle_count {recycle_before}->{recycle_count} \
             reused_count={} create_count {created_before}->{created_after} (unchanged = \
             health-checked reuse; shared named memory DB keeps data across recycle)",
            reused_count.unwrap_or_default()
        );
        let ok = recycle_count == recycle_before + 1
            && reused_count == Some(1)
            && created_before == created_after;
        rows.push(if ok {
            ContractRow::pass("canonical:acquire_return_reuse", detail)
        } else {
            ContractRow::fail("canonical:acquire_return_reuse", detail)
        });
    }

    // ── canonical:exhaust_timeout_classification：统一 AcquireTimeout 分类 ──
    {
        let held_a = DruidPool::get(&pool).await.unwrap();
        let held_b = DruidPool::get(&pool).await.unwrap();
        let error = DruidPool::get_timeout(&pool, SHORT_TIMEOUT)
            .await
            .unwrap_err();
        let detail = format!(
            "held 2/{POOL_MAX_OPEN} leases via trait get(); get_timeout({SHORT_TIMEOUT:?}) \
             classification={} (native PoolError::Timeout -> RdbcError::AcquireTimeout)",
            classification(&error)
        );
        let ok = error.kind() == RdbcErrorKind::AcquireTimeout
            && matches!(error, RdbcError::AcquireTimeout);
        drop(held_a);
        drop(held_b);
        rows.push(if ok {
            ContractRow::pass("canonical:exhaust_timeout_classification", detail)
        } else {
            ContractRow::fail("canonical:exhaust_timeout_classification", detail)
        });
    }

    // ── canonical:error_passthrough_sqlstate：驱动错误分类经池保持 ──
    {
        let bad_sql = "SELECT * FROM missing_unified_contract_table";
        let mut connection = DruidPool::get(&pool).await.unwrap();
        let pooled_error = probe_update_error(&mut connection, bad_sql).await;
        let recovery = scalar_i64(&mut connection, "SELECT 1").await;
        connection.close().await.unwrap();
        let direct_error = direct_statement_error(&url, bad_sql).await;
        let detail = format!(
            "invalid SQL via pooled connection: pooled=[{}] direct=[{}] \
             same-lease-after-error usable={}",
            classification(&pooled_error),
            classification(&direct_error),
            recovery.is_some()
        );
        let ok =
            classification(&pooled_error) == classification(&direct_error) && recovery.is_some();
        rows.push(if ok {
            ContractRow::pass("canonical:error_passthrough_sqlstate", detail)
        } else {
            ContractRow::fail("canonical:error_passthrough_sqlstate", detail)
        });
    }

    // ── canonical:dirty_drop_discard：脏连接丢弃 + 替换连接健康 ──
    // 本探针使用**文件库**：deadpool 自有语义是「取出时才 recycle」——脏连接
    // （携带未提交事务）先回池、下次取出时才被拒绝丢弃；在共享缓存内存库上，
    // 该未提交事务持有共享缓存表级锁，replacement 查询命中 sqlx 的
    // SQLITE_LOCKED_SHAREDCACHE -> unlock_notify 无限等待，与被丢弃连接的延迟
    // 物理关闭互等，实测**死锁**（250ms drain + yield 亦不解；登记缺陷 E2）。
    // 文件库走 rollback journal（RESERVED 锁不阻塞读者），合同语义可正常验证；
    // bb8 桥同一探针在共享缓存库上直接通过（归还时 has_broken 即毁，无锁窗口）。
    {
        let database = FileDatabase::new("deadpool-dirty-drop");
        let file_pool = SqlxDeadpoolPool::connect(
            "deadpool-dirty-file",
            &database.url,
            1,
            ACQUIRE_TIMEOUT,
            None,
        )
        .unwrap();
        let mut connection = DruidPool::get(&file_pool).await.unwrap();
        execute_update(
            &mut connection,
            "CREATE TABLE deadpool_dirty(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        )
        .await;
        execute_update(
            &mut connection,
            "INSERT INTO deadpool_dirty(id, name) VALUES (1, 'druid')",
        )
        .await;
        connection.close().await.unwrap();
        let mut connection = DruidPool::get(&file_pool).await.unwrap();
        connection.set_auto_commit(false).await.unwrap();
        execute_update(
            &mut connection,
            "INSERT INTO deadpool_dirty(id, name) VALUES (2, 'dirty')",
        )
        .await;
        drop(connection);
        let mut replacement = DruidPool::get(&file_pool).await.unwrap();
        let rollback_count =
            scalar_i64(&mut replacement, "SELECT COUNT(*) FROM deadpool_dirty").await;
        // deadpool 自有语义：recycle 拒绝发生在「取出时」，destroy（manager
        // rejection）计数在 replacement get 之后才可观察。
        let state = file_pool.state();
        replacement.close().await.unwrap();
        let detail = format!(
            "dirty drop (open tx + insert, no commit, file-backed DB): discard_count={} \
             destroy_count={} rows_after_return={} (dirty row invisible/rolled back, druid row \
             intact; shared-cache variant deadlocks, defect E2)",
            state.discard_count,
            state.destroy_count,
            rollback_count.unwrap_or_default()
        );
        let ok = state.discard_count == 1 && state.destroy_count == 1 && rollback_count == Some(1);
        rows.push(if ok {
            ContractRow::pass("canonical:dirty_drop_discard", detail)
        } else {
            ContractRow::fail("canonical:dirty_drop_discard", detail)
        });
    }

    // ── canonical:close_semantics：wrapper close() 后新请求 PoolClosed ──
    {
        let mut in_flight = DruidPool::get(&pool).await.unwrap();
        execute_update(
            &mut in_flight,
            "CREATE TABLE deadpool_close_probe(id INTEGER PRIMARY KEY)",
        )
        .await;
        // 桥接自有 close()（非 trait 默认 no-op）。
        pool.close();
        // 在飞租约不受 close 影响：仍可执行 DML，归还后不再回池。
        execute_update(
            &mut in_flight,
            "INSERT INTO deadpool_close_probe(id) VALUES (1)",
        )
        .await;
        let in_flight_usable =
            scalar_i64(&mut in_flight, "SELECT COUNT(*) FROM deadpool_close_probe").await;
        drop(in_flight);
        let closed_flag = pool.state().closed;
        let next_get = DruidPool::get(&pool).await.unwrap_err();
        // trait close_pool() 仍是默认 no-op（未接线到桥接自有 close）。
        DruidPool::close_pool(&pool).await;
        let detail = format!(
            "wrapper close(): in_flight_usable={} state.closed={} next get={} (mapped from \
             native PoolError::Closed); trait close_pool() remains no-op default so \
             trait-object consumers cannot close this pool (defect E3)",
            in_flight_usable.unwrap_or_default(),
            closed_flag,
            classification(&next_get)
        );
        let ok =
            in_flight_usable == Some(1) && closed_flag && matches!(next_get, RdbcError::PoolClosed);
        rows.push(if ok {
            ContractRow::pass("canonical:close_semantics", detail)
        } else {
            ContractRow::fail("canonical:close_semantics", detail)
        });
    }

    let report = ContractReport {
        profile_id: DEADPOOL_PROFILE_ID,
        feature: "sqlx-deadpool",
        engine_version,
        redacted_url: url,
        pool_crate: "deadpool/0.12.3",
        rows,
    };
    finish_report(&report, "DEADPOOL-UNIFIED-CONTRACT");
}

// ─── 报告裁决与产物写入（与 9.4 采集器同纪律）────────────────────────────

/// 汇总裁决：打印每行证据；存在 FAIL 即失败且不写产物。
fn finish_report(report: &ContractReport, tag: &str) {
    for row in &report.rows {
        println!(
            "{tag} ROW profile={} capability={} status={} detail={}",
            report.profile_id, row.capability, row.status, row.detail
        );
    }
    let failures: Vec<String> = report
        .rows
        .iter()
        .filter(|row| row.status == "FAIL")
        .map(|row| format!("{}: {} ({})", row.capability, row.status, row.detail))
        .collect();
    if failures.is_empty() {
        match write_artifacts(report) {
            Ok((tsv, json)) => println!(
                "{tag} PASS profile={} engine={} pool_crate={} rows={} platform={} url={} \
                 tsv={} json={}",
                report.profile_id,
                report.engine_version,
                report.pool_crate,
                report.rows.len(),
                platform(),
                report.redacted_url,
                tsv.display(),
                json.display(),
            ),
            Err(error) => panic!("{tag} artifact write failed: {error}"),
        }
    } else {
        panic!(
            "{tag} FAIL profile={} {}",
            report.profile_id,
            failures.join("; ")
        );
    }
}

/// 仓库根目录（`crates/druid-wrapper` 上两级）。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("仓库根目录定位")
        .to_path_buf()
}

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

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)
        .map_err(|error| format!("write {} failed: {error}", temporary.display()))?;
    fs::rename(&temporary, path)
        .map_err(|error| format!("rename {} failed: {error}", path.display()))
}

/// 写 TSV + 环境 JSON 产物（原子替换；9.3 同列）。
fn write_artifacts(report: &ContractReport) -> Result<(PathBuf, PathBuf), String> {
    let dir = repo_root().join(ARTIFACT_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("create dir failed: {error}"))?;

    let mut tsv = String::from(
        "profile_id\tproduct_version\tfeature\tplatform\tcapability\tstatus\tdetail\n",
    );
    let product_version = format!("SQLite {}", report.engine_version);
    for row in &report.rows {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            report.profile_id,
            product_version,
            report.feature,
            platform(),
            row.capability,
            row.status,
            row.detail.replace(['\t', '\n'], " "),
        );
    }
    let tsv_path = dir.join(format!("{}-external-pool-results.tsv", report.profile_id));
    write_atomic(&tsv_path, &tsv)?;

    let entries = [
        ("profile_id", report.profile_id),
        ("product_name", "SQLite"),
        ("product_version", report.engine_version.as_str()),
        ("feature", report.feature),
        ("platform", &platform()),
        ("connection_url_redacted", report.redacted_url.as_str()),
        ("connection_class", "native-embedded-engine"),
        ("url_scheme", "sqlite:file:...?mode=memory&cache=shared"),
        ("source", "embedded-sqlite-via-sqlx"),
        ("pool_crate_locked", report.pool_crate),
        (
            "row_groups",
            "own:*=external-pool-native-behavior; canonical:*=druid-rdbc-unified-behavior",
        ),
    ];
    let mut json = String::from("{\n");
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
    let json_path = dir.join(format!("{}-external-pool-env.json", report.profile_id));
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}
