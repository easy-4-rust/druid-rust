//! PoolCloseReport contract tests.
//!
//! These tests lock the public PoolCloseReport contract.
//!
//! The initial API probe was run before production changes and failed to compile because
//! PoolCloseReport and DruidPool::close_with_report did not exist (recorded RED evidence).

use druid::core::{Connection, ConnectionFactory, ExecResult, RdbcError, Row, Value};
use druid::pool::{DruidPool, PoolCloseReport};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

struct DirectConstructorPanickingDestroyFilter;

#[async_trait::async_trait]
impl druid::core::BeforeFilter for DirectConstructorPanickingDestroyFilter {
    fn name(&self) -> &str {
        "direct-constructor-panicking-destroy"
    }

    async fn before(
        &self,
        _context: &mut druid::core::ExecContext<'_>,
    ) -> Result<(), druid::core::DruidError> {
        Ok(())
    }

    async fn destroy(&self) -> Result<(), druid::core::DruidError> {
        panic!("fault-injected direct-constructor Filter destroy panic");
    }
}

struct CloseReportConnection {
    close_gate: Arc<Semaphore>,
    close_entered: Arc<AtomicUsize>,
    close_completed: Arc<AtomicUsize>,
    panic_on_close: bool,
}

druid_rdbc::impl_standard_wrapper!(CloseReportConnection => Connection);

#[async_trait::async_trait]
impl Connection for CloseReportConnection {
    async fn exec(&mut self, _sql: &str, _params: Vec<Value>) -> Result<ExecResult, RdbcError> {
        Ok(ExecResult::default())
    }

    async fn fetch(&mut self, _sql: &str, _params: Vec<Value>) -> Result<Vec<Row>, RdbcError> {
        Ok(Vec::new())
    }

    async fn begin(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn ping(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.close_entered.fetch_add(1, Ordering::AcqRel);
        if self.panic_on_close {
            panic!("fault-injected physical Connection.close panic");
        }
        let permit = self
            .close_gate
            .acquire()
            .await
            .expect("close gate remains open");
        permit.forget();
        self.close_completed.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(false)
    }
}

struct CloseReportFactory {
    close_gate: Arc<Semaphore>,
    close_entered: Arc<AtomicUsize>,
    close_completed: Arc<AtomicUsize>,
    create_gate: Option<Arc<Semaphore>>,
    create_entered: Arc<AtomicUsize>,
    panic_on_close: AtomicBool,
}

#[async_trait::async_trait]
impl ConnectionFactory for CloseReportFactory {
    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        if let Some(gate) = &self.create_gate {
            self.create_entered.fetch_add(1, Ordering::AcqRel);
            let permit = gate
                .acquire()
                .await
                .map_err(|error| RdbcError::Other(error.to_string()))?;
            permit.forget();
        }
        Ok(Box::new(CloseReportConnection {
            close_gate: Arc::clone(&self.close_gate),
            close_entered: Arc::clone(&self.close_entered),
            close_completed: Arc::clone(&self.close_completed),
            panic_on_close: self.panic_on_close.load(Ordering::Acquire),
        }))
    }

    async fn validate(&self, connection: &mut Box<dyn Connection>) -> Result<(), RdbcError> {
        connection.ping().await
    }
}

fn factory(
    close_gate: Arc<Semaphore>,
    create_gate: Option<Arc<Semaphore>>,
    close_entered: &Arc<AtomicUsize>,
    close_completed: &Arc<AtomicUsize>,
    create_entered: &Arc<AtomicUsize>,
) -> Arc<CloseReportFactory> {
    Arc::new(CloseReportFactory {
        close_gate,
        close_entered: Arc::clone(close_entered),
        close_completed: Arc::clone(close_completed),
        create_gate,
        create_entered: Arc::clone(create_entered),
        panic_on_close: AtomicBool::new(false),
    })
}

async fn build_pool(
    factory: Arc<CloseReportFactory>,
    max_open: usize,
    close_queue_capacity: usize,
    shutdown_timeout: Duration,
) -> DruidPool {
    DruidPool::builder()
        .name("pool-close-report")
        .driver_name("close-report-test")
        .factory(factory)
        .max_open(max_open)
        .close_queue_capacity(close_queue_capacity)
        .close_timeout(Duration::from_secs(5))
        .shutdown_timeout(shutdown_timeout)
        .acquire_timeout(Duration::from_secs(2))
        .build()
        .await
        .expect("pool builds")
}

async fn wait_for_count(counter: &AtomicUsize, expected: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while counter.load(Ordering::Acquire) < expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("counter reaches expected value");
}

