# Connection Creation Cancellation Audit

> Status: **ACTIVE / targeted cancellation suite GREEN; production certification remains open**
> Baseline HEAD: `cb8a410119551a3450b6ba769b8d0aa75780ef66` (2026-11-08 local workspace)
> Scope: physical connection ownership from successful factory return until Holder ownership is committed.
> Normative implementation change: `openspec/changes/connection-creation-cancellation-safety/`

## 1. Purpose and scope

This audit defines one shared source of truth for all agents working on connection-creation cancellation. It covers cancellation after a `ConnectionFactory` has returned an owned `Box<dyn Connection>`, including initialization, initialization SQL, validation, and capture of connection defaults. It also covers capacity accounting, shutdown supervision, filter close observation, and exactly-once cleanup.

It does **not** claim responsibility for resources that remain private inside `ConnectionFactory::create*` before a connection is returned. That pre-return cancellation contract belongs to each factory/adapter.

## 2. Baseline and repository state

- Repository: `E:\\workspaces\\workspace-github-easy-4-rust\\druid-rust`
- Branch: `main`
- Baseline HEAD at audit start: `cb8a410119551a3450b6ba769b8d0aa75780ef66`
- Existing user worktree additions at audit start: three untracked metrics percentile TSV files under `docs/verification/migration-completion-20261102/`; preserve them.
- CodeGraph is initialized. Synchronize after source/test changes; do not use a stale index as current evidence.
- Disk space observed at start: 85.84 GB free on E:. Avoid full-workspace builds and coverage until targeted tests are stable.

All line numbers below refer to the baseline snapshot and must be refreshed after edits.

## 3. Source map and observed behavior

### 3.1 Creation reservation and task accounting

| Source | Lines | Responsibility | Audit note |
|---|---:|---|---|
| `crates/druid/src/pool/pool_inner.rs` | 180-237 | `ConnectionSlotReservation`, `CreatingTaskRegistration` | Reservation Drop restores `total_count`; task registration Drop decrements `creating_count`. Neither owns a returned physical connection. |
| `crates/druid/src/pool/pool_inner/create.rs` | 24-89 | reserve capacity and invoke factory/filter open chain | Factory return becomes `ConnectionInfo`. |
| same | 91-202 | initialize, init SQL, validate, construct Holder, commit slot | Ordinary errors explicitly call `close_connected_connection`; cancellation skips those error branches. |
| same | 212-251 | `close_connected_connection` | Routes through `FilterChain::connection_close` or `ConnectionFactory::close`. |

### 3.2 Ownership envelopes

| Source | Lines | Responsibility | Audit note |
|---|---:|---|---|
| `crates/druid/src/core/connection_info.rs` | 8-79 | optional owned raw connection and metadata | No `Drop` implementation was present at baseline. |
| `crates/druid/src/core/druid_connection_holder.rs` | 166-188 | `with_connection_info` | Takes the raw connection out of ConnectionInfo before awaiting `ConnectionDefaults::capture_standard`; Holder is not yet constructed during that await. |
| `crates/druid/src/core/connection_defaults.rs` | 47-75 | capture connection state | Awaits `warnings()`; this is a cancellation point after ownership has moved to a local variable in `with_connection_info`. |

### 3.3 Filter close and factory close contract

| Source | Lines | Responsibility |
|---|---:|---|
| `crates/druid/src/core/filter_chain_impl.rs` | 122-161 | `ConnectionCloseFilterChain`; final step calls `factory.close`. |
| `crates/druid/src/core/filter_chain_impl/chain_a.rs` | 131-149 | dispatches physical connection close through the ordered filter chain. |
| `crates/druid/src/core/filter.rs` | 85-98 | default `BeforeFilter::connection_connect/connection_close` delegation. |
| `crates/druid-rdbc/src/driver/connection_factory.rs` | 20-43 | factory create/validate/close defaults; default close calls `Connection::close`. |

### 3.4 Existing supervised close path

| Source | Lines | Responsibility | Boundary |
|---|---:|---|---|
| `crates/druid/src/pool/connection_close_worker.rs` | 10-24 | close command and worker fields | Command currently owns a completed `DruidConnectionHolder`. |
| same | 45-74 | supervised close loop | Applies timeout to `holder.close_standard_connection()`; does not directly accept a pre-Holder raw connection. |
| `crates/druid/src/core/druid_connection_holder.rs` | 308-327 | close resources, cache, raw connection and complete return | Holder-level close contract only. |

## 4. Correctness invariants

The implementation and tests MUST establish:

1. **Single owner:** after Factory returns, exactly one guard/envelope owns the raw connection until Holder commit or cleanup completion.
2. **Exactly once close dispatch:** one cancelled/failed creation results in at most one physical close-chain invocation.
3. **Close chain preservation:** configured `FilterChain::connection_close` is observed; do not bypass it by directly dropping the raw connection.
4. **Capacity conservation:** a slot reserved for a returned physical connection remains counted until cleanup has reached its documented terminal disposition. It must not permit `max_open` oversubscription.
5. **Shutdown supervision:** Pool shutdown/restart cannot report creation cleanup complete while a pending raw connection still has an outstanding cleanup owner.
6. **No false success:** cleanup failure/timeout is observable and the connection is never returned to idle.
7. **Factory boundary:** cancellation before Factory returns is the Factory's responsibility; cancellation after return is Druid's responsibility.

A useful accounting target is:

`reserved_slots = creating_connections + active + idle + closing_pending`

The exact counters and state representation must match actual Pool semantics; do not add a second counter unless needed to make this invariant observable and race-safe.

## 5. Cancellation points and risks

| ID | Cancellation point | Source | Risk | Required proof |
|---|---|---|---|---|
| CREATE-CANCEL-01 | `initialize_connection` / gated `set_auto_commit` | `pool_inner/create.rs:109-127,253-301` | HIGH | Driver Drop, Connection.close, Factory.close, Filter.close counts; slot and creating counters. |
| CREATE-CANCEL-02 | init SQL Statement execute | `pool_inner/create.rs:307-359` | HIGH | Statement and connection close/Drop; filter close path; no slot leak. |
| CREATE-CANCEL-03 | validation checker/query | `pool_inner/create.rs:148-168`, `pool_inner/state.rs:462-506` | HIGH | cancellation while checker/query is gated; raw connection cleanup exactly once. |
| CREATE-CANCEL-04 | defaults capture | `druid_connection_holder.rs:166-188`, `connection_defaults.rs:47-75` | HIGH | cancellation at `warnings().await` after `take_connection`; cleanup owner survives local future drop. |
| CREATE-CANCEL-05 | cleanup accounting | `pool_inner.rs:180-237` | HIGH | `total_count` slot released only after cleanup terminal state. |
| CREATE-CANCEL-06 | filter observability | `filter_chain_impl.rs:122-161` | HIGH | one filter close dispatch, then one factory close. |
| CREATE-CANCEL-07 | shutdown/restart | `pool_close_backpressure_test.rs` and Pool shutdown implementation | HIGH | shutdown waits for pending creation cleanup; no orphan command after worker exit. |
| CREATE-CANCEL-08 | close queue pressure | `connection_close_worker.rs:45-74` and queue admission code | HIGH | bounded queue rejection/backpressure has deterministic ownership fallback. |
| CREATE-CANCEL-09 | multi-cancel/concurrent acquire | creation reservation and waiter code | MEDIUM | no duplicate close, underflow, or max_open oversubscription. |

