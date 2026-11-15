# druid-pool-creation-cancellation Specification

## Purpose

Define cancellation-safe ownership and cleanup for a physical database connection after its Factory successfully returns it and before a Pool commits it into a `DruidConnectionHolder`.

## ADDED Requirements

### Requirement: Returned connections retain one cleanup owner

After a connection factory returns an owned connection, the Druid runtime MUST maintain exactly one owner responsible for either transferring the connection into a committed Holder or closing it through the configured physical close path.

#### Scenario: Creator future is cancelled during initialization

- **WHEN** a creator task is cancelled after Factory return and before Holder commit
- **THEN** the raw connection MUST NOT be silently dropped as the only cleanup action
- **AND** a supervised cleanup owner MUST receive the connection and close context.

### Requirement: Physical close preserves configured filters

When a pre-Holder connection is abandoned because of cancellation or initialization failure, the runtime MUST dispatch the configured connection-close Filter chain and then the Factory close callback exactly once.

#### Scenario: Filter chain is configured

- **WHEN** a returned connection is cancelled before Holder commit
- **THEN** the close filter MUST observe one close event
- **AND** the Factory close callback MUST be invoked once.

### Requirement: Capacity remains reserved during cleanup

The runtime MUST retain the physical connection's `max_open` capacity reservation until the cleanup owner reaches its defined terminal state.

#### Scenario: Cleanup is blocked

- **WHEN** the cancelled connection's physical close is deliberately blocked
- **THEN** another acquisition MUST NOT exceed the configured `max_open` limit.

### Requirement: Pool shutdown supervises pending creation cleanup

Pool shutdown MUST account for cleanup work transferred from cancelled creator tasks and MUST NOT report shutdown completion while such work has no terminal disposition.

#### Scenario: Shutdown overlaps creation cancellation

- **WHEN** Pool shutdown begins while a returned connection is being cleaned up
- **THEN** shutdown MUST wait for or explicitly account for the supervised cleanup owner before terminating the relevant worker lifecycle.

#### Scenario: Runtime is destroyed while creation cleanup is suspended

- **GIVEN** PendingConnectionClose owns a Factory-returned ConnectionInfo, its max_open slot reservation and its creating-task registration
- **WHEN** Tokio destroys the Runtime while the asynchronous Filter/Factory close callback is still pending
- **THEN** PendingConnectionClose Drop MUST quarantine the raw ConnectionInfo rather than silently drop the driver object
- **AND** the slot reservation and creating-task registration MUST remain held
- **AND** a later report from a retained Pool MUST remain incomplete with pending_creators > 0 and total_connections > 0
- **AND** Runtime teardown MUST NOT be represented as successful physical close; successful async close requires the host to keep the originating Runtime alive.

#### Scenario: Legacy direct connection_open is cancelled before handoff

- **GIVEN** the public FilterChain connection_open path owns a ConnectionOpenResult while a post-connect Filter callback is pending
- **WHEN** the caller future is cancelled or a Filter returns an error before the top-level connection_open returns success
- **THEN** the uncommitted ConnectionOpenResult MUST quarantine its ConnectionInfo rather than invoke the raw driver destructor
- **AND** a successful top-level connection_open return MUST commit the result and preserve the legacy caller-owned lifetime behavior.

#### Scenario: Creation guard is dropped without an active Tokio Runtime

- **GIVEN** ConnectionCreationGuard owns a Factory-returned ConnectionInfo, a max_open slot reservation and a creating-task registration
- **WHEN** the guard is dropped on a thread with no active Tokio Runtime
- **THEN** it MUST quarantine the entire cleanup ownership bundle rather than drop the raw driver object
- **AND** it MUST NOT invoke asynchronous Connection.close or Factory.close without an executor
- **AND** the slot reservation and creating-task registration MUST remain held so a later retained-Pool report cannot claim shutdown completion.

