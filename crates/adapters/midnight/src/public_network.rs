// SPDX-License-Identifier: Apache-2.0

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use oxid_adapter_platform_system::connect_json_rpc_websocket_with_headers;
use oxid_platform_ports::{ApiVersion, NetworkCheck as Check, NetworkCompatibility};
use oxid_wallet_application::WalletTransactionPortError;
use subxt::{
    OnlineClient, SubstrateConfig,
    backend::{legacy::LegacyRpcMethods, rpc::RpcClient},
    dynamic,
    ext::subxt_rpcs::rpc_params,
};
use tokio::time::timeout;

use super::{
    MidnightStandaloneConfig,
    indexer::verify_graphql_transport,
    preprod_transport::{MidnightPreprodCredential, MidnightTransportRoute},
    submission::fetch_identified_chain_tip,
};

const REQUEST_BUDGET: Duration = Duration::from_secs(12);
const MAX_INDEXER_LAG_BLOCKS: u64 = 4;
const MAX_EVIDENCE_AGE: Duration = Duration::from_secs(120);
pub const LEDGER_WIRE_VERSION: ApiVersion = ApiVersion::new(1, 0, 2);
pub const PROOF_SERVER_VERSION: ApiVersion = ApiVersion::new(9, 0, 2);

#[derive(Clone, Copy, Debug)]
pub(crate) enum PublicService {
    Node,
    IndexerHttp,
    IndexerStream,
}

/// One gate shared by all clones of a signed deployment. It starts closed
/// and never derives authority from a UI flag or from a version string alone.
#[derive(Clone, Default)]
pub struct PublicNetworkAccess(Arc<Mutex<Admission>>);

#[derive(Default)]
struct Admission {
    checked_at: Option<Instant>,
    report: NetworkCompatibility,
    credential: Option<Arc<MidnightPreprodCredential>>,
}

impl std::fmt::Debug for PublicNetworkAccess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PublicNetworkAccess")
            .finish_non_exhaustive()
    }
}

impl PartialEq for PublicNetworkAccess {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PublicNetworkAccess {}

impl PublicNetworkAccess {
    #[must_use]
    pub fn report(&self) -> NetworkCompatibility {
        self.0.lock().map_or_else(
            |_| NetworkCompatibility::default(),
            |state| {
                let mut report = state.report;
                if !state.fresh() && report.checked_at_seconds.is_some() {
                    for check in [
                        &mut report.node,
                        &mut report.indexer_http,
                        &mut report.indexer_stream,
                        &mut report.transactions,
                        &mut report.prover,
                    ] {
                        if check.ready() {
                            *check = Check::Checking;
                        }
                    }
                }
                report
            },
        )
    }

    pub(crate) fn credential_for(
        &self,
        service: PublicService,
    ) -> Result<Option<Arc<MidnightPreprodCredential>>, ()> {
        let state = self.0.lock().map_err(|_| ())?;
        let check = match service {
            PublicService::Node => state.report.node,
            PublicService::IndexerHttp => state.report.indexer_http,
            PublicService::IndexerStream => state.report.indexer_stream,
        };
        if state.fresh() && check.ready() {
            Ok(state.credential.clone())
        } else {
            Err(())
        }
    }

    pub(crate) fn write_runtime(&self) -> Result<u32, WalletTransactionPortError> {
        let report = self.report();
        if !report.transactions.ready() {
            return Err(WalletTransactionPortError::Unavailable);
        }
        report
            .runtime_spec
            .ok_or(WalletTransactionPortError::Unavailable)
    }

    pub(crate) fn replay_allowed(&self) -> bool {
        let report = self.report();
        report.indexer_stream.ready() && report.ledger_api == Some(LEDGER_WIRE_VERSION)
    }

    fn publish(
        &self,
        mut report: NetworkCompatibility,
        credential: Option<Arc<MidnightPreprodCredential>>,
    ) -> NetworkCompatibility {
        report.checked_at_seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|t| t.as_secs());
        if let Ok(mut state) = self.0.lock() {
            *state = Admission {
                checked_at: Some(Instant::now()),
                report,
                credential,
            };
        }
        report
    }