## 6. Initial test plan and evidence ledger (historical RED baseline)

> The following table preserves the original unexecuted plan as of audit creation; the **current executed results** and corrected numbering are recorded in §10.2–§10.3. Do not use the historical NOT_RUN cells as current statuses.

The dedicated integration test file is:

`crates/druid/tests/connection_creation_cancellation_test.rs`

Use deterministic barriers (Notify/Semaphore or equivalent); do not use sleeps to race the cancellation point.

| Test ID | Gate | Counters/assertions | Status |
|---|---|---|---|
| CREATE-CANCEL-01 | connection `set_auto_commit` during initialization | driver Drop, Connection.close, Factory.close, Filter.connection_close, Pool active/idle/create/close/total slot | NOT_RUN at audit creation |
| CREATE-CANCEL-02 | init SQL Statement.execute | Statement Drop/close plus all connection counters | NOT_RUN |
| CREATE-CANCEL-03 | ValidConnectionChecker or validation query | checker entered, then abort; all connection counters | NOT_RUN |
| CREATE-CANCEL-04 | ConnectionDefaults `warnings()` | abort after defaults capture begins; all connection counters | NOT_RUN |
| CREATE-CANCEL-05 | cleanup completion gate | ensure slot remains occupied until physical close completes | NOT_RUN |
| CREATE-CANCEL-06 | close filter + factory callback | exactly one filter callback and factory close | NOT_RUN |
| CREATE-CANCEL-07 | shutdown while cleanup is blocked | shutdown waits; no worker orphan | NOT_RUN |
| CREATE-CANCEL-08 | queue full/rejected | explicit fallback owns connection and slot | NOT_RUN |
| CREATE-CANCEL-09 | repeated cancellation/concurrent get | no count underflow/double close/oversubscription | NOT_RUN |

Record for each test: exact command, exit status, executed test count, assertion output, baseline HEAD, and whether failure is the expected RED or an infrastructure/compile failure. Never label compile failure as RED behavior.

## 7. Design constraints

- Do not put async work in `Drop`.
- Do not assume dropping `Box<dyn Connection>` is equivalent to the configured Factory/Filter close contract.
- Do not release `ConnectionSlotReservation` before cleanup has completed.
- Do not let `CreatingTaskRegistration` end before shutdown can account for the cleanup owner.
- Do not create a second cleanup worker until existing close worker queue ownership, permits, timeout, shutdown and restart semantics have been inspected and an extension is shown insufficient.
- Prefer a single cleanup command/envelope that owns: raw connection, Factory, optional FilterChain, connection id/age, capacity reservation, and creation-task completion registration (or a proven equivalent).
- Normal error cleanup and cancellation cleanup should converge on the same exactly-once close primitive where feasible.
- A close timeout must not silently drop the only cleanup owner. Define and test the terminal policy before implementation.

## 8. Implementation sequence

1. Create this audit and OpenSpec change.
2. Add CREATE-CANCEL-01 only; run it and record the actual RED.
3. Add CREATE-CANCEL-02/03/04, each with its own deterministic gate and evidence.
4. Based on observed behavior, implement the smallest correct creation cleanup guard/ownership transfer.
5. Verify slot accounting, shutdown, queue pressure, exactly-once close and Filter observability.
6. Run targeted tests, formatting, CodeGraph sync and diff review. Avoid workspace-wide test/coverage runs until targeted correctness is stable.

## 9. Change log

- 2026-11-08: Initial audit baseline recorded at `cb8a4101`. Subsequent implementation must append new HEADs and evidence rather than rewriting historical baseline facts.

- 2026-11-09: Guard + existing close worker implemented; post-connect Filter cancellation/error boundaries verified in targeted tests. See below.

## 10. Current implementation and acceptance evidence (2026-11-09)

> Observed baseline during this verification: main HEAD `9f4a989c83dbfab39df3ffb6163f71f219aefd56` **plus uncommitted edits**. This is not a clean-HEAD, release, or full coverage certification. Historical §3 source map applies to the 2026-11-08 RED baseline; use the repaired map below for the current code.

### 10.1 Repaired architecture — single source of truth

| Responsibility | Current Rust source (approximate line locations; refresh after fmt) | Decision |
|---|---|---|
| RAII slot and creator count | `crates/druid/src/pool/pool_inner.rs:180-240` | `ConnectionSlotReservation` and `CreatingTaskRegistration` stay alive until Holder commit or physical close completion |
| Earliest physical ownership | `crates/druid/src/pool/pool_inner/create.rs:48-118`, `pool_inner.rs:242-328` | Guard created *before* Filter open. At first synchronous step after Factory return, callback transfers `ConnectionInfo` into guard |
| Post-connect Filter boundary | `crates/druid/src/core/filter_chain_impl.rs:198-256`; `core/filter_chain_impl/chain_a.rs:271-306`; `core/filter_event_adapter.rs:244-255` | Internal `connection_open_with_owner` protects callbacks that await/return an error after connection creation |
| Initialization and Holder transfer | `crates/druid/src/pool/pool_inner/create.rs:120-230`; `core/druid_connection_holder.rs:166-191` | Initialization, init SQL, validation, defaults capture under guard; construct Holder synchronously, then commit |
| Cleanup dispatch | `crates/druid/src/pool/pool_inner.rs:329-410` | Drop synchronously transfers owned cleanup to existing queue or Tokio fallback; never awaits in Drop |
| Physical close chain | `crates/druid/src/pool/connection_close_worker.rs:11-105,135-180` | Creation cleanup holds raw connection, Factory, Filter, capacity and task registration until async close callback returns |
| Shutdown / restart | `crates/druid/src/pool/pool_inner/recycle.rs:499-511`; `pool/druid_pool/state.rs:452-510,566-597` | Shutdown waits for `creating_count`; restart refuses old-generation cleanup still pending |
| Test fixture | `crates/druid/tests/connection_creation_cancellation_test.rs` | Single isolated deterministic Notify/Semaphore test harness |

The existing `ConnectionCloseWorker` is extended with `ConnectionCloseCommand::Creation`. **No additional worker** is introduced. The direct public `connection_open()` compatibility mode is separate from the Pool internal owned mode and is **not** included in this cancellation safety certification.

### 10.2 RED / GREEN evidence

The original executable RED (not a compile or infrastructure failure) occurred at CREATE-CANCEL-01 initialization: observed `(driver_drop, connection_close, factory_close, filter_close)=(1,0,0,0)`, expected `(1,1,1,1)`. The same close-path omission was observed for init SQL, validation and defaults capture (02/03/04).

GREEN after repair on the dirty local worktree:

```powershell
cargo test -p druid --test connection_creation_cancellation_test -- --nocapture
# 9 passed; 0 failed, before CREATE-CANCEL-10 was added

cargo test -p druid --test connection_creation_cancellation_test create_cancel_10 -- --nocapture
# 1 passed; 0 failed; observed (1,1,1,1)

cargo test -p druid --test task6_filter_event_adapter_semantics_test_parity
# 5 passed; 0 failed
```

