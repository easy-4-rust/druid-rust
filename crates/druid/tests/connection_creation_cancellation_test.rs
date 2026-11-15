//! 物理连接创建阶段的 Future cancellation 契约测试。
//!
//! 本文件独立记录 Driver Drop、Connection::close、Factory::close 和 Filter close。
//! 所有取消点均使用 Notify/Semaphore 闸门，不依赖 sleep 或概率竞态。

use druid::core::{
    BeforeFilter, ConnectionCloseFilterChain, DruidError, FilterChain, FilterEventAdapter,
    FilterEventListener, ValidConnectionChecker,
};
use druid::pool::DruidPool;
use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::error::{RdbcError, SqlWarning};
use druid_rdbc::statement::{ExecutionResult, GeneratedKeys, Statement, StatementOptions};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GatePoint {
    Initialize,
    InitSql,
    Validation,
    CaptureDefaults,
    Never,
}

#[derive(Default)]
struct ProbeCounts {
    driver_drop: AtomicUsize,
    connection_close: AtomicUsize,
    factory_close: AtomicUsize,
    filter_close: AtomicUsize,
    statement_drop: AtomicUsize,
    statement_close: AtomicUsize,
    factory_create: AtomicUsize,
    creation_gate_entered: AtomicUsize,
    close_gate_entered: AtomicUsize,
    driver_dropped: Notify,
}

struct CancellationProbeConnection {
    counts: Arc<ProbeCounts>,
    gate_point: GatePoint,
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
    close_entered: Arc<Notify>,
    close_release: Arc<Semaphore>,
    block_close: bool,
    auto_commit: AtomicBool,
    closed: AtomicBool,
}

impl CancellationProbeConnection {
    async fn wait_at(&self, point: GatePoint) -> Result<(), RdbcError> {
        if self.gate_point == point && point != GatePoint::Never {
            self.counts
                .creation_gate_entered
                .fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            let permit = self
                .release
                .acquire()
                .await
                .map_err(|error| RdbcError::Other(error.to_string()))?;
            permit.forget();
        }
        Ok(())
    }
}

druid_rdbc::impl_standard_wrapper!(CancellationProbeConnection => Connection);

impl Drop for CancellationProbeConnection {
    fn drop(&mut self) {
        self.counts.driver_drop.fetch_add(1, Ordering::SeqCst);
        self.counts.driver_dropped.notify_one();
    }
}

#[async_trait::async_trait]
impl Connection for CancellationProbeConnection {
    async fn create_statement(
        &mut self,
        _options: StatementOptions,
    ) -> Result<Box<dyn Statement>, RdbcError> {
        Ok(Box::new(CancellationProbeStatement {
            counts: Arc::clone(&self.counts),
            gate_point: self.gate_point,
            entered: Arc::clone(&self.entered),
            release: Arc::clone(&self.release),
            closed: false,
        }))
    }

    fn auto_commit(&self) -> Result<bool, RdbcError> {
        Ok(self.auto_commit.load(Ordering::SeqCst))
    }

    async fn set_auto_commit(&mut self, enabled: bool) -> Result<(), RdbcError> {
        self.wait_at(GatePoint::Initialize).await?;
        self.auto_commit.store(enabled, Ordering::SeqCst);
        Ok(())
    }

    async fn warnings(&mut self) -> Result<Option<SqlWarning>, RdbcError> {
        self.wait_at(GatePoint::CaptureDefaults).await?;
        Ok(None)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        if self.block_close {
            self.counts
                .close_gate_entered
                .fetch_add(1, Ordering::SeqCst);
            self.close_entered.notify_one();
            let permit = self
                .close_release
                .acquire()
                .await
                .map_err(|error| RdbcError::Other(error.to_string()))?;
            permit.forget();
        }
        self.counts.connection_close.fetch_add(1, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed.load(Ordering::SeqCst))
    }
}

struct CancellationProbeStatement {
    counts: Arc<ProbeCounts>,
    gate_point: GatePoint,
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(CancellationProbeStatement => Statement);

impl Drop for CancellationProbeStatement {
    fn drop(&mut self) {
        self.counts.statement_drop.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl Statement for CancellationProbeStatement {
    async fn execute(
        &mut self,
        _sql: &str,
        _generated_keys: GeneratedKeys,
    ) -> Result<Vec<ExecutionResult>, RdbcError> {
        if self.gate_point == GatePoint::InitSql {
            self.entered.notify_one();
            let permit = self
                .release
                .acquire()
                .await
                .map_err(|error| RdbcError::Other(error.to_string()))?;
            permit.forget();
        }
        Ok(Vec::new())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.counts.statement_close.fetch_add(1, Ordering::SeqCst);
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

struct CancellationProbeFactory {
    counts: Arc<ProbeCounts>,
    gate_point: GatePoint,
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
    close_entered: Arc<Notify>,
    close_release: Arc<Semaphore>,
    block_close: AtomicBool,
    close_error_after_delegate: AtomicBool,
}

#[async_trait::async_trait]
impl ConnectionFactory for CancellationProbeFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        self.counts.factory_create.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CancellationProbeConnection {
            counts: Arc::clone(&self.counts),
            gate_point: self.gate_point,
            entered: Arc::clone(&self.entered),
            release: Arc::clone(&self.release),
            close_entered: Arc::clone(&self.close_entered),
            close_release: Arc::clone(&self.close_release),
            block_close: self.block_close.load(Ordering::SeqCst),
            auto_commit: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }))
    }

