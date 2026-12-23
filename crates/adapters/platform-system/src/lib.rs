// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod transport;

#[cfg(not(target_arch = "wasm32"))]
pub use transport::{
    NativeRequestAuthentication, TransportTrustError, TransportTrustPolicy,
    connect_json_rpc_websocket, connect_json_rpc_websocket_with_headers, http_client_builder_for,
    websocket_connector_for,
};

use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "macos")]
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[cfg(any(target_os = "ios", target_os = "android"))]
use oxid_adapter_mobile_native::{
    NativeBridgeError, copy_public_receive_address as native_copy_public_receive_address,
    set_screen_privacy as native_set_screen_privacy,
    share_public_receive_address as native_share_public_receive_address,
};
use oxid_foundation::UnixTimestampMillis;
use oxid_platform_ports::{
    ClockPort, PlatformError, ProcessResourceSample, ProcessResourceSampleError,
    ProcessResourceSamplerPort, PublicDid, PublicReceiveAddress, PublicTextExportError,
    PublicTextExportPort, RandomPort, ScreenPrivacyError, ScreenPrivacyPort,
};
#[cfg(not(target_arch = "wasm32"))]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, get_current_pid};

/// Portable SHA-256 implementation; no input or digest is retained.
pub struct SystemSha256;

impl oxid_platform_ports::Sha256Port for SystemSha256 {
    fn sha256(&self, bytes: &[u8]) -> [u8; 32] {
        use sha2::{Digest as _, Sha256};
        Sha256::digest(bytes).into()
    }
}

#[cfg(test)]
mod digest_tests {
    use super::SystemSha256;
    use oxid_platform_ports::Sha256Port;

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            SystemSha256.sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}

/// Clock backed by the host system.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now(&self) -> Result<UnixTimestampMillis, PlatformError> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| PlatformError::ClockUnavailable)?;
        let millis =
            u64::try_from(elapsed.as_millis()).map_err(|_| PlatformError::ClockUnavailable)?;
        Ok(UnixTimestampMillis::new(millis))
    }
}

/// Cryptographically secure randomness supplied by the host operating system.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsRandom;

impl RandomPort for OsRandom {
    fn fill_bytes(&self, destination: &mut [u8]) -> Result<(), PlatformError> {
        getrandom::fill(destination).map_err(|_| PlatformError::RandomnessUnavailable)
    }
}

/// Native clipboard and share-sheet adapter restricted to typed public receive
/// addresses by the platform port.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativePublicTextExporter;

impl PublicTextExportPort for NativePublicTextExporter {
    fn copy_network_diagnostics(
        &self,
        report: oxid_platform_ports::NetworkCompatibility,
        build: oxid_platform_ports::ComponentVersions,
    ) -> Result<(), PublicTextExportError> {
        copy_public_text(&report.redacted(build))
    }

    fn copy_did(&self, did: PublicDid) -> Result<(), PublicTextExportError> {
        copy_public_text(did.as_str())
    }

    fn copy_receive_address(
        &self,
        address: PublicReceiveAddress,
    ) -> Result<(), PublicTextExportError> {
        copy_public_receive_address(address)
    }

    fn share_receive_address(
        &self,
        address: PublicReceiveAddress,
    ) -> Result<(), PublicTextExportError> {
        share_public_receive_address(address)
    }
}

/// Native snapshot-protection adapter. It receives only a boolean policy bit:
/// no balance, address, identity, or credential value crosses this boundary.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeScreenPrivacy;

impl ScreenPrivacyPort for NativeScreenPrivacy {
    fn set_protected(&self, protected: bool) -> Result<(), ScreenPrivacyError> {
        set_screen_privacy(protected)
    }
}