The CREATE-CANCEL-01/02/03/04/09 counters were all `(1,1,1,1)`. CREATE-CANCEL-05 held the `max_open=1` slot until physical close finished. 06 observed shutdown waiting for creation cleanup. 07 used four concurrent creators and a close queue of capacity one: one active worker close, one queued command, two fallback tasks; each closed once after permits were released. 08 denied restart during an old-generation pending close, then permitted restart and new-generation acquisition. 10 verified a post-connect Filter rejection closes the returned physical connection; public `get()` may retry and is not required to immediately propagate the first error.

Early test failures were diagnosed and retained as evidence: 07 originally assumed all four closes would *start concurrently*, contradicting serial worker semantics; 08 originally expected one driver Drop despite two generations; 10 originally expected immediate public `get()` error propagation despite configured acquire retries. These were corrected in test assumptions without weakening exactly-once physical close assertions.

### 10.2.1 Final targeted validation (post-fix, same dirty working tree)

The following commands were executed locally on Windows at `main` HEAD `9f4a989c` plus uncommitted repair files:

```powershell
cargo test -p druid --test connection_creation_cancellation_test
# 10 passed; 0 failed; 0 ignored

cargo test -p druid --test pool_close_backpressure_test
# 11 passed; 0 failed

cargo test -p druid --test task6_recycle_complete_contract_test
# 17 passed; 0 failed

cargo test -p druid --test task6_filter_event_adapter_semantics_test_parity
# 5 passed; 0 failed

openspec validate connection-creation-cancellation-safety --strict
# valid

rustfmt --edition 2021 --config skip_children=true --check <five modified/new Rust files>
# exit 0; no diff

git diff --check
# exit 0

codegraph sync
# 85 changed files synchronized, 2,284 nodes processed
codegraph status
# Index is up to date; 2,179 indexed files, 43,144 nodes, 158,328 edges
```

The aggregate named targeted test evidence above is **43 passed / 0 failed** (10 + 11 + 17 + 5). This does not include workspace-wide tests, real-database qualification, or LLVM coverage.

Formatting caveat: `cargo fmt --package druid -- --check` failed on Windows with OS error 206 (command line/file name too long due to the number of Cargo targets), **not** a formatting mismatch. The targeted five-file `rustfmt --check` was run and passed.

OpenSpec caveat: the first strict validation correctly rejected a non-delta `## Requirements` header and a missing scenario; the spec was repaired to `## ADDED Requirements` and a runtime-unavailable Scenario. The subsequent strict validation passed.

The Git worktree also contains unrelated pre-existing database fault-matrix TSV modifications. They were not rewritten, reset or staged. No commit or push was performed.

### 10.3 Per-case risk and acceptance evidence

| Test | Trigger | Severity | Validation | Status |
|---|---|---|---|---|
| CREATE-CANCEL-01 | set_auto_commit await, create.rs initialization | HIGH | Filter/Factory/Connection close once, Driver Drop once | GREEN |
| CREATE-CANCEL-02 | init SQL Statement.execute await, create.rs | HIGH | Statement + connection disposition, Filter/Factory closes | GREEN |
| CREATE-CANCEL-03 | ValidConnectionChecker await, create.rs | HIGH | Filter/Factory/Connection close once | GREEN |
| CREATE-CANCEL-04 | ConnectionDefaults warnings await, connection_defaults.rs | HIGH | Guard owns raw through metadata capture; close once | GREEN |
| CREATE-CANCEL-05 | physical close deliberately gated, pool_inner.rs | HIGH | reserved max_open capacity not released early | GREEN |
| CREATE-CANCEL-06 | shutdown during gated cleanup, druid_pool/state.rs | HIGH | shutdown waits for cleanup owner | GREEN |
| CREATE-CANCEL-07 | 4 cancellations, queue capacity 1, connection_close_worker.rs | HIGH | 2 fallback dispatches; all 4 close exactly once | GREEN |
| CREATE-CANCEL-08 | restart while previous generation close pending, druid_pool/state.rs | HIGH | restart denied then succeeds after drain | GREEN |
| CREATE-CANCEL-09 | async FilterEventAdapter connect_after, filter_event_adapter.rs:244-255 | HIGH | cancel still dispatches physical close once | GREEN |
| CREATE-CANCEL-10 | FilterEventAdapter connect_after returns error | HIGH | first rejected raw connection closes once; public get may retry | GREEN |

### 10.4 Explicit remaining risks (do not mark release ready)

- **HIGH / no executor:** Guard's no-Tokio-runtime fallback retains (via `mem::forget`) the cleanup obligation, preventing false slot release but *not* physically closing the connection. Define supported runtime contract or robust fail-safe.
- **HIGH / runtime shutdown:** outstanding spawned cleanup tasks may be aborted if the entire Tokio runtime terminates; `creating_count` supervision assumes a running executor.
- **HIGH / driver close hang:** creation close intentionally has no timeout that would cancel its sole owner; permanent driver hang can retain capacity and block close progress. Define operational alerts and recovery policy.
- **MEDIUM / direct FilterChain API:** public `FilterChainImpl::connection_open` legacy direct mode does not use Pool guard; cancellation safety outside Pool is not proven.
- **MEDIUM / custom Filter multi-connect:** no proven contract for calling `connection_connect` multiple times after one success or returning a substituted physical connection.
- **MEDIUM / callback failure:** inject Filter close error/panic and driver close error to verify owner accounting and error visibility.
- **OPEN / broader gates:** the 10-test suite, adjacent Filter/Pool regressions, targeted rustfmt, CodeGraph, OpenSpec strict validation and Git diff review are complete. Full-workspace/all-features tests, real-database behavior, LLVM coverage, multi-runtime shutdown faults and production release certification remain outstanding.

All lines and outcomes above describe the **local dirty working tree** at the time of observation, not a published or pushed change.

## 11. Phase 2 — runtime termination and fault injection (2026-11-09)

> Verification baseline: local `main` HEAD `f5be69427c5aea8c1cb528a7baeed9d4da9eafdb` plus **uncommitted** changes. Source line ranges are approximate until final formatting; the earlier baseline remains immutable. New tests live in `crates/druid/tests/connection_creation_cancellation_test.rs`.

### 11.1 Reproducible RED findings

| ID | Fault injection | Before repair: observed | Result |
|---|---|---|---|
| CREATE-CANCEL-11 | Run Pool cleanup inside a dedicated Tokio current-thread runtime, suspend `Connection.close`, then drop the entire runtime | `(driver_drop, connection_close, factory_close, filter_close) = (1,0,1,1)`; expected `(1,1,1,1)` | **RED, unresolved**; test is `#[ignore]` so it does not masquerade as a successful release |
| CREATE-CANCEL-12 | A custom `BeforeFilter::connection_close` returns `Err` without forwarding its chain | `Factory.close = 0` when test requires exactly one | **RED → GREEN**, production repaired |
| CREATE-CANCEL-13 | A custom `BeforeFilter::connection_close` panics before forwarding to the Factory | `Factory.close = 0` and worker sees the unwind | **RED → GREEN**, panic caught and factory fallback executed |
| CREATE-CANCEL-14 | Hold `Connection.close` pending past Pool shutdown deadline | Pending owner remains alive at deadline; after releasing gate, Factory and Connection close once | **GREEN**, bounded Pool shutdown does *not* promise physical completion |
| CREATE-CANCEL-15 | Factory invokes `Connection.close` then deliberately returns an error | `Factory.close` and `Connection.close` each invoked once; driver drops once | **GREEN**, no unsafe close retry |