    async fn close(&self, connection: &mut Box<dyn Connection>) -> Result<(), RdbcError> {
        self.counts.factory_close.fetch_add(1, Ordering::SeqCst);
        connection.close().await?;
        if self.close_error_after_delegate.load(Ordering::SeqCst) {
            return Err(RdbcError::Other(
                "fault-injected close result error".to_owned(),
            ));
        }
        Ok(())
    }

    fn name(&self) -> &str {
        "connection-creation-cancellation-probe"
    }
}

struct CancellationProbeFilter {
    counts: Arc<ProbeCounts>,
}

#[async_trait::async_trait]
impl BeforeFilter for CancellationProbeFilter {
    fn name(&self) -> &str {
        "connection-creation-cancellation-probe-filter"
    }

    async fn before(&self, _context: &mut druid::core::ExecContext<'_>) -> Result<(), DruidError> {
        Ok(())
    }

    async fn connection_close(
        &self,
        chain: &mut ConnectionCloseFilterChain<'_>,
    ) -> Result<(), DruidError> {
        self.counts.filter_close.fetch_add(1, Ordering::SeqCst);
        chain.connection_close().await
    }
}

struct CancellationProbeChecker {
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
}

struct PostConnectGateListener {
    entered: Arc<Notify>,
    release: Arc<Semaphore>,
    fail_after_release: bool,
}

#[async_trait::async_trait]
impl FilterEventListener for PostConnectGateListener {
    async fn connection_connect_after(&self, _connection_id: u64) -> Result<(), DruidError> {
        self.entered.notify_one();
        let permit = self
            .release
            .acquire()
            .await
            .map_err(|error| DruidError::Other(error.to_string()))?;
        permit.forget();
        if self.fail_after_release {
            return Err(DruidError::Other("post-connect rejection".to_owned()));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl ValidConnectionChecker for CancellationProbeChecker {
    async fn is_valid_connection(
        &self,
        _connection: &mut Box<dyn Connection>,
        _query: Option<&str>,
        _validation_query_timeout: Duration,
    ) -> Result<bool, DruidError> {
        self.entered.notify_one();
        let permit = self
            .release
            .acquire()
            .await
            .map_err(|error| DruidError::Other(error.to_string()))?;
        permit.forget();
        Ok(true)
    }
}

fn build_factory(
    counts: &Arc<ProbeCounts>,
    gate_point: GatePoint,
    entered: &Arc<Notify>,
    release: &Arc<Semaphore>,
    close_entered: &Arc<Notify>,
    close_release: &Arc<Semaphore>,
    block_close: bool,
) -> Arc<CancellationProbeFactory> {
    Arc::new(CancellationProbeFactory {
        counts: Arc::clone(counts),
        gate_point,
        entered: Arc::clone(entered),
        release: Arc::clone(release),
        close_entered: Arc::clone(close_entered),
        close_release: Arc::clone(close_release),
        block_close: AtomicBool::new(block_close),
        close_error_after_delegate: AtomicBool::new(false),
    })
}

async fn build_pool(
    factory: Arc<CancellationProbeFactory>,
    counts: Arc<ProbeCounts>,
    gate_point: GatePoint,
    init_sql: bool,
    checker: Option<Arc<dyn ValidConnectionChecker>>,
) -> Arc<DruidPool> {
    build_pool_with_limits(factory, counts, gate_point, init_sql, checker, 1, 64).await
}

async fn build_pool_with_limits(
    factory: Arc<CancellationProbeFactory>,
    counts: Arc<ProbeCounts>,
    gate_point: GatePoint,
    init_sql: bool,
    checker: Option<Arc<dyn ValidConnectionChecker>>,
    max_open: usize,
    close_queue_capacity: usize,
) -> Arc<DruidPool> {
    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter { counts }));

    let mut builder = DruidPool::builder()
        .name("creation-cancellation")
        .driver_name("creation-cancellation-probe")
        .factory(factory)
        .filter_chain(Arc::new(filters))
        .max_open(max_open)
        .close_queue_capacity(close_queue_capacity)
        .default_auto_commit(gate_point == GatePoint::Initialize)
        .acquire_timeout(Duration::from_secs(2))
        .shutdown_timeout(Duration::from_millis(200));

    if init_sql {
        builder = builder.connection_init_sqls(["SELECT 1"]);
    }
    if let Some(checker) = checker {
        builder = builder.valid_connection_checker(checker);
    }

    Arc::new(builder.build().await.expect("probe pool must build"))
}

async fn build_pool_with_post_connect_gate(
    factory: Arc<CancellationProbeFactory>,
    counts: Arc<ProbeCounts>,
    listener: PostConnectGateListener,
) -> Arc<DruidPool> {
    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter { counts }));
    filters.add_before(Arc::new(FilterEventAdapter::with_listener(listener)));

