//! Supervised async close worker for canonical holder and pre-Holder creation resources.

use crate::core::connection_info::ConnectionInfo;
use crate::core::{ConnectionFactory, DruidConnectionHolder, DruidError, FilterChain};
use crate::pool::pool_inner::{ConnectionSlotReservation, CreatingTaskRegistration};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};

pub(crate) enum ConnectionCloseCommand {
    Holder {
        cleanup: PendingHolderClose,
        queue_permit: OwnedSemaphorePermit,
    },
    Creation {
        cleanup: PendingConnectionClose,
        queue_permit: OwnedSemaphorePermit,
    },
}

/// Owns a committed Holder until its asynchronous physical close reaches a terminal result.
pub(crate) struct PendingHolderClose {
    holder: Option<DruidConnectionHolder>,
    connection_id: u64,
    connection_age: Duration,
    pending_owner_discards: Arc<AtomicUsize>,
    quarantined_close_owners: Arc<parking_lot::Mutex<Vec<DruidConnectionHolder>>>,
    completed: bool,
}

impl PendingHolderClose {
    pub(crate) fn new(
        holder: DruidConnectionHolder,
        connection_id: u64,
        connection_age: Duration,
        pending_owner_discards: Arc<AtomicUsize>,
        quarantined_close_owners: Arc<parking_lot::Mutex<Vec<DruidConnectionHolder>>>,
    ) -> Self {
        Self {
            holder: Some(holder),
            connection_id,
            connection_age,
            pending_owner_discards,
            quarantined_close_owners,
            completed: false,
        }
    }

    pub(crate) fn connection_id(&self) -> u64 {
        self.connection_id
    }

    pub(crate) fn connection_age(&self) -> Duration {
        self.connection_age
    }

    pub(crate) async fn close(mut self) -> Result<(), DruidError> {
        let result = self
            .holder
            .as_mut()
            .expect("pending Holder close owns its holder")
            .close_standard_connection()
            .await;
        self.completed = true;
        drop(self.holder.take());
        result
    }
}

impl Drop for PendingHolderClose {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        if let Some(mut holder) = self.holder.take() {
            // Notify a logical return waiter, but retain the raw driver object because
            // its close future may have been interrupted part-way through. PoolInner
            // owns the quarantine and releases it only when the Pool itself is dropped.
            holder.complete_return();
            self.quarantined_close_owners.lock().push(holder);
            self.pending_owner_discards.fetch_add(1, Ordering::AcqRel);
        }
        tracing::error!(
            connection_id = self.connection_id,
            connection_age_millis = self.connection_age.as_millis(),
            "physical Holder close owner was cancelled; holder and raw connection are quarantined"
        );
    }
}

/// Owns every resource required to close a Factory-returned connection before Holder commit.
pub(crate) struct PendingConnectionClose {
    connection_info: Option<ConnectionInfo>,
    factory: Arc<dyn ConnectionFactory>,
    filter_chain: Option<Arc<FilterChain>>,
    connection_id: u64,
    connection_age: Duration,
    // These registrations are optional only so Drop can deliberately quarantine them
    // when the executor destroys an in-flight close future.
    reservation: Option<ConnectionSlotReservation>,
    creating: Option<CreatingTaskRegistration>,
    completion: Option<oneshot::Sender<Result<(), DruidError>>>,
    completed: bool,
}

impl PendingConnectionClose {
    pub(crate) fn new(
        connection_info: ConnectionInfo,
        factory: Arc<dyn ConnectionFactory>,
        filter_chain: Option<Arc<FilterChain>>,
        connection_id: u64,
        connection_age: Duration,
        reservation: ConnectionSlotReservation,
        creating: CreatingTaskRegistration,
        completion: Option<oneshot::Sender<Result<(), DruidError>>>,
    ) -> Self {
        Self {
            connection_info: Some(connection_info),
            factory,
            filter_chain,
            connection_id,
            connection_age,
            reservation: Some(reservation),
            creating: Some(creating),
            completion,
            completed: false,
        }
    }

