// SPDX-License-Identifier: Apache-2.0

//! Composition-owned DUST registration settlement.
//!
//! Incoming adapters observe one presentation-safe projection and provide one
//! explicit consent record. The exact preview, transaction observation, realm
//! refresh, and stale-generation checks remain owned by composition.

use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    time::Duration,
};

const OPERATION_DEADLINE: Duration = Duration::from_secs(30);
// Android's device-credential prompt can wait up to 65 seconds.
const PROTECTED_AUTHORIZATION_DEADLINE: Duration = Duration::from_secs(90);
// Submission also requests device authorization before the five-minute worker.
const LIVE_SUBMISSION_DEADLINE: Duration = Duration::from_secs(7 * 60);
const MAX_SETTLEMENT_RETRIES: u8 = 3;
#[cfg(not(test))]
const SETTLEMENT_CONTINUATION_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(test)]
const SETTLEMENT_CONTINUATION_INTERVAL: Duration = Duration::from_millis(5);
const MAX_SETTLEMENT_CONTINUATION_ATTEMPTS: u16 = 120;

#[derive(Clone)]
struct RecoveryPersistenceJob {
    generation: u64,
    submission_barrier: bool,
    record: WalletDustRegistrationRecoveryRecord,
}

#[derive(PartialEq, Eq)]
struct SubmissionBarrierScope {
    profile_id: String,
    realm_id: String,
    realm_generation: u64,
    draft_id: String,
    eligible: bool,
}

#[derive(Default)]
struct PendingRecoveryPersistence {
    latest: Option<RecoveryPersistenceJob>,
    submission: Option<RecoveryPersistenceJob>,
    submission_scope: Option<(SubmissionBarrierScope, u64)>,
}

struct RecoveryPersistenceState {
    pending: Mutex<PendingRecoveryPersistence>,
    next_generation: AtomicU64,
    persisted_generation: AtomicU64,
    latest_generation: AtomicU64,
    persisted_latest_generation: AtomicU64,
    failed_latest_generation: AtomicU64,
    required_submission_generation: AtomicU64,
    persisted_submission_generation: AtomicU64,
    failed_submission_generation: AtomicU64,
    held_submission_generation: AtomicU64,
    released_submission_generation: AtomicU64,
    durable: Arc<AtomicBool>,
    changed: tokio::sync::Notify,
}

#[derive(Clone)]
struct RecoveryPersistence {
    state: Arc<RecoveryPersistenceState>,
    wake: SyncSender<()>,
}

impl RecoveryPersistence {
    fn spawn(
        store: Arc<dyn WalletDustRegistrationRecoveryStore>,
        durable: Arc<AtomicBool>,
    ) -> Result<Self, WalletDustSettlementError> {
        let state = Arc::new(RecoveryPersistenceState {
            pending: Mutex::new(PendingRecoveryPersistence::default()),
            next_generation: AtomicU64::new(0),
            persisted_generation: AtomicU64::new(0),
            latest_generation: AtomicU64::new(0),
            persisted_latest_generation: AtomicU64::new(0),
            failed_latest_generation: AtomicU64::new(0),
            required_submission_generation: AtomicU64::new(0),
            persisted_submission_generation: AtomicU64::new(0),
            failed_submission_generation: AtomicU64::new(0),
            held_submission_generation: AtomicU64::new(0),
            released_submission_generation: AtomicU64::new(0),
            durable,
            changed: tokio::sync::Notify::new(),
        });
        let (wake, receiver) = sync_channel(1);
        let worker_state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("oxid-dust-recovery".to_owned())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    loop {
                        if worker_state
                            .held_submission_generation
                            .load(Ordering::Acquire)
                            != 0
                        {
                            break;
                        }
                        let job = worker_state.pending.lock().ok().and_then(|mut pending| {
                            pending.submission.take().or_else(|| pending.latest.take())
                        });
                        let Some(job) = job else {
                            break;
                        };
                        if worker_state.persisted_generation.load(Ordering::Acquire)
                            >= job.generation
                        {
                            if job.submission_barrier {
                                worker_state
                                    .persisted_submission_generation
                                    .fetch_max(job.generation, Ordering::AcqRel);
                            } else {
                                worker_state
                                    .persisted_latest_generation
                                    .fetch_max(job.generation, Ordering::AcqRel);
                            }
                            worker_state.changed.notify_waiters();
                            continue;
                        }
                        let persisted = store.save(job.record).is_ok();
                        if job.submission_barrier {
                            if persisted {
                                worker_state
                                    .persisted_generation
                                    .store(job.generation, Ordering::Release);
                                worker_state
                                    .persisted_submission_generation
                                    .fetch_max(job.generation, Ordering::AcqRel);
                            } else {
                                worker_state
                                    .failed_submission_generation
                                    .fetch_max(job.generation, Ordering::AcqRel);
                            }
                            worker_state.durable.store(persisted, Ordering::Release);
                            if !persisted {
                                worker_state.changed.notify_waiters();
                                continue;
                            }
                            worker_state
                                .held_submission_generation
                                .store(job.generation, Ordering::Release);
                            worker_state.changed.notify_waiters();
                            if worker_state
                                .released_submission_generation
                                .load(Ordering::Acquire)
                                >= job.generation
                            {
                                worker_state
                                    .held_submission_generation
                                    .store(0, Ordering::Release);
                                continue;
                            }
                            break;
                        }
                        if persisted {
                            worker_state
                                .persisted_generation
                                .store(job.generation, Ordering::Release);
                            worker_state
                                .persisted_latest_generation
                                .fetch_max(job.generation, Ordering::AcqRel);
                        } else {
                            worker_state
                                .failed_latest_generation
                                .fetch_max(job.generation, Ordering::AcqRel);
                        }
                        worker_state.changed.notify_waiters();
                    }
                }
            })
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        Ok(Self { state, wake })
    }

    fn publish_projection(
        &self,
        sink: &watch::Sender<WalletDustRegistrationSettlementProjection>,
        projection: WalletDustRegistrationSettlementProjection,
        submission_barrier: bool,
    ) {
        let record = WalletDustRegistrationRecoveryRecord::from_projection(&projection);
        sink.send_replace(projection);
        match record {
            Ok(record) => self.enqueue(record, submission_barrier),
            Err(_) => self.reject_current(
                self.state
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ),
        }
    }

    fn enqueue(&self, record: WalletDustRegistrationRecoveryRecord, submission_barrier: bool) {
        let scope = if submission_barrier {
            record
                .registration
                .as_ref()
                .map(|registration| SubmissionBarrierScope {
                    profile_id: record.profile_id.clone(),
                    realm_id: record.realm_id.clone(),
                    realm_generation: record.generation,
                    draft_id: registration.draft_id.clone(),
                    eligible: record.eligible,
                })
        } else {
            None
        };
        let mut pending = match self.state.pending.lock() {
            Ok(pending) => pending,
            Err(poisoned) => return self.reject_current(poisoned.into_inner()),
        };
        // The worker pins the durable checkpoint until its submitter releases
        // it. An eligibility refresh for that same approval cannot replace the
        // submission barrier with a later generation waiting behind the pin.
        if let Some(scope) = scope.as_ref()
            && pending
                .submission_scope
                .as_ref()
                .is_some_and(|(active, generation)| {
                    active == scope
                        && self
                            .state
                            .required_submission_generation
                            .load(Ordering::Acquire)
                            == *generation
                        && self
                            .state
                            .failed_submission_generation
                            .load(Ordering::Acquire)
                            < *generation
                        && self
                            .state
                            .released_submission_generation
                            .load(Ordering::Acquire)
                            < *generation
                })
        {
            return;
        }
        let generation = self
            .state
            .next_generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let job = RecoveryPersistenceJob {
            generation,
            submission_barrier,
            record,
        };
        if submission_barrier {
            pending.submission_scope = scope.map(|scope| (scope, generation));
            self.state
                .required_submission_generation
                .fetch_max(generation, Ordering::AcqRel);
            self.state.durable.store(false, Ordering::Release);
            pending.submission = Some(job);
        } else {
            self.state
                .latest_generation
                .fetch_max(generation, Ordering::AcqRel);
            pending.latest = Some(job);
        }
        drop(pending);
        match self.wake.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {}
            Err(TrySendError::Disconnected(())) => {
                if submission_barrier {
                    self.state
                        .failed_submission_generation
                        .fetch_max(generation, Ordering::AcqRel);
                } else {
                    self.state
                        .failed_latest_generation
                        .fetch_max(generation, Ordering::AcqRel);
                }
                self.state.changed.notify_waiters();
            }
        }
    }

    fn reject_current(&self, _pending: MutexGuard<'_, PendingRecoveryPersistence>) {
        // Serialize generation and durability publication with enqueue. The
        // pending lock never covers a recovery-store operation.
        let generation = self
            .state
            .next_generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        self.state
            .failed_latest_generation
            .fetch_max(generation, Ordering::AcqRel);
        self.state
            .latest_generation
            .fetch_max(generation, Ordering::AcqRel);
        self.state.durable.store(false, Ordering::Release);
        self.state
            .failed_submission_generation
            .fetch_max(generation, Ordering::AcqRel);
        self.state
            .required_submission_generation
            .fetch_max(generation, Ordering::AcqRel);
        self.state.changed.notify_waiters();
    }

    async fn await_submission(&self) -> Option<u64> {
        let target = self
            .state
            .required_submission_generation
            .load(Ordering::Acquire);
        if target == 0 {
            return None;
        }
        loop {
            let changed = self.state.changed.notified();
            let held = self
                .state
                .held_submission_generation
                .load(Ordering::Acquire);
            if self.state.durable.load(Ordering::Acquire) && held >= target {
                return Some(held);
            }
            if self
                .state
                .failed_submission_generation
                .load(Ordering::Acquire)
                >= target
            {
                return None;
            }
            changed.await;
        }
    }

    async fn await_latest(&self) -> bool {
        let target = self.state.latest_generation.load(Ordering::Acquire);
        if target == 0 {
            return true;
        }
        loop {
            let changed = self.state.changed.notified();
            if self
                .state
                .persisted_latest_generation
                .load(Ordering::Acquire)
                >= target
            {
                return true;
            }
            if self.state.failed_latest_generation.load(Ordering::Acquire) >= target {
                return false;
            }
            changed.await;
        }
    }

    fn release_submission(&self, generation: u64) {
        let released = self
            .state
            .released_submission_generation
            .fetch_max(generation, Ordering::AcqRel);
        let released = released.max(generation);
        loop {
            let held = self
                .state
                .held_submission_generation
                .load(Ordering::Acquire);
            if held == 0 || held > released {
                break;
            }
            if self
                .state
                .held_submission_generation
                .compare_exchange(held, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let _ = self.wake.try_send(());
                break;
            }
        }
    }
}

