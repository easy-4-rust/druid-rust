# Design

## Baseline fault (reproduced)

Originally the Pool installed its creation cleanup owner only after `FilterChain::connection_open` had fully returned. Cancellation during initialization, SQL init, validation or defaults capture caused a raw Driver Drop without Filter/Factory close (RED 01-04: `(driver_drop, connection_close, factory_close, filter_close) = (1,0,0,0)`).

A second edge was found: `FilterEventAdapter::connection_connect_after` can await or fail after the Factory has already returned, before the outer FilterChain has returned. A guard installed only after `connection_open` therefore leaves a gap.

### Implemented flow (current working tree)

```text
reserve max_open capacity + register creating task
  -> construct ConnectionCreationGuard with no raw connection
  -> enter FilterChainImpl::connection_open_with_owner
  -> Factory::create_with_properties().await
  -> synchronous on_connection_created(ConnectionInfo, connection_id)
  -> CreationGuard owns raw connection before any post-connect Filter await
  -> post-connect filter callbacks (may await, fail or be cancelled)
  -> initialize_connection / init SQL / validate / capture defaults
  -> synchronous Holder construction from ConnectionInfo + captured defaults
  -> guard.commit() transfers slot and Holder to Pool
```

On any cancellation before Holder commit: `ConnectionCreationGuard::drop` synchronously dispatches a `PendingConnectionClose` command; on ordinary errors, `close_and_wait()` uses the same owned cleanup path. No asynchronous code is executed directly in Drop.

## Ownership boundary

Before Factory returns, the Factory owns any partial connection state. Immediately after a successful return, Druid must own one cleanup obligation. That obligation must remain unique until either:

1. Holder construction succeeds and ownership is committed to the Pool; or
2. The physical close path reaches a defined terminal outcome.

## Architecture decision (implemented)

Reuse the existing `ConnectionCloseWorker` with `ConnectionCloseCommand::Creation { cleanup, queue_permit }`. The command owns `PendingConnectionClose`, holding the raw `ConnectionInfo`, Factory, optional FilterChain, connection id/age, `ConnectionSlotReservation`, `CreatingTaskRegistration` and optional acknowledgement.

- Drop transfers an owned command; it never awaits.
- Creation cleanup executes the Filter -> Factory chain exactly once, without the Holder close timeout that would cancel its sole owner.
- A full/closed bounded close queue falls back to a Tokio task which retains the same owned cleanup envelope and both registrations.
- Slot release and creating-count decrement happen after the close attempt reaches terminal return.
- Pool shutdown waits for `creating_count` before terminating the existing close worker and Filter lifecycle; restart also checks old-generation drain.
- The ordinary public `FilterChainImpl::connection_open` remains as a compatibility API. The Pool alone calls the internal `connection_open_with_owner`; the synchronous owner callback must run before any asynchronous post-connect Filter callback.

Do not introduce a second cleanup worker while this implementation remains sufficient. Avoid having arbitrary Filter implementations directly replace or duplicate the returned physical connection without a well-defined ownership transfer contract.

## Required state transitions

```text
FactoryReturned
  -> GuardedRawConnection
  -> Initializing
  -> InitializingSql
  -> Validating
  -> CapturingDefaults
  -> HolderCommitted

Any pre-commit cancellation/error:
  -> CleanupOwned
  -> FilterCloseDispatched (if configured)
  -> FactoryCloseDispatched
  -> CleanupTerminal
  -> ReleaseCreationSlotAndRegistration
```

The exact representation may differ, but every transition must be exactly-once and observable in tests.

## Capacity and shutdown

The reserved `max_open` slot represents a real physical connection until close is terminal. A cancelled task must not drop the slot reservation while its raw connection is still being cleaned up. Pool shutdown must wait for creation cleanup owners, not merely the original creator future.

## Committed Holder close cancellation

A committed Holder has a different cleanup envelope from a pre-Holder `PendingConnectionClose`. The CloseWorker owns a `PendingHolderClose` while `close_standard_connection()` is in flight. If timeout, panic or forced Runtime teardown drops that Future, `PendingHolderClose::drop` completes the logical return notification and transfers the still-owned Holder into a PoolInner quarantine registry. It does not use `mem::forget`, and it does not retry a close Future that may have partially executed.

