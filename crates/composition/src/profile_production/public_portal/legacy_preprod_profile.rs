// SPDX-License-Identifier: Apache-2.0

use std::{fs, io, path::Path};

use oxid_adapter_storage_json::JsonWalletProfileRepository;
use oxid_identity_application::MidnightNetwork;
use oxid_wallet_application::{
    WalletProfileAssociationRepository, WalletProfileAssociations, WalletProfileRepository,
    WalletProfileRepositoryError, WalletProtectionPort,
};
use oxid_wallet_domain::{WalletProtectionClass, WalletProtectionState};

// Genesis authenticated by the original signed preprod-observation deployment.
// A different signed realm has no claim on the legacy public metadata.
const LEGACY_PREPROD_GENESIS: [u8; 32] = [
    0xdf, 0x83, 0x1b, 0x09, 0xa8, 0xba, 0xa9, 0x2b, 0xad, 0xf4, 0x77, 0x62, 0xce, 0x5a, 0xc4, 0x39,
    0xb7, 0xe4, 0x7e, 0x3e, 0xd3, 0xd3, 0x96, 0x00, 0xcf, 0xdd, 0x44, 0xfa, 0xd5, 0x52, 0x36, 0x1b,
];

/// Reopens the wallet-only active profile when the same app still owns its
/// native vault. Only metadata for that exact PreProd account enters the
/// genesis-scoped store. Live balance refresh and signing run as usual.
pub(super) fn link_existing_profile(
    legacy: &JsonWalletProfileRepository,
    portal: &JsonWalletProfileRepository,
    protection: &dyn WalletProtectionPort,
    network: MidnightNetwork,
    genesis: &[u8; 32],
) -> Result<bool, WalletProfileRepositoryError> {
    if network != MidnightNetwork::Preprod || genesis != &LEGACY_PREPROD_GENESIS {
        return Ok(false);
    }
    let scoped_path = portal
        .configured_path()
        .ok_or(WalletProfileRepositoryError::Unavailable)?;
    let scoped_root = scoped_path
        .parent()
        .ok_or(WalletProfileRepositoryError::Unavailable)?;
    if path_present(scoped_path)? || path_present(&scoped_root.join("private"))? {
        return Ok(false);
    }

    let Some(profile) = legacy.active()? else {
        return Ok(false);
    };
    let Some(associations) = legacy
        .load_associations(profile.id())
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?
    else {
        return Ok(false);
    };
    let selected = associations.selected_network_id();
    if selected.as_str() != network.as_str() {
        return Ok(false);
    }
    let Some(account) = associations
        .accounts()
        .iter()
        .find(|account| account.network_id() == selected)
    else {
        return Ok(false);
    };
    let status = protection
        .status(profile.id())
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    if !matches!(
        status.state(),
        WalletProtectionState::Locked | WalletProtectionState::Unlocked
    ) || !matches!(
        status.protection(),
        WalletProtectionClass::HardwareBacked | WalletProtectionClass::OperatingSystem
    ) {
        return Ok(false);
    }

    let restricted = WalletProfileAssociations::new(selected.clone(), vec![account.clone()])
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    portal.create_with_active_profile(&profile, &restricted)
}