    Arc::new(
        DruidPool::builder()
            .name("creation-cancellation-post-connect")
            .driver_name("creation-cancellation-probe")
            .factory(factory)
            .filter_chain(Arc::new(filters))
            .max_open(1)
            .close_queue_capacity(1)
            .connection_error_retry_attempts(0)
            .time_between_connect_error(Duration::from_secs(1))
            .break_after_acquire_failure(true)
            .acquire_timeout(Duration::from_secs(2))
            .shutdown_timeout(Duration::from_millis(200))
            .build()
            .await
            .expect("post-connect probe pool must build"),
    )
}

async fn cancel_creator(pool: Arc<DruidPool>, entered: Arc<Notify>) {
    let creator = tokio::spawn(async move { pool.get().await });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("creator must reach its deterministic cancellation gate");
    creator.abort();
    let join_error = creator.await.expect_err("creator task must be cancelled");
    assert!(join_error.is_cancelled());
}

fn close_counts(counts: &ProbeCounts) -> (usize, usize, usize, usize) {
    (
        counts.driver_drop.load(Ordering::SeqCst),
        counts.connection_close.load(Ordering::SeqCst),
        counts.factory_close.load(Ordering::SeqCst),
        counts.filter_close.load(Ordering::SeqCst),
    )
}

fn assert_close_counts(counts: &ProbeCounts, test_id: &str) {
    let actual = close_counts(counts);
    eprintln!(
        "{test_id} observed counters: driver_drop={}, connection_close={}, factory_close={}, filter_close={}",
        actual.0, actual.1, actual.2, actual.3
    );
    assert_eq!(
        actual,
        (1, 1, 1, 1),
        "{test_id}: cancelled creation must dispatch Filter -> Factory close exactly once before raw Drop"
    );
}

#[tokio::test]
async fn create_cancel_01_initialization_cancellation_closes_returned_connection_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    assert_close_counts(&counts, "CREATE-CANCEL-01");

    let state = pool.state();
    assert_eq!(state.active_count, 0);
    assert_eq!(state.idle_count, 0);
}

#[tokio::test]
async fn create_cancel_02_init_sql_cancellation_closes_statement_and_connection_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::InitSql,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let pool = build_pool(factory, Arc::clone(&counts), GatePoint::InitSql, true, None).await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    assert_close_counts(&counts, "CREATE-CANCEL-02");
    assert_eq!(counts.statement_drop.load(Ordering::SeqCst), 1);
    assert_eq!(counts.statement_close.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn create_cancel_03_validation_cancellation_closes_returned_connection_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Validation,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let checker: Arc<dyn ValidConnectionChecker> = Arc::new(CancellationProbeChecker {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    });
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::Validation,
        false,
        Some(checker),
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    assert_close_counts(&counts, "CREATE-CANCEL-03");
}

#[tokio::test]
async fn create_cancel_04_connection_defaults_capture_cancellation_closes_returned_connection_once()
{
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::CaptureDefaults,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::CaptureDefaults,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    assert_close_counts(&counts, "CREATE-CANCEL-04");
}