struct SubmissionPersistenceGuard {
    persistence: RecoveryPersistence,
    generation: u64,
}

impl Drop for SubmissionPersistenceGuard {
    fn drop(&mut self) {
        self.persistence.release_submission(self.generation);
    }
}

use tokio::sync::watch;

use oxid_wallet_application::{
    AuthorizeDevelopmentWalletDustRegistrationCommand,
    AuthorizeDevelopmentWalletDustRegistrationUseCase, AuthorizeWalletDustRegistrationCommand,
    AuthorizeWalletDustRegistrationUseCase, ChainTransactionId,
    ExecuteWalletDustRegistrationOperation, GetSelectedWalletRealmSyncUseCase,
    GetWalletDustRegistrationStatusCommand, GetWalletDustRegistrationStatusUseCase,
    GetWalletDustSyncStatusUseCase, PrepareWalletDustRegistrationCommand,
    PrepareWalletDustRegistrationUseCase, ReconcileSelectedWalletRealmUseCase,
    ReconcileWalletDustRegistrationSubmissionCommand,
    ReconcileWalletDustRegistrationSubmissionUseCase, SelectedWalletRealmProjection,
    SelectedWalletRealmProjectionFuture, SelectedWalletRealmReconciliationFuture,
    SelectedWalletRealmSyncCommand, SensitiveOperationConfirmation,
    SubmitDevelopmentWalletDustRegistrationCommand, SubmitDevelopmentWalletDustRegistrationUseCase,
    SubmitWalletDustRegistrationCommand, SubmitWalletDustRegistrationUseCase,
    SyncSelectedWalletRealmUseCase, WalletAccountSource, WalletDustRegistrationDriver,
    WalletDustRegistrationDriverError, WalletDustRegistrationEffect,
    WalletDustRegistrationExecutorFailure, WalletDustRegistrationOperationCompletion,
    WalletDustRegistrationOperationFuture, WalletDustRegistrationPreviewView,
    WalletDustRegistrationRecoveryRecord, WalletDustRegistrationRecoveryStore,
    WalletDustRegistrationRecoveryStoreError, WalletDustRegistrationRuntimeOperation,
    WalletDustRegistrationSettlementEvent, WalletDustRegistrationSettlementIdentity,
    WalletDustRegistrationSettlementProjection, WalletDustRegistrationSettlementReconciliation,
    WalletDustSyncCommand, WalletDustSyncView, WalletRealmFamilyView,
    WalletRealmReconciliationTrigger, WalletSyncState, WalletTransactionDraftId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DustSettlementAuthority {
    Explicit,
    AutomaticDevelopment,
}

enum DustRegistrationAuthorization {
    Explicit(Arc<dyn AuthorizeWalletDustRegistrationUseCase>),
    AutomaticDevelopment(Arc<dyn AuthorizeDevelopmentWalletDustRegistrationUseCase>),
}

enum DustRegistrationSubmission {
    Explicit(Arc<dyn SubmitWalletDustRegistrationUseCase>),
    AutomaticDevelopment(Arc<dyn SubmitDevelopmentWalletDustRegistrationUseCase>),
}

/// Composition-owned capability shared by headless and graphical adapters.
pub struct WalletDustSettlementCapability {
    selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
    executor: Arc<ComposedDustRegistrationExecutor>,
    driver: WalletDustRegistrationDriver,
    persistence: RecoveryPersistence,
    operation_deadline: Duration,
    projections: watch::Sender<WalletDustRegistrationSettlementProjection>,
    retry_attempts: Mutex<(Option<WalletDustRegistrationSettlementIdentity>, u8)>,
    authority: DustSettlementAuthority,
    authorization_gate: tokio::sync::Mutex<()>,
    retry_gate: tokio::sync::Mutex<()>,
}

/// Public, presentation-safe facts for the one DUST authorization decision.
///
/// Draft identifiers, authorization challenges, and protected-key material stay
/// inside composition; adapters receive only the facts a person can review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletDustAuthorizationReview {
    pub network_id: String,
    pub registered_night: oxid_wallet_application::WalletDustRegistrationAssetView,
    pub input_count: u16,
    pub maximum_fee_allowance: oxid_wallet_application::WalletDustRegistrationAssetView,
    binding: WalletDustReviewBinding,
}

#[derive(Clone, PartialEq, Eq)]
struct WalletDustReviewBinding {
    identity: WalletDustRegistrationSettlementIdentity,
    preview: WalletDustRegistrationPreviewView,
}

impl std::fmt::Debug for WalletDustReviewBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<protected review>")
    }
}

impl WalletDustAuthorizationReview {
    pub fn confirmation(&self, confirmed: bool) -> SensitiveOperationConfirmation {
        let preview = &self.binding.preview;
        SensitiveOperationConfirmation {
            title: "Authorize DUST registration".to_owned(),
            summary: format!(
                "Register {} across {} inputs on {}. Maximum fee: {}.",
                display_review_asset(&preview.registered_night),
                preview.input_count,
                preview.network_id,
                display_review_asset(&preview.maximum_fee_allowance),
            ),
            confirmed,
        }
    }
}

fn display_review_asset(
    asset: &oxid_wallet_application::WalletDustRegistrationAssetView,
) -> String {
    let decimals = usize::from(asset.decimals);
    let digits = format!("{:0>width$}", asset.atomic_units, width = decimals + 1);
    let (whole, fractional) = digits.split_at(digits.len() - decimals);
    let fractional = fractional.trim_end_matches('0');
    if fractional.is_empty() {
        return format!("{whole} {}", asset.symbol);
    }
    format!("{whole}.{fractional} {}", asset.symbol)
}

impl WalletDustSettlementCapability {
    #[allow(clippy::too_many_arguments)]
    pub fn with_recovery_store(
        selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
        sync_selected_realm: Arc<dyn SyncSelectedWalletRealmUseCase>,
        dust_status: Arc<dyn GetWalletDustSyncStatusUseCase>,
        prepare: Arc<dyn PrepareWalletDustRegistrationUseCase>,
        authorize: Arc<dyn AuthorizeWalletDustRegistrationUseCase>,
        submit: Arc<dyn SubmitWalletDustRegistrationUseCase>,
        status: Arc<dyn GetWalletDustRegistrationStatusUseCase>,
        reconcile: Arc<dyn ReconcileWalletDustRegistrationSubmissionUseCase>,
        store: Arc<dyn WalletDustRegistrationRecoveryStore>,
    ) -> Result<Self, WalletDustSettlementError> {
        Self::with_recovery_store_authority_and_deadline(
            selected_realm,
            sync_selected_realm,
            dust_status,
            prepare,
            DustRegistrationAuthorization::Explicit(authorize),
            DustRegistrationSubmission::Explicit(submit),
            status,
            reconcile,
            store,
            DustSettlementAuthority::Explicit,
            OPERATION_DEADLINE,
        )
    }