### 11.2 Production changes and ownership contract

- `crates/druid/src/core/filter_chain_impl.rs`: add an internal `factory_close_attempted` flag to the physical-close chain. It is set **before** invoking the Factory, so a returned error or unwind cannot trigger duplicate close attempts.
- `crates/druid/src/core/filter_chain_impl/chain_a.rs`: new **creation-cleanup-only** entry `connection_close_for_creation_cleanup` performs the normal ordered Filter chain; if a Filter returns early or panics **before Factory dispatch**, it performs one fallback Factory call. Filter's original error remains the return value; a separate Factory close failure is logged.
- The Filter callback future is wrapped in `AssertUnwindSafe(...).catch_unwind().await` using `futures.workspace` in `crates/druid/Cargo.toml`. This handles a custom Filter panic before physical close, while retaining the connection owner for fallback. The panic hook may still log a panic even though the test passes.
- `crates/druid/src/pool/connection_close_worker.rs`: pending-creation close uses the strict close path. Existing Holder close semantics are not silently altered.
- `crates/druid/src/pool/pool_inner.rs`: if no Tokio runtime is available for dispatch, emit an **error-level trace** with connection id and age and preserve the unresolved ownership/capacity bundle via existing fail-closed path. This improves observability; it **does not** perform physical cleanup.

### 11.3 Explicit supported vs unsupported runtime guarantees

**Verified within a live Tokio executor:** a cancelled creation retains one cleanup owner across initialization, Filter callbacks, queue pressure, shutdown deadlines and recoverable Filter failures. A bounded Pool `close()` may return when its configured deadline expires; the existing worker can continue closing afterward.

**Not verified or guaranteed:** dropping the entire Tokio runtime while the only close Future is pending. CREATE-CANCEL-11 deliberately demonstrates a real RED (`Connection.close = 0`). Creating another `tokio::spawn` on the same executor does not solve it. A separate executor/thread may itself violate runtime-affinity assumptions of SQLx/other driver resources. Do **not** claim that arbitrary forced runtime/process termination can be made universally close-safe without an adapter-specific contract.

**Operational rule pending approval:** initialize and use the Pool inside a Tokio runtime that remains alive throughout `pool.close()` and all pending creation cleanups; after close deadline, observe remaining workers/slots and keep the runtime alive until actual cleanup termination or report an explicit unresolved state. Do not archive this OpenSpec change or label production-ready until the forced-teardown contract is decided and tested.

**Further coverage remaining:** Filter panics *after* Factory entry, Factory/driver panic, synchronous fallback when no runtime, custom Filter multi-connect, runtime exit races with queue admission, and real driver behavior under executor handoff.

### 11.4 Validation log

```powershell
cargo test -p druid --test connection_creation_cancellation_test create_cancel_11 -- --ignored --nocapture
# EXPECTED RED: observed (1,0,1,1), failed; still ignored in regular test run.

cargo test -p druid --test connection_creation_cancellation_test
# 14 passed, 0 failed, 1 ignored (runtime teardown RED)

cargo test -p druid --test task6_filter_event_adapter_semantics_test_parity
# 5 passed, 0 failed
cargo test -p druid --test pool_close_backpressure_test
# 11 passed, 0 failed
cargo test -p druid --test task6_recycle_complete_contract_test
# 17 passed, 0 failed
```

Total **47 PASS / 0 FAIL / 1 intentionally ignored RED** across the four named targets (14+5+11+17). These are targeted tests only. Full-workspace and all-features release gates, real database adapter testing and LLVM coverage are not covered by this phase.

## 12. Phase 3 — PoolCloseReport public lifecycle API (2026-11-09)

> Baseline remains local main HEAD f5be69427c5aea8c1cb528a7baeed9d4da9eafdb plus dirty, uncommitted worktree changes. No commit or push was performed.

### 12.1 RED first, then public API

Added isolated crates/druid/tests/pool_close_report_test.rs before introducing the production API. The first targeted API probe failed to compile for the expected contract gaps:

- E0432: unresolved import druid::pool::PoolCloseReport.
- E0599: DruidPool and Arc<DruidPool> had no close_with_report method.

This was the intended RED evidence, not a runtime or linker failure. After the public type and method were implemented, the same dedicated test target compiled and passed.

### 12.2 Public API and compatibility

- crates/druid/src/pool/pool_close_report.rs: public PoolCloseReport, re-exported from druid::pool.
- DruidPool::close_with_report() -> PoolCloseReport: runs the existing shutdown path under the same lifecycle_lock used by close/restart and then assembles a report.
- Existing DruidPool::close() -> () remains unchanged at the type level and delegates to close_with_report.
- DruidDataSource::close_with_report() forwards to the native Pool; its existing close() -> () remains unchanged.
- PoolCloseReport.shutdown_complete requires no pending creator registrations, no pending owner discards, zero active/idle/total connections, zero queued close commands, no command in flight, terminated close worker and destroyed initialized Filters.
- timed_out is distinct from incomplete: an application-held active lease yields shutdown_complete=false and timed_out=false; a bounded shutdown phase exceeding its deadline yields timed_out=true.
- pending_creators reads creating_count, which remains registered while the ConnectionCreationGuard cleanup owner is active.
- pending_close_commands excludes the command currently executing. The worker now exposes close_worker_busy separately, setting it after receive and clearing it after command completion.
- pending_owner_discards, active/idle/total connections, close queue rejection and recorded close timeout values are backed by existing PoolInner/PoolState counters.
- No universal close_failures field was added: current Factory, Filter and Driver error paths do not share one complete, reliable counter.
- filters_destroyed is backed by a dedicated completion atomic, not filters_initialized: initialization marks it false, and only a normally returned destroy_filters future marks it true. A Filter destroy deadline or panic leaves it false. The existing FilterChain logs/swallow individual Filter.destroy errors, so this flag means the destroy pass returned, not that every callback succeeded. The updated hanging-Filter regression asserts false at timeout and true after the same task completes.

- A never-initialized Pool reports shutdown_complete=true and pool_closed=false, preserving the existing Java-compatible no-op close behavior.
- The report is a point-in-time multi-counter snapshot, not an atomic transaction. Call close_with_report again to refresh after worker or active-lease progress.

### 12.3 RED/GREEN and regression evidence

| Target | Result | Meaning |
|---|---:|---|
| pool_close_report_test | 7 PASS / 0 FAIL | completed + idempotent, deadline + recovery, pending creator cleanup, active lease without timeout, never-initialized close, direct constructor Filter lifecycle, abnormal CloseWorker exit |
| pool_close_backpressure_test | 12 PASS / 0 FAIL | existing queue capacity, close deadline, worker retention, Filter destroy timeout/panic report and restart safety regressions |
| connection_creation_cancellation_test | 14 PASS / 0 FAIL / 1 ignored | creation cancellation and cleanup regressions remain green; CREATE-CANCEL-11 remains intentionally ignored RED |
| task6_filter_event_adapter_semantics_test_parity | 5 PASS / 0 FAIL | adjacent Java Filter callback ordering and event semantics |
| task6_recycle_complete_contract_test | 17 PASS / 0 FAIL | adjacent holder recycle, physical close and cancellation contracts |
| mysql_sqlx_pool_close_lifecycle_real_driver | 1 PASS / 0 FAIL | MySQL 8 live Docker session disappears after DruidPool CloseWorker drain |
| postgresql_sqlx_pool_close_lifecycle_real_driver | 1 PASS / 0 FAIL | PostgreSQL 16 live Docker backend PID disappears after DruidPool CloseWorker drain |