/// 已取消创建的连接在物理 close 返回前继续占用 max_open 槽位。
#[tokio::test]
async fn create_cancel_05_capacity_reservation_is_held_until_physical_close_finishes() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        true,
    );
    let pool = build_pool(
        Arc::clone(&factory),
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("supervised cleanup must enter the blocked Factory close");

    assert_eq!(counts.filter_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.factory_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connection_close.load(Ordering::SeqCst), 0);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);
    factory.block_close.store(false, Ordering::SeqCst);

    // Register a real waiter while close is blocked. It must not create a second
    // physical connection until the first cleanup owner releases the reserved slot.
    let wait_count_before = pool.state().wait_count;
    let acquire_pool = Arc::clone(&pool);
    let waiter = tokio::spawn(async move { acquire_pool.get().await });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if pool.state().wait_count > wait_count_before {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("second acquisition must enter the pool wait path");
    assert_eq!(counts.factory_create.load(Ordering::SeqCst), 1);

    close_release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("raw driver object must drop after physical close returns");
    release.add_permits(1);

    let mut borrowed = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("capacity waiter must be notified after cleanup")
        .expect("waiter task must not panic")
        .expect("pool acquisition must recover after cleanup");
    assert_eq!(counts.factory_create.load(Ordering::SeqCst), 2);
    borrowed
        .close()
        .await
        .expect("borrowed connection must recycle");
    pool.close().await;
}

/// Pool shutdown waits for a cancellation cleanup owner rather than terminating its worker.
#[tokio::test]
async fn create_cancel_06_shutdown_waits_for_pending_creation_cleanup() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        true,
    );
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("creation cleanup must be blocked inside physical close");

    let close_pool = Arc::clone(&pool);
    let mut shutdown = tokio::spawn(async move { close_pool.close().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut shutdown)
            .await
            .is_err(),
        "shutdown must not finish while a creation cleanup owner is still closing"
    );
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);

    close_release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("cleanup must finish after the driver close gate opens");
    tokio::time::timeout(Duration::from_secs(2), &mut shutdown)
        .await
        .expect("shutdown must finish after supervised cleanup")
        .expect("shutdown task must not panic");

    assert_eq!(close_counts(&counts), (1, 1, 1, 1));
    assert!(pool.state().close_worker_terminated);
}

/// Queue saturation transfers excess creation cleanup to tracked fallback tasks.
#[tokio::test]
async fn create_cancel_07_close_queue_pressure_keeps_every_cleanup_owner() {
    const CREATORS: usize = 4;
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        true,
    );
    let pool = build_pool_with_limits(
        Arc::clone(&factory),
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
        CREATORS,
        1,
    )
    .await;

    let mut creators = Vec::with_capacity(CREATORS);
    for _ in 0..CREATORS {
        let creator_pool = Arc::clone(&pool);
        creators.push(tokio::spawn(async move { creator_pool.get().await }));
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        while counts.creation_gate_entered.load(Ordering::SeqCst) < CREATORS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all physical creations must reach the initialization gate");

    for creator in creators {
        creator.abort();
        assert!(creator
            .await
            .expect_err("creator must be cancelled")
            .is_cancelled());
    }

    // The worker processes one close at a time. With one queue slot, one additional
    // cleanup remains queued while the other two use tracked fallback tasks. Therefore
    // only CREATORS - 1 close callbacks should be actively blocked at this observation.
    tokio::time::timeout(Duration::from_secs(2), async {
        while counts.close_gate_entered.load(Ordering::SeqCst) < CREATORS - 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("worker and queue-pressure fallback tasks must begin physical close");

    let state = pool.state();
    eprintln!(
        "CREATE-CANCEL-07 pressure snapshot: close_gate={}, factory_close={}, filter_close={}, driver_drop={}, rejected={}, max_open={}, active={}",
        counts.close_gate_entered.load(Ordering::SeqCst),
        counts.factory_close.load(Ordering::SeqCst),
        counts.filter_close.load(Ordering::SeqCst),
        counts.driver_drop.load(Ordering::SeqCst),
        state.close_queue_rejected_total,
        state.max_open,
        state.active_count
    );
    assert!(
        state.close_queue_rejected_total >= 2,
        "bounded close queue saturation must be observable and use tracked fallback tasks"
    );
    assert_eq!(
        counts.close_gate_entered.load(Ordering::SeqCst),
        CREATORS - 1
    );
    assert_eq!(counts.filter_close.load(Ordering::SeqCst), CREATORS - 1);
    assert_eq!(counts.factory_close.load(Ordering::SeqCst), CREATORS - 1);
    assert_eq!(counts.connection_close.load(Ordering::SeqCst), 0);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);

    // Releasing four permits lets the three in-flight closes finish and the worker
    // consume the fourth command that was safely retained in the bounded queue.
    close_release.add_permits(CREATORS);
    tokio::time::timeout(Duration::from_secs(2), async {
        while counts.driver_drop.load(Ordering::SeqCst) < CREATORS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all physical connections must drop only after close callbacks return");
    assert_eq!(
        close_counts(&counts),
        (CREATORS, CREATORS, CREATORS, CREATORS)
    );
    pool.close().await;
}

/// Restart refuses to cross generations while a cancelled creation still owns a connection.
#[tokio::test]
async fn create_cancel_08_restart_waits_for_old_generation_cleanup() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        true,
    );
    let pool = build_pool(
        Arc::clone(&factory),
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), Arc::clone(&entered)).await;
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("old generation cleanup must enter physical close");

    let restart = tokio::time::timeout(Duration::from_secs(2), pool.restart())
        .await
        .expect("restart must respect its bounded shutdown deadline");
    assert!(
        restart.is_err(),
        "restart must not succeed while old-generation physical cleanup is pending"
    );
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);

    close_release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("old generation connection must close before restart can proceed");

    factory.block_close.store(false, Ordering::SeqCst);
    let restart = tokio::time::timeout(Duration::from_secs(2), pool.restart())
        .await
        .expect("restart retry must finish after prior cleanup terminates");
    restart.expect("restart must succeed after the prior generation is fully drained");

    // The same pool can create a new-generation connection after restart.
    release.add_permits(1);
    let mut borrowed = tokio::time::timeout(Duration::from_secs(2), pool.get())
        .await
        .expect("new generation acquisition must not hang")
        .expect("new generation acquisition must succeed");
    borrowed
        .close()
        .await
        .expect("new generation connection must recycle");
    pool.close().await;

    assert_eq!(counts.factory_create.load(Ordering::SeqCst), 2);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 2);
}