#### Scenario: Committed Holder close is interrupted

- **GIVEN** a committed Holder is owned by PendingHolderClose while its asynchronous physical Connection.close callback is pending
- **WHEN** the callback future is cancelled by Runtime teardown, timeout, or panic
- **THEN** PendingHolderClose MUST transfer the Holder into a PoolInner-owned quarantine instead of dropping the raw driver or using an unbounded process-lifetime mem::forget
- **AND** PoolCloseReport MUST expose the quarantined Holder count and MUST keep shutdown_complete=false while that count is nonzero
- **AND** the Holder MUST NOT be automatically retried because the driver close may have partially executed
- **AND** dropping the Pool MUST release the quarantined Holder and its raw driver exactly once
- **AND** a normal close timeout MUST allow CloseWorker to continue draining and terminate; a worker panic or Runtime teardown MUST remain observably abnormal.

#### Scenario: Quarantined ownership does not block worker drain

- **GIVEN** a logical owner may still be transferring a discarded Holder, and interrupted Holder closes may remain quarantined
- **WHEN** shutdown decides whether the CloseWorker can drain
- **THEN** pending_owner_transfers MUST track only unfinished logical ownership handoffs and MUST keep the worker alive until transfer completes
- **AND** pending_owner_discards MUST track interrupted Holder close owners retained in quarantine, independently of transfers
- **AND** worker shutdown MUST wait for active leases and transfers, not permanent quarantine counts
- **AND** shutdown MUST observe an already-finished worker JoinHandle even when active leases or transfers remain, and abnormal exit MUST set sticky close_worker_failed
- **AND** quarantined Holders MUST continue to prevent shutdown_complete and restart even after a normal worker drain.

### Requirement: Host-owned driver runtime lease preserves resource affinity

A Pool MAY be configured with a host-owned strong Tokio Runtime lease. When configured, Druid MUST retain that runtime owner for every driver resource and cleanup task whose I/O or timers are bound to it. Druid MUST NOT create a hidden Runtime or assume an already-created driver resource can migrate to a different Runtime.

#### Scenario: Host releases its Runtime owner while Pool cleanup is pending

- **GIVEN** the Pool was configured with a host-owned Arc<tokio::runtime::Runtime> that has the required I/O and time drivers
- **AND** Druid has created a physical connection while polling the Factory future in that Runtime's entered context
- **WHEN** the host drops its own Runtime Arc while a Pool connection or cleanup obligation remains
- **THEN** Druid MUST retain a strong Runtime owner until the Pool's driver cleanup lifecycle reaches its terminal policy
- **AND** the CloseWorker and queue-overflow cleanup task MUST execute on that same Runtime
- **AND** Druid MUST NOT transfer the existing driver resource to a different Runtime as a generic fallback
- **AND** the host MUST be able to release the Runtime after the Pool has drained and released its Runtime lease.

#### Scenario: Only a Runtime Handle is supplied

- **GIVEN** a caller supplies a Tokio Handle without a strong owner of its Runtime
- **WHEN** the external owner drops the Runtime while cleanup is pending
- **THEN** the Handle MUST NOT be treated as proof that the Runtime remains alive
- **AND** the Pool MUST retain the existing fail-closed behavior unless a strong Runtime lease is configured.

### Requirement: Cleanup is exactly once

A connection abandoned before Holder commit MUST have at most one physical close dispatch and MUST never be both committed to the idle Pool and discarded.

#### Scenario: Repeated cancellation or close attempts

- **WHEN** cancellation, error handling, shutdown and retry signals race
- **THEN** the connection MUST have one terminal ownership disposition and no duplicate close dispatch.

### Requirement: Post-connect Filter awaits do not create an unowned gap

The Pool MUST install physical connection cleanup ownership synchronously when the Factory returns, before executing any awaited Filter callback which follows successful physical connection creation. A Filter must not have to return the complete `ConnectionOpenResult` before ownership is protected.