The PoolCloseReport exposes `quarantined_close_owners`; any nonzero count keeps `shutdown_complete` false and prevents `restart`. The registry retains the raw driver until the Pool is dropped, at which point ordinary Rust ownership releases it. This is fail-closed retention, not proof of successful physical close. No second Runtime or executor is introduced, and no cross-Runtime driver-affinity guarantee is inferred.

## PoolCloseReport — public shutdown result

DruidPool::close_with_report().await runs the existing shutdown state machine while holding the same lifecycle_lock used by close() and restart(), then assembles a point-in-time PoolCloseReport. DruidDataSource forwards the API. The legacy close() -> () signatures remain source-compatible and delegate to close_with_report, intentionally discarding the report only for callers that do not need it.

### Report semantics

- shutdown_complete: all supervised lifecycle work and all tracked pool ownership have drained. The predicate requires zero pending creator registrations (including transferred creation-cleanup owners), zero pending owner discards, zero quarantined close owners, zero active/idle/total connections, zero queued close commands, no worker command in flight, the close worker terminated, no abnormal worker exit, and initialized Filters destroyed. For a Pool never initialized, Java-compatible close is a no-op and the report may say complete while pool_closed == false.
- timed_out: at least one bounded shutdown phase returned incomplete because the configured shutdown deadline expired. This is intentionally not equivalent to !shutdown_complete: an application-held active lease makes shutdown incomplete but is not itself a timeout.
- pending_creators reads the supervised creating_count; the registration moves with the ConnectionCreationGuard cleanup envelope, so cancellation does not make pending cleanup disappear from the report.
- pending_close_commands is the bounded queue depth (the semaphore-backed queued-command count) and excludes the command currently executing. close_worker_busy is a separate worker-owned atomic set immediately after receive and cleared after that command returns; close_worker_terminated is set only after the receiver drains and the worker exits.
- pending_owner_transfers counts unfinished logical Holder handoffs; worker idle waits only for active leases and transfers. Shutdown also joins already-finished workers and keeps abnormal failure sticky.
- pending_owner_discards and quarantined_close_owners count interrupted Holder closes retained by PoolInner. Quarantine prevents shutdown completion and restart, but does not block worker drain. Close is not retried; dropping the Pool releases the retained drivers.
- close_queue_rejected_total and close_timeout_total expose existing counters. There is no single reliable counter covering every Factory, Filter and Driver close error path; the report deliberately does not invent close_failures.
- The report is a point-in-time snapshot assembled from independently synchronized counters and is not a transactional multi-counter snapshot. Active lease return and worker progress may continue after it is returned; call close_with_report() again to refresh.

Filter destruction has its own completion atomic. The existing filters_initialized flag is cleared when destruction is scheduled, not when it finishes, so it MUST NOT be used as a completion signal. filters_destroyed starts true for a never-initialized Pool, becomes false when Filters initialize, and becomes true only after destroy_filters returns. A timed-out or panicking destroy task leaves it false; the report therefore cannot mistake “destruction started” for “destruction completed”. Individual Filter.destroy errors are logged and swallowed by the existing FilterChain contract; filters_destroyed means the whole destroy pass returned, not that every callback reported success.




If a Filter destroy task panics, its JoinHandle is reaped but filters_destroyed remains false. The report is incomplete without misclassifying the panic as a deadline timeout, and restart MUST fail closed while the prior Filter destroy pass did not complete.

The advanced builder calls mark_filters_initialized before returning its Pool, but direct DruidPool::new does not. Therefore the init path MUST also set the dedicated filters_destroyed completion atomic to false when its compare_exchange first claims filters_initialized. The direct-constructor panic regression first reproduced a false complete report (shutdown_complete=true, filters_destroyed=true) and then passed after this initialization-path fix.

CloseWorker task panic is a distinct terminal failure, not a shutdown deadline. join_close_worker records a sticky close_worker_failed flag when its JoinHandle returns JoinError; PoolCloseReport exposes that flag, keeps shutdown_complete false, and leaves timed_out false. The current Pool generation cannot restart after this failure because the worker may have dropped an in-flight close command. This is deliberately not represented as a universal close_failures count, and no physical close retry is attempted after an unknown partial callback outcome.

