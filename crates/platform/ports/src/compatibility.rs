// SPDX-License-Identifier: Apache-2.0

use std::fmt;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetworkCheck {
    #[default]
    Checking,
    Ready,
    OnDevice,
    Unavailable,
    WrongNetwork,
    IndexerBehind,
    Disagreement,
    Incompatible,
    AccessRequired,
}

impl NetworkCheck {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Checking => "Checking",
            Self::Ready => "Ready",
            Self::OnDevice => "On-device",
            Self::Unavailable => "Unavailable",
            Self::WrongNetwork => "Wrong network",
            Self::IndexerBehind => "Indexer catching up",
            Self::Disagreement => "Node and indexer disagree",
            Self::Incompatible => "Incompatible interface",
            Self::AccessRequired => "Network access required",
        }
    }

    pub const fn ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// A bounded numeric API version. Rejects arbitrary text from remote services.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiVersion([u16; 3]);

impl ApiVersion {
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self([major, minor, patch])
    }

    pub fn parse(text: &str) -> Option<Self> {
        let version = text.strip_prefix('v').unwrap_or(text);
        if version.len() > 17 {
            return None;
        }
        let mut parts = version.split('.');
        let mut next = || {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = Self([next()?, next()?, next()?]);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// Observations made without wallet addresses, identities or credentials.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkCompatibility {
    pub checked_at_seconds: Option<u64>,
    pub finalized_height: Option<u64>,
    pub indexed_height: Option<u64>,
    pub runtime_spec: Option<u32>,
    pub transaction_version: Option<u32>,
    pub indexer_protocol: Option<u32>,
    pub ledger_api: Option<ApiVersion>,
    pub proof_api: Option<ApiVersion>,
    pub node: NetworkCheck,
    pub indexer_http: NetworkCheck,
    pub indexer_stream: NetworkCheck,
    pub transactions: NetworkCheck,
    pub prover: NetworkCheck,
}

impl NetworkCompatibility {
    pub const fn write_block(self) -> Option<NetworkCheck> {
        if !self.transactions.ready() {
            Some(self.transactions)
        } else if !matches!(self.prover, NetworkCheck::Ready | NetworkCheck::OnDevice) {
            Some(self.prover)
        } else {
            None
        }
    }

    /// The support export deliberately accepts only fixed labels and numeric
    /// observations. It has no access to the profile, endpoints or request data.
    pub fn redacted(self, build: ComponentVersions) -> String {
        fn shown(value: Option<impl fmt::Display>) -> String {
            value.map_or_else(|| "Unavailable".to_owned(), |value| value.to_string())
        }
        format!(
            "Oxid {}\nLedger library {}\nOnchain Runtime {}\nIndexer client GraphQL v{}\nProof server expected {}\nChecked at Unix time {}\nNode {} · finalized block {}\nRuntime spec {} · transaction version {} · Ledger API {}\nIndexer HTTP {} · stream {} · block {} · protocol {}\nTransaction interface {}\nProof server {} · version {}",
            build.app,
            build.ledger,
            build.onchain_runtime,
            build.indexer_api,
            build.proof_server,
            shown(self.checked_at_seconds),
            self.node.label(),
            shown(self.finalized_height),
            shown(self.runtime_spec),
            shown(self.transaction_version),
            shown(self.ledger_api),
            self.indexer_http.label(),
            self.indexer_stream.label(),
            shown(self.indexed_height),
            shown(self.indexer_protocol),
            self.transactions.label(),
            self.prover.label(),
            shown(self.proof_api)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentVersions {
    pub app: &'static str,
    pub ledger: &'static str,
    pub onchain_runtime: &'static str,
    pub indexer_api: u8,
    pub proof_server: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_device_proving_does_not_require_a_remote_api_or_bypass_chain_admission() {
        let mut report = NetworkCompatibility {
            transactions: NetworkCheck::Ready,
            prover: NetworkCheck::OnDevice,
            ..NetworkCompatibility::default()
        };
        assert_eq!(report.write_block(), None);
        report.transactions = NetworkCheck::Unavailable;
        assert_eq!(report.write_block(), Some(NetworkCheck::Unavailable));
    }

    #[test]
    fn copy_diagnostics_exports_fixed_fields_and_numeric_observations() {
        let report = NetworkCompatibility {
            node: NetworkCheck::Ready,
            runtime_spec: Some(2_001_300),
            transaction_version: Some(4),
            ledger_api: Some(ApiVersion::new(1, 0, 2)),
            prover: NetworkCheck::Unavailable,
            ..NetworkCompatibility::default()
        };
        let build = ComponentVersions {
            app: "0.2.0",
            ledger: "9.0.0",
            onchain_runtime: "3.0.0",
            indexer_api: 4,
            proof_server: "9.0.2",
        };
        let text = report.redacted(build);
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "Oxid 0.2.0",
                "Ledger library 9.0.0",
                "Onchain Runtime 3.0.0",
                "Indexer client GraphQL v4",
                "Proof server expected 9.0.2",
                "Checked at Unix time Unavailable",
                "Node Ready · finalized block Unavailable",
                "Runtime spec 2001300 · transaction version 4 · Ledger API 1.0.2",
                "Indexer HTTP Checking · stream Checking · block Unavailable · protocol Unavailable",
                "Transaction interface Checking",
                "Proof server Unavailable · version Unavailable",
            ],
        );
    }

    #[test]
    fn diagnostic_versions_accept_numbers_only() {
        assert_eq!(ApiVersion::parse("v9.0.2"), Some(ApiVersion::new(9, 0, 2)));
        for input in [
            "1.0",
            "1.0.2-beta",
            "1.0.2\nsecret",
            "1.0.2.3",
            "https://host",
        ] {
            assert_eq!(ApiVersion::parse(input), None);
        }
    }
}