#### Scenario: Filter post-connect callback is cancelled

- **GIVEN** a Factory has returned a physical connection
- **AND** the `FilterEventAdapter::connection_connect_after` callback is suspended
- **WHEN** the creator future is cancelled
- **THEN** the Filter close and Factory close MUST each run once
- **AND** the driver object MUST be dropped only after close has returned.

#### Scenario: Filter post-connect callback returns an error

- **GIVEN** the Factory returned a physical connection
- **WHEN** a Filter post-connect callback returns an error
- **THEN** the Pool MUST close the physical connection through the configured close chain exactly once
- **AND** the caller's higher-level acquire/retry policy MAY retry; the close obligation remains independent of error propagation.

### Requirement: Pool shutdown completion is observable without breaking the legacy close API

The native Druid Pool MUST expose an additive structured shutdown report. The existing close method MUST retain its current signature and behavior for source compatibility. A report MUST distinguish a completed shutdown, a shutdown deadline expiration, and an incomplete shutdown caused by outstanding application-owned leases.

#### Scenario: All supervised shutdown work has drained

- **GIVEN** an initialized Pool with no active leases or pending creation/close ownership
- **WHEN** close_with_report returns after shutdown
- **THEN** shutdown_complete MUST be true
- **AND** pending_creators, pending_owner_transfers, pending_owner_discards, active_connections, idle_connections, total_connections and pending_close_commands MUST be zero
- **AND** close_worker_busy MUST be false
- **AND** close_worker_terminated and filters_destroyed MUST be true.

#### Scenario: Shutdown deadline expires while the close worker is active

- **GIVEN** a physical close callback is blocked and at least one additional close command remains queued
- **WHEN** close_with_report reaches the configured shutdown deadline
- **THEN** shutdown_complete MUST be false and timed_out MUST be true
- **AND** pending_close_commands and close_worker_busy MUST identify outstanding work separately
- **AND** close_worker_terminated MUST remain false
- **AND** a later close_with_report call after the worker drains MUST report completion.

#### Scenario: Filter destruction remains pending after the shutdown deadline

- **GIVEN** a Filter destroy callback is blocked beyond the configured shutdown deadline
- **WHEN** close_with_report returns
- **THEN** filters_destroyed MUST be false
- **AND** shutdown_complete MUST be false and timed_out MUST be true
- **AND** after the Filter callback completes, a subsequent report MUST show filters_destroyed and shutdown_complete as true.

#### Scenario: A Filter destroy callback panics

- **GIVEN** a Filter destroy callback panics while the Pool is closing
- **WHEN** close_with_report observes the terminated destroy task
- **THEN** filters_destroyed MUST remain false
- **AND** shutdown_complete MUST be false while timed_out remains false
- **AND** restart MUST fail closed rather than start a new generation with an incomplete Filter destroy pass.

#### Scenario: Direct DruidPool constructor tracks Filter lifecycle before initialization

- **GIVEN** a Pool is created through DruidPool::new with a configured FilterChain rather than the advanced builder
- **WHEN** init claims the Filter lifecycle and a later destroy callback panics
- **THEN** filters_destroyed MUST remain false
- **AND** shutdown_complete MUST remain false without misclassifying the panic as a deadline timeout
- **AND** restart MUST fail closed.




#### Scenario: An application still owns an active connection

- **GIVEN** the Pool is closed to new acquisitions but an application-held lease has not been returned
- **WHEN** close_with_report returns without any shutdown phase reaching its deadline
- **THEN** shutdown_complete MUST be false and timed_out MUST be false
- **AND** active_connections MUST report the outstanding lease
- **AND** a later report after the lease is returned and cleanup finishes MUST report completion.

#### Scenario: Pool has never been initialized

- **GIVEN** a Pool that has never initialized its worker or Filter lifecycle
- **WHEN** close_with_report is called
- **THEN** the report MUST indicate shutdown_complete without claiming pool_closed
- **AND** no worker or physical connection cleanup MUST be fabricated.