Total for these seven targeted test groups: **57 PASS / 0 FAIL / 1 intentionally ignored RED**. The two new live tests qualify only SQLx MySQL 8 and PostgreSQL 16 on Windows x86_64; no full-workspace, all-features, all-driver/platform or LLVM coverage claim is made.

### 12.4 Build environment incident and recovery

The first Cargo invocation used the repository's default E: target directory. It attempted to link the crate's many integration-test targets and hit Windows linker PDB LNK1318 plus rustc-LLVM ERROR: no space on device; E: then reported zero free bytes. This is an infrastructure/storage failure, not a PoolCloseReport test failure. No target directory or user files were deleted.

The focused rerun used:
cargo test --target-dir C:\temp\druid-rust-pool-close-report-target -p druid --test pool_close_report_test -- --nocapture
and compiled only the requested test target. The two existing regression targets were also run individually against that alternate target directory. The temporary C: target directory was left intact; cleanup was not attempted.

### 12.5 Scope boundary

CREATE-CANCEL-11 remains unresolved: destroying the only Tokio Runtime while a physical close Future is suspended can interrupt that Future. PoolCloseReport exposes outstanding supervised state but does not make forced Runtime teardown safe. No second executor was introduced. Keep the OpenSpec change open and do not claim production readiness.

### 12.6 Final targeted validation and index synchronization

- pool_close_report_test: 7 passed, 0 failed, including direct DruidPool::new Filter lifecycle and CloseWorker panic/restart safety.
- pool_close_backpressure_test: 12 passed, 0 failed, including Filter destroy timeout/panic report and restart safety.
- connection_creation_cancellation_test: 14 passed, 0 failed, 1 intentionally ignored RED.
- task6_filter_event_adapter_semantics_test_parity: 5 passed, 0 failed.
- task6_recycle_complete_contract_test: 17 passed, 0 failed.
- mysql_sqlx_pool_close_lifecycle_real_driver: 1 passed, 0 failed; server session id 15 was absent from MySQL PROCESSLIST after Pool close.
- postgresql_sqlx_pool_close_lifecycle_real_driver: 1 passed, 0 failed; server PID 64 was absent from PostgreSQL pg_stat_activity after Pool close.
- Targeted rustfmt --check across the 11 changed/new Rust source and test files: exit 0.
- openspec validate connection-creation-cancellation-safety --strict: valid.
- git diff --check: exit 0; Git emitted only existing LF/CRLF working-copy normalization warnings.
- codegraph sync: latest pass synchronized 1 changed Rust test file, 92 nodes modified; status reports the index up to date.
- codegraph status: index up to date; 2,193 files, 43,631 nodes, 160,747 edges, 283.38 MB database.
- Focused Cargo target-dir remained `C:\temp\druid-rust-pool-close-report-target`; final free space was C: 77.01 GB and E: 14.29 GB. No target or user files were cleaned.

The implementation and documentation for PoolCloseReport are synchronized. The broader OpenSpec change remains open because CREATE-CANCEL-11 and release gates are still unresolved.

## 12.7 Continuation verification — direct constructor and moving Git baseline (2026-11-13)

> The Phase 3 historical baseline above remains f5be69427c5aea8c1cb528a7baeed9d4da9eafdb. At this continuation the current main/origin/main HEAD is 05390680d5aa2e786e68a1ce0a6b0b9d79885f63; f5be is an ancestor. Ten commits were added after that prior baseline, primarily JDBC Agent, driver/evidence and real_db audit work. This phase's changes are against the current HEAD plus the dirty worktree; historical baseline records were not rewritten.

### 12.7.1 Direct DruidPool::new Filter lifecycle RED → GREEN

A new test creates a Pool through the public DruidPool::new constructor, initializes a configured FilterChain, and injects a panic in Filter.destroy.

- RED before repair: test failed with a report that incorrectly said shutdown_complete=true and filters_destroyed=true even though the Filter destroy task panicked.
- Root cause: the advanced builder calls mark_filters_initialized (which clears filters_destroyed), but direct DruidPool::new initialization claims filters_initialized in acquire.rs without clearing the dedicated completion atomic.
- Repair: when init's compare_exchange first claims the Filter lifecycle, it now sets filters_destroyed=false before running Filter initialization.
- GREEN after repair: direct-constructor regression passed; report remains incomplete with timed_out=false, and restart fails closed.

## 12.8 Continuation verification — abnormal CloseWorker exit RED → GREEN (2026-11-13)

A new fault-injection test makes the physical Connection.close callback panic after the CloseWorker receives a Holder command.

- RED before repair: the report correctly showed an incomplete worker (close_worker_busy=true, close_worker_terminated=false, timed_out=false), but restart nevertheless succeeded. join_close_worker treated any completed JoinHandle as successful because it only checked whether timeout_at returned Elapsed.
- Repair: join_close_worker now distinguishes Ok(Ok(())) from Ok(Err(JoinError)). An abnormal exit sets a sticky PoolInner close_worker_failed flag. PoolCloseReport exposes close_worker_failed; shutdown_complete requires it to be false. restart and drain_close_worker_if_idle fail closed after this state.
- No close retry is attempted after a panic: the physical close callback may have partially executed, so retrying could double-close. The report marks the unresolved disposition instead.
- GREEN: close_report_marks_close_worker_panic_and_prevents_restart passed; it verifies zero active leases/owner discards, incomplete shutdown, timed_out=false, worker failed/busy/not terminated, and restart rejection.

## 12.9 Host-owned graceful Runtime shutdown guide (2026-11-13)

- Added docs/rdbc/pool-graceful-shutdown.md and linked it from docs/rdbc/integration-author-guide.md.
- The guide defines stop-ingress → stop background producers → drain requests/leases → concurrently call close_with_report on all Pools → inspect/refresh reports → destroy Tokio Runtime only after the host's accepted terminal policy.
- Includes a Tokio JoinSet example for concurrent Pool shutdown and explains point-in-time report refresh, active leases vs deadlines, pending creators/close commands, Filter destroy state and worker panic state.
- A timed-out but still-running cleanup keeps the Runtime alive; close_worker_failed or filters_destroyed=false with timed_out=false is a degraded unresolved outcome. No duplicate close attempt is made after an unknown partial panic outcome.
- Forced Runtime teardown remains unsupported/unresolved; no independent executor or Runtime-owning abstraction was introduced.

## 12.10 Real SQLx MySQL/PostgreSQL Pool close qualification (2026-11-13)

The real-driver probe was added to `crates/druid-wrapper/tests/sqlx_real_db_matrix_contract_test.rs` and reuses the existing one-shot Docker/external URL provisioning path. It creates a Pool through `DruidDriverRegistry` and the SQLx factory, records the database server session identifier, closes the Pool while a lease is still active (must report incomplete without timeout), returns the lease, waits for the physical CloseWorker to terminate, then uses a separate SQLx observer connection to verify the original server session has disappeared.

