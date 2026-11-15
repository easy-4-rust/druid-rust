# Tasks

## 1. Audit and deterministic RED fixture

- [x] 1.1 Add `docs/audit/connection-creation-cancellation.md` with baseline, source map, invariants, risk table and evidence ledger.
- [x] 1.2 Add isolated `connection_creation_cancellation_test.rs` fixture with counters for raw Drop, Connection.close, Factory.close and Filter close.
- [x] 1.3 Implement CREATE-CANCEL-01: gate `set_auto_commit` during initialization, abort the creator task, and run the test against unmodified production code.
- [x] 1.4 Record the RED behavior (Driver Drop=1, Connection/Factory/Filter Close=0), distinct from a compile/infrastructure failure.

## 2. Remaining cancellation points

- [x] 2.1 CREATE-CANCEL-02: cancel during init SQL Statement.execute; assert statement and connection disposition.
- [x] 2.2 CREATE-CANCEL-03: cancel inside a gated ValidConnectionChecker or validation query.
- [x] 2.3 CREATE-CANCEL-04: cancel during `ConnectionDefaults::capture_standard` at the awaited warnings read.
- [x] 2.4 Confirm Filter close and Factory close callback counts for each stage.
- [x] 2.5 CREATE-CANCEL-09: cancel during `FilterEventAdapter::connection_connect_after`; guarantee ownership even before outer FilterChain returns.
- [x] 2.6 CREATE-CANCEL-10: `connection_connect_after` returns an error after Factory success; close exactly once. Public Pool acquire may retry rather than return that error unchanged.

## 3. Production ownership repair

- [x] 3.1 Select existing close worker extension and `ConnectionCreationGuard`, based on RED evidence.
- [x] 3.2 Transfer raw connection, close context, slot reservation and creating-task shutdown registration as one unique cleanup obligation.
- [x] 3.3 Route cleanup through configured FilterChain and Factory close exactly once.
- [x] 3.4 Converge ordinary initialization errors and cancellation on one cleanup primitive where practical.
- [x] 3.5 Creation close queue rejection uses a Tokio task retaining owned cleanup and slot registration; no timeout cancellation of creation close Future.
- [x] 3.6 Resolve exceptional termination contracts through explicit fail-closed supported limits: no active Runtime and forced Runtime teardown quarantine their ownership bundles; direct legacy connection_open quarantines uncommitted results; exceptional Filter/Factory paths are covered by 4.8.
- [x] 3.7 If Tokio destroys the executor while PendingConnectionClose is suspended, quarantine ConnectionInfo plus slot/creator registrations; do not run the raw driver destructor or free max_open capacity, and keep shutdown reporting incomplete.
- [x] 3.8 Commit legacy ConnectionOpenResult only after the full public FilterChain::connection_open call succeeds; quarantine an uncommitted result on cancellation/error without changing successful direct-caller lifetime semantics.
- [x] 3.9 Retain committed Holder close ownership in a PoolInner quarantine when its close Future is interrupted; expose quarantined_close_owners in PoolCloseReport and release the retained Holder when PoolInner drops.

## 4. Lifecycle and concurrency verification