/// Current-process resource sampler for the opt-in development proof benchmark.
///
/// The first process refresh primes CPU accounting. Subsequent samples are
/// meaningful when callers respect `sysinfo`'s minimum refresh interval; the
/// UI polls at 500 milliseconds.
#[cfg(not(target_arch = "wasm32"))]
pub struct SystemProcessResourceSampler {
    pid: sysinfo::Pid,
    system: Mutex<System>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SystemProcessResourceSampler {
    pub fn new() -> Result<Self, ProcessResourceSampleError> {
        let pid = get_current_pid().map_err(|_| ProcessResourceSampleError::Unavailable)?;
        let mut system = System::new();
        refresh_current_process(&mut system, pid);
        system
            .process(pid)
            .ok_or(ProcessResourceSampleError::Unavailable)?;
        Ok(Self {
            pid,
            system: Mutex::new(system),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ProcessResourceSamplerPort for SystemProcessResourceSampler {
    fn sample(&self) -> Result<ProcessResourceSample, ProcessResourceSampleError> {
        let mut system = self
            .system
            .lock()
            .map_err(|_| ProcessResourceSampleError::Unavailable)?;
        refresh_current_process(&mut system, self.pid);
        let process = system
            .process(self.pid)
            .ok_or(ProcessResourceSampleError::Unavailable)?;
        let cpu_usage = process.cpu_usage();
        if !cpu_usage.is_finite() || cpu_usage.is_sign_negative() {
            return Err(ProcessResourceSampleError::Unavailable);
        }
        let basis_points = (f64::from(cpu_usage) * 100.0)
            .round()
            .clamp(0.0, f64::from(u32::MAX)) as u32;
        Ok(ProcessResourceSample::new(process.memory(), basis_points))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn refresh_current_process(system: &mut System, pid: sysinfo::Pid) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory().with_cpu(),
    );
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn set_screen_privacy(protected: bool) -> Result<(), ScreenPrivacyError> {
    let status = native_set_screen_privacy(protected).map_err(map_screen_privacy_bridge_error)?;
    match (protected, status.as_str()) {
        (true, "protected") | (false, "unprotected") => Ok(()),
        #[cfg(target_os = "android")]
        (_, "scheduled") => Ok(()),
        (_, "unavailable") => Err(ScreenPrivacyError::Unavailable),
        _ => Err(ScreenPrivacyError::Failed),
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn set_screen_privacy(_protected: bool) -> Result<(), ScreenPrivacyError> {
    Err(ScreenPrivacyError::Unavailable)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
const fn map_screen_privacy_bridge_error(error: NativeBridgeError) -> ScreenPrivacyError {
    match error {
        NativeBridgeError::Unavailable => ScreenPrivacyError::Unavailable,
        NativeBridgeError::Failed => ScreenPrivacyError::Failed,
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn copy_public_receive_address(address: PublicReceiveAddress) -> Result<(), PublicTextExportError> {
    copy_public_text(address.as_str())
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn copy_public_text(value: &str) -> Result<(), PublicTextExportError> {
    let status =
        native_copy_public_receive_address(value).map_err(map_public_export_bridge_error)?;
    map_public_export_status(&status, "copied")
}

#[cfg(target_os = "macos")]
fn copy_public_receive_address(address: PublicReceiveAddress) -> Result<(), PublicTextExportError> {
    copy_public_text(address.as_str())
}

#[cfg(target_os = "macos")]
fn copy_public_text(value: &str) -> Result<(), PublicTextExportError> {
    let mut child = Command::new("/usr/bin/pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| PublicTextExportError::Unavailable)?;
    child
        .stdin
        .take()
        .ok_or(PublicTextExportError::Failed)?
        .write_all(value.as_bytes())
        .map_err(|_| PublicTextExportError::Failed)?;
    if child
        .wait()
        .map_err(|_| PublicTextExportError::Failed)?
        .success()
    {
        Ok(())
    } else {
        Err(PublicTextExportError::Failed)
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos")))]
fn copy_public_receive_address(
    _address: PublicReceiveAddress,
) -> Result<(), PublicTextExportError> {
    Err(PublicTextExportError::Unavailable)
}

#[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos")))]
fn copy_public_text(_value: &str) -> Result<(), PublicTextExportError> {
    Err(PublicTextExportError::Unavailable)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn share_public_receive_address(
    address: PublicReceiveAddress,
) -> Result<(), PublicTextExportError> {
    let status = native_share_public_receive_address(address.as_str())
        .map_err(map_public_export_bridge_error)?;
    map_public_export_status(&status, "presented")
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn share_public_receive_address(
    _address: PublicReceiveAddress,
) -> Result<(), PublicTextExportError> {
    Err(PublicTextExportError::Unavailable)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn map_public_export_status(status: &str, success: &str) -> Result<(), PublicTextExportError> {
    match status {
        value if value == success => Ok(()),
        "unavailable" => Err(PublicTextExportError::Unavailable),
        _ => Err(PublicTextExportError::Failed),
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
const fn map_public_export_bridge_error(error: NativeBridgeError) -> PublicTextExportError {
    match error {
        NativeBridgeError::Unavailable => PublicTextExportError::Unavailable,
        NativeBridgeError::Failed => PublicTextExportError::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_adapters_supply_time_and_randomness() {
        let now = SystemClock.now().expect("clock should be available");
        assert!(now.value() > 0);

        let mut bytes = [0_u8; 16];
        OsRandom
            .fill_bytes(&mut bytes)
            .expect("randomness should be available");
        assert_ne!(bytes, [0_u8; 16]);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos")))]
    #[test]
    fn public_export_fails_closed_without_a_native_bridge() {
        let address = PublicReceiveAddress::new("mn_addr_public".to_owned()).expect("address");
        assert_eq!(
            NativePublicTextExporter.copy_receive_address(address.clone()),
            Err(PublicTextExportError::Unavailable)
        );
        assert_eq!(
            NativePublicTextExporter.share_receive_address(address),
            Err(PublicTextExportError::Unavailable)
        );
        assert_eq!(
            NativeScreenPrivacy.set_protected(true),
            Err(ScreenPrivacyError::Unavailable)
        );
        assert_eq!(
            NativeScreenPrivacy.set_protected(false),
            Err(ScreenPrivacyError::Unavailable)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_share_fails_closed_without_a_reviewed_host_adapter() {
        let address = PublicReceiveAddress::new("mn_addr_public".to_owned()).expect("address");
        assert_eq!(
            NativePublicTextExporter.share_receive_address(address),
            Err(PublicTextExportError::Unavailable)
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios")))]
    #[test]
    fn system_sampler_reports_only_the_current_process() {
        let sampler = SystemProcessResourceSampler::new().expect("sampler should initialize");
        let sample = sampler.sample().expect("current process should be sampled");
        assert!(sample.resident_bytes() > 0);
    }
}