fn assert_completed(report: &PoolCloseReport) {
    assert!(report.shutdown_complete, "{report:#?}");
    assert!(!report.timed_out, "{report:#?}");
    assert!(report.pool_closed, "{report:#?}");
    assert_eq!(report.pending_creators, 0, "{report:#?}");
    assert_eq!(report.active_connections, 0, "{report:#?}");
    assert_eq!(report.idle_connections, 0, "{report:#?}");
    assert_eq!(report.pending_close_commands, 0, "{report:#?}");
    assert_eq!(report.total_connections, 0, "{report:#?}");
    assert!(!report.close_worker_busy, "{report:#?}");
    assert!(!report.close_worker_failed, "{report:#?}");
    assert!(report.close_worker_terminated, "{report:#?}");
    assert!(report.filters_destroyed, "{report:#?}");
}

#[tokio::test]
async fn close_report_reports_completed_shutdown_and_is_idempotent() {
    let close_gate = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let pool = build_pool(
        factory(
            close_gate,
            None,
            &close_entered,
            &close_completed,
            &create_entered,
        ),
        1,
        1,
        Duration::from_secs(2),
    )
    .await;

    let mut connection = pool.get().await.expect("borrow connection");
    connection.close().await.expect("return connection to pool");

    let report = pool.close_with_report().await;
    assert_completed(&report);
    assert_eq!(close_completed.load(Ordering::Acquire), 1);

    let repeated = pool.close_with_report().await;
    assert_completed(&repeated);
    assert_eq!(close_completed.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn close_report_exposes_shutdown_timeout_and_pending_worker_then_recovers() {
    let close_gate = Arc::new(Semaphore::new(0));
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let pool = build_pool(
        factory(
            Arc::clone(&close_gate),
            None,
            &close_entered,
            &close_completed,
            &create_entered,
        ),
        2,
        1,
        Duration::from_millis(60),
    )
    .await;

    let mut first = pool.get().await.expect("first connection");
    first.discard_connection();
    wait_for_count(&close_entered, 1).await;

    let mut second = pool.get().await.expect("second connection");
    second.discard_connection();
    assert_eq!(pool.state().close_queue_depth, 1);

    let timed_out = pool.close_with_report().await;
    assert!(!timed_out.shutdown_complete, "{timed_out:#?}");
    assert!(timed_out.timed_out, "{timed_out:#?}");
    assert!(timed_out.pool_closed, "{timed_out:#?}");
    assert_eq!(timed_out.pending_creators, 0, "{timed_out:#?}");
    assert_eq!(timed_out.pending_close_commands, 1, "{timed_out:#?}");
    assert!(timed_out.close_worker_busy, "{timed_out:#?}");
    assert!(!timed_out.close_worker_terminated, "{timed_out:#?}");
    assert_eq!(close_completed.load(Ordering::Acquire), 0);

    close_gate.add_permits(2);
    wait_for_count(&close_completed, 2).await;
    let recovered = pool.close_with_report().await;
    assert_completed(&recovered);
    assert_eq!(close_completed.load(Ordering::Acquire), 2);
}

#[tokio::test]
async fn close_report_counts_creator_until_factory_result_is_cleaned_up() {
    let close_gate = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let create_gate = Arc::new(Semaphore::new(0));
    let pool = Arc::new(
        build_pool(
            factory(
                Arc::clone(&close_gate),
                Some(Arc::clone(&create_gate)),
                &close_entered,
                &close_completed,
                &create_entered,
            ),
            1,
            1,
            Duration::from_millis(60),
        )
        .await,
    );

    let acquiring_pool = Arc::clone(&pool);
    let acquiring = tokio::spawn(async move { acquiring_pool.get().await });
    wait_for_count(&create_entered, 1).await;

    let pending = pool.close_with_report().await;
    assert!(!pending.shutdown_complete, "{pending:#?}");
    assert!(pending.timed_out, "{pending:#?}");
    assert_eq!(pending.pending_creators, 1, "{pending:#?}");
    assert!(!pending.close_worker_terminated, "{pending:#?}");

    create_gate.add_permits(1);
    let _acquire_result = tokio::time::timeout(Duration::from_secs(2), acquiring)
        .await
        .expect("acquire task finishes after Factory returns")
        .expect("acquire task does not panic");
    wait_for_count(&close_completed, 1).await;

    let completed = pool.close_with_report().await;
    assert_completed(&completed);
    assert_eq!(completed.pending_creators, 0);
    assert_eq!(close_completed.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn close_report_distinguishes_active_lease_from_shutdown_timeout() {
    let close_gate = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let pool = build_pool(
        factory(
            close_gate,
            None,
            &close_entered,
            &close_completed,
            &create_entered,
        ),
        1,
        1,
        Duration::from_secs(2),
    )
    .await;

    let mut connection = pool.get().await.expect("borrow active connection");
    let report = pool.close_with_report().await;
    assert!(!report.shutdown_complete, "{report:#?}");
    assert!(!report.timed_out, "{report:#?}");
    assert!(report.pool_closed, "{report:#?}");
    assert_eq!(report.active_connections, 1, "{report:#?}");
    assert!(!report.close_worker_terminated, "{report:#?}");

    connection
        .close()
        .await
        .expect("return active lease after close");
    wait_for_count(&close_completed, 1).await;
    let completed = pool.close_with_report().await;
    assert_completed(&completed);
}

#[tokio::test]
async fn close_report_is_complete_for_pool_that_was_never_initialized() {
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let pool = build_pool(
        factory(
            Arc::new(Semaphore::new(1)),
            None,
            &close_entered,
            &close_completed,
            &create_entered,
        ),
        1,
        1,
        Duration::from_secs(2),
    )
    .await;

    let report = pool.close_with_report().await;
    assert!(report.shutdown_complete, "{report:#?}");
    assert!(!report.timed_out, "{report:#?}");
    assert!(!report.pool_closed, "{report:#?}");
    assert_eq!(report.pending_creators, 0, "{report:#?}");
    assert_eq!(report.pending_close_commands, 0, "{report:#?}");
    assert!(!report.close_worker_busy, "{report:#?}");
    assert!(report.close_worker_terminated, "{report:#?}");
    assert!(report.filters_destroyed, "{report:#?}");
}

#[tokio::test]
async fn close_report_tracks_filter_lifecycle_for_direct_pool_constructor() {
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let mut chain = druid::core::FilterChain::new();
    chain.add_before(Arc::new(DirectConstructorPanickingDestroyFilter));
    let mut config = druid::pool::PoolInnerConfig::default();
    config.shutdown_timeout = Duration::from_millis(100);
    let pool = DruidPool::new(
        "direct-constructor-close-report".to_owned(),
        "close-report-test".to_owned(),
        factory(
            Arc::new(Semaphore::new(1)),
            None,
            &close_entered,
            &close_completed,
            &create_entered,
        ),
        config,
        Some(Arc::new(chain)),
    );

    pool.init()
        .await
        .expect("direct constructor initializes Filters");
    let report = pool.close_with_report().await;
    assert!(!report.shutdown_complete, "{report:#?}");
    assert!(!report.timed_out, "{report:#?}");
    assert!(!report.filters_destroyed, "{report:#?}");
    assert!(pool.restart().await.is_err());
}

#[tokio::test]
async fn close_report_marks_close_worker_panic_and_prevents_restart() {
    let close_gate = Arc::new(Semaphore::new(1));
    let close_entered = Arc::new(AtomicUsize::new(0));
    let close_completed = Arc::new(AtomicUsize::new(0));
    let create_entered = Arc::new(AtomicUsize::new(0));
    let factory = factory(
        close_gate,
        None,
        &close_entered,
        &close_completed,
        &create_entered,
    );
    let pool = build_pool(Arc::clone(&factory), 2, 1, Duration::from_secs(2)).await;
    let mut active_lease = pool.get().await.unwrap();
    factory.panic_on_close.store(true, Ordering::Release);

    let mut connection = pool.get().await.expect("borrow connection");
    connection.discard_connection();
    wait_for_count(&close_entered, 1).await;

    let report = pool.close_with_report().await;
    assert_eq!(report.active_connections, 1, "{report:#?}");
    assert_eq!(report.pending_owner_discards, 1, "{report:#?}");
    assert_eq!(report.quarantined_close_owners, 1, "{report:#?}");
    assert!(!report.shutdown_complete, "{report:#?}");
    assert!(!report.timed_out, "{report:#?}");
    assert!(!report.close_worker_terminated, "{report:#?}");
    assert!(report.close_worker_busy, "{report:#?}");
    assert!(report.close_worker_failed, "{report:#?}");
    assert!(
        pool.restart().await.is_err(),
        "restart must not hide a panicked close worker"
    );
    active_lease.close().await.unwrap();
    let repeated = pool.close_with_report().await;
    assert!(repeated.close_worker_failed, "{repeated:#?}");
    assert!(!repeated.shutdown_complete, "{repeated:#?}");
    assert_eq!(close_completed.load(Ordering::Acquire), 1);
}
