//! JDBC Agent 真实后端 XA 矩阵（任务 9.5）：对 H2 2.1.214 的真实 XADataSource
//! 执行 start/end/prepare/commit/rollback/recover 全链路，并以数据库终态断言。
//!
//! 覆盖矩阵（全部真实 JVM + 真实 H2，无 mock）：
//! 1. 两阶段 commit → 行真实可见；recover 不再列出该 XID；
//! 2. prepare 后 rollback → 行真实不可见；recover 不再列出；
//! 3. 一阶段 commit（未 prepare）→ 行真实可见；
//! 4. 跨 session 恢复（发起 session 保持打开）：新 session recover 列出字节精确
//!    的 XID 并 commit → 行真实可见（H2 支持的真实跨 session 恢复形态）；
//! 5. 跨 session 回滚：新 session recover + rollback → 行真实不可见；
//! 6. 边界：prepare 后关闭发起 session，H2 丢弃 in-doubt 分支（与 PostgreSQL
//!    的 PREPARE TRANSACTION 语义相反）；新 session recover 为空，commit 报
//!    精确的 90129 TRANSACTION_NOT_FOUND —— 如实断言该后端边界；
//! 7. 负能力：未知 XID 的 commit/prepare/end 返回精确错误；rollback/forget 为
//!    H2 宽容 no-op；setTransactionTimeout 返回 false；
//! 8. TMJOIN/TMRESUME 分支标志真实可用。
//!
//! H2 行为证据：`.agent-tmp/xa_real_matrix_probe/`（XaProbe/XaProbe2 实跑输出，
//! 2026-11-08，H2 2.1.214 + JDK 17）。
#![cfg(feature = "jdbc-agent")]

use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    XaConnection, XaDataSource, XaErrorCode, XaFlags, XaPrepareResult, XaResource, Xid,
};
use druid_rdbc::error::RdbcError;
use druid_rdbc::types::Value;
use druid_wrapper::jdbc_agent::{JdbcAgentOptions, JdbcAgentXaDataSource};
use serde_json::{json, Map};
use std::path::PathBuf;
use std::time::Duration;

/// 构造指向真实 H2 2.1.214 的显式 XA 数据源；环境变量缺失时返回 None 静默跳过。
///
/// 每个测试用独立的 `runtime_identity(name, "local", "isolated")` 隔离 JVM；
/// 同一测试内的多个 XA session 复用同一 JVM（同一 mem 数据库）。
fn h2_xa_data_source(identity: &str) -> Option<JdbcAgentXaDataSource> {
    let agent_jar = std::env::var_os("DRUID_JDBC_AGENT_JAR")?;
    let driver_jar = std::env::var_os("DRUID_JDBC_DRIVER_JAR")?;
    let java = std::env::var_os("DRUID_JAVA_EXECUTABLE").unwrap_or_else(|| "java".into());
    let options =
        JdbcAgentOptions::java(java, [PathBuf::from(agent_jar), PathBuf::from(driver_jar)])
            .expect("Java classpath must be representable on this platform");
    let options = options
        .runtime_identity(identity, "local", "isolated")
        .request_timeout(Duration::from_secs(60));
    Some(
        JdbcAgentXaDataSource::new("org.h2.jdbcx.JdbcDataSource", Map::new(), options)
            .expect("explicit H2 XADataSource class must be accepted")
            .property(
                "url",
                json!(format!("jdbc:h2:mem:{identity};DB_CLOSE_DELAY=-1")),
            )
            .property("user", json!("sa"))
            .property("password", json!("")),
    )
}

/// 查询矩阵表在数据库中的真实可见行数（终态断言的唯一入口）。
async fn visible_row_count(connection: &mut Box<dyn Connection>, predicate: &str) -> i64 {
    let rows = connection
        .fetch(
            &format!("SELECT COUNT(*) FROM t_xa_real_matrix WHERE {predicate}"),
            Vec::new(),
        )
        .await
        .expect("terminal-state count query must run on real H2");
    match &rows[0].values[0] {
        Value::Int(count) => *count,
        other => panic!("H2 COUNT(*) must surface a numeric value, got {other:?}"),
    }
}