    /// Called by the public Portal worker after the embedded deployment is
    /// verified. Probes carry no wallet material and do not submit anything.
    pub fn deployment_expired(&self) -> NetworkCompatibility {
        self.publish(
            NetworkCompatibility {
                node: Check::AccessRequired,
                indexer_http: Check::AccessRequired,
                indexer_stream: Check::AccessRequired,
                transactions: Check::AccessRequired,
                ..NetworkCompatibility::default()
            },
            None,
        )
    }

    pub async fn check(
        &self,
        config: &MidnightStandaloneConfig,
        genesis: &[u8; 32],
        credential: Option<MidnightPreprodCredential>,
    ) -> NetworkCompatibility {
        let preprod = config.indexer().network_id().as_str() == "preprod";
        if preprod && credential.is_none() {
            return self.publish(
                NetworkCompatibility {
                    node: Check::AccessRequired,
                    indexer_http: Check::AccessRequired,
                    indexer_stream: Check::AccessRequired,
                    transactions: Check::AccessRequired,
                    prover: Check::Checking,
                    ..NetworkCompatibility::default()
                },
                None,
            );
        }
        let credential = credential.map(Arc::new);
        let proving = config.proving();
        let (mut report, proof) = tokio::join!(
            observe_chain(config, genesis, credential.as_deref()),
            timeout(
                REQUEST_BUDGET,
                MidnightStandaloneConfig::observe_public_prover(&proving)
            ),
        );
        record_prover_observation(
            &mut report,
            &proving,
            &config.proving(),
            proof.ok().flatten(),
        );
        self.publish(report, credential)
    }
}

fn record_prover_observation(
    report: &mut NetworkCompatibility,
    checked: &crate::MidnightProvingMode,
    selected: &crate::MidnightProvingMode,
    version: Option<ApiVersion>,
) {
    use crate::MidnightProvingMode;

    report.proof_api = (checked == selected).then_some(version).flatten();
    report.prover = match (selected, report.proof_api) {
        (MidnightProvingMode::Local(_), _) => Check::OnDevice,
        (_, _) if checked != selected => Check::Checking,
        (_, Some(version)) if version == PROOF_SERVER_VERSION => Check::Ready,
        (_, Some(_)) => Check::Incompatible,
        (_, None) => Check::Unavailable,
    };
}

impl Admission {
    fn fresh(&self) -> bool {
        self.checked_at
            .is_some_and(|checked| checked.elapsed() < MAX_EVIDENCE_AGE)
    }
}