    /// Builds a capability that automatically admits the exact DUST
    /// registration preview for the local development realm only.
    #[allow(clippy::too_many_arguments)]
    pub fn with_automatic_development_authority_and_recovery_store(
        selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
        sync_selected_realm: Arc<dyn SyncSelectedWalletRealmUseCase>,
        dust_status: Arc<dyn GetWalletDustSyncStatusUseCase>,
        prepare: Arc<dyn PrepareWalletDustRegistrationUseCase>,
        authorize: Arc<dyn AuthorizeDevelopmentWalletDustRegistrationUseCase>,
        submit: Arc<dyn SubmitDevelopmentWalletDustRegistrationUseCase>,
        status: Arc<dyn GetWalletDustRegistrationStatusUseCase>,
        reconcile: Arc<dyn ReconcileWalletDustRegistrationSubmissionUseCase>,
        store: Arc<dyn WalletDustRegistrationRecoveryStore>,
    ) -> Result<Self, WalletDustSettlementError> {
        Self::with_recovery_store_authority_and_deadline(
            selected_realm,
            sync_selected_realm,
            dust_status,
            prepare,
            DustRegistrationAuthorization::AutomaticDevelopment(authorize),
            DustRegistrationSubmission::AutomaticDevelopment(submit),
            status,
            reconcile,
            store,
            DustSettlementAuthority::AutomaticDevelopment,
            OPERATION_DEADLINE,
        )
    }