- MySQL 8 (`mysql:8`, Docker Engine 29.8.1, Windows x86_64): `mysql_sqlx_pool_close_lifecycle_real_driver` — **1 PASS**; server session id 15; `information_schema.PROCESSLIST` remaining count 0. Final PoolCloseReport: shutdown_complete=true, timed_out=false, active/idle/total=0, pending close commands=0, close_worker_failed=false, close_worker_terminated=true, close_timeout_total=0.
- PostgreSQL 16 (`postgres:16-alpine`, same host): `postgresql_sqlx_pool_close_lifecycle_real_driver` — **1 PASS**; server PID 64; `pg_stat_activity` remaining count 0. Same final report invariants.
- The first MySQL probe exposed a real type-boundary issue in the test query: `CONNECTION_ID()` returns BIGINT UNSIGNED, which RDBC Value intentionally does not represent. The probe now uses `CAST(CONNECTION_ID() AS SIGNED)` and casts the PROCESSLIST count to SIGNED; production type mapping was not changed.
- Append-only TSV artifacts: `mysql-sqlx-pool-close-1794538083385-results.tsv` and `postgresql-sqlx-pool-close-1794538098766-results.tsv`. Corresponding environment JSON files were emitted locally but are ignored by the repository-wide `.gitignore` rule `*.json`; no force-add or staging was performed.
- Docker containers were removed by their RAII guards; a subsequent `docker ps -a --filter name=druid-sqlx-matrix-` returned no containers. Existing full-matrix TSV/JSON outputs were not overwritten.

These two live tests add **2 PASS / 0 FAIL** to the prior targeted evidence. They qualify only the MySQL 8 and PostgreSQL 16 SQLx Pool close path on Windows x86_64; they do not qualify all SQLx backends/platforms, full-workspace tests, LLVM coverage, or forced Tokio Runtime teardown (CREATE-CANCEL-11).

### 12.10.1 Forced Runtime teardown: fail-closed cleanup quarantine (2026-11-13)

The original CREATE-CANCEL-11 diagnostic remains a deliberately ignored RED for the stronger claim that physical async close completes after its only Tokio Runtime is destroyed. Before the quarantine repair it observed (driver_drop, connection_close, factory_close, filter_close) = (1,0,1,1): the worker future was cancelled, the raw driver object was dropped, and Connection.close() never returned.

### Repair

PendingConnectionClose now has an explicit incomplete-owner Drop path:

- Normal callback return drops ConnectionInfo, marks the close attempt complete, then releases the slot reservation and creating-task registration.
- If the worker/cleanup future is cancelled while the callback is pending, Drop deliberately forgets the raw ConnectionInfo, slot reservation and creating registration. The completion sender is dropped so any waiter sees cancellation.
- The raw driver object is therefore not silently destroyed and the pool cannot reuse the reserved max_open slot or report the cleanup owner as drained.
- A later report on a retained Pool remains incomplete (pending_creators > 0, total_connections > 0, close_worker_busy=true, close_worker_terminated=false, timed_out=true). This is a process-lifetime quarantine, not physical cleanup or a recoverable retry.
- No second executor or driver-affinity assumption was introduced. Successful async physical close still requires the host to keep the originating Tokio Runtime alive until the close callback has returned.

### Evidence

- create_cancel_11_runtime_teardown_quarantines_pending_close_owner: **1 PASS**; after destroying the origin current-thread Runtime, counters are (0,0,1,1) and a later PoolCloseReport preserves one pending creator and one reserved connection.
- Full connection_creation_cancellation_test: **18 PASS / 0 FAIL / 1 intentionally ignored**.
- pool_close_report_test: **7 PASS / 0 FAIL**.
- pool_close_backpressure_test: **12 PASS / 0 FAIL**.
- Re-running the ignored physical-close diagnostic still fails as intended, now with (0,0,1,1) versus expected (1,1,1,1). This proves the raw driver is quarantined but Connection.close() is still not completed after forced Runtime teardown.
- The supported operational contract is therefore explicit: keep the host Runtime alive through PoolCloseReport completion. If the host violates that contract, Druid fails closed and leaks the cleanup bundle rather than dropping the driver or releasing capacity. Do not claim forced-runtime physical-close safety or production certification on that basis.




### 12.10.2 Legacy direct FilterChain connection_open cancellation

The public legacy FilterChain::connection_open path did not install the Pool-owned CreationGuard callback. Its ConnectionOpenResult retained ConnectionInfo while post-connect Filter callbacks ran; cancellation or a Filter error could drop the result before the top-level API returned, invoking the raw driver destructor without an async close.

Repair:

- ConnectionOpenResult now starts uncommitted when it owns ConnectionInfo. Its Drop path quarantines the raw ConnectionInfo if the result is abandoned before the complete Filter chain returns.
- The public top-level FilterChain::connection_open marks the result committed only after the full chain returns Ok. Dropping a successfully returned result preserves the historical direct-caller behavior.
- Pool-owned connection_open_with_owner continues to transfer ConnectionInfo synchronously into ConnectionCreationGuard and creates an already-committed result with no raw connection.

Evidence:

- legacy_connection_open_cancellation_quarantines_uncommitted_connection: **1 PASS**; aborting during the post-connect listener leaves driver_drop=0 and does not falsely invoke close callbacks which are unavailable on this legacy path.
- legacy_connection_open_success_commits_result_before_drop: **1 PASS**; successful handoff followed by result drop preserves the historical driver_drop=1 behavior.
- Full connection_creation_cancellation_test: **18 PASS / 0 FAIL / 1 intentionally ignored**.

This is cancellation safety, not async cleanup: the legacy direct path has no owned Factory/Filter close context or Pool capacity registry to dispatch later. An abandoned result is quarantined for the process lifetime. The no-active-Runtime branch is covered separately below; task 3.6 is complete under these explicit fail-closed limits.



### 12.10.3 No-active-Runtime creation cleanup quarantine

The no-runtime branch in ConnectionCreationGuard::dispatch_cleanup was previously documented as an intentional ownership leak but had no isolated executable proof. A synchronous unit test now constructs a real ConnectionCreationGuard with a probe ConnectionInfo and drops it from a test thread without a Tokio Runtime.

- pool::pool_inner::no_runtime_cleanup_tests::dropping_creation_guard_without_runtime_quarantines_connection_and_accounting: **1 PASS**.
- driver_drop=0, connection_close=0, factory_close=0.
- total_count remains 1 and creating_count remains 1; the raw connection and both registrations are retained by the intentionally forgotten PendingConnectionClose bundle.
- The test proves no async close is falsely claimed when no executor exists. It does not provide a recovery executor; this is process-lifetime fail-closed quarantine.
- Full druid library unit suite: **162 PASS / 0 FAIL / 0 ignored**, including the no-runtime quarantine test.



### 12.10.4 Host-owned DriverRuntime lease feasibility research (2026-11-13)

This stage was deliberately read-only with respect to production Rust code. It evaluated whether a host-owned executor can survive application Runtime teardown without migrating a driver resource to a different reactor.

#### Source facts