#### Scenario: Legacy close API remains compatible

- **GIVEN** existing callers that invoke close and expect no return value
- **WHEN** they compile against the additive report API
- **THEN** close MUST retain its existing signature and delegate to the same lifecycle shutdown path
- **AND** callers that need lifecycle evidence MAY call close_with_report.

### Requirement: Shutdown report fields must be backed by observable ownership state

The report MUST use existing counters and explicitly tracked worker state. It MUST NOT invent a universal physical close-failure count when Factory, Filter and Driver failures are not all counted by one reliable source.

#### Scenario: Queue depth and active worker command are reported separately

- **GIVEN** the CloseWorker has received a command and is executing it while more commands remain queued
- **WHEN** a shutdown report is assembled
- **THEN** pending_close_commands MUST describe only queued commands
- **AND** close_worker_busy MUST describe the command currently being processed
- **AND** pending_creators MUST continue to include a creation cleanup owner transferred from a cancelled creator.

#### Scenario: Physical close worker panics while processing a command

- **GIVEN** a Factory or Driver close callback panics inside CloseWorker
- **WHEN** close_with_report joins the worker task
- **THEN** close_worker_failed MUST be true
- **AND** shutdown_complete MUST be false while timed_out remains false
- **AND** close_worker_terminated MUST remain false and close_worker_busy MUST remain true because the in-flight command disposition is unresolved
- **AND** restart MUST fail closed because the in-flight physical close disposition is unresolved.

#### Scenario: Real SQLx server session disappears after Pool shutdown

- **GIVEN** a MySQL or PostgreSQL SQLx connection is borrowed through DruidPool and its server session identifier is recorded
- **WHEN** the Pool is closed, the active lease is returned, and CloseWorker reports a completed drain
- **THEN** shutdown_complete MUST be true, close_worker_failed MUST be false, and close_timeout_total MUST be zero
- **AND** an independent SQLx observer connection MUST report zero server sessions for the original identifier.


#### Scenario: Snapshot is refreshed after asynchronous progress

- **GIVEN** a report was returned while cleanup remained outstanding
- **WHEN** a lease is returned or the close worker progresses
- **THEN** the previous report MUST remain an immutable snapshot
- **AND** a subsequent close_with_report call MUST expose the newer observed state.


### Requirement: Creation cleanup retains owner during queue pressure

The runtime MUST preserve the pending connection, slot reservation and creator registration when the bounded close queue cannot accept a command.

#### Scenario: Close queue is full

- **WHEN** four creator futures are cancelled with close queue capacity one
- **THEN** each returned connection MUST retain a cleanup owner
- **AND** the physical Filter and Factory close callbacks MUST execute exactly once for each connection
- **AND** Pool capacity and shutdown accounting MUST remain valid.

### Requirement: Runtime termination handling is explicitly governed

The implementation MUST NOT treat absence or termination of a Tokio runtime as successful physical close. Until a supported fallback is verified, this is an explicit unresolved production-risk boundary; `mem::forget` is a fail-closed accounting fallback, not cleanup success.

#### Scenario: Creator is dropped when no Tokio runtime exists

- **GIVEN** the Pool owns a physical connection returned by its Factory
- **WHEN** the creation guard is dropped without a running Tokio executor
- **THEN** the runtime MUST NOT record successful physical close
- **AND** any retained capacity and incomplete shutdown obligation MUST be observable or documented as an unresolved cleanup state
- **AND** production readiness MUST remain blocked until the supported-runtime policy or fallback is verified.

### Requirement: Creation cleanup preserves a physical close attempt across Filter faults

The pending-creation cleanup path MUST call the configured physical Factory close at most once, even if a custom close Filter returns without delegation or panics. If no Filter dispatched the Factory, the cleanup runtime MUST attempt the Factory close once while retaining the original Filter failure or panic as the primary reported error.