    /// Builds the capability with one application-owned deadline shared by
    /// every admitted settlement operation. Exposed for deterministic host
    /// tests and composition roots with an explicit runtime budget.
    #[allow(clippy::too_many_arguments)]
    pub fn with_recovery_store_and_deadline(
        selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
        sync_selected_realm: Arc<dyn SyncSelectedWalletRealmUseCase>,
        dust_status: Arc<dyn GetWalletDustSyncStatusUseCase>,
        prepare: Arc<dyn PrepareWalletDustRegistrationUseCase>,
        authorize: Arc<dyn AuthorizeWalletDustRegistrationUseCase>,
        submit: Arc<dyn SubmitWalletDustRegistrationUseCase>,
        status: Arc<dyn GetWalletDustRegistrationStatusUseCase>,
        reconcile: Arc<dyn ReconcileWalletDustRegistrationSubmissionUseCase>,
        store: Arc<dyn WalletDustRegistrationRecoveryStore>,
        operation_deadline: Duration,
    ) -> Result<Self, WalletDustSettlementError> {
        Self::with_recovery_store_authority_and_deadline(
            selected_realm,
            sync_selected_realm,
            dust_status,
            prepare,
            DustRegistrationAuthorization::Explicit(authorize),
            DustRegistrationSubmission::Explicit(submit),
            status,
            reconcile,
            store,
            DustSettlementAuthority::Explicit,
            operation_deadline,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_recovery_store_authority_and_deadline(
        selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
        sync_selected_realm: Arc<dyn SyncSelectedWalletRealmUseCase>,
        dust_status: Arc<dyn GetWalletDustSyncStatusUseCase>,
        prepare: Arc<dyn PrepareWalletDustRegistrationUseCase>,
        authorize: DustRegistrationAuthorization,
        submit: DustRegistrationSubmission,
        status: Arc<dyn GetWalletDustRegistrationStatusUseCase>,
        reconcile: Arc<dyn ReconcileWalletDustRegistrationSubmissionUseCase>,
        store: Arc<dyn WalletDustRegistrationRecoveryStore>,
        authority: DustSettlementAuthority,
        operation_deadline: Duration,
    ) -> Result<Self, WalletDustSettlementError> {
        let (loaded, mut initially_durable) = match store.load() {
            Ok(record) => (record, true),
            Err(WalletDustRegistrationRecoveryStoreError::Corrupt) => {
                let cleared = store.clear().is_ok();
                (None, cleared)
            }
            // A policy/integrity failure may indicate an attacker-controlled path.
            // Never delete it as a recovery side effect; refuse durable submission.
            Err(WalletDustRegistrationRecoveryStoreError::Integrity)
            | Err(WalletDustRegistrationRecoveryStoreError::Unavailable) => (None, false),
        };
        let restored = match loaded {
            Some(record)
                if matches!(
                    record.state,
                    oxid_wallet_application::WalletDustRegistrationSettlementState::AwaitingAuthorization
                ) =>
            {
                // Protected authorization cannot be resumed after restart. Remove
                // the stale public recovery record and let refresh rebuild the
                // authorization boundary from the selected realm.
                initially_durable = store.clear().is_ok();
                None
            }
            Some(record) => match record.restore_runtime() {
                Ok(runtime) => Some(runtime),
                Err(_) => {
                    // An internally inconsistent public record is recoverable:
                    // discard it and start from the authoritative selected realm.
                    initially_durable = store.clear().is_ok();
                    None
                }
            },
            None => None,
        };
        let durable = Arc::new(AtomicBool::new(initially_durable));
        let persistence = RecoveryPersistence::spawn(Arc::clone(&store), Arc::clone(&durable))?;
        let recovered_revision = restored
            .as_ref()
            .and_then(|runtime| runtime.coordinator().projection().registration.as_ref())
            .map_or(0, |registration| {
                registration
                    .observation_revision
                    .max(registration.dust_revision)
                    .max(registration.finality_revision)
            })
            .max(restored.as_ref().map_or(0, |runtime| {
                runtime.coordinator().projection().preparation_revision
            }));
        let recovered_observation_revision = restored
            .as_ref()
            .and_then(|runtime| runtime.coordinator().projection().registration.as_ref())
            .map_or(0, |registration| registration.observation_revision);
        let executor = Arc::new(ComposedDustRegistrationExecutor {
            selected_realm: Arc::clone(&selected_realm),
            sync_selected_realm,
            dust_status,
            prepare,
            authorize,
            submit,
            status,
            reconcile,
            retained: Mutex::new(RetainedSettlement {
                operation_revision: recovered_revision,
                chain_observation_revision: recovered_observation_revision,
                ..RetainedSettlement::default()
            }),
            store: Arc::clone(&store),
            persistence: persistence.clone(),
            operation_deadline,
        });
        let operation_executor: Arc<dyn ExecuteWalletDustRegistrationOperation> = executor.clone();
        let initial = restored
            .as_ref()
            .map(|runtime| runtime.coordinator().projection().clone())
            .unwrap_or_default();
        let (projections, _) = watch::channel(initial.clone());
        let projection_sink = projections.clone();
        let observer_persistence = persistence.clone();
        let observer_executor = executor.clone();
        let observer: oxid_wallet_application::WalletDustRegistrationProjectionObserver =
            Arc::new(move |projection| {
                let submission_barrier = observer_executor.has_live_submission(&projection);
                observer_persistence.publish_projection(
                    &projection_sink,
                    projection,
                    submission_barrier,
                );
            });
        let driver = match restored {
            Some(runtime) => {
                WalletDustRegistrationDriver::with_recovered_runtime_and_projection_observer(
                    operation_executor,
                    runtime,
                    observer,
                )
            }
            None => {
                WalletDustRegistrationDriver::with_projection_observer(operation_executor, observer)
            }
        };
        Ok(Self {
            selected_realm,
            executor,
            driver,
            persistence,
            operation_deadline,
            projections,
            retry_attempts: Mutex::new((initial.identity, 0)),
            authority,
            authorization_gate: tokio::sync::Mutex::new(()),
            retry_gate: tokio::sync::Mutex::new(()),
        })
    }

    /// Observes the authoritative selected realm and advances only to the
    /// protected-authorization boundary.
    pub async fn refresh(
        &self,
        profile_id: String,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        self.refresh_selected(profile_id, None).await
    }

    async fn refresh_selected(
        &self,
        profile_id: String,
        expected_identity: Option<&WalletDustRegistrationSettlementIdentity>,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        let selected = self
            .selected_realm
            .execute(SelectedWalletRealmSyncCommand { profile_id })
            .map_err(|_| WalletDustSettlementError::SelectedRealmUnavailable)?;
        let eligible = selected_realm_is_eligible(&selected);
        let identity = settlement_identity(&selected);
        if expected_identity.is_some_and(|expected| expected != &identity) {
            return Err(WalletDustSettlementError::StaleRealm);
        }
        let current = self.projection()?;
        if let Some(active) = current
            .identity
            .as_ref()
            .filter(|active| *active != &identity)
        {
            self.driver
                .advance(WalletDustRegistrationSettlementEvent::Superseded {
                    identity: active.clone(),
                })
                .await
                .map_err(WalletDustSettlementError::Driver)?;
        }
        self.executor.bind(selected)?;
        if current.identity.as_ref() != Some(&identity) {
            *self
                .retry_attempts
                .lock()
                .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)? =
                (Some(identity.clone()), 0);
        }
        let mut result = self
            .driver
            .advance(WalletDustRegistrationSettlementEvent::Eligibility {
                identity: identity.clone(),
                revision: self.executor.bound_revision()?,
                eligible,
            })
            .await
            .map_err(WalletDustSettlementError::Driver)?;
        if self.authority == DustSettlementAuthority::AutomaticDevelopment
            && identity.realm.as_str() == "undeployed"
            && result.state
                == oxid_wallet_application::WalletDustRegistrationSettlementState::AwaitingAuthorization
        {
            let authorized = self
                .driver
                .authorize()
                .await
                .map_err(WalletDustSettlementError::Driver);
            if authorized.is_err() {
                self.executor.clear_confirmation();
            }
            result = authorized?;
            self.ensure_latest_persisted().await?;
        }
        if !is_recoverable_state(result.state) {
            self.reset_retry_attempts(&identity)?;
        }
        Ok(result)
    }

    /// Supplies the one explicit user decision for the exact retained preview.
    /// A declined confirmation becomes a typed rejection and performs no
    /// protected or chain operation.
    pub async fn authorize(
        &self,
        confirmation: SensitiveOperationConfirmation,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        self.authorize_confirmation(confirmation, None).await
    }

    /// Submits a decision bound to the same preview and wallet the adapter displayed.
    pub async fn authorize_review(
        &self,
        review: WalletDustAuthorizationReview,
        confirmed: bool,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        self.authorize_confirmation(review.confirmation(confirmed), Some(review.binding))
            .await
    }

    async fn authorize_confirmation(
        &self,
        confirmation: SensitiveOperationConfirmation,
        binding: Option<WalletDustReviewBinding>,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        let _authorization = self.authorization_gate.try_lock().map_err(|_| {
            WalletDustSettlementError::Driver(WalletDustRegistrationDriverError::Busy)
        })?;
        if self.projection()?.state
            != oxid_wallet_application::WalletDustRegistrationSettlementState::AwaitingAuthorization
        {
            return Err(WalletDustSettlementError::Driver(
                WalletDustRegistrationDriverError::AuthorizationNotPending,
            ));
        }
        self.executor.stage_confirmation(confirmation, binding)?;
        let result = self
            .driver
            .authorize()
            .await
            .map_err(WalletDustSettlementError::Driver);
        if result.is_err() {
            self.executor.clear_confirmation();
        }
        let result = result?;
        self.ensure_latest_persisted().await?;
        if let Some(identity) = result.identity.clone()
            && !is_recoverable_state(result.state)
        {
            self.reset_retry_attempts(&identity)?;
        }
        Ok(result)
    }

    /// Retries only a retained recoverable operation. It cannot create a
    /// replacement registration or cross a fresh authorization boundary.
    pub async fn retry(
        &self,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        let retry = self.retry_gate.try_lock().map_err(|_| {
            WalletDustSettlementError::Driver(WalletDustRegistrationDriverError::Busy)
        })?;
        let projection = self.projection()?;
        if !matches!(
            projection.state,
            oxid_wallet_application::WalletDustRegistrationSettlementState::Offline
                | oxid_wallet_application::WalletDustRegistrationSettlementState::TimedOut
                | oxid_wallet_application::WalletDustRegistrationSettlementState::Degraded
                | oxid_wallet_application::WalletDustRegistrationSettlementState::Suspended
        ) {
            return Err(WalletDustSettlementError::RetryNotAdmitted);
        }
        let identity = projection
            .identity
            .ok_or(WalletDustSettlementError::RetainedStateUnavailable)?;
        let revision = projection
            .recovery_revision
            .checked_add(1)
            .ok_or(WalletDustSettlementError::RetainedStateUnavailable)?;
        {
            let attempts = self
                .retry_attempts
                .lock()
                .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
            if attempts.0.as_ref() != Some(&identity) || attempts.1 >= MAX_SETTLEMENT_RETRIES {
                return Err(WalletDustSettlementError::RetryNotAdmitted);
            }
        }
        let result = self
            .driver
            .advance(WalletDustRegistrationSettlementEvent::Retry {
                identity: identity.clone(),
                revision,
            })
            .await;
        let outcome = match result {
            Err(WalletDustRegistrationDriverError::Busy) => {
                return Err(WalletDustSettlementError::Driver(
                    WalletDustRegistrationDriverError::Busy,
                ));
            }
            Ok(projection) if !is_recoverable_state(projection.state) => {
                self.reset_retry_attempts(&identity)?;
                Ok(projection)
            }
            outcome => {
                self.consume_retry_attempt(&identity)?;
                outcome.map_err(WalletDustSettlementError::Driver)
            }
        };
        // Account for completed settlement work before waiting on a separate
        // persistence job. A failed flush must not grant an extra attempt.
        drop(retry);
        self.ensure_latest_persisted().await?;
        outcome
    }

    /// Returns the exact public facts currently awaiting the single protected
    /// authorization. This cannot reconstruct or expose a legacy draft.
    pub fn authorization_review(
        &self,
    ) -> Result<WalletDustAuthorizationReview, WalletDustSettlementError> {
        let projection = self.projection()?;
        if self.authority != DustSettlementAuthority::Explicit
            || projection.state
                != oxid_wallet_application::WalletDustRegistrationSettlementState::AwaitingAuthorization
        {
            return Err(WalletDustSettlementError::Driver(
                WalletDustRegistrationDriverError::AuthorizationNotPending,
            ));
        }
        let identity = projection
            .identity
            .ok_or(WalletDustSettlementError::StaleReview)?;
        let registration = projection
            .registration
            .ok_or(WalletDustSettlementError::StaleReview)?;
        self.executor
            .authorization_review(identity, &registration.draft_id)
    }

    /// Returns a review only if the selected wallet generation is still current.
    pub fn authorization_review_for(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<WalletDustAuthorizationReview, WalletDustSettlementError> {
        let review = self.authorization_review()?;
        if &review.binding.identity != identity {
            return Err(WalletDustSettlementError::StaleReview);
        }
        Ok(review)
    }

    pub fn projection(
        &self,
    ) -> Result<WalletDustRegistrationSettlementProjection, WalletDustSettlementError> {
        self.driver
            .projection()
            .map_err(WalletDustSettlementError::Driver)
    }

    fn consume_retry_attempt(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<(), WalletDustSettlementError> {
        let mut attempts = self
            .retry_attempts
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        if attempts.0.as_ref() != Some(identity) {
            return Err(WalletDustSettlementError::RetainedStateUnavailable);
        }
        attempts.1 = attempts.1.saturating_add(1);
        Ok(())
    }

    fn reset_retry_attempts(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<(), WalletDustSettlementError> {
        let mut attempts = self
            .retry_attempts
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        if attempts.0.as_ref() != Some(identity) {
            return Err(WalletDustSettlementError::RetainedStateUnavailable);
        }
        attempts.1 = 0;
        Ok(())
    }

    async fn ensure_latest_persisted(&self) -> Result<(), WalletDustSettlementError> {
        let wait = self.persistence.await_latest();
        let persisted = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::time::timeout(self.operation_deadline, wait)
                .await
                .unwrap_or(false)
        } else {
            wait.await
        };
        if persisted {
            Ok(())
        } else {
            Err(WalletDustSettlementError::Driver(
                WalletDustRegistrationDriverError::Executor(
                    WalletDustRegistrationExecutorFailure::Unavailable,
                ),
            ))
        }
    }

    /// Observes ordered public projection changes without transferring
    /// scheduling or settlement policy to an incoming adapter.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<WalletDustRegistrationSettlementProjection> {
        self.projections.subscribe()
    }
}

/// Adds automatic DUST convergence to both explicit and lifecycle-selected
/// realm reconciliation. A DUST failure remains visible in its own projection
/// and never hides a successful wallet-realm refresh.
pub struct AutomaticDustRealmReconciler {
    sync: Arc<dyn SyncSelectedWalletRealmUseCase>,
    reconcile: Arc<dyn ReconcileSelectedWalletRealmUseCase>,
    get: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
    dust: Arc<WalletDustSettlementCapability>,
    continuation_running: Arc<AtomicBool>,
}

struct DustSettlementContinuationGuard(Arc<AtomicBool>);

impl Drop for DustSettlementContinuationGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl AutomaticDustRealmReconciler {
    #[must_use]
    pub fn new(
        sync: Arc<dyn SyncSelectedWalletRealmUseCase>,
        reconcile: Arc<dyn ReconcileSelectedWalletRealmUseCase>,
        get: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
        dust: Arc<WalletDustSettlementCapability>,
    ) -> Self {
        Self {
            sync,
            reconcile,
            get,
            dust,
            continuation_running: Arc::new(AtomicBool::new(false)),
        }
    }

    fn continue_pending_settlement(
        &self,
        profile_id: String,
        projection: &WalletDustRegistrationSettlementProjection,
    ) {
        let authority = self.dust.authority;
        if !settlement_needs_continuation(projection, authority)
            || tokio::runtime::Handle::try_current().is_err()
            || self
                .continuation_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let Some(identity) = projection.identity.clone() else {
            self.continuation_running.store(false, Ordering::Release);
            return;
        };
        let dust = Arc::clone(&self.dust);
        let running = Arc::clone(&self.continuation_running);
        tokio::spawn(async move {
            let _guard = DustSettlementContinuationGuard(running);
            for _ in 0..MAX_SETTLEMENT_CONTINUATION_ATTEMPTS {
                tokio::time::sleep(SETTLEMENT_CONTINUATION_INTERVAL).await;
                let Ok(current) = dust.projection() else {
                    return;
                };
                if current.identity.as_ref() != Some(&identity)
                    || !settlement_needs_continuation(&current, authority)
                {
                    return;
                }
                match dust
                    .refresh_selected(profile_id.clone(), Some(&identity))
                    .await
                {
                    Ok(refreshed) if !settlement_needs_continuation(&refreshed, authority) => {
                        return;
                    }
                    Err(WalletDustSettlementError::StaleRealm) => return,
                    Ok(_) | Err(_) => {}
                }
            }
        });
    }
}

fn settlement_needs_continuation(
    projection: &WalletDustRegistrationSettlementProjection,
    authority: DustSettlementAuthority,
) -> bool {
    use oxid_wallet_application::{
        WalletDustRegistrationPreparationBlocker as Blocker,
        WalletDustRegistrationSettlementState as State,
    };

    match projection.state {
        State::Confirming | State::Reconciling => true,
        State::ActionRequired => {
            authority == DustSettlementAuthority::AutomaticDevelopment
                && projection
                    .identity
                    .as_ref()
                    .is_some_and(|identity| identity.realm.as_str() == "undeployed")
                && projection.preparation_blocker() == Some(Blocker::InputsSettling)
        }
        _ => false,
    }
}

impl SyncSelectedWalletRealmUseCase for AutomaticDustRealmReconciler {
    fn execute(
        &self,
        command: SelectedWalletRealmSyncCommand,
    ) -> SelectedWalletRealmProjectionFuture<'_> {
        Box::pin(async move {
            let profile_id = command.profile_id.clone();
            let projection = self.sync.execute(command).await?;
            if let Ok(settlement) = self.dust.refresh(profile_id.clone()).await {
                self.continue_pending_settlement(profile_id.clone(), &settlement);
            }
            Ok(self
                .get
                .execute(SelectedWalletRealmSyncCommand { profile_id })
                .unwrap_or(projection))
        })
    }
}

impl ReconcileSelectedWalletRealmUseCase for AutomaticDustRealmReconciler {
    fn execute(
        &self,
        command: SelectedWalletRealmSyncCommand,
        trigger: WalletRealmReconciliationTrigger,
    ) -> SelectedWalletRealmReconciliationFuture<'_> {
        Box::pin(async move {
            let profile_id = command.profile_id.clone();
            let mut reconciliation = self.reconcile.execute(command, trigger).await?;
            if let Ok(settlement) = self.dust.refresh(profile_id.clone()).await {
                self.continue_pending_settlement(profile_id.clone(), &settlement);
            }
            if let Ok(projection) = self
                .get
                .execute(SelectedWalletRealmSyncCommand { profile_id })
            {
                reconciliation.projection = projection;
            }
            Ok(reconciliation)
        })
    }
}

