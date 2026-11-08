//! D2（HIGH，`.agent-tmp/dbcp_45_findings.txt`）：`testOnReturn` / Proxool
//! `test-after-use` 归还即丢弃缺陷的修复回归测试。
//!
//! Java 语义基线（druid-1.2.28 tag）：
//! - `DruidAbstractDataSource#setTestOnReturn(boolean)`：归还连接时执行有效性检查。
//! - `DruidDataSource#recycle(DruidPooledConnection)`：`testOnReturn=true` 时先
//!   `validateConnection`，**通过则 putLast 回池复用，失败才 discardConnection**。
//!
//! 缺陷现状（修复前）：Drop 归还快路径
//! `crates/druid/src/core/druid_pooled_connection/inherent_b.rs#drop_disposition`
//! 在 `standard_test_on_return=true` 时无条件 `mark_discarded`，归还校验分支
//! （`prepare_standard_for_recycle` 的 `validate_connection`）在标准 Drop 路径
//! 不可达——每次归还都销毁连接、下次借出重建（连接风暴），校验形同虚设。
//!
//! 修复语义：Drop 是同步上下文，归还校验通过运行时内的延迟归还校验任务执行；
//! 校验 SQL 必须真实下发，合法连接回池复用（`discard_count==0`、物理连接不重建），
//! 校验失败连接走既有丢弃通道（`discard_count==1`、物理关闭入队）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use druid::core::{Connection, ConnectionFactory, RdbcError};
use druid::pool::DruidPool;
use druid_rdbc::result_set::ResultSet;
use druid_rdbc::statement::{Statement, StatementOptions};

/// 归还校验探针：记录执行的校验 SQL，并可让下一次校验失败（模拟坏连接）。
#[derive(Default)]
struct ReturnValidationProbe {
    executed_queries: Mutex<Vec<String>>,
    fail_next_validation: AtomicBool,
}

impl ReturnValidationProbe {
    fn record(&self, sql: &str) {
        self.executed_queries
            .lock()
            .expect("probe lock")
            .push(sql.to_owned());
    }

    fn executed_queries(&self) -> Vec<String> {
        self.executed_queries.lock().expect("probe lock").clone()
    }

    /// 标记下一次 validationQuery 执行失败（对应 Java 坏连接归还校验抛 SQLException）。
    fn fail_next_validation(&self) {
        self.fail_next_validation.store(true, Ordering::SeqCst);
    }

    fn take_fail_next_validation(&self) -> bool {
        self.fail_next_validation.swap(false, Ordering::SeqCst)
    }
}

/// 带 probe 的 mock 物理连接：`is_closed` 恒 false，statement 执行 validationQuery。
struct ProbeConnection {
    probe: Arc<ReturnValidationProbe>,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(ProbeConnection => Connection);

#[async_trait::async_trait]
impl Connection for ProbeConnection {
    async fn create_statement(
        &mut self,
        _options: StatementOptions,
    ) -> Result<Box<dyn Statement>, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        Ok(Box::new(ProbeStatement {
            probe: Arc::clone(&self.probe),
            closed: false,
        }))
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

struct ProbeStatement {
    probe: Arc<ReturnValidationProbe>,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(ProbeStatement => Statement);

#[async_trait::async_trait]
impl Statement for ProbeStatement {
    async fn execute_query(&mut self, sql: &str) -> Result<Box<dyn ResultSet>, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        // 先记录再判失败：对应 Java validationQuery 真实下发后抛 SQLException。
        self.probe.record(sql);
        // 坏连接开关：只让下一次校验失败，保证建连校验仍通过。
        if self.probe.take_fail_next_validation() {
            return Err(RdbcError::Other(
                "probe: return validation intentionally failed".to_owned(),
            ));
        }
        Ok(Box::new(SingleRowCursor { exhausted: false }))
    }

    fn set_query_timeout(&mut self, _seconds: i32) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

/// 单行游标：`next` 首次返回一行，随后返回 false（`exec_valid_query` 契约）。
struct SingleRowCursor {
    exhausted: bool,
}

druid_rdbc::impl_standard_wrapper!(SingleRowCursor => ResultSet);

#[async_trait::async_trait]
impl ResultSet for SingleRowCursor {
    async fn next(&mut self) -> Result<bool, RdbcError> {
        if self.exhausted {
            return Ok(false);
        }
        self.exhausted = true;
        Ok(true)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(true)
    }
}

/// 探针工厂：每次建连产出新的探针连接（对应 Java MockDriver 最小语义）。
#[derive(Default, Clone)]
struct ProbeFactory {
    probe: Arc<ReturnValidationProbe>,
}

#[async_trait::async_trait]
impl ConnectionFactory for ProbeFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(ProbeConnection {
            probe: Arc::clone(&self.probe),
            closed: false,
        }))
    }

    async fn validate(&self, _connection: &mut Box<dyn Connection>) -> Result<(), RdbcError> {
        Ok(())
    }
}