/// 在真实 H2 上建矩阵表；返回打开的 owner 与逻辑租约。
async fn open_matrix_table(
    source: &JdbcAgentXaDataSource,
) -> (Box<dyn XaConnection>, Box<dyn Connection>) {
    let mut owner = source
        .xa_connection()
        .await
        .expect("real H2 must negotiate an XA-capable Agent session");
    let mut connection = owner
        .connection()
        .await
        .expect("XA owner must issue a logical RDBC lease");
    connection
        .exec(
            // 同一测试内的验证 session 复用同一 mem 数据库（DB_CLOSE_DELAY=-1），
            // H2 未加引号的标识符按大写解析，因此用 IF NOT EXISTS 保持幂等。
            "CREATE TABLE IF NOT EXISTS t_xa_real_matrix(id INT PRIMARY KEY, payload VARCHAR(64))",
            Vec::new(),
        )
        .await
        .expect("matrix table creation must run on real H2");
    (owner, connection)
}

/// 执行完整分支前半段：start → SQL 写入加入分支 → end(TMSUCCESS) → prepare。
async fn drive_branch_to_prepared(
    owner: &mut Box<dyn XaConnection>,
    connection: &mut Box<dyn Connection>,
    xid: &Xid,
    insert_sql: &str,
) {
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .start(xid, XaFlags::TMNOFLAGS)
        .await
        .expect("branch start must succeed on real H2");
    connection
        .exec(insert_sql, Vec::new())
        .await
        .expect("branch SQL write must join the XA branch");
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .end(xid, XaFlags::TMSUCCESS)
        .await
        .expect("branch end must succeed on real H2");
    let vote = owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .prepare(xid)
        .await
        .expect("branch prepare must succeed on real H2");
    assert_eq!(vote, XaPrepareResult::Ok, "written branch must vote Ok");
}

/// 关闭逻辑租约再关闭 owner（即关闭 Agent session 与底层 XAConnection）。
async fn close_session(connection: &mut Box<dyn Connection>, owner: &mut Box<dyn XaConnection>) {
    connection
        .close()
        .await
        .expect("logical lease must close before its XA owner");
    owner
        .close()
        .await
        .expect("closing the owner must close the Agent session");
}

#[tokio::test]
async fn two_phase_commit_through_agent_makes_row_visible_and_recover_reports_no_pending_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_two_phase_commit") else {
        return;
    };
    let (mut owner, mut connection) = open_matrix_table(&source).await;
    let committed = Xid::new(
        0x4452_5549,
        b"rm-two-phase-g".to_vec(),
        b"rm-two-phase-b".to_vec(),
    )
    .expect("commit Xid must satisfy the standard limits");

    drive_branch_to_prepared(
        &mut owner,
        &mut connection,
        &committed,
        "INSERT INTO t_xa_real_matrix(id, payload) VALUES (1, 'two-phase-committed')",
    )
    .await;
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .commit(&committed, false)
        .await
        .expect("phase-two commit must succeed on real H2");

    // 数据库终态：提交的行在全新 session 中真实可见。
    let (mut verifier, mut verify_connection) = open_matrix_table(&source).await;
    assert_eq!(
        visible_row_count(&mut verify_connection, "id = 1").await,
        1,
        "committed branch row must be visible from an independent session"
    );
    // 提交后 recover 不再列出该 XID。
    let pending = verifier
        .xa_resource()
        .expect("verifier must expose its XA resource")
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("recover scan must succeed on real H2");
    assert!(
        !pending.contains(&committed),
        "committed xid must not be recovered: {pending:?}"
    );
    close_session(&mut verify_connection, &mut verifier).await;
    close_session(&mut connection, &mut owner).await;
}

#[tokio::test]
async fn rollback_after_prepare_keeps_row_invisible_and_recover_reports_no_pending_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_prepare_rollback") else {
        return;
    };
    let (mut owner, mut connection) = open_matrix_table(&source).await;
    let rolled_back = Xid::new(
        0x4452_5549,
        b"rm-rollback-g".to_vec(),
        b"rm-rollback-b".to_vec(),
    )
    .expect("rollback Xid must satisfy the standard limits");

    drive_branch_to_prepared(
        &mut owner,
        &mut connection,
        &rolled_back,
        "INSERT INTO t_xa_real_matrix(id, payload) VALUES (2, 'rolled-back-row')",
    )
    .await;
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .rollback(&rolled_back)
        .await
        .expect("phase-two rollback must succeed on real H2");

    let (mut verifier, mut verify_connection) = open_matrix_table(&source).await;
    assert_eq!(
        visible_row_count(&mut verify_connection, "id = 2").await,
        0,
        "rolled-back branch row must be invisible from an independent session"
    );
    assert_eq!(
        visible_row_count(&mut verify_connection, "TRUE").await,
        0,
        "the whole matrix table must stay empty after rollback"
    );
    let pending = verifier
        .xa_resource()
        .expect("verifier must expose its XA resource")
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("recover scan must succeed on real H2");
    assert!(
        !pending.contains(&rolled_back),
        "rolled-back xid must not be recovered: {pending:?}"
    );
    close_session(&mut verify_connection, &mut verifier).await;
    close_session(&mut connection, &mut owner).await;
}