- druid-rdbc::driver::ConnectionFactory is Send + Sync + 'static; the Connection trait is Send + 'static and exposes async close. Neither contract declares Runtime affinity or an executor handoff.
- The locked SQLx version is **0.8.6**; the locked Tokio version is **1.54.1**.
- SqlxConnectionFactory::create_adapter_core calls SqlxConnectionAdapter::connect. That method opens native SQLite/MySQL/PostgreSQL connections or SQLx Any. The creation future is currently polled directly by Druid's caller/creator task.
- SQLx 0.8.6 documents Tokio and async-std runtime support; when multiple runtime features are enabled it selects Tokio when Handle::try_current() succeeds. SQLite is documented as the principal runtime-agnostic driver exception.
- Tokio I/O Registration stores a scheduler handle to the reactor associated with the resource. The Tokio source explicitly says that association persists until Registration is dropped and that deregistration does not guarantee a resource can be registered with another reactor.
- Tokio documents that Arc<Runtime> prevents Runtime shutdown while Handle does not. After Runtime shutdown, I/O resources may return errors and timers may panic.
- SQLx 0.8.6 source: MySQL close sends protocol QUIT then stream shutdown; PostgreSQL close sends Terminate then stream shutdown. SQLite close asks its worker thread to shut down and awaits worker termination; SQLite's raw handle also has synchronous Drop behavior.
- Druid currently starts ConnectionCloseWorker with tokio::spawn; ConnectionCreationGuard::dispatch_cleanup uses Handle::try_current() for queue-overflow fallback. The Pool builder and PoolInner have no strong Runtime owner. Factory create is awaited directly in both filtered and unfiltered Pool creation paths.

#### Decision

- **Reject** a generic "move close to a second Runtime after Factory return" design: it does not move the Tokio reactor registration with the connection.
- **Reject** Handle-only ownership: it does not keep the originating Runtime alive.
- **Keep** synchronous hard-dispose/Drop as a distinct possible driver-specific capability, never report it as graceful Connection.close success.
- **Advance for verification, not implementation:** the strongest candidate is a host-owned Arc<Runtime> lease held by the Pool and cleanup worker. Druid would poll Factory creation inside a short-lived Runtime::enter() context, spawn CloseWorker and overflow cleanup on the same Runtime, and retain the strong Arc until cleanup ownership is terminal. This avoids detached creator tasks and does not require resource migration.
- This is not yet proven for cross-Runtime SQLx operations. MySQL 8 / PostgreSQL 16 session tests, active-cursor cancellation, post-connect Filter cancellation, and a custom Runtime-drop test are mandatory before an API is implemented.

#### Current execution boundary

- No production Rust code or public API was changed in this research stage.
- No Cargo build/test was started: read-only process inspection found active cargo.exe / rustc.exe work in the separate E:\workspaces\workspace-agent-fabric\agentscope-rust project. This stage avoided competing with that work.
- The existing CREATE-CANCEL-11 physical-close RED and fail-closed quarantine remain unchanged. Do not claim that a host-owned DriverRuntime lease is implemented or validated.

### 12.10.5 Final worktree closeout

- Current branch remains `main` at HEAD `05390680d5aa2e786e68a1ce0a6b0b9d79885f63`, still aligned with `origin/main`; no commit or push was performed.
- Final `git status --short` contains 43 entries; staged diff is empty. JDBC Agent/Wrapper changes, fault-matrix TSV edits and `zz_probe_batch8.rs` remain untouched.
- Docker test containers are gone. C: has 74.81 GB free; E: has 39.04 GB free. Cargo validation used C:\temp\druid-rust-pool-close-report-target; no target cleanup or user-file deletion occurred.
- CodeGraph is up to date: 2,193 files, 43,646 nodes, 160,826 edges, 283.38 MB.



- The existing advanced-builder Filter destroy panic and deadline tests remain green.

### 12.7.2 Five-target test evidence at the direct-constructor continuation (before worker-panic extension)

- pool_close_report_test: 6 passed, 0 failed.
- pool_close_backpressure_test: 12 passed, 0 failed.
- connection_creation_cancellation_test: 14 passed, 0 failed, 1 intentionally ignored CREATE-CANCEL-11 RED.
- task6_filter_event_adapter_semantics_test_parity: 5 passed, 0 failed.
- task6_recycle_complete_contract_test: 17 passed, 0 failed.

Aggregate: **54 PASS / 0 FAIL / 1 intentionally ignored RED**. These remain targeted tests; no workspace-wide or LLVM coverage claim is made.

### 12.7.3 Worktree protection

The current worktree has 37 status entries. In addition to the PoolCloseReport, connection-cancellation and graceful-shutdown documentation changes, it contains ongoing JDBC Agent source changes, JDBC wrapper additions, database fault-matrix TSV edits, and an unrelated zz_probe_batch8.rs probe. These were not reset, staged, deleted, or rewritten. The staged diff is empty. No commit or push was performed.
### 12.11 CREATE-CANCEL-16 — committed Holder close quarantine

- RED reproduced a distinct lifecycle gap after Holder commit: destroy the origin Tokio Runtime while `ConnectionCloseWorker` is suspended inside `DruidConnectionHolder::close_standard_connection()`. The observed raw-driver counters were `(driver_drop, connection_close, factory_close, filter_close) = (1,0,0,0)`.
- The Holder close path now keeps the raw `Connection` inside the Holder across the awaited `Connection::close()` call. `PendingHolderClose` owns the Holder while the close Future runs.
- If that Future is interrupted, `PendingHolderClose::drop` completes the logical return notification and transfers the Holder into `PoolInner.quarantined_close_owners`. The old `std::mem::forget(holder)` behavior is removed for this path.
- `PoolCloseReport.quarantined_close_owners` exposes the retained count. A nonzero count prevents `shutdown_complete` and `DruidPool::restart`; the interrupted close is not retried because the driver callback may have partially executed.
- The quarantine is Pool-owned rather than leaked: CREATE-CANCEL-16 asserts the raw driver is not dropped while Pool lives and is dropped exactly once when Pool is dropped.
- RED→GREEN evidence: CREATE-CANCEL-16 **1 PASS**; `connection_creation_cancellation_test` **19 PASS / 0 FAIL / 1 intentionally ignored CREATE-CANCEL-11 RED**; `pool_close_report_test` **7 PASS**; `pool_close_backpressure_test` **12 PASS**; `cargo test -p druid --lib` **162 PASS**; `cargo check --all-targets -p druid` **PASS** (one pre-existing unrelated `dropping_references` warning in `jdbc_datasource_spi_impl_test.rs`).
- This does not claim successful physical close after forced Runtime destruction. The result is explicit fail-closed quarantine. No second Runtime/executor was added; the host must keep the originating Runtime alive for successful async close. No commit, push, staging or cleanup was performed.
- Final CREATE-CANCEL-16 uses `DruidPooledConnection::close()` after `discard_connection()` so the test suspends the actual per-Pool CloseWorker command, not the direct idle-drain close path. Its final report shows `close_worker_busy=true`, `close_worker_failed=true`, `close_worker_terminated=false`, `pending_owner_discards=0`, `quarantined_close_owners=1`, and `shutdown_complete=false`; restart is rejected.
- Final tooling: OpenSpec strict validation **PASS**; targeted `git diff --check` **PASS**; rustfmt `--check` **PASS** for all changed Rust files. CodeGraph incremental syncs: **14 changed files / 631 nodes**, then final test-source sync **1 file / 79 nodes**; final status **2,194 files / 43,675 nodes / 160,949 edges**, index up to date.

### 12.12 Ownership transfer versus quarantine regression repair (2026-11-15)