/// Factory ownership must be supervised before an asynchronous post-connect Filter callback.
#[tokio::test]
async fn create_cancel_09_post_connect_filter_cancellation_closes_returned_connection_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Never,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let listener_entered = Arc::new(Notify::new());
    let listener_release = Arc::new(Semaphore::new(0));
    let pool = build_pool_with_post_connect_gate(
        factory,
        Arc::clone(&counts),
        PostConnectGateListener {
            entered: Arc::clone(&listener_entered),
            release: listener_release,
            fail_after_release: false,
        },
    )
    .await;

    let creator_pool = Arc::clone(&pool);
    let creator = tokio::spawn(async move { creator_pool.get().await });
    tokio::time::timeout(Duration::from_secs(2), listener_entered.notified())
        .await
        .expect("post-connect callback must run after Factory returns");

    // The connection is already physically created, but FilterEventAdapter has not
    // returned ConnectionOpenResult to PoolInner yet.
    assert_eq!(counts.factory_create.load(Ordering::SeqCst), 1);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);
    creator.abort();
    assert!(creator
        .await
        .expect_err("creator must be cancelled inside post-connect callback")
        .is_cancelled());

    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("the pre-installed creation guard must close the post-connect connection");
    assert_close_counts(&counts, "CREATE-CANCEL-09");
    pool.close().await;
}

/// A post-connect Filter error must also close the already-returned raw connection.
#[tokio::test]
async fn create_cancel_10_post_connect_filter_error_closes_returned_connection_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Never,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let listener_entered = Arc::new(Notify::new());
    let listener_release = Arc::new(Semaphore::new(0));
    let pool = build_pool_with_post_connect_gate(
        factory,
        Arc::clone(&counts),
        PostConnectGateListener {
            entered: Arc::clone(&listener_entered),
            release: Arc::clone(&listener_release),
            fail_after_release: true,
        },
    )
    .await;

    let creator_pool = Arc::clone(&pool);
    let creator = tokio::spawn(async move { creator_pool.get().await });
    tokio::time::timeout(Duration::from_secs(2), listener_entered.notified())
        .await
        .expect("post-connect callback must receive the factory connection");

    listener_release.add_permits(1);
    // Druid's get() intentionally retries/re-enters its wait loop after a connect error.
    // This test verifies the physical cleanup of the first rejected connection, not
    // propagation of that error directly from the public acquire retry policy.
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("post-connect error must finish physical cleanup");
    assert_close_counts(&counts, "CREATE-CANCEL-10");
    creator.abort();
    assert!(creator
        .await
        .expect_err("acquisition must be cancelled")
        .is_cancelled());
    pool.close().await;
}

/// RED diagnostic: a caller can destroy its Tokio runtime while physical close is blocked.
/// This test deliberately remains ignored until the independent-executor contract is decided.
#[test]
#[ignore = "RED: forced Tokio runtime termination interrupts the only physical-close future"]
fn create_cancel_11_runtime_teardown_mid_close_does_not_abort_owner() {
    let counts = Arc::new(ProbeCounts::default());
    let for_thread = Arc::clone(&counts);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Semaphore::new(0));
            let close_entered = Arc::new(Notify::new());
            let close_release = Arc::new(Semaphore::new(0));
            let factory = build_factory(
                &for_thread,
                GatePoint::Initialize,
                &entered,
                &release,
                &close_entered,
                &close_release,
                true,
            );
            let pool = build_pool(
                factory,
                Arc::clone(&for_thread),
                GatePoint::Initialize,
                false,
                None,
            )
            .await;
            cancel_creator(pool, entered).await;
            tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
                .await
                .expect("close must be suspended before runtime termination");
        });
        drop(runtime);
    })
    .join()
    .expect("test thread");
    let actual = close_counts(&counts);
    eprintln!("CREATE-CANCEL-11 runtime shutdown: {actual:?}");
    assert_eq!(
        actual,
        (1, 1, 1, 1),
        "runtime teardown must not cancel the only physical close"
    );
}