fn path_present(path: &Path) -> Result<bool, WalletProfileRepositoryError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(WalletProfileRepositoryError::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    use oxid_foundation::UnixTimestampMillis;
    use oxid_wallet_application::{WalletAccountAssociation, WalletSecurityPortError};
    use oxid_wallet_domain::{
        ChainNetworkId, ProfileName, WalletProfile, WalletProfileId, WalletSecurityStatus,
    };

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Layout {
        root: PathBuf,
        legacy: JsonWalletProfileRepository,
        portal: JsonWalletProfileRepository,
    }

    impl Layout {
        fn new(selected: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "oxid-test-legacy-preprod-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            let legacy = JsonWalletProfileRepository::new(root.join("wallet-profiles.json"));
            let portal =
                JsonWalletProfileRepository::new(root.join("preprod-realm/wallet-profiles.json"));
            let profile = WalletProfile::new(
                WalletProfileId::parse("profile_observation_wallet").unwrap(),
                ProfileName::parse("Observation wallet").unwrap(),
                UnixTimestampMillis::new(1),
            );
            legacy.save(profile.clone()).unwrap();
            legacy.set_active(profile.id()).unwrap();
            let preprod = ChainNetworkId::parse("preprod").unwrap();
            let preview = ChainNetworkId::parse("preview").unwrap();
            let associations = WalletProfileAssociations::new(
                ChainNetworkId::parse(selected).unwrap(),
                vec![
                    WalletAccountAssociation::new(preprod, 0, 0).unwrap(),
                    WalletAccountAssociation::new(preview, 1, 2).unwrap(),
                ],
            )
            .unwrap();
            legacy
                .save_associations(profile.id(), associations)
                .unwrap();
            Self {
                root,
                legacy,
                portal,
            }
        }

        fn link(&self, status: &Protection, network: MidnightNetwork, genesis: &[u8; 32]) -> bool {
            link_existing_profile(&self.legacy, &self.portal, status, network, genesis).unwrap()
        }
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    struct Protection(WalletProtectionState, WalletProtectionClass);

    impl WalletProtectionPort for Protection {
        fn status(
            &self,
            id: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            assert_eq!(id.as_str(), "profile_observation_wallet");
            Ok(WalletSecurityStatus::new(self.0, self.1, true, true))
        }

        fn initialize(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            panic!("profile linking must not initialize custody")
        }

        fn unlock(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            panic!("profile linking must not unlock custody")
        }

        fn lock(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            panic!("profile linking must not change custody")
        }
    }

    const LOCKED: Protection = Protection(
        WalletProtectionState::Locked,
        WalletProtectionClass::OperatingSystem,
    );

    #[test]
    fn legacy_preprod_link_preserves_profile_and_account_without_touching_custody() {
        let stores = Layout::new("preprod");
        let source = stores.legacy.configured_path().unwrap();
        let original = fs::read(source).unwrap();
        assert!(stores.link(&LOCKED, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        let active = stores.portal.active().unwrap().unwrap();
        assert_eq!(Some(active.clone()), stores.legacy.active().unwrap());
        let associations = stores
            .portal
            .load_associations(active.id())
            .unwrap()
            .unwrap();
        assert_eq!(associations.selected_network_id().as_str(), "preprod");
        let [account] = associations.accounts() else {
            panic!("only the confirmed realm enters the scope")
        };
        assert_eq!(
            (
                account.network_id().as_str(),
                account.account_index(),
                account.address_index()
            ),
            ("preprod", 0, 0)
        );
        assert_eq!(fs::read(source).unwrap(), original);

        let destination = stores.portal.configured_path().unwrap();
        let linked = fs::read(destination).unwrap();
        assert!(!stores.link(&LOCKED, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        assert_eq!(fs::read(destination).unwrap(), linked);
    }

    #[test]
    fn legacy_preprod_link_requires_the_selected_realm_and_initialized_native_vault() {
        let stores = Layout::new("preprod");
        assert!(!stores.link(&LOCKED, MidnightNetwork::Preprod, &[0; 32]));
        assert!(!stores.link(&LOCKED, MidnightNetwork::Preview, &LEGACY_PREPROD_GENESIS));
        let missing = Protection(
            WalletProtectionState::Uninitialized,
            WalletProtectionClass::OperatingSystem,
        );
        assert!(!stores.link(&missing, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        let development = Protection(
            WalletProtectionState::Unlocked,
            WalletProtectionClass::DevelopmentOnly,
        );
        assert!(!stores.link(
            &development,
            MidnightNetwork::Preprod,
            &LEGACY_PREPROD_GENESIS
        ));
        let other = Layout::new("preview");
        assert!(!other.link(&LOCKED, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        assert!(!stores.portal.configured_path().unwrap().exists());
        assert!(!other.portal.configured_path().unwrap().exists());
    }

    #[test]
    fn legacy_preprod_link_leaves_existing_portal_wallet_and_private_state_untouched() {
        let stores = Layout::new("preprod");
        let other = WalletProfile::new(
            WalletProfileId::parse("profile_existing_portal_wallet").unwrap(),
            ProfileName::parse("Portal wallet").unwrap(),
            UnixTimestampMillis::new(2),
        );
        stores.portal.save(other.clone()).unwrap();
        stores.portal.set_active(other.id()).unwrap();
        let metadata = stores.portal.configured_path().unwrap();
        let saved = fs::read(metadata).unwrap();
        assert!(!stores.link(&LOCKED, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        assert_eq!(fs::read(metadata).unwrap(), saved);

        let stores = Layout::new("preprod");
        let metadata = stores.portal.configured_path().unwrap();
        let private = metadata.parent().unwrap().join("private");
        fs::create_dir_all(&private).unwrap();
        let credential = private.join("credentials.enc");
        fs::write(&credential, b"synthetic existing private store").unwrap();
        assert!(!stores.link(&LOCKED, MidnightNetwork::Preprod, &LEGACY_PREPROD_GENESIS));
        assert!(!metadata.exists());
        assert_eq!(
            fs::read(credential).unwrap(),
            b"synthetic existing private store"
        );
    }
}