/// Bounded composition failures; adapter payloads and custody material never
/// cross the incoming boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletDustSettlementError {
    SelectedRealmUnavailable,
    StaleRealm,
    RetainedStateUnavailable,
    RetryNotAdmitted,
    StaleReview,
    Driver(WalletDustRegistrationDriverError),
}

impl std::fmt::Display for WalletDustSettlementError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::SelectedRealmUnavailable => "selected wallet realm is unavailable",
            Self::StaleRealm => "selected wallet realm changed during DUST registration",
            Self::RetainedStateUnavailable => "retained DUST registration state is unavailable",
            Self::RetryNotAdmitted => "DUST registration retry is not currently admitted",
            Self::StaleReview => "This DUST registration changed. Review the current details.",
            Self::Driver(error) => return error.fmt(formatter),
        })
    }
}

impl std::error::Error for WalletDustSettlementError {}

#[derive(Default)]
struct RetainedSettlement {
    bound: Option<SelectedWalletRealmProjection>,
    preview: Option<WalletDustRegistrationPreviewView>,
    confirmation: Option<(
        SensitiveOperationConfirmation,
        Option<WalletDustReviewBinding>,
    )>,
    finality_observed: bool,
    submission_uncertain: bool,
    operation_revision: u64,
    chain_observation_revision: u64,
}

enum RecoveredSubmission {
    Observed(ChainTransactionId),
    PreBroadcastCancelled,
}

fn matches_review_identity(
    bound: &SelectedWalletRealmProjection,
    identity: &WalletDustRegistrationSettlementIdentity,
) -> bool {
    bound.identity.profile == identity.profile
        && bound.identity.realm == identity.realm
        && bound.generation == identity.generation
}

struct ComposedDustRegistrationExecutor {
    selected_realm: Arc<dyn GetSelectedWalletRealmSyncUseCase>,
    sync_selected_realm: Arc<dyn SyncSelectedWalletRealmUseCase>,
    dust_status: Arc<dyn GetWalletDustSyncStatusUseCase>,
    prepare: Arc<dyn PrepareWalletDustRegistrationUseCase>,
    authorize: DustRegistrationAuthorization,
    submit: DustRegistrationSubmission,
    status: Arc<dyn GetWalletDustRegistrationStatusUseCase>,
    reconcile: Arc<dyn ReconcileWalletDustRegistrationSubmissionUseCase>,
    retained: Mutex<RetainedSettlement>,
    store: Arc<dyn WalletDustRegistrationRecoveryStore>,
    persistence: RecoveryPersistence,
    operation_deadline: Duration,
}

impl ComposedDustRegistrationExecutor {
    fn bind(
        &self,
        selected: SelectedWalletRealmProjection,
    ) -> Result<(), WalletDustSettlementError> {
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        let changed = retained.bound.as_ref().is_none_or(|bound| {
            bound.identity != selected.identity || bound.generation != selected.generation
        });
        if changed {
            retained.preview = None;
            retained.confirmation = None;
            retained.finality_observed = false;
            retained.submission_uncertain = false;
            retained.chain_observation_revision = 0;
        }
        retained.operation_revision = retained.operation_revision.max(selected.revision);
        retained.bound = Some(selected);
        Ok(())
    }

    fn has_live_submission(&self, projection: &WalletDustRegistrationSettlementProjection) -> bool {
        if projection.state
            != oxid_wallet_application::WalletDustRegistrationSettlementState::Submitting
        {
            return false;
        }
        let (Some(identity), Some(registration)) = (
            projection.identity.as_ref(),
            projection.registration.as_ref(),
        ) else {
            return false;
        };
        self.has_live_submission_preview(identity, &registration.draft_id)
    }

    fn has_live_submission_preview(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
        draft_id: &WalletTransactionDraftId,
    ) -> bool {
        // A restored draft can reconcile the journal without a signing preview.
        // Only a matching live authorization can reserve the broadcast barrier.
        self.retained.lock().is_ok_and(|retained| {
            retained
                .bound
                .as_ref()
                .is_some_and(|bound| settlement_identity(bound) == *identity)
                && retained.preview.as_ref().is_some_and(|preview| {
                    preview.submission_ready && preview.draft_id == draft_id.as_str()
                })
        })
    }

    fn bound_revision(&self) -> Result<u64, WalletDustSettlementError> {
        self.retained
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?
            .bound
            .as_ref()
            .map(|bound| bound.revision)
            .ok_or(WalletDustSettlementError::RetainedStateUnavailable)
    }

    fn stage_confirmation(
        &self,
        confirmation: SensitiveOperationConfirmation,
        binding: Option<WalletDustReviewBinding>,
    ) -> Result<(), WalletDustSettlementError> {
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        if let Some(binding) = &binding
            && (!retained
                .bound
                .as_ref()
                .is_some_and(|bound| matches_review_identity(bound, &binding.identity))
                || retained.preview.as_ref() != Some(&binding.preview))
        {
            return Err(WalletDustSettlementError::StaleReview);
        }
        retained.confirmation = Some((confirmation, binding));
        Ok(())
    }