/// GREEN safety contract: forced Runtime teardown cannot finish an async close, but it
/// must quarantine the raw connection and retain the slot/creator accounting instead
/// of silently dropping the driver object and reporting the capacity as reusable.
#[test]
fn create_cancel_11_runtime_teardown_quarantines_pending_close_owner() {
    let counts = Arc::new(ProbeCounts::default());
    let for_thread = Arc::clone(&counts);
    let pool = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("origin runtime");
        let pool = runtime.block_on(async {
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Semaphore::new(0));
            let close_entered = Arc::new(Notify::new());
            let close_release = Arc::new(Semaphore::new(0));
            let factory = build_factory(
                &for_thread,
                GatePoint::Initialize,
                &entered,
                &release,
                &close_entered,
                &close_release,
                true,
            );
            let pool = build_pool(
                factory,
                Arc::clone(&for_thread),
                GatePoint::Initialize,
                false,
                None,
            )
            .await;
            cancel_creator(Arc::clone(&pool), entered).await;
            tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
                .await
                .expect("close must be suspended before origin runtime termination");
            pool
        });
        drop(runtime);
        pool
    })
    .join()
    .expect("test thread");

    let actual = close_counts(&counts);
    assert_eq!(
        actual,
        (0, 0, 1, 1),
        "runtime teardown must quarantine the raw driver object instead of dropping it"
    );

    let observer_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("observer runtime");
    let report = observer_runtime.block_on(pool.close_with_report());
    assert!(!report.shutdown_complete);
    assert!(report.timed_out);
    assert_eq!(report.pending_creators, 1);
    assert_eq!(report.total_connections, 1);
    assert!(report.close_worker_busy);
    assert!(!report.close_worker_terminated);
}

/// RED: destroying the origin Runtime while the CloseWorker is inside a Holder close
/// currently drops the in-flight holder/driver instead of preserving its close owner.
#[test]
fn create_cancel_16_runtime_teardown_mid_holder_close_preserves_holder_owner() {
    let counts = Arc::new(ProbeCounts::default());
    let for_thread = Arc::clone(&counts);
    let pool = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("origin runtime");
        let pool = runtime.block_on(async {
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Semaphore::new(0));
            let close_entered = Arc::new(Notify::new());
            let close_release = Arc::new(Semaphore::new(0));
            let factory = build_factory(
                &for_thread,
                GatePoint::Never,
                &entered,
                &release,
                &close_entered,
                &close_release,
                true,
            );
            let pool = build_pool(
                factory,
                Arc::clone(&for_thread),
                GatePoint::Never,
                false,
                None,
            )
            .await;
            let mut lease = pool.get().await.expect("borrow probe connection");
            lease.discard_connection();

            // Explicit return transfers the committed Holder into the per-Pool
            // CloseWorker. Wait until the worker is blocked inside raw Connection.close.
            let _return_task = tokio::spawn(async move {
                let _ = lease.close().await;
            });
            tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
                .await
                .expect(
                    "CloseWorker Holder close callback must be suspended before Runtime teardown",
                );
            pool
        });
        drop(runtime);
        pool
    })
    .join()
    .expect("origin test thread");

    let actual = close_counts(&counts);
    eprintln!("CREATE-CANCEL-16 holder runtime shutdown: {actual:?}");
    assert_eq!(
        actual.0, 0,
        "an interrupted Holder close must retain its raw driver instead of silently dropping it"
    );

    let observer_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("observer runtime");
    let report = observer_runtime.block_on(pool.close_with_report());
    eprintln!("CREATE-CANCEL-16 PoolCloseReport: {report:?}");
    assert!(!report.shutdown_complete);
    assert_eq!(report.pending_owner_transfers, 0);
    assert_eq!(report.pending_owner_discards, 1);
    assert_eq!(report.quarantined_close_owners, 1);
    assert!(!report.close_worker_terminated);
    assert!(report.close_worker_failed);
    assert!(
        observer_runtime.block_on(pool.restart()).is_err(),
        "restart must be rejected after forced Runtime teardown quarantines an in-flight Holder"
    );
    assert_eq!(
        counts.driver_drop.load(Ordering::SeqCst),
        0,
        "the interrupted close must not drop the quarantined driver while Pool is alive"
    );

    drop(observer_runtime);
    drop(pool);
    assert_eq!(
        counts.driver_drop.load(Ordering::SeqCst),
        1,
        "Pool destruction must release its quarantined raw driver instead of leaking it"
    );
}

