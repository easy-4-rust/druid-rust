// feature 门控：本文件只依赖 deadpool 桥（feature = "sqlx-deadpool"）。
#![cfg(feature = "sqlx-deadpool")]
//! 缺陷 E2（HIGH，`.agent-tmp/external_pool_defects.txt`）复现探针：
//! deadpool 桥 × 共享缓存内存库 × 脏租约 drop 归还。
//!
//! 缺陷链路（9.6 采集器实测，登记于 external_pool_defects.txt E2）：
//! 1. 脏租约（auto_commit=false + 未提交 INSERT）drop 归还后，deadpool 把带
//!    开放事务的对象**直接回槽**（recycle 在「取出时」才跑）；
//! 2. 下次取出时 recycle 拒绝（poisoned → ConnectionDiscarded）并丢弃对象，
//!    但未提交事务仍持有共享缓存**表级锁**；
//! 3. 其他连接对同一表的查询命中 sqlx-sqlite 的
//!    `SQLITE_LOCKED_SHAREDCACHE → unlock_notify::wait`（同步 FFI 等待），
//!    而被丢弃连接的物理 close 需要同一运行时先让步——运行时级死锁，
//!    查询方无限挂起。
//!
//! 运行方式：死锁会**阻塞测试进程**（FFI 等待无法被 tokio timeout 打断），
//! 因此探针整体放在独立线程 + 独立 current-thread 运行时里执行，主测试线程
//! 以有界 join 超时观察；标记 `#[ignore]` 防止 CI 挂起，修复验证命令：
//! `cargo test -p druid-wrapper --features sqlx-deadpool \
//!   --test deadpool_shared_cache_dirty_drop_e2e_test -- --ignored --nocapture`
//!
//! 修复面结论（2026-11-08 评估，登记不改）：「立即物理关闭」需要从归还回调
//! 同步路径触达 deadpool `Object` 并 await 驱动 close，而 `Object` 已被移入
//! `DruidConnectionHolder`（druid core 的连接访问是 `pub(crate)`），wrapper
//! 无法在不改 druid-core API 的前提下实现——属跨 crate 语义改动，登记为
//! 设计问题（修复方案 A/B 见登记文件），不在本桥内硬修。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use druid::core::{Connection, Pool as DruidPool};
use druid_rdbc::statement::{GeneratedKeys, Statement, StatementOptions};
use druid_wrapper::sqlx::deadpool::SqlxDeadpoolPool;

/// 命名共享缓存内存库：进程内多物理连接共享同一 SQLite 库（与 9.6 采集器
/// `shared_memory_url` 同口径）。
fn shared_memory_url(label: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "sqlite:file:druid_e2_{label}_{}_{nanos}?mode=memory&cache=shared",
        std::process::id()
    )
}

async fn execute_update(connection: &mut druid::core::DruidPooledConnection, sql: &str) {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("create statement");
    statement
        .execute_update(sql, GeneratedKeys::None)
        .await
        .expect("execute update");
    Statement::close(statement.as_mut())
        .await
        .expect("close statement");
}

/// 有界观察死锁是否复现的探针：整个「脏 drop → 其他连接 SELECT」序列在独立
/// current-thread 运行时内执行，主测试线程以 `recv_timeout` 有界观察。
///
/// 序列（对齐 E2 登记的锁存留机制）：
/// 1. max_size=2：conn_A 建库建表并回槽；conn_dirty（复用 A 的物理连接）
///    开启 auto_commit=false + 未提交 INSERT（持共享缓存表级写锁），随后
///    **drop 归还**——deadpool 自有语义把带开放事务的对象直接回槽；
/// 2. conn_probe 是**独立物理连接**（脏 drop 前已建立，保持存活，同时保证
///    共享缓存内存库不因最后一个连接关闭而消亡）；
/// 3. conn_probe 对同一表 SELECT：脏对象仍占槽（取出时才 recycle/关闭），
///    表级锁无人释放 → `SQLITE_LOCKED_SHAREDCACHE → unlock_notify::wait`
///    无限等待。
#[tokio::test]
#[ignore = "E2 有界复现（推荐入口）：缺陷存在时本测试在窗口内失败并输出证据，不会挂起 CI；\
            修复落地后运行 `cargo test -p druid-wrapper --features sqlx-deadpool \
            --test deadpool_shared_cache_dirty_drop_e2e_test -- --ignored` 验证"]
async fn e2_shared_cache_dirty_drop_bounded_observation() {
    let (signal, receiver) = std::sync::mpsc::channel::<&'static str>();
    let probe = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("probe runtime builds");
        let outcome = runtime.block_on(async {
            let url = shared_memory_url("dirtydropbounded");
            let pool = SqlxDeadpoolPool::connect(
                "e2-dirtydrop-bounded",
                url,
                2,
                Duration::from_secs(5),
                None,
            )
            .expect("deadpool bridge connects");

            // (1) 建库建表 + 基线行；连接回槽（物理连接 A 存活）。
            let mut setup = DruidPool::get(&pool).await.expect("setup borrow");
            execute_update(
                &mut setup,
                "CREATE TABLE e2_dirty_bounded(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
            )
            .await;
            execute_update(
                &mut setup,
                "INSERT INTO e2_dirty_bounded(id, name) VALUES (1, 'druid')",
            )
            .await;
            drop(setup);

            // (2) 独立物理连接 probe 先建立（第二个槽位）。
            let mut probe_lease = DruidPool::get(&pool).await.expect("probe borrow");

            // (3) 脏租约：auto_commit=false + 未提交 INSERT，直接 drop 归还回槽。
            let mut dirty = DruidPool::get(&pool).await.expect("dirty borrow");
            dirty.set_auto_commit(false).await.expect("auto_commit off");
            execute_update(
                &mut dirty,
                "INSERT INTO e2_dirty_bounded(id, name) VALUES (2, 'dirty')",
            )
            .await;
            drop(dirty);

            // (4) probe 对同一表 SELECT：脏对象占槽不释放表级锁 → 无限等待。
            let mut statement = probe_lease
                .create_statement(StatementOptions::default())
                .await
                .expect("probe statement");
            let rows = statement
                .execute_query("SELECT COUNT(*) FROM e2_dirty_bounded")
                .await;
            match rows {
                Ok(mut rows) => {
                    let read = rows.next().await;
                    let _ = rows.close().await;
                    let _ = Statement::close(statement.as_mut()).await;
                    match read {
                        Ok(true) => "query-completed",
                        _ => "query-failed",
                    }
                }
                Err(_) => "query-failed",
            }
        });
        let _ = signal.send(outcome);
    });
    let observation_window = Duration::from_secs(8);
    match receiver.recv_timeout(observation_window) {
        Ok("query-completed") => { /* E2 未复现（已修复或环境不触发）：绿灯 */ }
        Ok(outcome) => panic!("probe query completed with outcome={outcome}; E2 场景语义未满足"),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "E2 复现证据：脏租约 drop 归还后（共享缓存内存库 × deadpool 桥），\
             独立物理连接对同表的 SELECT 在 {observation_window:?} 观察窗口内未完成——\
             脏对象直接回槽（取出时才 recycle/物理关闭），未提交事务的共享缓存表级锁\
             无人释放，SQLITE_LOCKED_SHAREDCACHE → unlock_notify::wait 无限等待\
             （登记：.agent-tmp/external_pool_defects.txt E2）"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            panic!("probe thread dropped signal without reporting (unexpected)")
        }
    }
    // 不 join 探针线程：死锁存在时它将永久阻塞，detached 后随进程退出回收。
    std::mem::forget(probe);
}