- [x] 4.1 Prove CREATE-CANCEL-01/02/03/04 pass after repair.
- [x] 4.2 Gate physical close and prove `max_open` capacity is retained until cleanup terminal (CREATE-CANCEL-05).
- [x] 4.3 Cancel creation during Pool shutdown; prove shutdown waits for cleanup owner (CREATE-CANCEL-06).
- [x] 4.4 Prove multiple concurrent cancellations dispatch one Filter/Factory close per returned connection (CREATE-CANCEL-07).
- [x] 4.5 Exercise bounded close-queue pressure/rejection (07), restart (08), post-connect Filter cancel (09), post-connect Filter error (10).
- [x] 4.6 Run targeted tests (initially 43 passes; Phase 2 now 47 passes and one explicit ignored RED), targeted rustfmt check (Windows cargo-fmt OS 206), CodeGraph sync, OpenSpec strict validation, and `git diff --check`; record evidence in audit document.
- [x] 4.7 Execute RED fault injection for forced Tokio runtime teardown (CREATE-CANCEL-11); preserve the original `(1,0,1,1)` observation and keep the physical-close expectation intentionally ignored.
- [x] 4.8 Add RED→GREEN Filter close early error (12), Filter panic (13), shutdown deadline blocked close (14), and Factory close error (15); retain no-double-dispatch invariant.
- [x] 4.9 Define and validate the supported host Runtime shutdown boundary: keep the originating Runtime alive for successful physical close; if forcibly destroyed mid-cleanup, Druid quarantines the owner and reports incomplete shutdown. No universal second-executor/driver-affinity promise is made.
- [x] 4.10 Add a non-ignored Runtime-teardown quarantine test and re-run creation-cancellation, PoolCloseReport and backpressure regression targets.
- [x] 4.11 Add legacy direct connection_open cancellation/error quarantine and successful-handoff compatibility tests.
- [x] 4.12 Add a synchronous no-active-Runtime unit test proving the raw driver, slot reservation and creating registration remain quarantined.
- [x] 4.13 Add CREATE-CANCEL-16 RED→GREEN for Runtime teardown during CloseWorker Holder close; assert raw driver lifetime, quarantine reporting and exactly-once release on Pool drop.
- [x] 4.14 Verify Holder timeout/panic/Runtime-teardown distinctions: timeout quarantines while worker drains/terminates; panic and forced Runtime teardown remain incomplete and cannot restart.

## 5. Closeout

- [x] 5.1 Update the audit evidence ledger, repaired worktree source map and baseline-vs-current distinction (HEAD `9f4a989c` plus uncommitted worktree changes).
- [x] 5.2 Run openspec strict validation; 3.6 is complete under the documented fail-closed limits. Retain 4.7 as an ignored RED for physical close after forced Runtime teardown.
- [ ] 5.3 Do not archive until implementation, targeted tests and evidence synchronization are complete.
- [x] 5.4 Update the design/spec and audit ledger for committed-Holder quarantine, PoolCloseReport visibility and restart refusal.

## 6. PoolCloseReport — observable shutdown lifecycle

- [x] 6.1 Add isolated pool_close_report_test.rs and first run the public contract tests before production API changes; record the expected RED compile diagnostics (PoolCloseReport unresolved and close_with_report missing).
- [x] 6.2 Add public PoolCloseReport, DruidPool::close_with_report() and DruidDataSource::close_with_report(); preserve the existing close() -> () signatures by delegating to the report API.
- [x] 6.3 Expose only states backed by real counters: pending creator/cleanup registrations, pending owner discards, active/idle/total connections, queued close commands, worker busy/terminated/failed, Filter destruction, queue rejections and recorded close timeouts. Do not invent a universal close-failure counter.
- [x] 6.4 Prove normal close/idempotency, deadline timeout and later recovery, pending creator accounting, active lease without timeout, and never-initialized Java-compatible no-op close (7 PASS).
- [x] 6.5 Run targeted regressions: pool_close_report_test (7 PASS), pool_close_backpressure_test (12 PASS), connection_creation_cancellation_test (14 PASS, CREATE-CANCEL-11 intentionally ignored RED), FilterEventAdapter parity (5 PASS), and recycle contract (17 PASS): 55 PASS / 0 FAIL / 1 intentionally ignored RED.
- [x] 6.6 Synchronize audit/design/spec evidence; run targeted rustfmt check, OpenSpec strict validation, CodeGraph sync/status and git diff --check.
- [x] 6.7 Keep forced Tokio Runtime teardown unresolved as an explicit scope boundary; do not add an independent executor or claim that PoolCloseReport solves CREATE-CANCEL-11.
- [ ] 6.8 Full-workspace/all-features validation, real-driver qualification and LLVM coverage remain separate release gates.
- [x] 6.9 Add RED→GREEN direct DruidPool::new Filter lifecycle regression: a destroy panic must remain visible in filters_destroyed/shutdown_complete and block restart.
- [x] 6.10 Add RED→GREEN close-worker panic regression: report close_worker_failed separately from timed_out and prevent restart after an abnormal worker exit.
- [x] 6.11 Add `quarantined_close_owners` to PoolCloseReport; keep shutdown incomplete and restart blocked while a timed-out/interrupted Holder remains retained; prove Pool drop releases the driver.