async fn observe_chain(
    config: &MidnightStandaloneConfig,
    expected_genesis: &[u8; 32],
    credential: Option<&MidnightPreprodCredential>,
) -> NetworkCompatibility {
    let mut report = NetworkCompatibility::default();
    let result = timeout(REQUEST_BUDGET, async {
        let headers = MidnightTransportRoute::new(config.node_websocket_url(), credential)
            .headers()
            .map_err(|_| Check::Unavailable)?;
        let rpc = RpcClient::new(
            connect_json_rpc_websocket_with_headers(config.node_websocket_url(), headers)
                .await
                .map_err(|_| Check::Unavailable)?,
        );
        let node = LegacyRpcMethods::<SubstrateConfig>::new(rpc.clone());
        let genesis = node
            .chain_get_block_hash(Some(0u64.into()))
            .await
            .ok()
            .flatten()
            .ok_or(Check::Unavailable)?;
        if genesis.0 != *expected_genesis {
            return Err(Check::WrongNetwork);
        }
        let finalized = node
            .chain_get_finalized_head()
            .await
            .map_err(|_| Check::Unavailable)?;
        let header = node
            .chain_get_header(Some(finalized))
            .await
            .ok()
            .flatten()
            .ok_or(Check::Unavailable)?;
        report.finalized_height = Some(u64::from(header.number));
        report.node = Check::Ready;

        let (runtime, ledger, tip) = tokio::join!(
            node.state_get_runtime_version(Some(finalized)),
            rpc.request::<String>("midnight_ledgerVersion", rpc_params![]),
            fetch_identified_chain_tip(MidnightTransportRoute::new(
                config.indexer_http_url(),
                credential
            )),
        );
        report.ledger_api = ledger.ok().and_then(|value| ApiVersion::parse(&value));
        if let Ok(runtime) = &runtime {
            report.runtime_spec = Some(runtime.spec_version);
            report.transaction_version = Some(runtime.transaction_version);
        }
        let Ok((height, indexed_hash, protocol)) = tip else {
            report.indexer_http = Check::Unavailable;
            report.transactions = Check::Unavailable;
            return Ok(());
        };
        report.indexed_height = Some(height);
        report.indexer_protocol = Some(protocol);
        let indexed_height = report.finalized_height.unwrap_or(0);
        if height > indexed_height {
            report.indexer_http = Check::IndexerBehind;
            report.transactions = Check::IndexerBehind;
            return Ok(());
        }
        let Ok(Some(indexed_at_node)) = node.chain_get_block_hash(Some(height.into())).await else {
            report.indexer_http = Check::Unavailable;
            report.transactions = Check::Unavailable;
            return Ok(());
        };
        if indexed_at_node.0 != indexed_hash {
            report.indexer_http = Check::Disagreement;
            report.transactions = Check::Disagreement;
            return Ok(());
        }
        let Ok(at_index) = node.state_get_runtime_version(Some(indexed_at_node)).await else {
            report.indexer_http = Check::Unavailable;
            report.transactions = Check::Unavailable;
            return Ok(());
        };
        if at_index.spec_version != protocol {
            report.indexer_http = Check::Disagreement;
            report.transactions = Check::Disagreement;
            return Ok(());
        }
        report.indexer_http = Check::Ready;
        report.indexer_stream = if verify_graphql_transport(MidnightTransportRoute::new(
            config.indexer().websocket_url(),
            credential,
        ))
        .await
        .is_ok()
        {
            Check::Ready
        } else {
            Check::Unavailable
        };
        let Ok(runtime) = runtime else {
            report.transactions = Check::Unavailable;
            return Ok(());
        };
        report.transactions = if protocol != runtime.spec_version
            || indexed_height - height > MAX_INDEXER_LAG_BLOCKS
        {
            Check::IndexerBehind
        } else if !report.indexer_stream.ready() || report.ledger_api.is_none() {
            Check::Unavailable
        } else if runtime.transaction_version != 4
            || runtime
                .other
                .get("specName")
                .and_then(serde_json::Value::as_str)
                != Some("midnight")
            || report.ledger_api != Some(LEDGER_WIRE_VERSION)
        {
            Check::Incompatible
        } else {
            match OnlineClient::<SubstrateConfig>::from_rpc_client(rpc).await {
                Ok(client) if client.runtime_version().spec_version != runtime.spec_version => {
                    Check::IndexerBehind
                }
                Ok(client) => {
                    let call = dynamic::tx(
                        "Midnight",
                        "send_mn_transaction",
                        vec![dynamic::Value::from_bytes([0])],
                    );
                    if client.tx().create_unsigned(&call).is_ok() {
                        Check::Ready
                    } else {
                        Check::Incompatible
                    }
                }
                Err(_) => Check::Unavailable,
            }
        };
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(check)) => {
            report.node = check;
            report.indexer_http = check;
            report.indexer_stream = check;
            report.transactions = check;
        }
        Err(_) => {
            for check in [
                &mut report.node,
                &mut report.indexer_http,
                &mut report.indexer_stream,
                &mut report.transactions,
            ] {
                if *check == Check::Checking {
                    *check = Check::Unavailable;
                }
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prover_failure_leaves_verified_reads_and_reconciliation_available() {
        let access = PublicNetworkAccess::default();
        assert!(access.credential_for(PublicService::Node).is_err());
        assert!(access.write_runtime().is_err());
        let report = NetworkCompatibility {
            node: Check::Ready,
            indexer_http: Check::Ready,
            indexer_stream: Check::Ready,
            transactions: Check::Ready,
            prover: Check::Unavailable,
            ledger_api: Some(LEDGER_WIRE_VERSION),
            runtime_spec: Some(2_001_300),
            ..NetworkCompatibility::default()
        };
        access.publish(report, None);
        assert!(access.credential_for(PublicService::Node).is_ok());
        assert!(access.credential_for(PublicService::IndexerStream).is_ok());
        assert!(access.replay_allowed());
        assert_eq!(access.write_runtime(), Ok(2_001_300));
        access.publish(
            NetworkCompatibility {
                transactions: Check::Unavailable,
                prover: Check::OnDevice,
                ..report
            },
            None,
        );
        assert!(access.write_runtime().is_err());
    }

    #[test]
    fn late_remote_check_cannot_replace_the_newly_selected_prover_status() {
        use crate::{MidnightLocalProvingConfig, MidnightProvingMode};

        let local = MidnightProvingMode::Local(
            MidnightLocalProvingConfig::new(std::env::temp_dir().join("proof-mode-test")).unwrap(),
        );
        let old_remote = MidnightProvingMode::Remote {
            proof_server_url: "https://old.invalid".to_owned(),
        };
        let new_remote = MidnightProvingMode::Remote {
            proof_server_url: "https://new.invalid".to_owned(),
        };
        let mut report = NetworkCompatibility {
            transactions: Check::Ready,
            runtime_spec: Some(2_001_300),
            ..NetworkCompatibility::default()
        };
        record_prover_observation(&mut report, &old_remote, &local, None);
        assert_eq!(report.prover, Check::OnDevice);
        assert_eq!(report.proof_api, None);
        record_prover_observation(
            &mut report,
            &old_remote,
            &new_remote,
            Some(PROOF_SERVER_VERSION),
        );
        assert_eq!(report.prover, Check::Checking);
        assert_eq!(report.proof_api, None);
        record_prover_observation(&mut report, &new_remote, &new_remote, None);
        assert_eq!(report.prover, Check::Unavailable);
        let access = PublicNetworkAccess::default();
        access.publish(report, None);
        assert_eq!(access.write_runtime(), Ok(2_001_300));
    }

    #[tokio::test]
    #[ignore = "read-only PreProd check using an operator-supplied Blockfrost project ID"]
    async fn preprod_accepts_live_transaction_interface_with_prover_offline() {
        use crate::preprod_transport::{INDEXER_ROUTE, INDEXER_SOCKET_ROUTE, NODE_ROUTE};

        let project_id = std::env::var("MIDNIGHT_BLOCKFROST_PREPROD_PROJECT_ID")
            .expect("provide the PreProd project ID");
        let credential = MidnightPreprodCredential::new(project_id).expect("valid project ID");
        let genesis: [u8; 32] =
            hex::decode("df831b09a8baa92badf47762ce5ac439b7e47e3ed3d39600cfdd44fad552361b")
                .unwrap()
                .try_into()
                .unwrap();
        let access = PublicNetworkAccess::default();
        let config = MidnightStandaloneConfig::new_without_unshielded_address(
            "preprod",
            INDEXER_SOCKET_ROUTE,
            INDEXER_ROUTE,
            NODE_ROUTE,
            "https://127.0.0.1:1",
        )
        .unwrap()
        .with_public_access(access.clone())
        .unwrap();
        let report = access.check(&config, &genesis, Some(credential)).await;
        assert!(report.node.ready(), "{report:?}");
        assert!(report.indexer_http.ready(), "{report:?}");
        assert!(report.indexer_stream.ready(), "{report:?}");
        assert!(report.transactions.ready(), "{report:?}");
        assert!(access.replay_allowed());
        assert_eq!(report.prover, Check::Unavailable);
        assert_eq!(
            access.write_runtime(),
            report
                .runtime_spec
                .ok_or(WalletTransactionPortError::Unavailable)
        );
    }

    #[test]
    fn incompatible_ledger_stops_replay_without_blocking_public_reads() {
        let access = PublicNetworkAccess::default();
        access.publish(
            NetworkCompatibility {
                node: Check::Ready,
                indexer_http: Check::Ready,
                indexer_stream: Check::Ready,
                transactions: Check::Incompatible,
                ledger_api: Some(ApiVersion::new(2, 0, 0)),
                ..NetworkCompatibility::default()
            },
            None,
        );
        assert!(access.credential_for(PublicService::IndexerHttp).is_ok());
        assert!(!access.replay_allowed());
        assert!(access.write_runtime().is_err());
    }
}

#[cfg(test)]
#[path = "public_network_tests.rs"]
mod transport_tests;