- Baseline: `main` HEAD `05390680d5aa2e786e68a1ce0a6b0b9d79885f63`, with all existing dirty files retained. This section supersedes the pending-owner counter interpretation in 12.11; historical observations above are preserved.
- Before production edits, the existing two test targets passed 19 tests because interrupted Holder closes no longer incremented `pending_owner_discards`. Stronger assertions produced two behavioral RED failures: overflow retained 20 quarantined Holders but reported zero discards; worker panic retained one Holder but reported zero discards and `close_worker_failed=false` while another lease remained active.
- `pending_owner_transfers` now counts only logical handoffs in `signal_owner_discard` / `finish_signaled_discard`; `PendingHolderClose::Drop` increments the independent quarantine/discard count. Both are observable in PoolCloseReport. Worker idle checks active leases and transfers only. Quarantine still prevents shutdown completion and restart, and never represents a successful physical close.
- Shutdown also observes an already-finished CloseWorker JoinHandle when leases remain; abnormal failure stays sticky across repeated reports. The panic fixture retains one healthy lease to cover that branch, then returns it and checks the failure remains visible. Runtime-teardown CREATE-CANCEL-16 now expects transfers=0, discards=1, quarantined=1.
- Removed the temporary DEBUG eprintln. Strengthened the overflow test to require nonzero quarantine, matching discard count, normal worker termination and incomplete cleanup.
- Five targeted tests: pool_close_report_test **7 PASS**; pool_close_backpressure_test **12 PASS**; connection_creation_cancellation_test **19 PASS / 1 intentionally ignored RED**; task6_filter_event_adapter_semantics_test_parity **5 PASS**; task6_recycle_complete_contract_test **17 PASS**. Total **60 PASS / 0 FAIL / 1 ignored RED**.
- `cargo check -p druid --all-targets` passed, retaining the unrelated `dropping_references` warning at jdbc_datasource_spi_impl_test.rs:194. Targeted rustfmt check, OpenSpec strict and git diff --check passed. Strict Clippy (`-D warnings`) is blocked by six pre-existing druid-rdbc findings (match_same_arms, match_bool and wildcard_imports); no unrelated files were changed to suppress them.
- E: ran out of build space. Validation used `D:\codex-build\druid-rust-wc-pS8A9` with debug info/incremental output disabled, leaving the original target intact. WebCodex transport later failed; the local channel confirmed access to the same repository and continued validation. No commit, push, staging, branch change, target cleanup, second runtime or driver-affinity promise was introduced.
- Final targeted Clippy with repository lint levels (`--no-deps`, library plus the five test targets) passed with existing warnings. The newly introduced equality-assertion warning was corrected and the five targets reran successfully: **60 PASS / 0 FAIL / 1 ignored RED**. Logs: `D:\codex-build\druid-rust-targeted-20261115.log` and `D:\codex-build\druid-rust-clippy-20261115.log`. Strict Clippy remains a separate failed check for the pre-existing dependency findings above.

### 12.14 Verification replay — existing dirty worktree (2026-11-15)

This continuation re-ran the relevant regression targets from the current local main HEAD 05390680d5aa2e786e68a1ce0a6b0b9d79885f63. The worktree remained dirty and all unrelated JDBC Agent/Wrapper, database-matrix and probe changes were preserved. Cargo used the alternate target directory C:\temp\druid-rust-pool-close-report-target; no repository target or user files were cleaned.

- cargo test --locked --offline -p druid --test connection_creation_cancellation_test: **19 PASS / 0 FAIL / 1 intentionally ignored**. The ignored case remains the physical-close RED after forced destruction of the originating Tokio Runtime. Passing cases include legacy Filter error/cancellation/success handoff and CREATE-CANCEL-16 Holder quarantine.
- cargo test --locked --offline -p druid --test pool_close_report_test: **7 PASS / 0 FAIL**.
- cargo test --locked --offline -p druid --test pool_close_backpressure_test: **12 PASS / 0 FAIL**.
- cargo test --locked --offline -p druid --lib: **162 PASS / 0 FAIL / 0 ignored**, including the synchronous no-active-Runtime ConnectionCreationGuard quarantine test.
- cargo test --locked --offline -p druid --test task6_filter_event_adapter_semantics_test_parity --test task6_recycle_complete_contract_test: **22 PASS / 0 FAIL** (5 Filter parity + 17 recycle lifecycle).
- The five targeted integration targets total **60 PASS / 0 FAIL / 1 intentionally ignored**; the 162 library unit tests are additional, not included in that total.
- cargo check --locked --offline -p druid --all-targets: **PASS**. It emitted one pre-existing dropping_references warning in crates/druid/tests/jdbc_datasource_spi_impl_test.rs:194; that unrelated file was not changed.
- Targeted rustfmt --check over the changed Druid lifecycle source/test files: **PASS**.
- openspec validate connection-creation-cancellation-safety --strict: **valid**.
- git diff --check: **PASS**; only existing LF/CRLF working-copy normalization warnings were emitted.

The host-owned Arc<Runtime> lease remains a research candidate only. No generic second Runtime, driver-resource migration, or new Cleanup Executor was implemented. Forced Runtime teardown still cannot promise successful asynchronous physical close; the verified behavior is fail-closed ownership quarantine and an incomplete PoolCloseReport.

No source code was changed in this verification replay. No files were staged, committed, pushed, reset, cleaned or deleted.
- Final local snapshot: branch main, HEAD 05390680d5aa2e786e68a1ce0a6b0b9d79885f63, 45 worktree status entries, staged diff empty. Existing JDBC Agent/Wrapper, database fault-matrix and zz_probe_batch8.rs changes remain untouched.
- Final disk snapshot after all validation: C: 64.98 GB free; E: 1.77 GB free. No Druid-related cargo/rustc/link process remained. The C: alternate target directory was left intact.

### 12.15 Runtime Affinity probe — SQLite versus reactor-backed TCP (2026-11-15)

The existing local test file crates/druid-wrapper/tests/sqlx_runtime_affinity_probe.rs was inspected and executed without modifying it.

- Command: cargo test --locked --offline -p druid-wrapper --features sqlx --test sqlx_runtime_affinity_probe.
- Result: **4 PASS / 0 FAIL**.
- A raw Tokio TCP stream can be polled from a second Runtime while its origin Runtime remains alive.
- After the origin Runtime is destroyed, the old TCP registration is not rehomed to a replacement Runtime; the test observes the expected reactor-shutdown outcome rather than successful I/O or a timeout.
- SQLx SQLite close and Druid's SQLx SQLite actor close both complete after the connecting Runtime is destroyed, consistent with SQLite's dedicated worker-thread implementation.
- This is not a live MySQL/PostgreSQL test and does not validate network SQLx close after origin Runtime teardown, active network cursors, or the host-owned Arc<Runtime> lease.
- Decision unchanged: no generic second Runtime or cross-Runtime driver migration. Keep the Arc<Runtime> lease as an opt-in candidate only; MySQL 8/PostgreSQL 16 and cursor/Filter cancellation gates remain open.

### 12.16 Disk-limited metadata differential target replay (2026-11-15)

The earlier task6_standard_database_meta_data_differential_test_parity run failed before test execution with Windows LNK1180 because the default E: target volume ran out of link space. It was rerun with the existing C: alternate target directory and locked/offline dependencies:

- cargo test --locked --offline -p druid --test task6_standard_database_meta_data_differential_test_parity: **67 PASS / 0 FAIL**.
- This resolves the earlier linker-capacity failure for this target; it does not imply E: target space was cleaned or that unrelated tests were rerun.
