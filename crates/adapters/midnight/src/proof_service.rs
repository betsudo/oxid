// SPDX-License-Identifier: Apache-2.0

use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use oxid_adapter_store_atomic::{
    read_owner_private_bounded, reject_non_private_directory, write_owner_private,
};
use oxid_platform_ports::{
    ProofServiceMode, ProofServicePreference, ProofServiceSettingsError, ProofServiceSettingsPort,
};
use sha2::{Digest, Sha256};
use url::Url;

use super::submission::{validate_http_url, verify_ledger9_proof_server_version};
use crate::{MidnightLocalProvingConfig, MidnightProofServerVersionError, MidnightProvingMode};

/// A deployment-scoped preference. Only an endpoint admitted by the
/// composition can be selected, and a replacement URL needs fresh consent.
pub struct MidnightProofService {
    local: MidnightLocalProvingConfig,
    preference_path: PathBuf,
    reviewed_endpoint: Option<Url>,
    external_selected: AtomicBool,
    write_gate: Mutex<()>,
}

impl std::fmt::Debug for MidnightProofService {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("MidnightProofService")
            .finish_non_exhaustive()
    }
}

impl PartialEq for MidnightProofService {
    fn eq(&self, other: &Self) -> bool {
        self.local == other.local
            && self.preference_path == other.preference_path
            && self.reviewed_endpoint == other.reviewed_endpoint
    }
}

impl Eq for MidnightProofService {}

impl MidnightProofService {
    pub fn new(
        local: MidnightLocalProvingConfig,
        preference_path: PathBuf,
        reviewed_endpoint: Option<&str>,
    ) -> Self {
        let reviewed_endpoint = reviewed_endpoint
            .and_then(|value| validate_http_url(value, true).ok())
            .and_then(|value| Url::parse(&value).ok());
        let external_selected = reviewed_endpoint
            .as_ref()
            .is_some_and(|endpoint| stored_selection(&preference_path, endpoint));
        Self {
            local,
            preference_path,
            reviewed_endpoint,
            external_selected: AtomicBool::new(external_selected),
            write_gate: Mutex::new(()),
        }
    }

    pub(super) fn selected(&self) -> MidnightProvingMode {
        if let Some(endpoint) = self.reviewed_endpoint.as_ref()
            && self.external_selected.load(Ordering::Acquire)
        {
            return MidnightProvingMode::Remote {
                proof_server_url: endpoint.to_string(),
            };
        }
        MidnightProvingMode::Local(self.local.clone())
    }

    /// Probe only the configured endpoint and commit the preference only if
    /// the exact local proof protocol is supported.
    fn validate_external(endpoint: &Url) -> Result<(), ProofServiceSettingsError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ProofServiceSettingsError::ExternalUnavailable)?;
        runtime
            .block_on(verify_ledger9_proof_server_version(endpoint))
            .map_err(|error| match error {
                MidnightProofServerVersionError::Unavailable => {
                    ProofServiceSettingsError::ExternalUnavailable
                }
                MidnightProofServerVersionError::IncompatibleVersion => {
                    ProofServiceSettingsError::ExternalIncompatible
                }
            })
    }

    fn select_after_probe(
        &self,
        mode: ProofServiceMode,
        validate: impl FnOnce(&Url) -> Result<(), ProofServiceSettingsError>,
    ) -> Result<ProofServicePreference, ProofServiceSettingsError> {
        let _write = self
            .write_gate
            .lock()
            .map_err(|_| ProofServiceSettingsError::StorageUnavailable)?;
        let bytes = match mode {
            ProofServiceMode::OnDevice => "local-v1".to_owned(),
            ProofServiceMode::External => {
                let endpoint = self
                    .reviewed_endpoint
                    .as_ref()
                    .ok_or(ProofServiceSettingsError::ExternalNotAllowed)?;
                validate(endpoint)?;
                external_record(endpoint)
            }
        };
        write_owner_private(&self.preference_path, bytes.as_bytes())
            .map_err(|_| ProofServiceSettingsError::StorageUnavailable)?;
        self.external_selected
            .store(mode == ProofServiceMode::External, Ordering::Release);
        Ok(self.preference())
    }
}

impl ProofServiceSettingsPort for MidnightProofService {
    fn preference(&self) -> ProofServicePreference {
        ProofServicePreference {
            mode: if self.external_selected.load(Ordering::Acquire) {
                ProofServiceMode::External
            } else {
                ProofServiceMode::OnDevice
            },
            reviewed_origin: self
                .reviewed_endpoint
                .as_ref()
                .map(|url| url.origin().ascii_serialization()),
        }
    }

    fn select(
        &self,
        mode: ProofServiceMode,
    ) -> Result<ProofServicePreference, ProofServiceSettingsError> {
        self.select_after_probe(mode, Self::validate_external)
    }
}