/// The public legacy FilterChain path has no Pool owner callback. If a post-connect
/// Filter future is cancelled before the top-level connection_open returns, quarantine
/// the result instead of silently dropping its raw driver object.
#[tokio::test]
async fn legacy_connection_open_cancellation_quarantines_uncommitted_connection() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Never,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );

    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter {
        counts: Arc::clone(&counts),
    }));
    filters.add_before(Arc::new(FilterEventAdapter::with_listener(
        PostConnectGateListener {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            fail_after_release: false,
        },
    )));
    let filters = Arc::new(filters);

    let creator_filters = Arc::clone(&filters);
    let creator_factory = Arc::clone(&factory);
    let creator = tokio::spawn(async move {
        let mut properties = std::collections::HashMap::new();
        let mut next_connection_id = || 11;
        creator_filters
            .connection_open(
                creator_factory.as_ref(),
                &mut properties,
                0,
                &mut next_connection_id,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("legacy post-connect callback must be suspended");
    creator.abort();
    let join_error = match creator.await {
        Err(error) => error,
        Ok(_) => panic!("legacy open task must be cancelled"),
    };
    assert!(join_error.is_cancelled());

    assert_eq!(
        close_counts(&counts),
        (0, 0, 0, 0),
        "cancelled legacy open must quarantine the uncommitted raw connection"
    );
    assert_eq!(counts.factory_create.load(Ordering::SeqCst), 1);
}

/// A post-connect Filter error also abandons the uncommitted legacy result and must
/// quarantine the raw connection rather than invoke its destructor.
#[tokio::test]
async fn legacy_connection_open_filter_error_quarantines_uncommitted_connection() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Never,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );

    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter {
        counts: Arc::clone(&counts),
    }));
    filters.add_before(Arc::new(FilterEventAdapter::with_listener(
        PostConnectGateListener {
            entered,
            release,
            fail_after_release: true,
        },
    )));

    let mut properties = std::collections::HashMap::new();
    let mut next_connection_id = || 13;
    let result = filters
        .connection_open(
            factory.as_ref(),
            &mut properties,
            0,
            &mut next_connection_id,
        )
        .await;
    assert!(
        result.is_err(),
        "post-connect Filter rejection must be returned"
    );
    assert_eq!(
        close_counts(&counts),
        (0, 0, 0, 0),
        "legacy Filter rejection must quarantine the uncommitted raw connection"
    );
}

/// A successful legacy connection_open handoff commits its result; dropping that result
/// retains the historical direct-caller behavior rather than quarantining every success.
#[tokio::test]
async fn legacy_connection_open_success_commits_result_before_drop() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Never,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );

    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter {
        counts: Arc::clone(&counts),
    }));
    filters.add_before(Arc::new(FilterEventAdapter::with_listener(
        PostConnectGateListener {
            entered,
            release,
            fail_after_release: false,
        },
    )));

    let mut properties = std::collections::HashMap::new();
    let mut next_connection_id = || 12;
    let result = filters
        .connection_open(
            factory.as_ref(),
            &mut properties,
            0,
            &mut next_connection_id,
        )
        .await
        .expect("legacy connection open must succeed");
    assert_eq!(close_counts(&counts), (0, 0, 0, 0));
    drop(result);
    assert_eq!(close_counts(&counts), (1, 0, 0, 0));
}

