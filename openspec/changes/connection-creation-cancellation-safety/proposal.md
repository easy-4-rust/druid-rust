# Proposal

## Why

A physical connection returned by `ConnectionFactory` becomes Druid-owned before a `DruidConnectionHolder` exists. The current creation flow explicitly closes the connection on ordinary error branches, but a Tokio task cancellation drops the future and bypasses those branches. `ConnectionSlotReservation` restores capacity accounting, but it does not own or asynchronously close the raw connection.

The gap spans initialization, initialization SQL, validation and `ConnectionDefaults::capture_standard`. It can also affect Pool shutdown and `max_open` accounting if cleanup is moved to a detached task without transferring the slot and creation lifecycle ownership.

## What Changes

- Add a dedicated deterministic cancellation test fixture in `crates/druid/tests/connection_creation_cancellation_test.rs`.
- Establish CREATE-CANCEL-01 as an expected RED before production changes, measuring raw driver Drop, `Connection::close`, `ConnectionFactory::close`, Filter close dispatch and Pool counters.
- Add CREATE-CANCEL-02/03/04 for init SQL, validation and ConnectionDefaults capture.
- Introduce a creation-stage cleanup ownership guard/command only after tests demonstrate the current behavior.
- Preserve Filter close dispatch, exactly-once cleanup, capacity reservation and Pool shutdown supervision.
- Record source evidence, risk, test commands and acceptance results in `docs/audit/connection-creation-cancellation.md`.

## Capabilities

### New Capabilities

- `druid-pool-creation-cancellation`: cancellation-safe ownership and cleanup of physical connections after Factory return and before Holder commit.

### Non-Goals

- Does not change the cancellation contract for resources still internal to Factory before it returns a connection.
- Does not introduce a second cleanup worker without evidence that the existing supervised worker cannot be safely extended.
- Does not redesign normal borrow/recycle behavior unrelated to creation cancellation.
- Does not run full workspace coverage as part of the first repair iteration.