#[tokio::test]
async fn one_phase_commit_without_prepare_commits_the_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_one_phase") else {
        return;
    };
    let (mut owner, mut connection) = open_matrix_table(&source).await;
    let one_phase = Xid::new(
        0x4452_5549,
        b"rm-one-phase-g".to_vec(),
        b"rm-one-phase-b".to_vec(),
    )
    .expect("one-phase Xid must satisfy the standard limits");

    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .start(&one_phase, XaFlags::TMNOFLAGS)
        .await
        .expect("branch start must succeed on real H2");
    connection
        .exec(
            "INSERT INTO t_xa_real_matrix(id, payload) VALUES (3, 'one-phase-committed')",
            Vec::new(),
        )
        .await
        .expect("branch SQL write must join the XA branch");
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .end(&one_phase, XaFlags::TMSUCCESS)
        .await
        .expect("branch end must succeed on real H2");
    owner
        .xa_resource()
        .expect("XA resource must stay attached to the owner")
        .commit(&one_phase, true)
        .await
        .expect("one-phase commit must succeed on real H2");

    let (mut verifier, mut verify_connection) = open_matrix_table(&source).await;
    assert_eq!(
        visible_row_count(&mut verify_connection, "id = 3").await,
        1,
        "one-phase committed row must be visible from an independent session"
    );
    close_session(&mut verify_connection, &mut verifier).await;
    close_session(&mut connection, &mut owner).await;
}

/// 跨 session 恢复（H2 支持的真实形态）：发起 session 保持打开，全新 session
/// recover 列出字节精确的 XID 并完成第二阶段 commit，终态真实可见。
#[tokio::test]
async fn recovery_session_recovers_prepared_xid_and_commit_completes_the_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_cross_commit") else {
        return;
    };
    let (mut preparer, mut prepare_connection) = open_matrix_table(&source).await;
    let in_doubt = Xid::new(
        0x4452_5549,
        b"rm-cross-commit-g".to_vec(),
        b"rm-cross-commit-b".to_vec(),
    )
    .expect("in-doubt Xid must satisfy the standard limits");
    drive_branch_to_prepared(
        &mut preparer,
        &mut prepare_connection,
        &in_doubt,
        "INSERT INTO t_xa_real_matrix(id, payload) VALUES (4, 'cross-session-committed')",
    )
    .await;

    // 全新 Agent session（同一 JVM、同一 mem 数据库、全新 XAConnection）。
    let mut recovery_owner = source
        .xa_connection()
        .await
        .expect("recovery session must negotiate its own XA Agent session");
    let mut recovery_connection = recovery_owner
        .connection()
        .await
        .expect("recovery owner must issue its own logical lease");

    // 两个 session 来自同一 XADataSource → 必须报告同一资源管理器身份。
    let preparer_resource: &mut dyn XaResource = preparer
        .xa_resource()
        .expect("preparer must expose its XA resource");
    let recovery_resource: &mut dyn XaResource = recovery_owner
        .xa_resource()
        .expect("recovery owner must expose its XA resource");
    assert!(
        recovery_resource
            .is_same_rm(preparer_resource)
            .await
            .expect("same-RM comparison must succeed on real H2"),
        "sessions of one XADataSource must share the resource manager identity"
    );

    let recovered = recovery_resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("recovery session must list the prepared branch");
    assert_eq!(
        recovered,
        vec![in_doubt.clone()],
        "recover must return the prepared XID byte-exact across sessions"
    );
    recovery_resource
        .commit(&in_doubt, false)
        .await
        .expect("recovery session must complete phase-two commit");

    // 终态：行由 recovery session 查询真实可见；扫描不再列出该 XID。
    assert_eq!(
        visible_row_count(&mut recovery_connection, "id = 4").await,
        1,
        "cross-session committed row must be visible in the recovery session"
    );
    let payload = recovery_connection
        .fetch(
            "SELECT payload FROM t_xa_real_matrix WHERE id = 4",
            Vec::new(),
        )
        .await
        .expect("payload query must run after cross-session commit");
    assert_eq!(
        payload[0].values[0],
        Value::String("cross-session-committed".to_owned())
    );
    let pending = recovery_resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("post-commit recover scan must succeed");
    assert!(
        pending.is_empty(),
        "no pending branch may remain after phase-two commit: {pending:?}"
    );

    close_session(&mut recovery_connection, &mut recovery_owner).await;
    close_session(&mut prepare_connection, &mut preparer).await;
}