    fn clear_confirmation(&self) {
        if let Ok(mut retained) = self.retained.lock() {
            retained.confirmation = None;
        }
    }

    fn authorization_review(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<WalletDustAuthorizationReview, WalletDustSettlementError> {
        let retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustSettlementError::RetainedStateUnavailable)?;
        if !retained
            .bound
            .as_ref()
            .is_some_and(|bound| matches_review_identity(bound, &identity))
        {
            return Err(WalletDustSettlementError::StaleReview);
        }
        let preview = retained
            .preview
            .clone()
            .ok_or(WalletDustSettlementError::RetainedStateUnavailable)?;
        if preview.draft_id != draft_id.as_str() {
            return Err(WalletDustSettlementError::StaleReview);
        }
        Ok(WalletDustAuthorizationReview {
            network_id: preview.network_id.clone(),
            registered_night: preview.registered_night.clone(),
            input_count: preview.input_count,
            maximum_fee_allowance: preview.maximum_fee_allowance.clone(),
            binding: WalletDustReviewBinding { identity, preview },
        })
    }

    fn validate_bound(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<SelectedWalletRealmProjection, WalletDustRegistrationExecutorFailure> {
        let (bound, current) = self.selected_in_scope(identity)?;
        if current.revision != bound.revision {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        Ok(bound)
    }

    fn selected_in_scope(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<
        (SelectedWalletRealmProjection, SelectedWalletRealmProjection),
        WalletDustRegistrationExecutorFailure,
    > {
        let bound = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .bound
            .clone()
            .ok_or(WalletDustRegistrationExecutorFailure::Unavailable)?;
        if settlement_identity(&bound) != *identity {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let current = self
            .selected_realm
            .execute(SelectedWalletRealmSyncCommand {
                profile_id: identity.profile.as_str().to_owned(),
            })
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        if settlement_identity(&current) != *identity {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        Ok((bound, current))
    }

    fn next_revision(&self) -> Result<u64, WalletDustRegistrationExecutorFailure> {
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        retained.operation_revision = retained.operation_revision.saturating_add(1);
        Ok(retained.operation_revision)
    }

    fn next_chain_observation_revision(
        &self,
    ) -> Result<u64, WalletDustRegistrationExecutorFailure> {
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        retained.operation_revision = retained.operation_revision.saturating_add(1);
        retained.chain_observation_revision = retained.operation_revision;
        Ok(retained.chain_observation_revision)
    }

    fn current_chain_observation_revision(
        &self,
    ) -> Result<u64, WalletDustRegistrationExecutorFailure> {
        self.retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)
            .and_then(|retained| {
                (retained.chain_observation_revision > 0)
                    .then_some(retained.chain_observation_revision)
                    .ok_or(WalletDustRegistrationExecutorFailure::Degraded)
            })
    }

    fn recovery_record(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
    ) -> Result<Option<WalletDustRegistrationRecoveryRecord>, WalletDustRegistrationExecutorFailure>
    {
        let record = self
            .store
            .load()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        if record.as_ref().is_some_and(|record| {
            record.profile_id != identity.profile.as_str()
                || record.realm_id != identity.realm.as_str()
                || record.generation != identity.generation
        }) {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        Ok(record)
    }

    async fn execute_prepare(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        self.validate_bound(&identity)?;
        let preview = match self
            .prepare
            .execute(PrepareWalletDustRegistrationCommand {
                profile_id: identity.profile.as_str().to_owned(),
            })
            .await
        {
            Ok(preview) => preview,
            Err(oxid_wallet_application::WalletDustRegistrationError::Operation(
                oxid_wallet_application::WalletDustRegistrationPortError::RegistrationAlreadyCurrent,
            )) => {
                return Ok(WalletDustRegistrationOperationCompletion::already_current(
                    identity,
                    self.next_revision()?,
                ));
            }
            Err(oxid_wallet_application::WalletDustRegistrationError::Operation(
                oxid_wallet_application::WalletDustRegistrationPortError::AccountNotDerived
                | oxid_wallet_application::WalletDustRegistrationPortError::AccountNotSynchronized
                | oxid_wallet_application::WalletDustRegistrationPortError::NoEligibleNight
                | oxid_wallet_application::WalletDustRegistrationPortError::InsufficientRegistrationAllowance,
            )) => {
                return Err(WalletDustRegistrationExecutorFailure::PreparationBlocked(
                    oxid_wallet_application::WalletDustRegistrationPreparationBlocker::InputsSettling,
                ));
            }
            Err(oxid_wallet_application::WalletDustRegistrationError::Operation(
                oxid_wallet_application::WalletDustRegistrationPortError::InsufficientNightForRegistration,
            )) => {
                return Err(WalletDustRegistrationExecutorFailure::PreparationBlocked(
                    oxid_wallet_application::WalletDustRegistrationPreparationBlocker::InsufficientNight,
                ));
            }
            Err(error) => return Err(map_registration_failure(error)),
        };
        if preview.network_id != identity.realm.as_str() {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let draft_id = WalletTransactionDraftId::parse(preview.draft_id.clone())
            .map_err(|_| WalletDustRegistrationExecutorFailure::Degraded)?;
        self.retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .preview = Some(preview);
        Ok(WalletDustRegistrationOperationCompletion::prepared(
            identity,
            draft_id,
            self.next_revision()?,
        ))
    }

    async fn execute_authorize(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        draft_id: WalletTransactionDraftId,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        #[cfg(all(target_os = "android", debug_assertions))]
        eprintln!("oxid_dust_registration authorization_started");
        self.selected_in_scope(&identity)?;
        let (preview, confirmation) = {
            let mut retained = self
                .retained
                .lock()
                .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
            let preview = retained
                .preview
                .clone()
                .ok_or(WalletDustRegistrationExecutorFailure::Degraded)?;
            let confirmation = retained.confirmation.take();
            (preview, confirmation)
        };
        if preview.draft_id != draft_id.as_str() {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let authorized = match &self.authorize {
            DustRegistrationAuthorization::Explicit(authorize) => {
                let (confirmation, binding) =
                    confirmation.ok_or(WalletDustRegistrationExecutorFailure::Unavailable)?;
                if binding.is_some_and(|binding| {
                    binding.identity != identity || binding.preview != preview
                }) {
                    return Err(WalletDustRegistrationExecutorFailure::Degraded);
                }
                if !confirmation.confirmed {
                    return Ok(
                        WalletDustRegistrationOperationCompletion::authorization_rejected(
                            identity, draft_id,
                        ),
                    );
                }
                authorize
                    .execute(AuthorizeWalletDustRegistrationCommand {
                        profile_id: identity.profile.as_str().to_owned(),
                        draft_id: preview.draft_id.clone(),
                        authorization_challenge: preview.authorization_challenge,
                        confirmation,
                    })
                    .await
            }
            DustRegistrationAuthorization::AutomaticDevelopment(authorize) => {
                if identity.realm.as_str() != "undeployed" || preview.network_id != "undeployed" {
                    return Err(WalletDustRegistrationExecutorFailure::Unavailable);
                }
                authorize
                    .execute(AuthorizeDevelopmentWalletDustRegistrationCommand {
                        profile_id: identity.profile.as_str().to_owned(),
                        draft_id: preview.draft_id.clone(),
                        authorization_challenge: preview.authorization_challenge,
                    })
                    .await
            }
        };
        #[cfg(all(target_os = "android", debug_assertions))]
        log_dust_registration_result("authorization", &authorized);
        let authorized = authorized.map_err(map_registration_failure)?;
        if authorized.draft_id != draft_id.as_str() || !authorized.submission_ready {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        self.retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .preview = Some(authorized);
        Ok(WalletDustRegistrationOperationCompletion::authorized(
            identity, draft_id,
        ))
    }

    async fn execute_submit(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        draft_id: WalletTransactionDraftId,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        // Sync observations may advance during native authorization. Keep
        // the authority generation fixed; the native adapter rechecks the
        // exact signed inputs after its separate submission approval.
        self.selected_in_scope(&identity)?;
        // A restored approval has no in-memory signing intent. Its exact
        // journal can be read without reserving a new broadcast checkpoint.
        if self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .preview
            .is_none()
        {
            return match self.recover_submission(&identity, &draft_id).await? {
                RecoveredSubmission::Observed(transaction_id) => {
                    Ok(WalletDustRegistrationOperationCompletion::submitted(
                        identity,
                        draft_id,
                        transaction_id,
                    ))
                }
                RecoveredSubmission::PreBroadcastCancelled => {
                    self.complete_prebroadcast_cancellation(identity, draft_id)
                }
            };
        }
        #[cfg(all(target_os = "android", debug_assertions))]
        eprintln!("oxid_dust_registration waiting_for_durable_approval");
        let Some(submission_generation) = self.persistence.await_submission().await else {
            return Err(WalletDustRegistrationExecutorFailure::Unavailable);
        };
        let _persistence_guard = SubmissionPersistenceGuard {
            generation: submission_generation,
            persistence: self.persistence.clone(),
        };
        let preview = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .preview
            .clone()
            .ok_or(WalletDustRegistrationExecutorFailure::Degraded)?;
        if preview.draft_id != draft_id.as_str() || !preview.submission_ready {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        if self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .submission_uncertain
        {
            match self.recover_submission(&identity, &draft_id).await? {
                RecoveredSubmission::Observed(transaction_id) => {
                    return Ok(WalletDustRegistrationOperationCompletion::submitted(
                        identity,
                        draft_id,
                        transaction_id,
                    ));
                }
                RecoveredSubmission::PreBroadcastCancelled => {
                    return self.complete_prebroadcast_cancellation(identity, draft_id);
                }
            }
        }
        // Fail closed unless the authorized draft was durably recorded before broadcast.
        let durable_submission = self.recovery_record(&identity).map(|record| {
            record.is_some_and(|record| {
                record.state
                    == oxid_wallet_application::WalletDustRegistrationSettlementState::Submitting
                    && record
                        .registration
                        .as_ref()
                        .is_some_and(|registration| registration.draft_id == draft_id.as_str())
            })
        });
        if !durable_submission? {
            return Err(WalletDustRegistrationExecutorFailure::Unavailable);
        }
        // A failed or cancelled submit future can have broadcast before returning.
        self.retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
            .submission_uncertain = true;
        #[cfg(all(target_os = "android", debug_assertions))]
        eprintln!("oxid_dust_registration native_submission_started");
        let submitted = match &self.submit {
            DustRegistrationSubmission::Explicit(submit) => {
                submit
                    .execute(SubmitWalletDustRegistrationCommand {
                        profile_id: identity.profile.as_str().to_owned(),
                        draft_id: draft_id.as_str().to_owned(),
                        confirmation: continuation_confirmation(&preview),
                    })
                    .await
            }
            DustRegistrationSubmission::AutomaticDevelopment(submit) => {
                if identity.realm.as_str() != "undeployed" || preview.network_id != "undeployed" {
                    return Err(WalletDustRegistrationExecutorFailure::Unavailable);
                }
                submit
                    .execute(SubmitDevelopmentWalletDustRegistrationCommand {
                        profile_id: identity.profile.as_str().to_owned(),
                        draft_id: draft_id.as_str().to_owned(),
                    })
                    .await
            }
        };
        #[cfg(all(target_os = "android", debug_assertions))]
        log_dust_registration_result("native_submission", &submitted);
        let submitted = match submitted {
            Ok(submitted) => submitted,
            Err(oxid_wallet_application::WalletDustRegistrationError::Operation(
                oxid_wallet_application::WalletDustRegistrationPortError::SubmissionOutcomeUnknown
                | oxid_wallet_application::WalletDustRegistrationPortError::SubmissionInProgress
                | oxid_wallet_application::WalletDustRegistrationPortError::SubmissionNotInProgress,
            )) => {
                let transaction_id = match self.recover_submission(&identity, &draft_id).await? {
                    RecoveredSubmission::Observed(transaction_id) => transaction_id,
                    RecoveredSubmission::PreBroadcastCancelled => {
                        return self.complete_prebroadcast_cancellation(identity, draft_id);
                    }
                };
                self.retained
                    .lock()
                    .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
                    .finality_observed = false;
                return Ok(WalletDustRegistrationOperationCompletion::submitted(
                    identity,
                    draft_id,
                    transaction_id,
                ));
            }
            Err(error) => {
                use oxid_wallet_application::WalletDustRegistrationPortError as PortError;
                let outcome_is_uncertain = matches!(
                    &error,
                    oxid_wallet_application::WalletDustRegistrationError::Operation(
                        PortError::SubmissionOutcomeUnknown
                            | PortError::SubmissionInProgress
                            | PortError::Timeout
                    )
                );
                if !outcome_is_uncertain {
                    self.retained
                        .lock()
                        .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
                        .submission_uncertain = false;
                }
                return Err(map_registration_failure(error));
            }
        };
        if submitted.registration.draft_id != draft_id.as_str() {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let transaction_id = ChainTransactionId::parse(submitted.transaction_id)
            .map_err(|_| WalletDustRegistrationExecutorFailure::Degraded)?;
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        retained.preview = Some(submitted.registration);
        retained.submission_uncertain = false;
        retained.finality_observed = false;
        Ok(WalletDustRegistrationOperationCompletion::submitted(
            identity,
            draft_id,
            transaction_id,
        ))
    }

    fn complete_prebroadcast_cancellation(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        draft_id: WalletTransactionDraftId,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        let mut retained = self
            .retained
            .lock()
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        if retained
            .bound
            .as_ref()
            .is_none_or(|bound| settlement_identity(bound) != identity)
            || retained
                .preview
                .as_ref()
                .is_some_and(|preview| preview.draft_id != draft_id.as_str())
        {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        retained.preview = None;
        retained.confirmation = None;
        retained.submission_uncertain = false;
        Ok(
            WalletDustRegistrationOperationCompletion::submission_cancelled_before_broadcast(
                identity, draft_id,
            ),
        )
    }

    async fn recover_submission(
        &self,
        identity: &WalletDustRegistrationSettlementIdentity,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<RecoveredSubmission, WalletDustRegistrationExecutorFailure> {
        let command = GetWalletDustRegistrationStatusCommand {
            profile_id: identity.profile.as_str().to_owned(),
            draft_id: draft_id.as_str().to_owned(),
        };
        let status = match self.status.execute(command.clone()).await {
            Ok(status) => status,
            Err(_) => self
                .reconcile
                .execute(ReconcileWalletDustRegistrationSubmissionCommand {
                    profile_id: command.profile_id,
                    draft_id: command.draft_id,
                })
                .await
                .map_err(map_registration_failure)?,
        };
        if status.draft_id != draft_id.as_str() {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        if status.state == "cancelled" && status.transaction_id.is_none() {
            return Ok(RecoveredSubmission::PreBroadcastCancelled);
        }
        let transaction_id = status
            .transaction_id
            .ok_or(WalletDustRegistrationExecutorFailure::Degraded)?;
        ChainTransactionId::parse(transaction_id)
            .map(RecoveredSubmission::Observed)
            .map_err(|_| WalletDustRegistrationExecutorFailure::Degraded)
    }

    async fn execute_observe(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        transaction_id: ChainTransactionId,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        self.selected_in_scope(&identity)?;
        let (draft_id, finality_observed) = {
            let retained = self
                .retained
                .lock()
                .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
            (
                retained
                    .preview
                    .as_ref()
                    .map(|preview| preview.draft_id.clone()),
                retained.finality_observed,
            )
        };
        let draft_id = draft_id
            .or_else(|| {
                self.recovery_record(&identity)
                    .ok()
                    .flatten()
                    .and_then(|record| {
                        record
                            .registration
                            .map(|registration| registration.draft_id)
                    })
            })
            .ok_or(WalletDustRegistrationExecutorFailure::Degraded)?;
        let status = self
            .status
            .execute(GetWalletDustRegistrationStatusCommand {
                profile_id: identity.profile.as_str().to_owned(),
                draft_id: draft_id.clone(),
            })
            .await;
        let status = match status {
            Ok(status)
                if status.draft_id == draft_id
                    && status.transaction_id.as_deref() == Some(transaction_id.as_str())
                    && status.state == "included"
                    && !finality_observed =>
            {
                let revision = self.next_chain_observation_revision()?;
                self.retained
                    .lock()
                    .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?
                    .finality_observed = true;
                return Ok(
                    WalletDustRegistrationOperationCompletion::finality_observed(
                        identity,
                        transaction_id,
                        revision,
                    ),
                );
            }
            Ok(status) if status.state == "included" => status,
            _ => self
                .reconcile
                .execute(ReconcileWalletDustRegistrationSubmissionCommand {
                    profile_id: identity.profile.as_str().to_owned(),
                    draft_id: draft_id.clone(),
                })
                .await
                .map_err(map_registration_failure)?,
        };
        if status.draft_id != draft_id
            || status.transaction_id.as_deref() != Some(transaction_id.as_str())
        {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let reconciliation = match status.state.as_str() {
            "included" => WalletDustRegistrationSettlementReconciliation::Included,
            "rejected" | "expired" | "cancelled" => {
                WalletDustRegistrationSettlementReconciliation::Dropped
            }
            _ => WalletDustRegistrationSettlementReconciliation::Pending,
        };
        let revision = self.next_chain_observation_revision()?;
        Ok(WalletDustRegistrationOperationCompletion::reconciled(
            identity,
            transaction_id,
            revision,
            reconciliation,
        ))
    }

    async fn execute_refresh(
        &self,
        identity: WalletDustRegistrationSettlementIdentity,
        transaction_id: ChainTransactionId,
    ) -> Result<WalletDustRegistrationOperationCompletion, WalletDustRegistrationExecutorFailure>
    {
        let (_, previous) = self.selected_in_scope(&identity)?;
        let after_observation_revision = self.current_chain_observation_revision()?;
        let current_dust = self.dust_status.execute(WalletDustSyncCommand {
            profile_id: identity.profile.as_str().to_owned(),
        });
        if current_dust.as_ref().is_ok_and(dust_sync_is_ready) {
            return Ok(WalletDustRegistrationOperationCompletion::dust_refreshed(
                identity,
                transaction_id,
                self.next_revision()?,
                after_observation_revision,
                true,
            ));
        }
        let refreshed = self
            .sync_selected_realm
            .execute(SelectedWalletRealmSyncCommand {
                profile_id: identity.profile.as_str().to_owned(),
            })
            .await
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        if refreshed.identity != previous.identity || refreshed.generation != previous.generation {
            return Err(WalletDustRegistrationExecutorFailure::Degraded);
        }
        let ready = self
            .dust_status
            .execute(WalletDustSyncCommand {
                profile_id: identity.profile.as_str().to_owned(),
            })
            .as_ref()
            .is_ok_and(dust_sync_is_ready);
        self.bind(refreshed)
            .map_err(|_| WalletDustRegistrationExecutorFailure::Unavailable)?;
        Ok(WalletDustRegistrationOperationCompletion::dust_refreshed(
            identity,
            transaction_id,
            self.next_revision()?,
            after_observation_revision,
            ready,
        ))
    }
}

#[cfg(test)]
fn dust_registration_is_ready(selected: &SelectedWalletRealmProjection) -> bool {
    matches!(
        &selected.view.dust,
        WalletRealmFamilyView::Ready(dust) if dust_sync_is_ready(dust)
    )
}

fn dust_sync_is_ready(dust: &WalletDustSyncView) -> bool {
    dust.state == "synced"
        && dust.failure.is_none()
        && dust
            .balance_atomic_units
            .as_deref()
            .and_then(|balance| balance.parse::<u128>().ok())
            .is_some_and(|balance| balance > 0)
}

impl ExecuteWalletDustRegistrationOperation for ComposedDustRegistrationExecutor {
    fn execute(
        &self,
        operation: WalletDustRegistrationRuntimeOperation,
    ) -> WalletDustRegistrationOperationFuture<'_> {
        Box::pin(async move {
            let deadline = match &operation {
                WalletDustRegistrationRuntimeOperation::RequestProtectedAuthorization(_) => self
                    .operation_deadline
                    .max(PROTECTED_AUTHORIZATION_DEADLINE),
                WalletDustRegistrationRuntimeOperation::Submit(
                    WalletDustRegistrationEffect::Submit { identity, draft_id },
                ) if self.has_live_submission_preview(identity, draft_id) => {
                    self.operation_deadline.max(LIVE_SUBMISSION_DEADLINE)
                }
                _ => self.operation_deadline,
            };
            let future = async {
                match operation {
                    WalletDustRegistrationRuntimeOperation::Prepare(
                        WalletDustRegistrationEffect::Prepare { identity },
                    ) => self.execute_prepare(identity).await,
                    WalletDustRegistrationRuntimeOperation::RequestProtectedAuthorization(
                        WalletDustRegistrationEffect::RequestProtectedAuthorization {
                            identity,
                            draft_id,
                        },
                    ) => self.execute_authorize(identity, draft_id).await,
                    WalletDustRegistrationRuntimeOperation::Submit(
                        WalletDustRegistrationEffect::Submit { identity, draft_id },
                    ) => self.execute_submit(identity, draft_id).await,
                    WalletDustRegistrationRuntimeOperation::ObserveTransaction(
                        WalletDustRegistrationEffect::ObserveTransaction {
                            identity,
                            transaction_id,
                        },
                    ) => self.execute_observe(identity, transaction_id).await,
                    WalletDustRegistrationRuntimeOperation::RefreshDust(
                        WalletDustRegistrationEffect::RefreshDust {
                            identity,
                            transaction_id,
                        },
                    ) => self.execute_refresh(identity, transaction_id).await,
                    _ => Err(WalletDustRegistrationExecutorFailure::Degraded),
                }
            };
            // On a Tokio host every admitted operation has a wall-clock deadline.
            // Pure executor tests without a reactor use scripted timeout failures.
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::time::timeout(deadline, future)
                    .await
                    .unwrap_or(Err(WalletDustRegistrationExecutorFailure::TimedOut))
            } else {
                future.await
            }
        })
    }
}

fn selected_realm_is_eligible(selected: &SelectedWalletRealmProjection) -> bool {
    matches!(&selected.view.account, WalletRealmFamilyView::Ready(account) if
    account.network_id == selected.identity.realm.as_str()
        && account.source == WalletAccountSource::Live
        && account.sync.state == WalletSyncState::Synced
        && account.balances.iter().any(|balance| {
            balance.asset_id == "midnight:night"
                && balance.atomic_units.parse::<u128>().is_ok_and(|value| value > 0)
        }))
}

fn settlement_identity(
    selected: &SelectedWalletRealmProjection,
) -> WalletDustRegistrationSettlementIdentity {
    WalletDustRegistrationSettlementIdentity {
        profile: selected.identity.profile.clone(),
        realm: selected.identity.realm.clone(),
        generation: selected.generation,
    }
}

fn is_recoverable_state(
    state: oxid_wallet_application::WalletDustRegistrationSettlementState,
) -> bool {
    matches!(
        state,
        oxid_wallet_application::WalletDustRegistrationSettlementState::Offline
            | oxid_wallet_application::WalletDustRegistrationSettlementState::TimedOut
            | oxid_wallet_application::WalletDustRegistrationSettlementState::Degraded
            | oxid_wallet_application::WalletDustRegistrationSettlementState::Suspended
    )
}

fn continuation_confirmation(
    preview: &WalletDustRegistrationPreviewView,
) -> SensitiveOperationConfirmation {
    SensitiveOperationConfirmation {
        title: "Complete DUST registration".to_owned(),
        summary: format!(
            "Submit the authorized DUST registration {} on {}.",
            preview.draft_id, preview.network_id
        ),
        confirmed: true,
    }
}

#[cfg(all(target_os = "android", debug_assertions))]
fn log_dust_registration_result<T>(
    phase: &'static str,
    result: &Result<T, oxid_wallet_application::WalletDustRegistrationError>,
) {
    use oxid_wallet_application::WalletDustRegistrationError::{Approval, Operation};

    match result {
        Ok(_) => eprintln!("oxid_dust_registration {phase}_returned"),
        Err(Operation(error)) => eprintln!("oxid_dust_registration {phase}_failed {error:?}"),
        Err(Approval(error)) => eprintln!("oxid_dust_registration {phase}_failed {error}"),
        Err(_) => eprintln!("oxid_dust_registration {phase}_admission_failed"),
    }
}

fn map_registration_failure(
    error: oxid_wallet_application::WalletDustRegistrationError,
) -> WalletDustRegistrationExecutorFailure {
    use oxid_wallet_application::WalletDustRegistrationPortError as PortError;
    match error {
        oxid_wallet_application::WalletDustRegistrationError::Operation(PortError::Timeout) => {
            WalletDustRegistrationExecutorFailure::TimedOut
        }
        oxid_wallet_application::WalletDustRegistrationError::Operation(
            PortError::SubmissionOutcomeUnknown,
        ) => WalletDustRegistrationExecutorFailure::Degraded,
        oxid_wallet_application::WalletDustRegistrationError::Operation(PortError::Unavailable) => {
            WalletDustRegistrationExecutorFailure::Unavailable
        }
        oxid_wallet_application::WalletDustRegistrationError::Operation(
            PortError::ProtectionNotInitialized,
        ) => WalletDustRegistrationExecutorFailure::ProtectionNotInitialized,
        oxid_wallet_application::WalletDustRegistrationError::Operation(
            PortError::ProtectionLocked,
        ) => WalletDustRegistrationExecutorFailure::ProtectionLocked,
        _ => WalletDustRegistrationExecutorFailure::Degraded,
    }
}

#[cfg(test)]
#[path = "dust_settlement_tests.rs"]
mod tests;