- [x] 6.12 Split transient owner transfers from quarantined Holder discards; prove overflow drains normally without reporting quarantine as cleaned, and observe finished worker failure despite an outstanding lease. Five targeted tests: 60 PASS / 0 FAIL / 1 existing ignored RED (2026-11-15; audit 12.12).

## 7. Graceful application shutdown contract

- [x] 7.1 Add docs/rdbc/pool-graceful-shutdown.md defining ingress stop, background producer stop, request/lease drain, concurrent Pool close and Runtime shutdown order.
- [x] 7.2 Include a multi-Pool JoinSet example using close_with_report and document how to refresh point-in-time reports.
- [x] 7.3 Distinguish active leases, shutdown deadline, pending creation/close work, Filter destroy failure, CloseWorker abnormal exit and forced Runtime teardown; do not claim unsupported guarantees.

## 8. Real SQLx driver close qualification

- [x] 8.1 Add isolated MySQL/PostgreSQL live Pool close tests using the existing one-shot Docker/external-URL provisioner; write run-id-scoped artifacts without overwriting the 9.3 full-matrix outputs.
- [x] 8.2 Exercise active-lease reporting, lease return after Pool close, supervised CloseWorker drain, terminal report idempotency and zero close-timeout count.
- [x] 8.3 Record the backend server session id before close and verify through an independent SQLx observer that MySQL PROCESSLIST / PostgreSQL pg_stat_activity no longer contains that session.
- [x] 8.4 Run MySQL 8 and PostgreSQL 16 Docker-backed tests on Windows x86_64: 2 PASS / 0 FAIL; both server-side session counts are zero.
- [ ] 8.5 Add CI matrix execution and broader driver/platform qualification; these live tests are not a full release gate.

## 9. Host-owned DriverRuntime lease (candidate; not implemented)

- [x] 9.0 Run the existing focused SQLx Runtime Affinity probe: 4 PASS / 0 FAIL; record raw TCP reactor association and SQLite's dedicated-worker close behavior. This is preliminary evidence only; MySQL/PostgreSQL and host-owned Runtime lease remain unverified.
- [ ] 9.1 Prototype a poll-scoped Runtime-enter wrapper and prove Factory creation is polled under the configured host Runtime without detaching the creator future or changing cancellation/capacity accounting.
- [ ] 9.2 Prove a host-owned Arc<Runtime> keeps the CloseWorker and queue-overflow cleanup alive after the application's Runtime owner is dropped; prove the Runtime lease is retained until cleanup ownership is terminal.
- [ ] 9.3 Add SQLx MySQL 8 and PostgreSQL 16 real-server tests for connection creation under the DriverRuntime, representative use from the application Runtime, application-Runtime teardown, graceful close on the DriverRuntime, and independent server-session disappearance.
- [ ] 9.4 Add pending post-connect Filter cancellation and active SQLx cursor shutdown cases; verify cursor/actor locks cannot strand the physical close.
- [ ] 9.5 Keep SQLite as a runtime-agnostic control and audit DuckDB, HTTP SQL, LibSQL, JDBC Agent and RBDC affinity/close behavior separately.
- [ ] 9.6 Only implement the opt-in DruidPoolBuilder::driver_runtime(Arc<Runtime>) API if the cross-runtime operation and real-driver tests pass. Otherwise retain the current originating-Runtime host contract and fail-closed quarantine.