fn external_record(endpoint: &Url) -> String {
    format!(
        "external-v1:{:x}",
        Sha256::digest(endpoint.as_str().as_bytes())
    )
}

fn stored_selection(path: &Path, endpoint: &Url) -> bool {
    let Some(directory) = path.parent() else {
        return false;
    };
    if reject_non_private_directory(directory).is_err() {
        return false;
    }
    let expected = external_record(endpoint);
    read_owner_private_bounded(path, expected.len())
        .is_ok_and(|record| record.as_deref() == Some(expected.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxid_adapter_store_atomic::ensure_private_directory;

    const REVIEWED: &str = "https://prover.example.test/prove";

    fn service(root: &Path, endpoint: Option<&str>) -> MidnightProofService {
        MidnightProofService::new(
            MidnightLocalProvingConfig::new(root.join("proof-cache")).unwrap(),
            root.join("proof-service.preference"),
            endpoint,
        )
    }

    #[test]
    fn provisioned_endpoint_requires_explicit_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("preprod");
        let prover = service(&root, Some(REVIEWED));
        assert_eq!(prover.preference().mode, ProofServiceMode::OnDevice);
        assert!(matches!(prover.selected(), MidnightProvingMode::Local(_)));
        assert_eq!(
            prover.preference().reviewed_origin.as_deref(),
            Some("https://prover.example.test")
        );
        assert!(!root.exists());
    }

    #[test]
    fn stored_opt_in_is_scoped_to_the_exact_reviewed_endpoint_and_deployment() {
        let dir = tempfile::tempdir().unwrap();
        let preprod = dir.path().join("preprod");
        ensure_private_directory(&preprod).unwrap();
        let token = external_record(&Url::parse(REVIEWED).unwrap());
        write_owner_private(&preprod.join("proof-service.preference"), token.as_bytes()).unwrap();
        assert_eq!(
            service(&preprod, Some(REVIEWED)).preference().mode,
            ProofServiceMode::External
        );
        assert_eq!(
            service(&preprod, None).preference().mode,
            ProofServiceMode::OnDevice
        );
        assert_eq!(
            service(&preprod, Some("https://prover.example.test/other"))
                .preference()
                .mode,
            ProofServiceMode::OnDevice
        );
        assert_eq!(
            service(&dir.path().join("preview"), Some(REVIEWED))
                .preference()
                .mode,
            ProofServiceMode::OnDevice
        );
    }

    #[test]
    fn external_outage_or_version_mismatch_does_not_admit_a_new_override() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("preprod");
        let prover = service(&root, Some(REVIEWED));
        for failure in [
            ProofServiceSettingsError::ExternalUnavailable,
            ProofServiceSettingsError::ExternalIncompatible,
        ] {
            let result = prover.select_after_probe(ProofServiceMode::External, |endpoint| {
                assert_eq!(endpoint.as_str(), REVIEWED);
                Err(failure)
            });
            assert!(matches!(result, Err(error) if error == failure));
            assert!(matches!(prover.selected(), MidnightProvingMode::Local(_)));
            assert!(!root.exists());
        }
        assert_eq!(
            prover
                .select_after_probe(ProofServiceMode::External, |_| Ok(()))
                .unwrap()
                .mode,
            ProofServiceMode::External,
        );
        assert_eq!(
            service(&root, Some(REVIEWED)).preference().mode,
            ProofServiceMode::External
        );
    }

    #[test]
    fn reset_changes_new_proof_jobs_and_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("preprod");
        let token = external_record(&Url::parse(REVIEWED).unwrap());
        write_owner_private(&root.join("proof-service.preference"), token.as_bytes()).unwrap();
        let prover = service(&root, Some(REVIEWED));
        let already_admitted = prover.selected();
        assert_eq!(
            prover.select(ProofServiceMode::OnDevice).unwrap().mode,
            ProofServiceMode::OnDevice
        );
        assert!(matches!(
            already_admitted,
            MidnightProvingMode::Remote { .. }
        ));
        assert!(matches!(prover.selected(), MidnightProvingMode::Local(_)));
        assert!(matches!(
            service(&root, Some(REVIEWED)).selected(),
            MidnightProvingMode::Local(_)
        ));
    }

    #[test]
    fn rejects_unreviewed_or_secret_bearing_endpoints_without_network_io() {
        let dir = tempfile::tempdir().unwrap();
        for endpoint in [
            None,
            Some("http://prover.example.test:6300"),
            Some("https://prover.example.test/?token=fixture"),
        ] {
            let root = dir.path().join("preprod");
            let prover = service(&root, endpoint);
            assert!(matches!(
                prover.select(ProofServiceMode::External),
                Err(ProofServiceSettingsError::ExternalNotAllowed)
            ));
            assert!(matches!(prover.selected(), MidnightProvingMode::Local(_)));
            assert!(!root.exists());
        }
    }
}