#### Scenario: Filter fails before Factory close

- **GIVEN** a cancelled physical connection awaiting cleanup
- **WHEN** a custom Filter returns an error without delegating to the close chain
- **THEN** the Factory close MUST be attempted once
- **AND** the original Filter error MUST remain observable
- **AND** the physical connection MUST NOT be returned to the idle pool.

#### Scenario: Filter panics before Factory close

- **GIVEN** a cancelled physical connection awaiting cleanup
- **WHEN** a custom Filter panics before invoking the Factory
- **THEN** the cleanup runner MUST catch that panic without losing the raw connection owner
- **AND** the Factory close MUST be attempted at most once
- **AND** the failure MUST be observable rather than silently reported as successful.

#### Scenario: Factory has already been invoked

- **GIVEN** a Filter forwarded to the underlying Factory
- **WHEN** Factory.close returns an error or a Filter later fails
- **THEN** the Factory MUST NOT be invoked a second time by the cancellation cleanup fallback.

### Requirement: Shutdown deadlines distinguish unfinished cleanup from successful close

A configured Pool shutdown deadline MUST NOT cancel the sole pending-creation physical-close Future. Expiring the deadline MAY return control to the caller while the close worker still owns the connection, but it MUST NOT claim that the physical close completed.

#### Scenario: Driver close is blocked beyond the shutdown deadline

- **GIVEN** a cancelled creator whose physical close is blocked
- **WHEN** Pool.close reaches the configured deadline
- **THEN** the close worker MUST remain live and the raw connection MUST NOT be counted as physically closed
- **AND** releasing the driver close gate MUST allow the same owner to finish and the worker to terminate.

### Requirement: Forced executor termination is a tracked release blocker

The runtime MUST NOT claim guaranteed asynchronous driver close if the entire executor responsible for a pending close is forcibly destroyed. An unsupported forced-teardown scenario MUST remain an explicit test and OpenSpec blocker until an independently verified executor/driver-affinity contract is available.

#### Scenario: Originating runtime is forcibly destroyed mid-close

- **GIVEN** a physical close callback has started but is still suspended
- **WHEN** the only Tokio runtime running that close Future is destroyed
- **THEN** the behavior MUST be identified as unsupported or unresolved
- **AND** an ignored RED regression case MUST preserve the evidence until the contract is decided and verified.
### Requirement: Committed Holder close cancellation remains Pool-owned

After a physical connection has been committed into a Holder, cancellation of the Holder's asynchronous physical-close Future MUST NOT silently drop the raw driver object. The Pool MUST retain the interrupted Holder in an owned quarantine registry, expose the retained count, and prevent lifecycle operations from claiming a fully drained or restartable Pool.

#### Scenario: Originating Runtime is forcibly destroyed during CloseWorker Holder close

- **GIVEN** the CloseWorker owns a committed Holder and is suspended inside its physical close callback
- **WHEN** Tokio destroys the Runtime that owns the CloseWorker task
- **THEN** the raw driver object MUST remain alive while the Pool remains alive
- **AND** PoolCloseReport MUST expose one quarantined close owner and report shutdown_complete = false
- **AND** the abnormal CloseWorker termination MUST remain observable and restart MUST be rejected
- **AND** dropping the Pool MUST release the quarantined Holder/driver instead of leaking it.

#### Scenario: Holder close reaches its configured timeout

- **GIVEN** a committed Holder whose physical close does not finish before close_timeout
- **WHEN** the CloseWorker's timeout drops the close Future
- **THEN** the Holder MUST move into the Pool-owned quarantine registry
- **AND** shutdown_complete MUST remain false even if the CloseWorker itself drains normally
- **AND** restart MUST be rejected while the quarantine remains
- **AND** the interrupted close Future MUST NOT be retried automatically because it may have partially executed.