/// 跨 session 回滚：全新 session recover 列出 prepared XID 并 rollback，
/// 终态行真实不可见且扫描清空。
#[tokio::test]
async fn recovery_session_recovers_prepared_xid_and_rollback_discards_the_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_cross_rollback") else {
        return;
    };
    let (mut preparer, mut prepare_connection) = open_matrix_table(&source).await;
    let in_doubt = Xid::new(
        0x4452_5549,
        b"rm-cross-rollback-g".to_vec(),
        b"rm-cross-rollback-b".to_vec(),
    )
    .expect("in-doubt Xid must satisfy the standard limits");
    drive_branch_to_prepared(
        &mut preparer,
        &mut prepare_connection,
        &in_doubt,
        "INSERT INTO t_xa_real_matrix(id, payload) VALUES (5, 'cross-session-rolled-back')",
    )
    .await;

    let mut recovery_owner = source
        .xa_connection()
        .await
        .expect("recovery session must negotiate its own XA Agent session");
    let mut recovery_connection = recovery_owner
        .connection()
        .await
        .expect("recovery owner must issue its own logical lease");
    let recovery_resource: &mut dyn XaResource = recovery_owner
        .xa_resource()
        .expect("recovery owner must expose its XA resource");

    let recovered = recovery_resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("recovery session must list the prepared branch");
    assert_eq!(recovered, vec![in_doubt.clone()]);
    recovery_resource
        .rollback(&in_doubt)
        .await
        .expect("recovery session must complete phase-two rollback");

    assert_eq!(
        visible_row_count(&mut recovery_connection, "id = 5").await,
        0,
        "cross-session rolled-back row must stay invisible"
    );
    let pending = recovery_resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("post-rollback recover scan must succeed");
    assert!(
        pending.is_empty(),
        "no pending branch may remain after phase-two rollback: {pending:?}"
    );

    close_session(&mut recovery_connection, &mut recovery_owner).await;
    close_session(&mut prepare_connection, &mut preparer).await;
}