/// 构建开启 testOnReturn 的最小池：initialSize=1（建连校验占用 probe 第 1 条记录），
/// 不开 testOnBorrow/testWhileIdle，保证 probe 差分只反映归还校验。
async fn build_pool(probe: &Arc<ReturnValidationProbe>) -> DruidPool {
    DruidPool::builder()
        .name("d2-test-on-return")
        .factory(Arc::new(ProbeFactory {
            probe: Arc::clone(probe),
        }))
        .initial_size(1)
        .max_open(2)
        .test_on_return(true)
        .validation_query("SELECT 1")
        .acquire_timeout(Duration::from_secs(2))
        .build()
        .await
        .expect("pool builds")
}

/// 轮询等待异步归还校验完成（Drop 同步路径把校验调度到运行时任务）。
async fn wait_until(deadline: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started_at = Instant::now();
    while started_at.elapsed() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    condition()
}

/// D2 修复断言（合法路径）：`testOnReturn=true` + 合法连接 → Drop 归还必须
/// 执行归还校验 SQL 且连接回池复用，不得丢弃、不得重建物理连接。
///
/// Java 对照：`DruidDataSource#recycle` 的 `testOnReturn` 分支（校验通过 putLast）。
#[tokio::test]
async fn d2_test_on_return_valid_connection_is_validated_and_pooled() {
    let probe = Arc::new(ReturnValidationProbe::default());
    let pool = build_pool(&probe).await;

    let connection = pool.get().await.expect("borrow");
    let baseline = probe.executed_queries().len();
    drop(connection);

    // 归还校验在运行时任务中执行，等待其完成（缺陷版本 probe 停在 baseline → 超时红）。
    assert!(
        wait_until(Duration::from_secs(5), || probe.executed_queries().len() > baseline).await,
        "testOnReturn=true 归还时必须执行归还校验 SQL，实测 {:?}",
        probe.executed_queries()
    );
    assert_eq!(
        probe.executed_queries().last().map(String::as_str),
        Some("SELECT 1"),
        "归还校验下发的是配置的 validationQuery"
    );

    let state = pool.state();
    assert_eq!(
        state.discard_count, 0,
        "合法连接归还不得丢弃（Java recycle：校验通过 putLast 回池）"
    );
    assert_eq!(state.idle_count, 1, "合法连接必须回到空闲队列");
    assert_eq!(
        state.create_count, 1,
        "归还复用不得重建物理连接（连接风暴回归）"
    );

    // 复用同一物理连接：再次借出不触发新校验（testOnBorrow 关闭）也不新建连。
    let reused = pool.get().await.expect("re-borrow from idle");
    assert_eq!(pool.state().create_count, 1, "复用不得新建物理连接");
    assert_eq!(
        probe.executed_queries().len(),
        baseline + 1,
        "复用借出不再执行校验 SQL"
    );
    drop(reused);
    pool.close().await;
}

/// D2 修复断言（失败路径）：`testOnReturn=true` + 坏连接 → 归还校验执行且
/// 失败连接必须走丢弃通道，不得回池。
///
/// Java 对照：`DruidDataSource#recycle` 的 `discardConnection` 分支。
#[tokio::test]
async fn d2_test_on_return_broken_connection_is_discarded() {
    let probe = Arc::new(ReturnValidationProbe::default());
    let pool = build_pool(&probe).await;

    let connection = pool.get().await.expect("borrow");
    let baseline = probe.executed_queries().len();
    probe.fail_next_validation();
    drop(connection);

    assert!(
        wait_until(Duration::from_secs(5), || pool.state().discard_count >= 1).await,
        "归还校验失败的连接必须被丢弃"
    );
    assert_eq!(
        probe.executed_queries().len(),
        baseline + 1,
        "丢弃前归还校验 SQL 已真实下发并失败，实测 {:?}",
        probe.executed_queries()
    );
    let state = pool.state();
    assert_eq!(state.discard_count, 1, "恰好一次归还丢弃");
    assert_eq!(state.idle_count, 0, "校验失败连接不得回池");
    assert_eq!(
        state.create_count, 1,
        "丢弃后补池由 creator 决定，本断言窗口内不重建"
    );
    pool.close().await;
}

/// 防过修守卫：`testOnReturn=false` 时 Drop 归还不得执行校验 SQL（干净连接直回池）。
/// Java 对照：`testOnReturn=false` 时 `recycle` 不进入校验分支。
#[tokio::test]
async fn d2_test_on_return_disabled_skips_return_validation() {
    let probe = Arc::new(ReturnValidationProbe::default());
    let pool = DruidPool::builder()
        .name("d2-test-on-return-off")
        .factory(Arc::new(ProbeFactory {
            probe: Arc::clone(&probe),
        }))
        .initial_size(1)
        .max_open(2)
        .test_on_return(false)
        .validation_query("SELECT 1")
        .acquire_timeout(Duration::from_secs(2))
        .build()
        .await
        .expect("pool builds");

    let connection = pool.get().await.expect("borrow");
    let baseline = probe.executed_queries().len();
    drop(connection);

    // 给异步归还路径留出误触发窗口；干净连接直回池且无归还校验。
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        probe.executed_queries().len(),
        baseline,
        "testOnReturn=false 归还不得执行校验 SQL，实测 {:?}",
        probe.executed_queries()
    );
    let state = pool.state();
    assert_eq!(state.discard_count, 0, "干净连接归还不得丢弃");
    assert_eq!(state.idle_count, 1, "干净连接必须回池");
    pool.close().await;
}