    /// Execute the configured Filter -> Factory close path once.
    ///
    /// No timeout is applied here: dropping a timed-out close future would discard the
    /// only owner while the driver may still be closing. Shutdown can time out waiting
    /// for the supervised creator count while this owner remains alive.
    pub(crate) async fn close(mut self) {
        let result = match self
            .connection_info
            .as_mut()
            .and_then(ConnectionInfo::connection_mut)
        {
            Some(connection) => match self.filter_chain.as_ref() {
                Some(filters) if !filters.is_empty() => {
                    filters
                        .connection_close_for_creation_cleanup(
                            self.factory.as_ref(),
                            connection,
                            self.connection_id,
                            self.connection_age,
                        )
                        .await
                }
                _ => self
                    .factory
                    .close(connection)
                    .await
                    .map_err(DruidError::from),
            },
            None => Ok(()),
        };

        if let Err(error) = &result {
            tracing::warn!(
                %error,
                connection_id = self.connection_id,
                connection_age_millis = self.connection_age.as_millis(),
                "close cancelled physical connection creation failed"
            );
        }
        // Drop ConnectionInfo only after the close callback has returned.
        drop(self.connection_info.take());
        self.completed = true;
        // Release capacity and creator registration only after the close attempt terminates.
        drop(self.reservation.take());
        drop(self.creating.take());
        if let Some(completion) = self.completion.take() {
            let _ = completion.send(result);
        }
    }
}

impl Drop for PendingConnectionClose {
    fn drop(&mut self) {
        if self.completed {
            return;
        }

        // A Tokio Runtime may abort this future while a driver close is suspended.
        // There is no executor-independent way to finish an arbitrary async close callback.
        // Do not let cancellation silently drop the raw connection or free its pool slot:
        // quarantine the whole ownership bundle and keep shutdown accounting unresolved.
        if let Some(connection_info) = self.connection_info.take() {
            std::mem::forget(connection_info);
        }
        if let Some(reservation) = self.reservation.take() {
            std::mem::forget(reservation);
        }
        if let Some(creating) = self.creating.take() {
            std::mem::forget(creating);
        }
        self.completion.take();
        tracing::error!(
            connection_id = self.connection_id,
            connection_age_millis = self.connection_age.as_millis(),
            "physical connection cleanup future was cancelled; raw connection and pool capacity are quarantined"
        );
    }
}

pub(crate) struct ConnectionCloseWorker {
    _factory: Arc<dyn ConnectionFactory>,
    _filter_chain: Option<Arc<FilterChain>>,
    receiver: mpsc::Receiver<ConnectionCloseCommand>,
    close_timeout: Duration,
    close_timeout_total: Arc<AtomicU64>,
    terminated: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
}

impl ConnectionCloseWorker {
    pub(crate) fn new(
        factory: Arc<dyn ConnectionFactory>,
        filter_chain: Option<Arc<FilterChain>>,
        receiver: mpsc::Receiver<ConnectionCloseCommand>,
        close_timeout: Duration,
        close_timeout_total: Arc<AtomicU64>,
        terminated: Arc<AtomicBool>,
        busy: Arc<AtomicBool>,
    ) -> Self {
        Self {
            _factory: factory,
            _filter_chain: filter_chain,
            receiver,
            close_timeout,
            close_timeout_total,
            terminated,
            busy,
        }
    }

    pub(crate) fn spawn(mut self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            while let Some(command) = self.receiver.recv().await {
                self.busy.store(true, Ordering::Release);
                match command {
                    ConnectionCloseCommand::Holder {
                        cleanup,
                        queue_permit,
                    } => {
                        let connection_id = cleanup.connection_id();
                        let connection_age = cleanup.connection_age();
                        // 出队立即释放容量；慢驱动关闭不会让待处理命令越积越多。
                        drop(queue_permit);
                        match tokio::time::timeout(self.close_timeout, cleanup.close()).await {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => {
                                tracing::warn!(
                                    %error,
                                    connection_id,
                                    connection_age_millis = connection_age.as_millis(),
                                    "close canonical connection failed"
                                );
                            }
                            Err(_) => {
                                self.close_timeout_total.fetch_add(1, Ordering::Relaxed);
                                tracing::warn!(
                                    connection_id,
                                    "close canonical connection timed out; holder quarantined"
                                );
                            }
                        }
                    }
                    ConnectionCloseCommand::Creation {
                        cleanup,
                        queue_permit,
                    } => {
                        // The creation reservation and creating registration stay inside
                        // cleanup until the physical close callback returns.
                        drop(queue_permit);
                        cleanup.close().await;
                    }
                }
                self.busy.store(false, Ordering::Release);
            }
            self.terminated.store(true, Ordering::Release);
        })
    }
}