/// H2 边界（与 PostgreSQL 相反）：prepare 后关闭发起 session，H2 丢弃 in-doubt
/// 分支；新 session recover 为空，commit 返回精确的 90129 TRANSACTION_NOT_FOUND。
/// 该行为是 H2 资源管理器语义，如实断言并登记；「关闭发起 session 后仍可恢复」
/// 的后端由既有 PostgreSQL 用例（rust_client_recovers_prepared_branches_across_sessions）覆盖。
#[tokio::test]
async fn closing_the_preparing_session_discards_the_h2_in_doubt_branch() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_session_close") else {
        return;
    };
    let (mut preparer, mut prepare_connection) = open_matrix_table(&source).await;
    let in_doubt = Xid::new(
        0x4452_5549,
        b"rm-session-close-g".to_vec(),
        b"rm-session-close-b".to_vec(),
    )
    .expect("in-doubt Xid must satisfy the standard limits");
    drive_branch_to_prepared(
        &mut preparer,
        &mut prepare_connection,
        &in_doubt,
        "INSERT INTO t_xa_real_matrix(id, payload) VALUES (6, 'discarded-on-close')",
    )
    .await;

    // 关闭发起 session（逻辑租约 → owner → Agent session → 底层 XAConnection）。
    close_session(&mut prepare_connection, &mut preparer).await;

    let mut recovery_owner = source
        .xa_connection()
        .await
        .expect("recovery session must negotiate its own XA Agent session");
    let mut recovery_connection = recovery_owner
        .connection()
        .await
        .expect("recovery owner must issue its own logical lease");
    let recovery_resource: &mut dyn XaResource = recovery_owner
        .xa_resource()
        .expect("recovery owner must expose its XA resource");

    let recovered = recovery_resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await
        .expect("recover scan after session close must succeed");
    assert!(
        recovered.is_empty(),
        "H2 must discard the in-doubt branch when its preparing session closes: {recovered:?}"
    );
    let commit_error = recovery_resource
        .commit(&in_doubt, false)
        .await
        .expect_err("committing the discarded branch must report a precise XA error");
    // H2 的 XAException#getErrorCode() 携带 vendor 码 90129（TRANSACTION_NOT_FOUND），
    // Rust 侧按原始数值透传为 XaErrorCode(90129)。
    assert_eq!(
        commit_error.code(),
        XaErrorCode(90129),
        "H2 must surface its TRANSACTION_NOT_FOUND vendor code verbatim"
    );
    assert!(
        commit_error.message().contains("not found"),
        "the H2 error must report the missing transaction: {}",
        commit_error.message()
    );
    let Some(RdbcError::SqlException(source_exception)) = commit_error.source_error() else {
        panic!("the XA error must retain the reconstructed SQL exception source");
    };
    // H2 的 XAException 以原始 JdbcSQLSyntaxErrorException 为 cause，代理按
    // SQLException cause 链取错误身份，因此类名是 H2 的原始异常类。
    assert_eq!(
        source_exception.class_name(),
        "org.h2.jdbc.JdbcSQLSyntaxErrorException",
        "the source must preserve the H2 SQL exception identity behind the XA error"
    );

    // 终态：被丢弃分支的行真实不可见。
    assert_eq!(
        visible_row_count(&mut recovery_connection, "id = 6").await,
        0,
        "the discarded in-doubt row must stay invisible"
    );
    close_session(&mut recovery_connection, &mut recovery_owner).await;
}

/// 负能力矩阵：对从未 start 的未知 XID 执行操作，断言 H2 的精确错误语义。
#[tokio::test]
async fn h2_reports_precise_xa_errors_for_unknown_branch_operations() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_negative") else {
        return;
    };
    let (mut owner, mut connection) = open_matrix_table(&source).await;
    let unknown = Xid::new(
        0x4452_5549,
        b"rm-unknown-g".to_vec(),
        b"rm-unknown-b".to_vec(),
    )
    .expect("unknown Xid must satisfy the standard limits");
    let resource: &mut dyn XaResource = owner
        .xa_resource()
        .expect("owner must expose its XA resource");

    // commit 未知分支：H2 报 TRANSACTION_NOT_FOUND(90129)，vendor 码在
    // XAException#getErrorCode() 原样透传；cause 链上保留 H2 原始异常身份。
    let commit_error = resource
        .commit(&unknown, false)
        .await
        .expect_err("committing an unknown branch must fail");
    assert_eq!(commit_error.code(), XaErrorCode(90129));
    assert!(commit_error.message().contains("not found"));
    let Some(RdbcError::SqlException(commit_source)) = commit_error.source_error() else {
        panic!("commit error must retain its SQL exception source");
    };
    assert_eq!(
        commit_source.class_name(),
        "org.h2.jdbc.JdbcSQLSyntaxErrorException"
    );

    // rollback / forget 未知分支：H2 按 no-op 成功返回（宽容语义，如实断言）。
    resource
        .rollback(&unknown)
        .await
        .expect("H2 tolerates rollback of an unknown branch");
    resource
        .forget(&unknown)
        .await
        .expect("H2 tolerates forget of an unknown branch");

    // prepare / end 未知分支：H2 2.1.214 以 NullPointerException 失败（H2 缺陷，
    // 协议上应为 XAER_NOTA/PROTO）——如实断言错误类型并登记边界清单。
    let prepare_error = resource
        .prepare(&unknown)
        .await
        .expect_err("prepare of an unknown branch must fail on H2 2.1.214");
    let end_error = resource
        .end(&unknown, XaFlags::TMSUCCESS)
        .await
        .expect_err("end of an unknown branch must fail on H2 2.1.214");
    for (operation, error) in [("prepare", prepare_error), ("end", end_error)] {
        let Some(RdbcError::SqlException(sql_source)) = error.source_error() else {
            panic!("{operation} error must retain its SQL exception source");
        };
        assert_eq!(
            sql_source.class_name(),
            "java.lang.NullPointerException",
            "H2 2.1.214 fails unknown-branch {operation} with an NPE instead of an XA protocol error"
        );
    }

    // 事务超时：H2 不接受设置（返回 false），读取恒为 0。
    assert!(
        !resource
            .set_transaction_timeout(5)
            .await
            .expect("set_transaction_timeout must not error on real H2"),
        "H2 must decline transaction timeout settings"
    );
    assert_eq!(
        resource
            .get_transaction_timeout()
            .await
            .expect("get_transaction_timeout must not error on real H2"),
        0,
        "H2 must report no configured transaction timeout"
    );

    // 终态：全部负能力探测不得影响数据库内容。
    assert_eq!(
        visible_row_count(&mut connection, "TRUE").await,
        0,
        "negative probes must not write rows"
    );
    close_session(&mut connection, &mut owner).await;
}