When a worker panics during a command, close_worker_busy remains true as an unresolved in-flight marker; it does not mean the task is still running. close_worker_terminated is set only after normal receiver drain, while close_worker_failed distinguishes abnormal task exit.

## Host-owned Tokio Runtime shutdown protocol

Druid does not own the application's Tokio Runtime or ingress/background producers. The host MUST stop new work, stop schedulers/consumers, drain in-flight requests and leases, then call close_with_report concurrently for all Pools. It MUST keep the Runtime alive while pending creators, active leases or a normally running CloseWorker still own asynchronous cleanup. Reports are point-in-time snapshots and must be refreshed after progress. close_worker_failed, or filters_destroyed=false with timed_out=false, is a degraded unresolved outcome, not successful shutdown; do not restart or retry an unknown partial physical close. If timed_out=true and the existing Worker/Filter task is still running, keep the Runtime alive and refresh the report rather than starting a duplicate cleanup. Only after every Pool has reached an accepted terminal policy may the host destroy its Runtime. Forced Runtime termination during a pending creation close is not supported for successful physical close (CREATE-CANCEL-11). If Tokio drops the cleanup future, PendingConnectionClose::drop quarantines the raw ConnectionInfo, slot reservation and creating-task registration; a retained Pool remains observably incomplete. This is fail-closed quarantine, not a Druid library-level executor feature or a promise of cross-Runtime migration.



### Compatibility and scope

No changes are made to Java Druid close semantics or the existing Rust close() -> () API. The new report is additive. It makes shutdown status observable but does not guarantee that a physical Driver close succeeded merely because the supervised lifecycle drained; inspect recorded close-timeout counters and logs. Forced destruction of the Tokio Runtime remains unsupported for successful asynchronous physical close (CREATE-CANCEL-11). The only guarantee is fail-closed quarantine of an interrupted pre-Holder cleanup owner; this change does not add an independent executor.


## Close timeout policy and residual limitations

Committed Holder close is supervised by `PendingHolderClose`. If its async close Future is cancelled by the configured close timeout, worker panic, or Runtime teardown, Drop transfers the still-owned Holder into `PoolInner.quarantined_close_owners`; it does not drop the raw driver or use `mem::forget`. The count is exposed by `PoolCloseReport.quarantined_close_owners`, makes shutdown incomplete and prevents restart. A normal timeout lets CloseWorker continue draining and terminate; a panic or forced Runtime teardown leaves the worker lifecycle abnormal. Quarantined Holders are not retried because the close callback may have partially executed, and are released when PoolInner is dropped. Pre-Holder creation cleanup intentionally does **not** cancel its async close Future on a timeout, because its only cleanup owner would otherwise be dropped. A bounded caller shutdown may report incomplete rather than falsely claim cleanup.

The ConnectionCreationGuard no-runtime branch and PendingConnectionClose cancellation Drop path intentionally retain/leak their cleanup envelope to avoid falsely freeing the slot or dropping the raw connection. This is a fail-closed safety fallback, not successful physical cleanup; the no-active-Runtime branch is covered by a synchronous unit test. The committed Holder close path uses a different, Pool-owned quarantine: PendingHolderClose transfers the Holder into PoolInner.quarantined_close_owners when its close Future is interrupted. PoolCloseReport exposes that count, shutdown remains incomplete, and PoolInner drop releases the retained driver object. No automatic retry is attempted because close may have partially executed. Ordinary close timeout lets the worker continue and terminate; worker panic or Runtime teardown remains abnormal. The legacy direct connection_open() path commits ConnectionOpenResult only after the complete Filter chain returns; an abandoned uncommitted result quarantines its raw ConnectionInfo because that path has no owned Pool/Factory close context. This is cancellation safety, not async close. Additional exceptional Filter/Factory cases remain separate verification items.

Public Pool acquire may retry after an ordinary post-connect Filter error. CREATE-CANCEL-10 therefore measures cleanup of the rejected physical connection rather than requiring the public `get()` to return that error unchanged.

## Host-owned DriverRuntime lease feasibility (research result; not implemented)

### Evidence-backed findings