struct RejectingCloseFilter {
    rejected: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl BeforeFilter for RejectingCloseFilter {
    fn name(&self) -> &str {
        "rejecting-connection-close"
    }

    async fn before(&self, _ctx: &mut druid::core::ExecContext<'_>) -> Result<(), DruidError> {
        Ok(())
    }

    async fn connection_close(
        &self,
        _chain: &mut ConnectionCloseFilterChain<'_>,
    ) -> Result<(), DruidError> {
        self.rejected.fetch_add(1, Ordering::SeqCst);
        Err(DruidError::Other(
            "fault-injected close filter failure".to_owned(),
        ))
    }
}

/// RED: a misbehaving Filter must not suppress the physical Factory.close call.
#[tokio::test]
async fn create_cancel_12_filter_close_error_still_dispatches_factory_close_once() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let rejected = Arc::new(AtomicUsize::new(0));
    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter {
        counts: Arc::clone(&counts),
    }));
    filters.add_before(Arc::new(RejectingCloseFilter {
        rejected: Arc::clone(&rejected),
    }));
    let pool = Arc::new(
        DruidPool::builder()
            .name("creation-close-filter-fault")
            .driver_name("creation-cancellation-probe")
            .factory(factory)
            .filter_chain(Arc::new(filters))
            .max_open(1)
            .default_auto_commit(true)
            .acquire_timeout(Duration::from_secs(2))
            .shutdown_timeout(Duration::from_millis(200))
            .build()
            .await
            .expect("build fault injection pool"),
    );
    cancel_creator(Arc::clone(&pool), entered).await;
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("raw connection Drop must be observable");
    assert_eq!(rejected.load(Ordering::SeqCst), 1);
    assert_eq!(counts.filter_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 1);
    assert_eq!(
        counts.factory_close.load(Ordering::SeqCst),
        1,
        "Filter rejection must not skip the one required Factory close"
    );
    assert_eq!(counts.connection_close.load(Ordering::SeqCst), 1);
    pool.close().await;
}

struct PanickingCloseFilter;

#[async_trait::async_trait]
impl BeforeFilter for PanickingCloseFilter {
    fn name(&self) -> &str {
        "panicking-connection-close"
    }

    async fn before(&self, _ctx: &mut druid::core::ExecContext<'_>) -> Result<(), DruidError> {
        Ok(())
    }

    async fn connection_close(
        &self,
        _chain: &mut ConnectionCloseFilterChain<'_>,
    ) -> Result<(), DruidError> {
        panic!("fault-injected close filter panic")
    }
}

/// A Filter panic must not kill the close worker or suppress the only Factory close.
#[tokio::test]
async fn create_cancel_13_filter_close_panic_keeps_factory_close_obligation() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    let mut filters = FilterChain::new();
    filters.add_before(Arc::new(CancellationProbeFilter {
        counts: Arc::clone(&counts),
    }));
    filters.add_before(Arc::new(PanickingCloseFilter));
    let pool = Arc::new(
        DruidPool::builder()
            .name("creation-close-filter-panic")
            .driver_name("creation-cancellation-probe")
            .factory(factory)
            .filter_chain(Arc::new(filters))
            .max_open(1)
            .default_auto_commit(true)
            .acquire_timeout(Duration::from_secs(2))
            .shutdown_timeout(Duration::from_millis(200))
            .build()
            .await
            .expect("build close-filter panic fixture"),
    );
    cancel_creator(Arc::clone(&pool), entered).await;
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("driver object must drop after the fault");
    assert_eq!(counts.filter_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.factory_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connection_close.load(Ordering::SeqCst), 1);
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 1);
    pool.close().await;
}

/// A permanently blocked driver must leave shutdown incomplete, not discard the close owner.
#[tokio::test]
async fn create_cancel_14_close_deadline_keeps_pending_physical_close_owned() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        true,
    );
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;

    cancel_creator(Arc::clone(&pool), entered).await;
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("driver close must be blocked");
    tokio::time::timeout(Duration::from_secs(2), pool.close())
        .await
        .expect("pool close must return after configured shutdown deadline");
    assert_eq!(counts.driver_drop.load(Ordering::SeqCst), 0);
    assert_eq!(counts.connection_close.load(Ordering::SeqCst), 0);
    assert!(
        !pool.state().close_worker_terminated,
        "shutdown timeout must keep the close owner alive"
    );

    close_release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("close owner must finish after gate is released");
    assert_close_counts(&counts, "CREATE-CANCEL-14");
    tokio::time::timeout(Duration::from_secs(2), pool.close())
        .await
        .expect("second shutdown must join worker after cleanup");
    assert!(pool.state().close_worker_terminated);
}

/// Driver.close can return an error even after it has run; never retry the same close.
#[tokio::test]
async fn create_cancel_15_factory_close_error_is_observed_without_double_close() {
    let counts = Arc::new(ProbeCounts::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(Notify::new());
    let close_release = Arc::new(Semaphore::new(0));
    let factory = build_factory(
        &counts,
        GatePoint::Initialize,
        &entered,
        &release,
        &close_entered,
        &close_release,
        false,
    );
    factory
        .close_error_after_delegate
        .store(true, Ordering::SeqCst);
    let pool = build_pool(
        factory,
        Arc::clone(&counts),
        GatePoint::Initialize,
        false,
        None,
    )
    .await;
    cancel_creator(Arc::clone(&pool), entered).await;
    tokio::time::timeout(Duration::from_secs(2), counts.driver_dropped.notified())
        .await
        .expect("driver close error must not strand the owned connection");
    assert_close_counts(&counts, "CREATE-CANCEL-15");
    pool.close().await;
}