/// TMJOIN / TMRESUME 分支标志在真实 H2 XA 资源上可用且终态正确。
#[tokio::test]
async fn h2_xa_resource_accepts_join_and_resume_branch_flags() {
    let Some(source) = h2_xa_data_source("xa_real_matrix_flags") else {
        return;
    };
    let (mut owner, mut connection) = open_matrix_table(&source).await;
    let joined = Xid::new(0x4452_5549, b"rm-join-g".to_vec(), b"rm-join-b".to_vec())
        .expect("join Xid must satisfy the standard limits");
    let resumed = Xid::new(
        0x4452_5549,
        b"rm-resume-g".to_vec(),
        b"rm-resume-b".to_vec(),
    )
    .expect("resume Xid must satisfy the standard limits");
    let resource: &mut dyn XaResource = owner
        .xa_resource()
        .expect("owner must expose its XA resource");

    // TMJOIN：end 后以 TMJOIN 重新关联同一分支并追加写，两阶段提交后可见。
    resource
        .start(&joined, XaFlags::TMNOFLAGS)
        .await
        .expect("initial start must succeed");
    connection
        .exec(
            "INSERT INTO t_xa_real_matrix(id, payload) VALUES (7, 'joined-first-half')",
            Vec::new(),
        )
        .await
        .expect("first-half write must join the branch");
    resource
        .end(&joined, XaFlags::TMSUCCESS)
        .await
        .expect("end before join must succeed");
    resource
        .start(&joined, XaFlags::TMJOIN)
        .await
        .expect("H2 must accept TMJOIN on the same branch");
    connection
        .exec(
            "INSERT INTO t_xa_real_matrix(id, payload) VALUES (8, 'joined-second-half')",
            Vec::new(),
        )
        .await
        .expect("second-half write must join the reassociated branch");
    resource
        .end(&joined, XaFlags::TMSUCCESS)
        .await
        .expect("end after join must succeed");
    let vote = resource
        .prepare(&joined)
        .await
        .expect("joined branch must prepare");
    assert_eq!(vote, XaPrepareResult::Ok);
    resource
        .commit(&joined, false)
        .await
        .expect("joined branch must commit in phase two");
    assert_eq!(
        visible_row_count(&mut connection, "id IN (7, 8)").await,
        2,
        "both halves of the joined branch must be visible after commit"
    );

    // TMRESUME：TMSUSPEND 挂起后以 TMRESUME 恢复，rollback 后行不可见。
    resource
        .start(&resumed, XaFlags::TMNOFLAGS)
        .await
        .expect("resume-branch start must succeed");
    connection
        .exec(
            "INSERT INTO t_xa_real_matrix(id, payload) VALUES (9, 'suspended-row')",
            Vec::new(),
        )
        .await
        .expect("write must join the suspended branch");
    resource
        .end(&resumed, XaFlags::TMSUSPEND)
        .await
        .expect("H2 must accept TMSUSPEND");
    resource
        .start(&resumed, XaFlags::TMRESUME)
        .await
        .expect("H2 must accept TMRESUME");
    resource
        .end(&resumed, XaFlags::TMSUCCESS)
        .await
        .expect("end after resume must succeed");
    resource
        .rollback(&resumed)
        .await
        .expect("resumed branch must roll back");
    assert_eq!(
        visible_row_count(&mut connection, "id = 9").await,
        0,
        "the resumed-then-rolled-back row must stay invisible"
    );

    close_session(&mut connection, &mut owner).await;
}