1. **The RDBC contracts do not express Runtime affinity.** ConnectionFactory is Send + Sync + 'static; Connection is a Send + 'static trait object with an asynchronous close method. These bounds describe ownership/thread transfer, not which Tokio reactor or executor owns a driver resource. There is no factory/connection method that reports an originating Runtime or cleanup executor.
2. **The current SQLx integration is runtime-context-sensitive at connection creation.** The locked SQLx version is 0.8.6. SqlxConnectionFactory::create_adapter_core calls SqlxConnectionAdapter::connect; MySQL, PostgreSQL and Any use SQLx network connection APIs. SQLx 0.8.6 documents Tokio and async-std runtime support and selects Tokio when a Tokio context is present. Its runtime helper uses Handle::try_current() for Tokio spawn operations. SQLite is documented as the chief runtime-agnostic driver exception.
3. **Tokio I/O resources retain reactor association.** Tokio's I/O Registration stores a scheduler handle to the associated runtime. Its source documentation says the association remains until the registration is dropped and explicitly warns that deregistration does not guarantee a resource can be registered with another reactor. Therefore, moving an already-created SQLx MySQL/PostgreSQL connection to an arbitrary second Runtime is not a safe generic cleanup strategy.
4. **A Handle is not a Runtime lifetime lease.** Tokio documents that Arc<Runtime> prevents the Runtime from shutting down, whereas Handle does not. After Runtime shutdown, I/O resources can return errors and timers can panic. A design that stores only Handle does not solve forced Runtime destruction.
5. **Physical close is protocol work, not just Rust Drop.** In the locked SQLx 0.8.6 source, MySQL close sends QUIT then shuts down the stream; PostgreSQL close sends Terminate then shuts down the stream. SQLite close sends shutdown to its dedicated worker thread and awaits its termination; its raw SQLite handle also has a synchronous Drop implementation. These backend differences rule out claiming that one generic raw Drop is equivalent to graceful close.

Relevant local source map:
- RDBC traits: crates/druid-rdbc/src/driver/connection_factory.rs, crates/druid-rdbc/src/connection/connection.rs.
- SQLx creation and close: crates/druid-wrapper/src/sqlx/sqlx_connection_factory.rs, sqlx_connection_adapter/adapter_core.rs, sqlx_connection_actor.rs.
- Druid creation path: crates/druid/src/pool/pool_inner/create.rs, crates/druid/src/core/filter_chain_impl.rs.
- Druid cleanup task ownership: crates/druid/src/pool/connection_close_worker.rs, crates/druid/src/pool/pool_inner.rs, crates/druid/src/pool/druid_pool/acquire.rs.
- Locked versions: SQLx 0.8.6; Tokio 1.54.1.

Official references:
- [SQLx 0.8.6 Runtime Support](https://docs.rs/crate/sqlx/0.8.6/source/src/lib.md)
- [Tokio I/O Registration source](https://docs.rs/tokio/1.54.1/src/tokio/runtime/io/registration.rs.html)
- [Tokio Handle API](https://docs.rs/tokio/1.54.1/tokio/runtime/struct.Handle.html)
- [Tokio Runtime ownership and shutdown](https://docs.rs/tokio/1.54.1/tokio/runtime/struct.Runtime.html)

### Scheme comparison

| Scheme | Assessment | Reason |
|---|---|---|
| Spawn only the close future on a second Runtime after Factory return | **Reject as generic design** | The connection's I/O registration still belongs to its creation reactor; moving the value does not migrate that registration. |
| Store only tokio::runtime::Handle | **Insufficient** | A Handle does not keep its Runtime alive. |
| Use a synchronous abort/drop hook | **Possible separate capability, not graceful close** | Could be driver-specific hard disposal, but must not be reported as Filter/Factory/driver graceful close success. |
| Host-owned strong DriverRuntime lease from creation through close | **Best candidate; requires tests** | Host supplies Arc<Runtime>; Druid retains it, creates runtime-bound resources under its context, and runs the CloseWorker/fallback cleanup on the same Runtime. No Druid-created hidden executor and no cross-Runtime resource migration are needed. |

### Candidate contract (not yet an API)

An opt-in builder setting is proposed:

DruidPoolBuilder::driver_runtime(Arc<tokio::runtime::Runtime>)

The supplied Runtime is owned and configured by the host (multi-threaded with I/O and time drivers enabled, or a current-thread Runtime actively driven by the host). Druid stores a strong Arc<Runtime> lease in PoolInner and cleanup ownership. The host may drop its own Arc, but the Runtime remains alive while Druid still owns the lease.

Implementation shape to validate:

1. Poll the Factory's connection-creation future inside a short-lived Runtime::enter() context on every poll. Do not detach Factory creation into an untracked task: cancellation must still drop the creator future and preserve the existing ConnectionCreationGuard/capacity accounting.
2. Spawn the per-Pool CloseWorker on the leased Runtime. Queue-overflow fallback cleanup must also spawn on this same Runtime, even if the caller's Runtime has already shut down.
3. Keep the strong Runtime lease alive through pending creators, queued/in-flight close work and worker termination. The lease must not be reduced to a Handle.
4. Do not claim that arbitrary driver operations can be moved between runtimes. First test SQLx network connections created under the leased Runtime but used from the application Runtime while the leased Runtime remains alive. If that is not supported, driver operations must also be routed through the affinity Runtime or the candidate must be rejected.
5. The default builder behavior remains unchanged unless the host explicitly opts into a DriverRuntime lease. Druid must not create a Runtime or an extra OS thread itself.

The lease will keep the supplied Runtime alive until the Pool/cleanup ownership releases its strong reference. The host must stop ingress and background producers before dropping its own Runtime owner, and must drop/retire the Pool after its shutdown report is terminal if it wants the Runtime to be released promptly.

### Minimal verification gate before implementation

- Prove a future wrapper enters the configured Runtime context on every poll and still preserves caller cancellation (no detached creator task or orphaned capacity reservation).
- Prove the CloseWorker and queue-overflow fallback continue after the application's Runtime is dropped while the host-owned DriverRuntime Arc remains retained.
- Run SQLx MySQL 8 and PostgreSQL 16 server-session tests: create on the leased Runtime, execute a representative operation from the application Runtime, drop the application Runtime, close on the leased Runtime, and verify the original server session disappears through an independent observer.
- Include a pending post-connect Filter cancellation and an active SQLx cursor at application-Runtime shutdown; prove actor locks/cursor workers do not strand physical close.
- Keep SQLite as a runtime-agnostic control; separately audit DuckDB, HTTP SQL, LibSQL, JDBC Agent and RBDC before making a cross-driver claim.

Until these tests pass, CREATE-CANCEL-11 remains RED for successful physical close after destruction of the originating Runtime. The already-implemented quarantine remains the supported fail-closed behavior.

### Preliminary Runtime Affinity probe (2026-11-15; research only)

The existing untracked test file crates/druid-wrapper/tests/sqlx_runtime_affinity_probe.rs was executed without modifying it:

- cargo test --locked --offline -p druid-wrapper --features sqlx --test sqlx_runtime_affinity_probe: **4 PASS / 0 FAIL**.
- A raw Tokio TCP stream can be polled from a second Runtime while its origin Runtime remains alive.
- After the origin Runtime is destroyed, the old TCP registration is not rehomed to the replacement Runtime; the probe accepts only the expected reactor-shutdown error (or an explicit panic), not success or timeout.
- SQLx SQLite close and Druid's SQLx SQLite actor close both finish after the connecting Runtime is destroyed. This is consistent with SQLite's dedicated worker-thread path.
- This probe does **not** test live SQLx MySQL/PostgreSQL connections, active network cursors, or a host-owned Arc<Runtime> lease. It does not authorize a generic cross-Runtime cleanup API.
- The result supports keeping the candidate lease opt-in and unimplemented until the MySQL 8 / PostgreSQL 16 verification gate below passes.

## Verification

- Deterministic barriers, not sleeps.
- Explicit counters for connection Drop, Connection.close, Factory.close and Filter close.
- Pool counter snapshots before/after cancellation.
- Gate physical close to prove max_open remains reserved until cleanup finishes.
- Shutdown blocked on cleanup gate to prove supervision.
- Repeated cancellation and concurrent acquire to prove exactly-once and no oversubscription.
