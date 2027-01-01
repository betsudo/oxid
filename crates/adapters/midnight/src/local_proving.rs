// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    io::{self, Cursor, Read as _, Write as _},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(feature = "proving-bench")]
use std::time::Instant;

use futures::{Stream, StreamExt as _};
use midnight_base_crypto::data_provider::{FetchMode, MidnightDataProvider, OutputMode, hexhash};
use midnight_ledger::{
    dust::{DUST_EXPECTED_FILES, DustResolver},
    prove::Resolver as LedgerResolver,
    structure::{ProofMarker, ProofPreimageMarker, Signature, Transaction},
};
use midnight_storage::DefaultDB;
#[cfg(feature = "proving-bench")]
use midnight_transient_crypto::proofs::Zkir as _;
use midnight_transient_crypto::{
    commitment::{PedersenRandomness, PureGeneratorPedersen},
    curve::Fr,
    proofs::{
        KeyLocation, ParamsProver, ParamsProverProvider, Proof, ProofPreimage, ProvingKeyMaterial,
        ProvingProvider, Resolver,
    },
};
use midnight_zkir_v2::{IrSource, LocalProvingProvider};
use midnight_zswap::{ZSWAP_EXPECTED_FILES, prove::ZswapResolver};
use oxid_adapter_platform_system::http_client_builder_for;
use oxid_diagnostics_application::{DiagnosticCode, DiagnosticEventSinkPort, DiagnosticSeverity};
use oxid_wallet_application::WalletTransactionPortError;
use rand::{RngCore as _, rngs::OsRng};
use reqwest::Url;
use sha2::{Digest as _, Sha256};

const PARAMETER_SOURCE: &str = "https://srs.midnight.network/";
const DUST_CIRCUIT_K: u8 = 13;
const DUST_PARAMETER_NAME: &str = "bls_midnight_2p13";
const DUST_PARAMETER_HASH: [u8; 32] =
    hexhash(b"d3324910969c4cc54143b8045b649e5c3a4bd5fb7b8f85fe1b770f640ce1c803");
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PARAMETER_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PROVER_KEY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_VERIFIER_KEY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_IR_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 64;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10 * 60);

type UnprovenTransaction =
    Transaction<Signature, ProofPreimageMarker, PedersenRandomness, DefaultDB>;
pub(crate) type ProvenTransaction =
    Transaction<Signature, ProofMarker, PureGeneratorPedersen, DefaultDB>;

/// Explicit app-private cache boundary for authenticated Midnight proving material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidnightLocalProvingConfig {
    cache_directory: PathBuf,
}

impl MidnightLocalProvingConfig {
    /// Creates a local-proving configuration rooted at an app-owned absolute path.
    pub fn new(
        cache_directory: impl Into<PathBuf>,
    ) -> Result<Self, MidnightLocalProvingConfigError> {
        let cache_directory = cache_directory.into();
        if !cache_directory.is_absolute()
            || cache_directory
                .components()
                .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        {
            return Err(MidnightLocalProvingConfigError::InvalidCacheDirectory);
        }
        Ok(Self { cache_directory })
    }

    #[must_use]
    pub fn cache_directory(&self) -> &Path {
        &self.cache_directory
    }
}

/// Safe configuration failures that never render a local filesystem path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidnightLocalProvingConfigError {
    InvalidCacheDirectory,
}

impl std::fmt::Display for MidnightLocalProvingConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Midnight local proving cache must be an absolute app-private path")
    }
}

impl std::error::Error for MidnightLocalProvingConfigError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidnightLocalProvingMetrics {
    circuit_k: u8,
    circuit_rows: u64,
    cache_bytes: u64,
    preparation_elapsed: Duration,
    proving_elapsed: Duration,
}

/// Output from the opt-in, non-production DUST proving interoperability harness.
#[cfg(feature = "proving-bench")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidnightLocalProvingFixtureReport {
    metrics: MidnightLocalProvingMetrics,
    proof_bytes: usize,
    sealed_transaction_bytes: usize,
}

#[cfg(feature = "proving-bench")]
impl MidnightLocalProvingFixtureReport {
    #[must_use]
    pub const fn metrics(self) -> MidnightLocalProvingMetrics {
        self.metrics
    }

    #[must_use]
    pub const fn proof_bytes(self) -> usize {
        self.proof_bytes
    }

    #[must_use]
    pub const fn sealed_transaction_bytes(self) -> usize {
        self.sealed_transaction_bytes
    }
}

impl MidnightLocalProvingMetrics {
    #[must_use]
    pub const fn circuit_k(self) -> u8 {
        self.circuit_k
    }

    #[must_use]
    pub const fn circuit_rows(self) -> u64 {
        self.circuit_rows
    }

    #[must_use]
    pub const fn cache_bytes(self) -> u64 {
        self.cache_bytes
    }

    #[must_use]
    pub const fn preparation_elapsed(self) -> Duration {
        self.preparation_elapsed
    }

    #[must_use]
    pub const fn proving_elapsed(self) -> Duration {
        self.proving_elapsed
    }
}

pub(crate) struct LocalProvingOutcome {
    pub(crate) transaction: ProvenTransaction,
    #[cfg(feature = "proving-bench")]
    elapsed: Duration,
    #[cfg(feature = "proving-bench")]
    preparation_elapsed: Duration,
}

/// Proves one deterministic synthetic DUST spend and verifies that the sealed
/// transaction round-trips through the pinned ledger codec. This is an opt-in
/// measurement harness; it never submits the fixture to a node.
#[cfg(feature = "proving-bench")]
pub async fn run_local_proving_fixture(
    config: &MidnightLocalProvingConfig,
    cancellation: &AtomicBool,
) -> Result<MidnightLocalProvingFixtureReport, WalletTransactionPortError> {
    use midnight_base_crypto::{hash::HashOutput, time::Timestamp};
    use midnight_ledger::{
        dust::{
            DustActions, DustGenerationInfo, DustLocalState, DustPublicKey, DustSecretKey,
            InitialNonce, QualifiedDustOutput, dust_first_nonce,
        },
        structure::{INITIAL_PARAMETERS, Intent},
    };
    use midnight_storage::{arena::Sp, storage::Array, storage::HashMap as LedgerHashMap};

    let dust_key = DustSecretKey::derive_secret_key(&[0x5a; 32]);
    let owner = DustPublicKey::from(dust_key.clone());
    let backing_night = InitialNonce(HashOutput([0x2a; 32]));
    let created_at = Timestamp::from_secs(1);
    let generation = DustGenerationInfo {
        value: 1_000_000,
        owner,
        nonce: backing_night,
        dtime: Timestamp::MAX,
    };
    let output = QualifiedDustOutput {
        initial_value: 1_000_000,
        owner,
        nonce: dust_first_nonce(&backing_night, &owner),
        seq: 0,
        ctime: created_at,
        backing_night,
        mt_index: 0,
    };
    let state = DustLocalState::<DefaultDB>::new(INITIAL_PARAMETERS.dust)
        .insert_generation_info(0, generation, Some(backing_night))
        .map_err(|_| WalletTransactionPortError::InvalidData)?
        .insert_commitment(0, output, true)
        .map_err(|_| WalletTransactionPortError::InvalidData)?
        .add_utxo(&output.nullifier(&dust_key), &output, None)
        .map_err(|_| WalletTransactionPortError::InvalidData)?;
    let spent_at = Timestamp::from_secs(2);
    let (_, spend) = state
        .spend(&dust_key, &output, 42, spent_at)
        .map_err(|_| WalletTransactionPortError::InvalidData)?;
    let mut intent: Intent<Signature, ProofPreimageMarker, PedersenRandomness, DefaultDB> =
        Intent::empty(&mut OsRng, Timestamp::from_secs(3_600));
    intent.dust_actions = Some(Sp::new(DustActions {
        spends: Array::new().push(spend),
        registrations: Array::new(),
        ctime: spent_at,
    }));
    let transaction =
        Transaction::from_intents("undeployed", LedgerHashMap::new().insert(0xFEED, intent));
    let outcome = prove_transaction(
        transaction,
        config,
        None,
        &INITIAL_PARAMETERS.cost_model.runtime_cost_model,
        cancellation,
        &oxid_diagnostics_application::NoopDiagnosticEventSink,
    )
    .await?;
    let (circuit_k, circuit_rows) = inspect_dust_circuit(config.cache_directory())?;
    let metrics = MidnightLocalProvingMetrics {
        circuit_k,
        circuit_rows,
        cache_bytes: audit_cache(config.cache_directory())?,
        preparation_elapsed: outcome.preparation_elapsed,
        proving_elapsed: outcome.elapsed,
    };
    let mut proof_bytes = 0_usize;
    for (_, intent) in outcome.transaction.intents() {
        if let Some(actions) = intent.dust_actions {
            for spend in actions.spends.iter_deref() {
                proof_bytes = proof_bytes
                    .checked_add(spend.proof.0.len())
                    .ok_or(WalletTransactionPortError::InvalidData)?;
            }
        }
    }
    let mut encoded = Vec::new();
    midnight_serialize::tagged_serialize(&outcome.transaction, &mut encoded)
        .map_err(|_| WalletTransactionPortError::InvalidData)?;
    let decoded: ProvenTransaction = midnight_serialize::tagged_deserialize(&encoded[..])
        .map_err(|_| WalletTransactionPortError::InvalidData)?;
    let mut round_trip = Vec::new();
    midnight_serialize::tagged_serialize(&decoded, &mut round_trip)
        .map_err(|_| WalletTransactionPortError::InvalidData)?;
    if encoded != round_trip {
        return Err(WalletTransactionPortError::InvalidData);
    }
    Ok(MidnightLocalProvingFixtureReport {
        metrics,
        proof_bytes,
        sealed_transaction_bytes: encoded.len(),
    })
}

#[derive(Clone, Copy)]
struct ExpectedArtifact {
    name: &'static str,
    hash: [u8; 32],
    maximum_bytes: u64,
}

struct LocalArtifactResolver<'a> {
    directory: &'a Path,
    client: &'a reqwest::Client,
    source: &'a Url,
    cancellation: &'a AtomicBool,
    diagnostics: &'a dyn DiagnosticEventSinkPort,
    failure_recorded: AtomicBool,
    ledger: LedgerResolver,
    fetch: tokio::sync::Mutex<()>,
}

impl LocalArtifactResolver<'_> {
    async fn prepare(
        &self,
        artifacts: impl IntoIterator<Item = ExpectedArtifact>,
    ) -> io::Result<()> {
        let _fetch = self.fetch.lock().await;
        if self.cancellation.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "proving cancelled",
            ));
        }
        if self.failure_recorded.load(Ordering::Relaxed) {
            return Err(io::Error::other(
                "authenticated public proving material is unavailable",
            ));
        }
        for artifact in artifacts {
            self.ensure(artifact).await?;
        }
        Ok(())
    }

    async fn ensure(&self, artifact: ExpectedArtifact) -> io::Result<()> {
        let result = ensure_artifact(
            self.directory,
            self.client,
            self.source,
            artifact,
            self.cancellation,
        )
        .await
        .and_then(|()| {
            audit_cache(self.directory)
                .map(|_| ())
                .map_err(|_| ArtifactError::Cache)
        });
        result.map_err(|error| {
            if !self.cancellation.load(Ordering::Acquire)
                && let Some(code) = error.diagnostic_code()
            {
                self.failure_recorded.store(true, Ordering::Relaxed);
                self.diagnostics.record(code, DiagnosticSeverity::Warning);
            }
            io::Error::other("authenticated public proving material is unavailable")
        })
    }
}

impl Resolver for LocalArtifactResolver<'_> {
    async fn resolve_key(&self, key: KeyLocation) -> io::Result<Option<ProvingKeyMaterial>> {
        self.prepare(built_in_artifacts(&key.0)).await?;
        self.ledger.resolve_key(key).await
    }
}

impl ParamsProverProvider for LocalArtifactResolver<'_> {
    async fn get_params(&self, k: u8) -> io::Result<ParamsProver> {
        let artifact = supported_parameters(k)
            .ok_or_else(|| io::Error::other("circuit parameters exceed the local wallet policy"))?;
        self.prepare([artifact]).await?;
        self.ledger.get_params(k).await
    }
}

fn built_in_artifacts(key: &str) -> impl Iterator<Item = ExpectedArtifact> {
    let (manifest, stem) = match key {
        "midnight/dust/spend" => (DUST_EXPECTED_FILES, "spend"),
        "midnight/zswap/spend" => (ZSWAP_EXPECTED_FILES, "spend"),
        "midnight/zswap/output" => (ZSWAP_EXPECTED_FILES, "output"),
        "midnight/zswap/sign" => (ZSWAP_EXPECTED_FILES, "sign"),
        _ => (&[][..], ""),
    };
    manifest.iter().filter_map(move |&(name, hash, _)| {
        let (file_stem, extension) = name.rsplit('/').next()?.rsplit_once('.')?;
        if file_stem != stem {
            return None;
        }
        let maximum_bytes = match extension {
            "prover" => MAX_PROVER_KEY_BYTES,
            "verifier" => MAX_VERIFIER_KEY_BYTES,
            "bzkir" => MAX_IR_BYTES,
            _ => return None,
        };
        Some(ExpectedArtifact {
            name,
            hash,
            maximum_bytes,
        })
    })
}

/// The Ledger 9 wallet uses V2 for built-in circuits and the pinned DID
/// artifacts use V3. Use the same versioned provider APIs as the Ledger 9
/// proof server, with all key resolution and proving inside the worker.
#[derive(Clone, Copy)]
struct LocalLedgerProver<'a> {
    resolver: &'a LocalArtifactResolver<'a>,
}

impl<'a> LocalLedgerProver<'a> {
    async fn resolve_ir(&self, preimage: &ProofPreimage) -> io::Result<Vec<u8>> {
        self.resolver
            .resolve_key(preimage.key_location.clone())
            .await?
            .map(|material| material.ir_source)
            .ok_or_else(|| io::Error::other("local circuit artifacts are unavailable"))
    }

    fn legacy(
        self,
    ) -> LocalProvingProvider<'a, OsRng, LocalArtifactResolver<'a>, LocalArtifactResolver<'a>> {
        LocalProvingProvider {
            rng: OsRng,
            resolver: self.resolver,
            params: self.resolver,
        }
    }
}

impl ProvingProvider for LocalLedgerProver<'_> {
    async fn check(&self, preimage: &ProofPreimage) -> anyhow::Result<Vec<Option<usize>>> {
        let ir = self.resolve_ir(preimage).await?;
        match midnight_serialize::peek_tag(&mut Cursor::new(&ir))?.as_str() {
            "ir-source[v2]" | "ir-source[v2-generic]" => {
                let circuit = IrSource::load_from_tagged(Cursor::new(ir))?;
                Ok(preimage.check(&circuit)?)
            }
            "ir-source[v3-generic]" => {
                let circuit =
                    midnight_serialize::tagged_deserialize::<midnight_zkir::IrSource>(&ir[..])?;
                Ok(preimage.check(&circuit)?)
            }
            _ => Err(anyhow::anyhow!("unsupported local circuit format")),
        }
    }

    async fn prove(
        self,
        preimage: &ProofPreimage,
        overwrite_binding_input: Option<Fr>,
    ) -> anyhow::Result<Proof> {
        let tag = midnight_serialize::peek_tag(&mut Cursor::new(self.resolve_ir(preimage).await?))?;
        match tag.as_str() {
            "ir-source[v2]" | "ir-source[v2-generic]" => {
                self.legacy().prove(preimage, overwrite_binding_input).await
            }
            "ir-source[v3-generic]" => {
                let mut bound = preimage.clone();
                if let Some(binding) = overwrite_binding_input {
                    bound.binding_input = binding;
                }
                let (proof, _) = bound
                    .prove::<midnight_zkir::IrSource>(OsRng, self.resolver, self.resolver)
                    .await?;
                Ok(proof)
            }
            _ => Err(anyhow::anyhow!("unsupported local circuit format")),
        }
    }

    fn split(&mut self) -> Self {
        *self
    }

    fn resolver(&self) -> &impl midnight_transient_crypto::proofs::Resolver {
        self.resolver
    }
}

// Hashes come from the pinned Ledger 9 parameter manifest. Admit only the
// public parameter sizes supported by the wallet's native DUST and DID route.
fn supported_parameters(k: u8) -> Option<ExpectedArtifact> {
    let (name, hash) = match k {
        11 => (
            "bls_midnight_2p11",
            hexhash(b"9901589d7956ff58be0d85569b2f455b77b58c3758026ffb5bbe4807000b96d1"),
        ),
        12 => (
            "bls_midnight_2p12",
            hexhash(b"ef08eb3fcf62df8f72c515cffa027e681808b530cb016eea104115545ef6d5c8"),
        ),
        DUST_CIRCUIT_K => (DUST_PARAMETER_NAME, DUST_PARAMETER_HASH),
        14 => (
            "bls_midnight_2p14",
            hexhash(b"fc253016885ec830e97808c9ec920bb5cab5c21af590380a6cb5eb0538e2b244"),
        ),
        15 => (
            "bls_midnight_2p15",
            hexhash(b"724c7c3d779148bb113c7ee9c034b2f27db16e6bdf315fde90105a9bad00b1de"),
        ),
        _ => return None,
    };
    Some(ExpectedArtifact {
        name,
        hash,
        maximum_bytes: (MAX_PARAMETER_BYTES >> DUST_CIRCUIT_K) << k,
    })
}

pub(crate) async fn prove_transaction(
    transaction: UnprovenTransaction,
    config: &MidnightLocalProvingConfig,
    application_material: Option<Arc<dyn crate::MidnightRemoteProvingMaterialSource>>,
    cost_model: &midnight_onchain_runtime::cost_model::CostModel,
    cancellation: &AtomicBool,
    diagnostics: &dyn DiagnosticEventSinkPort,
) -> Result<LocalProvingOutcome, WalletTransactionPortError> {
    ensure_not_cancelled(cancellation)?;
    #[cfg(feature = "proving-bench")]
    let preparation_started = Instant::now();
    let source =
        Url::parse(PARAMETER_SOURCE).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    let client = (|| {
        ensure_tls_provider()?;
        http_client_builder_for(&source)
            .map_err(|_| WalletTransactionPortError::ProvingFailed)?
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(FETCH_TIMEOUT)
            .build()
            .map_err(|_| WalletTransactionPortError::ProvingFailed)
    })()
    .inspect_err(|_| {
        diagnostics.record(
            DiagnosticCode::MidnightLocalProverDownloadFailed,
            DiagnosticSeverity::Warning,
        )
    })?;
    ensure_cache_directory(config.cache_directory())
        .and_then(|()| audit_cache(config.cache_directory()).map(|_| ()))
        .inspect_err(|_| {
            diagnostics.record(
                DiagnosticCode::MidnightLocalProverCacheFailed,
                DiagnosticSeverity::Warning,
            )
        })?;

    let parameters = MidnightDataProvider {
        // Only the adapter fetches, using the platform TLS, pinned bytes and bounded cache.
        fetch_mode: FetchMode::Synchronous,
        base_url: source.clone(),
        output_mode: OutputMode::Log,
        expected_data: DUST_EXPECTED_FILES
            .iter()
            .chain(ZSWAP_EXPECTED_FILES)
            .copied()
            .collect(),
        dir: config.cache_directory().to_path_buf(),
    };
    let resolver = LocalArtifactResolver {
        directory: config.cache_directory(),
        client: &client,
        source: &source,
        cancellation,
        diagnostics,
        failure_recorded: AtomicBool::new(false),
        ledger: LedgerResolver::new(
            ZswapResolver(parameters.clone()),
            DustResolver(parameters),
            Box::new(move |key| {
                let material = application_material.clone();
                Box::pin(async move {
                    match material {
                        Some(source) => source.resolve_key(key.0.as_ref()),
                        None => Ok(None),
                    }
                })
            }),
        ),
        fetch: tokio::sync::Mutex::new(()),
    };
    let provider = LocalLedgerProver {
        resolver: &resolver,
    };
    #[cfg(feature = "proving-bench")]
    let preparation_elapsed = preparation_started.elapsed();
    #[cfg(feature = "proving-bench")]
    let proving_started = Instant::now();
    let proof = transaction.prove(provider, cost_model).await;
    ensure_not_cancelled(cancellation)?;
    let proved = proof.map_err(|_| {
        if !resolver.failure_recorded.load(Ordering::Relaxed) {
            diagnostics.record(
                DiagnosticCode::MidnightLocalProverExecutionFailed,
                DiagnosticSeverity::Warning,
            );
        }
        WalletTransactionPortError::ProvingFailed
    })?;

    Ok(LocalProvingOutcome {
        transaction: proved.seal(OsRng),
        #[cfg(feature = "proving-bench")]
        elapsed: proving_started.elapsed(),
        #[cfg(feature = "proving-bench")]
        preparation_elapsed,
    })
}

fn ensure_tls_provider() -> Result<(), WalletTransactionPortError> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    rustls::crypto::CryptoProvider::get_default()
        .map(|_| ())
        .ok_or(WalletTransactionPortError::ProvingFailed)
}

#[derive(Debug)]
enum ArtifactError {
    Cache,
    Download,
    Cancelled,
}

impl ArtifactError {
    fn diagnostic_code(&self) -> Option<DiagnosticCode> {
        match self {
            Self::Cache => Some(DiagnosticCode::MidnightLocalProverCacheFailed),
            Self::Download => Some(DiagnosticCode::MidnightLocalProverDownloadFailed),
            Self::Cancelled => None,
        }
    }
}

async fn ensure_artifact(
    directory: &Path,
    client: &reqwest::Client,
    source: &Url,
    artifact: ExpectedArtifact,
    cancellation: &AtomicBool,
) -> Result<(), ArtifactError> {
    ensure_not_cancelled(cancellation).map_err(|_| ArtifactError::Cancelled)?;
    let destination = directory.join(artifact.name);
    if validate_cached_artifact(&destination, artifact).map_err(|_| ArtifactError::Cache)? {
        return Ok(());
    }
    ensure_not_cancelled(cancellation).map_err(|_| ArtifactError::Cancelled)?;
    let url = source
        .join(artifact.name)
        .map_err(|_| ArtifactError::Download)?;
    let response = client
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            concat!("Oxid/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|_| ArtifactError::Download)?;
    if !response.status().is_success() {
        return Err(ArtifactError::Download);
    }
    install_artifact_stream(
        directory,
        artifact,
        response.content_length(),
        response.bytes_stream(),
        cancellation,
    )
    .await
}

async fn install_artifact_stream<S, B, E>(
    directory: &Path,
    artifact: ExpectedArtifact,
    content_length: Option<u64>,
    mut stream: S,
    cancellation: &AtomicBool,
) -> Result<(), ArtifactError>
where
    S: Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    ensure_not_cancelled(cancellation).map_err(|_| ArtifactError::Cancelled)?;
    if content_length.is_some_and(|length| length > artifact.maximum_bytes) {
        return Err(ArtifactError::Download);
    }
    let destination = directory.join(artifact.name);
    let parent = destination.parent().ok_or(ArtifactError::Cache)?;
    ensure_cache_parent(directory, parent).map_err(|_| ArtifactError::Cache)?;

    let mut random = OsRng;
    let temporary = destination.with_extension(format!("oxid-part-{:016x}", random.next_u64()));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|_| ArtifactError::Cache)?;
    let result = async {
        let mut length = 0_u64;
        let mut digest = Sha256::new();
        while let Some(chunk) = stream.next().await {
            ensure_not_cancelled(cancellation).map_err(|_| ArtifactError::Cancelled)?;
            let chunk = chunk.map_err(|_| ArtifactError::Download)?;
            let chunk = chunk.as_ref();
            length = length
                .checked_add(u64::try_from(chunk.len()).map_err(|_| ArtifactError::Download)?)
                .ok_or(ArtifactError::Download)?;
            if length > artifact.maximum_bytes {
                return Err(ArtifactError::Download);
            }
            file.write_all(chunk).map_err(|_| ArtifactError::Cache)?;
            digest.update(chunk);
        }
        if <[u8; 32]>::from(digest.finalize()) != artifact.hash {
            return Err(ArtifactError::Download);
        }
        file.sync_all().map_err(|_| ArtifactError::Cache)?;
        Ok(())
    }
    .await;
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        return result;
    }
    fs::rename(&temporary, &destination).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        ArtifactError::Cache
    })?;
    Ok(())
}

fn validate_cached_artifact(
    path: &Path,
    artifact: ExpectedArtifact,
) -> Result<bool, WalletTransactionPortError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(WalletTransactionPortError::ProvingFailed),
    };
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > artifact.maximum_bytes
    {
        return Err(WalletTransactionPortError::ProvingFailed);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(WalletTransactionPortError::ProvingFailed);
        }
    }
    let file = fs::File::open(path).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    let mut reader = file.take(artifact.maximum_bytes + 1);
    let mut digest = Sha256::new();
    let mut copied = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
        if read == 0 {
            break;
        }
        copied = copied
            .checked_add(
                u64::try_from(read).map_err(|_| WalletTransactionPortError::ProvingFailed)?,
            )
            .ok_or(WalletTransactionPortError::ProvingFailed)?;
        digest.update(&buffer[..read]);
    }
    if copied != metadata.len() || <[u8; 32]>::from(digest.finalize()) != artifact.hash {
        return Err(WalletTransactionPortError::ProvingFailed);
    }
    Ok(true)
}

#[cfg(feature = "proving-bench")]
fn inspect_dust_circuit(directory: &Path) -> Result<(u8, u64), WalletTransactionPortError> {
    let ir_path = DUST_EXPECTED_FILES
        .iter()
        .find_map(|(name, _, _)| name.ends_with(".bzkir").then(|| directory.join(name)))
        .ok_or(WalletTransactionPortError::ProvingFailed)?;
    let bytes = fs::read(ir_path).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    if bytes.len() as u64 > MAX_IR_BYTES {
        return Err(WalletTransactionPortError::ProvingFailed);
    }
    let ir = IrSource::load_from_tagged(Cursor::new(bytes))
        .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    let k = ir.k();
    #[cfg(feature = "proving-bench")]
    eprintln!("local proving: DUST circuit declares k={k}");
    if k != DUST_CIRCUIT_K {
        return Err(WalletTransactionPortError::ProvingFailed);
    }
    let rows =
        u64::try_from(ir.model().rows()).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    Ok((k, rows))
}

fn ensure_cache_directory(directory: &Path) -> Result<(), WalletTransactionPortError> {
    let mut created = false;
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(WalletTransactionPortError::ProvingFailed);
                }
            }
        }
        Ok(_) => return Err(WalletTransactionPortError::ProvingFailed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true).mode(0o700);
                builder
                    .create(directory)
                    .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
            }
            #[cfg(not(unix))]
            fs::create_dir_all(directory).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
            created = true;
        }
        Err(_) => return Err(WalletTransactionPortError::ProvingFailed),
    }
    #[cfg(unix)]
    if created {
        fs::set_permissions(directory, {
            use std::os::unix::fs::PermissionsExt as _;
            fs::Permissions::from_mode(0o700)
        })
        .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    }
    Ok(())
}

fn ensure_cache_parent(root: &Path, parent: &Path) -> Result<(), WalletTransactionPortError> {
    let relative = parent
        .strip_prefix(root)
        .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return Err(WalletTransactionPortError::ProvingFailed);
        };
        current.push(component);
        let created = match fs::symlink_metadata(&current) {
            Ok(_) => false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt as _;
                    fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&current)
                        .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
                }
                #[cfg(not(unix))]
                fs::create_dir(&current).map_err(|_| WalletTransactionPortError::ProvingFailed)?;
                true
            }
            Err(_) => return Err(WalletTransactionPortError::ProvingFailed),
        };
        let metadata = fs::symlink_metadata(&current)
            .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(WalletTransactionPortError::ProvingFailed);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if created {
                fs::set_permissions(&current, fs::Permissions::from_mode(0o700))
                    .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
            } else if metadata.permissions().mode() & 0o077 != 0 {
                return Err(WalletTransactionPortError::ProvingFailed);
            }
        }
    }
    Ok(())
}

fn audit_cache(directory: &Path) -> Result<u64, WalletTransactionPortError> {
    fn walk(
        path: &Path,
        entries: &mut usize,
        total: &mut u64,
    ) -> Result<(), WalletTransactionPortError> {
        for entry in fs::read_dir(path).map_err(|_| WalletTransactionPortError::ProvingFailed)? {
            let entry = entry.map_err(|_| WalletTransactionPortError::ProvingFailed)?;
            *entries = entries
                .checked_add(1)
                .ok_or(WalletTransactionPortError::ProvingFailed)?;
            if *entries > MAX_CACHE_ENTRIES {
                return Err(WalletTransactionPortError::ProvingFailed);
            }
            let metadata = fs::symlink_metadata(entry.path())
                .map_err(|_| WalletTransactionPortError::ProvingFailed)?;
            if metadata.file_type().is_symlink() {
                return Err(WalletTransactionPortError::ProvingFailed);
            }
            if metadata.is_dir() {
                walk(&entry.path(), entries, total)?;
            } else if metadata.is_file() {
                *total = total
                    .checked_add(metadata.len())
                    .ok_or(WalletTransactionPortError::ProvingFailed)?;
                if *total > MAX_CACHE_BYTES {
                    return Err(WalletTransactionPortError::ProvingFailed);
                }
            } else {
                return Err(WalletTransactionPortError::ProvingFailed);
            }
        }
        Ok(())
    }

    let mut entries = 0;
    let mut total = 0;
    walk(directory, &mut entries, &mut total)?;
    Ok(total)
}

fn ensure_not_cancelled(cancellation: &AtomicBool) -> Result<(), WalletTransactionPortError> {
    if cancellation.load(Ordering::Acquire) {
        Err(WalletTransactionPortError::SubmissionCancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{io, sync::atomic::AtomicBool};

    use super::*;
    use futures::{executor::block_on, stream};

    fn isolated_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("oxid-local-proving-{name}-{}", std::process::id()))
    }

    #[test]
    fn native_resolution_only_selects_the_requested_builtin_family() {
        for (key, family, stem) in [
            ("midnight/dust/spend", "dust/", "spend"),
            ("midnight/zswap/spend", "zswap/", "spend"),
            ("midnight/zswap/output", "zswap/", "output"),
            ("midnight/zswap/sign", "zswap/", "sign"),
        ] {
            let artifacts = built_in_artifacts(key).collect::<Vec<_>>();
            assert_eq!(artifacts.len(), 3, "{key}");
            for artifact in artifacts {
                assert!(artifact.name.starts_with(family));
                assert!(artifact.name.rsplit('/').next().unwrap().starts_with(stem));
                assert_ne!(artifact.hash, [0; 32]);
            }
        }
        assert_eq!(built_in_artifacts("application/example").count(), 0);
        assert_eq!(built_in_artifacts("midnight/dust/unsupported").count(), 0);
        assert!(supported_parameters(10).is_none());
        for k in 11..=15 {
            let parameter = supported_parameters(k).unwrap();
            assert_eq!(parameter.name, format!("bls_midnight_2p{k}"));
            assert_ne!(parameter.hash, [0; 32]);
        }
        assert!(supported_parameters(16).is_none());
    }

    #[derive(Default)]
    struct ProvingDiagnostics(std::sync::Mutex<Vec<DiagnosticCode>>);

    impl DiagnosticEventSinkPort for ProvingDiagnostics {
        fn record(&self, code: DiagnosticCode, _: DiagnosticSeverity) {
            self.0.lock().unwrap().push(code);
        }
    }

    #[test]
    fn transaction_without_proof_inputs_reuses_a_cold_or_reopened_cache() {
        use midnight_ledger::structure::{INITIAL_PARAMETERS, Intent};
        use midnight_storage::storage::HashMap as LedgerHashMap;

        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("proof-cache");
        let make_transaction = || {
            let intent = Intent::empty(
                &mut OsRng,
                midnight_base_crypto::time::Timestamp::from_secs(3600),
            );
            Transaction::from_intents("undeployed", LedgerHashMap::new().insert(1, intent))
        };
        let diagnostics = ProvingDiagnostics::default();
        let cancellation = AtomicBool::new(false);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for _ in 0..2 {
            let config = MidnightLocalProvingConfig::new(cache.clone()).unwrap();
            let outcome = runtime
                .block_on(prove_transaction(
                    make_transaction(),
                    &config,
                    None,
                    &INITIAL_PARAMETERS.cost_model.runtime_cost_model,
                    &cancellation,
                    &diagnostics,
                ))
                .unwrap();
            assert_eq!(outcome.transaction.intents().count(), 1);
            assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        }
        assert!(diagnostics.0.lock().unwrap().is_empty());

        let invalid_cache = directory.path().join("cache-is-a-file");
        fs::write(&invalid_cache, []).unwrap();
        let config = MidnightLocalProvingConfig::new(invalid_cache).unwrap();
        let result = runtime.block_on(prove_transaction(
            make_transaction(),
            &config,
            None,
            &INITIAL_PARAMETERS.cost_model.runtime_cost_model,
            &cancellation,
            &diagnostics,
        ));
        assert!(matches!(
            result,
            Err(WalletTransactionPortError::ProvingFailed)
        ));
        assert_eq!(
            *diagnostics.0.lock().unwrap(),
            [DiagnosticCode::MidnightLocalProverCacheFailed],
        );
    }

    #[test]
    fn configuration_requires_an_absolute_normalized_cache_path() {
        assert_eq!(
            MidnightLocalProvingConfig::new("relative/cache").err(),
            Some(MidnightLocalProvingConfigError::InvalidCacheDirectory)
        );
        assert_eq!(
            MidnightLocalProvingConfig::new(
                std::env::temp_dir().join("..").join("oxid-invalid-cache"),
            )
            .err(),
            Some(MidnightLocalProvingConfigError::InvalidCacheDirectory)
        );
        assert!(MidnightLocalProvingConfig::new(isolated_directory("valid")).is_ok());
        assert_eq!(
            MidnightLocalProvingConfigError::InvalidCacheDirectory.to_string(),
            "Midnight local proving cache must be an absolute app-private path"
        );
    }

    #[test]
    fn proving_metrics_expose_bounded_measurements() {
        let metrics = MidnightLocalProvingMetrics {
            circuit_k: 13,
            circuit_rows: 5_646,
            cache_bytes: 3_752_829,
            preparation_elapsed: Duration::from_millis(17),
            proving_elapsed: Duration::from_millis(311),
        };

        assert_eq!(metrics.circuit_k(), 13);
        assert_eq!(metrics.circuit_rows(), 5_646);
        assert_eq!(metrics.cache_bytes(), 3_752_829);
        assert_eq!(metrics.preparation_elapsed(), Duration::from_millis(17));
        assert_eq!(metrics.proving_elapsed(), Duration::from_millis(311));
        ensure_tls_provider().expect("the pinned rustls provider installs");
    }

    #[test]
    fn cold_artifact_fetch_identifies_oxid_and_authenticates_the_body() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let source =
                Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let client = http_client_builder_for(&source)
                .unwrap()
                .no_proxy()
                .build()
                .unwrap();
            let artifact = ExpectedArtifact {
                name: "fixture",
                hash: Sha256::digest(b"test").into(),
                maximum_bytes: 4,
            };
            let cancellation = AtomicBool::new(false);
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    lines.push(line);
                }
                assert!(lines.iter().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("user-agent")
                            && value.trim() == concat!("Oxid/", env!("CARGO_PKG_VERSION"))
                    })
                }));
                reader
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest",
                    )
                    .await
                    .unwrap();
            };
            let download =
                ensure_artifact(directory.path(), &client, &source, artifact, &cancellation);
            let (installed, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                futures::join!(download, server)
            })
            .await
            .expect("loopback request completes");
            installed.expect("the authenticated artifact is installed");
            drop(listener);
            ensure_artifact(directory.path(), &client, &source, artifact, &cancellation)
                .await
                .expect("a reopened authenticated cache requires no download");
            assert_eq!(
                validate_cached_artifact(&directory.path().join("fixture"), artifact),
                Ok(true)
            );
        });
    }

    #[test]
    fn a_truncated_download_stops_other_consumers_for_this_proof() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let source =
                Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let client = http_client_builder_for(&source)
                .unwrap()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap();
            let cancellation = AtomicBool::new(false);
            let diagnostics = ProvingDiagnostics::default();
            let parameters = MidnightDataProvider {
                fetch_mode: FetchMode::Synchronous,
                base_url: source.clone(),
                output_mode: OutputMode::Log,
                expected_data: Vec::new(),
                dir: directory.path().to_path_buf(),
            };
            let resolver = LocalArtifactResolver {
                directory: directory.path(),
                client: &client,
                source: &source,
                cancellation: &cancellation,
                diagnostics: &diagnostics,
                failure_recorded: AtomicBool::new(false),
                ledger: LedgerResolver::new(
                    ZswapResolver(parameters.clone()),
                    DustResolver(parameters),
                    Box::new(|_| Box::pin(async { Ok(None) })),
                ),
                fetch: tokio::sync::Mutex::new(()),
            };
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                reader
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabc",
                    )
                    .await
                    .unwrap();
            };
            let (first, second, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                futures::join!(resolver.get_params(11), resolver.get_params(11), server)
            })
            .await
            .expect("both callers return after the first failed download");
            assert!(first.is_err());
            assert!(second.is_err());
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "the second consumer must not issue another request"
            );
            assert_eq!(
                diagnostics.0.lock().unwrap().as_slice(),
                &[DiagnosticCode::MidnightLocalProverDownloadFailed],
            );
            assert_eq!(audit_cache(directory.path()), Ok(0));
        });
    }

    #[test]
    fn streamed_artifact_installation_is_authenticated_and_bounded() {
        let directory = isolated_directory("stream-success");
        let _ = fs::remove_dir_all(&directory);
        ensure_cache_directory(&directory).expect("isolated cache is created");
        let bytes = b"authenticated fixture";
        let artifact = ExpectedArtifact {
            name: "nested/fixture",
            hash: <[u8; 32]>::from(Sha256::digest(bytes)),
            maximum_bytes: 64,
        };
        let chunks = stream::iter([
            Ok::<_, io::Error>(bytes[..8].to_vec()),
            Ok(bytes[8..].to_vec()),
        ]);

        block_on(install_artifact_stream(
            &directory,
            artifact,
            Some(bytes.len() as u64),
            chunks,
            &AtomicBool::new(false),
        ))
        .expect("authenticated bounded stream installs");

        let destination = directory.join(artifact.name);
        assert_eq!(fs::read(&destination).expect("artifact is readable"), bytes);
        assert_eq!(validate_cached_artifact(&destination, artifact), Ok(true));
        assert_eq!(audit_cache(&directory), Ok(bytes.len() as u64));
        fs::remove_dir_all(directory).expect("isolated cache is removed");
    }

    #[test]
    fn streamed_artifact_installation_rejects_untrusted_inputs_without_residue() {
        struct Case {
            name: &'static str,
            content_length: Option<u64>,
            chunks: Vec<Result<Vec<u8>, io::Error>>,
            hash: [u8; 32],
            maximum_bytes: u64,
            cancelled: bool,
        }

        let cases = [
            Case {
                name: "declared-oversize",
                content_length: Some(5),
                chunks: vec![Ok(b"data".to_vec())],
                hash: <[u8; 32]>::from(Sha256::digest(b"data")),
                maximum_bytes: 4,
                cancelled: false,
            },
            Case {
                name: "streamed-oversize",
                content_length: None,
                chunks: vec![Ok(b"abc".to_vec()), Ok(b"de".to_vec())],
                hash: <[u8; 32]>::from(Sha256::digest(b"abcde")),
                maximum_bytes: 4,
                cancelled: false,
            },
            Case {
                name: "digest-mismatch",
                content_length: Some(4),
                chunks: vec![Ok(b"data".to_vec())],
                hash: [0; 32],
                maximum_bytes: 4,
                cancelled: false,
            },
            Case {
                name: "stream-error",
                content_length: None,
                chunks: vec![Err(io::Error::other("fixture stream failed"))],
                hash: [0; 32],
                maximum_bytes: 4,
                cancelled: false,
            },
            Case {
                name: "cancelled",
                content_length: None,
                chunks: vec![Ok(b"data".to_vec())],
                hash: <[u8; 32]>::from(Sha256::digest(b"data")),
                maximum_bytes: 4,
                cancelled: true,
            },
        ];

        for case in cases {
            let directory = isolated_directory(case.name);
            let _ = fs::remove_dir_all(&directory);
            ensure_cache_directory(&directory).expect("isolated cache is created");
            let artifact = ExpectedArtifact {
                name: "fixture",
                hash: case.hash,
                maximum_bytes: case.maximum_bytes,
            };
            let result = block_on(install_artifact_stream(
                &directory,
                artifact,
                case.content_length,
                stream::iter(case.chunks),
                &AtomicBool::new(case.cancelled),
            ));

            if case.cancelled {
                assert!(matches!(result, Err(ArtifactError::Cancelled)));
            } else {
                assert!(matches!(result, Err(ArtifactError::Download)));
            }
            assert!(!directory.join(artifact.name).exists());
            assert_eq!(audit_cache(&directory), Ok(0));
            fs::remove_dir_all(directory).expect("isolated cache is removed");
        }
    }

    #[test]
    fn cache_audit_rejects_oversized_and_symlinked_content() {
        let directory = isolated_directory("audit");
        let _ = fs::remove_dir_all(&directory);
        ensure_cache_directory(&directory).expect("isolated cache is created");
        let oversized = directory.join("oversized");
        let file = fs::File::create(&oversized).expect("test file is created");
        file.set_len(MAX_CACHE_BYTES + 1)
            .expect("sparse test file is sized");
        assert_eq!(
            audit_cache(&directory).err(),
            Some(WalletTransactionPortError::ProvingFailed)
        );
        fs::remove_file(oversized).expect("test file is removed");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&directory, directory.join("link")).expect("test symlink is created");
            assert_eq!(
                audit_cache(&directory).err(),
                Some(WalletTransactionPortError::ProvingFailed)
            );
        }
        fs::remove_dir_all(directory).expect("isolated cache is removed");
    }

    #[test]
    fn cached_artifacts_must_be_authenticated_and_owner_private() {
        let directory = isolated_directory("artifact");
        let _ = fs::remove_dir_all(&directory);
        ensure_cache_directory(&directory).expect("isolated cache is created");
        let artifact_path = directory.join("fixture");
        fs::write(&artifact_path, b"wrong bytes").expect("fixture is written");
        #[cfg(unix)]
        fs::set_permissions(&artifact_path, {
            use std::os::unix::fs::PermissionsExt as _;
            fs::Permissions::from_mode(0o600)
        })
        .expect("fixture is owner private");
        let expected = ExpectedArtifact {
            name: "fixture",
            hash: <[u8; 32]>::from(Sha256::digest(b"expected bytes")),
            maximum_bytes: 64,
        };
        assert_eq!(
            validate_cached_artifact(&artifact_path, expected).err(),
            Some(WalletTransactionPortError::ProvingFailed)
        );

        fs::write(&artifact_path, b"expected bytes").expect("fixture is corrected");
        #[cfg(unix)]
        fs::set_permissions(&artifact_path, {
            use std::os::unix::fs::PermissionsExt as _;
            fs::Permissions::from_mode(0o600)
        })
        .expect("fixture stays owner private");
        assert_eq!(validate_cached_artifact(&artifact_path, expected), Ok(true));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&artifact_path, fs::Permissions::from_mode(0o644))
                .expect("fixture permissions change");
            assert_eq!(
                validate_cached_artifact(&artifact_path, expected).err(),
                Some(WalletTransactionPortError::ProvingFailed)
            );
        }
        fs::remove_dir_all(directory).expect("isolated cache is removed");
    }

    #[cfg(unix)]
    #[test]
    fn cache_directories_and_nested_parents_must_be_owner_private_and_real() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let directory = isolated_directory("directory-security");
        let _ = fs::remove_dir_all(&directory);
        ensure_cache_directory(&directory).expect("isolated cache is created");
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))
            .expect("test permissions change");
        assert_eq!(
            ensure_cache_directory(&directory).err(),
            Some(WalletTransactionPortError::ProvingFailed)
        );
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .expect("test permissions are restored");

        let outside = isolated_directory("directory-security-outside");
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir(&outside).expect("outside directory is created");
        symlink(&outside, directory.join("nested")).expect("test symlink is created");
        assert_eq!(
            ensure_cache_parent(&directory, &directory.join("nested/child")).err(),
            Some(WalletTransactionPortError::ProvingFailed)
        );
        assert_eq!(
            ensure_cache_parent(&directory, &outside).err(),
            Some(WalletTransactionPortError::ProvingFailed)
        );

        fs::remove_dir_all(directory).expect("isolated cache is removed");
        fs::remove_dir_all(outside).expect("outside fixture is removed");
    }

    #[test]
    fn cancellation_fails_before_network_or_proving_work() {
        let cancellation = AtomicBool::new(true);
        assert_eq!(
            ensure_not_cancelled(&cancellation).err(),
            Some(WalletTransactionPortError::SubmissionCancelled)
        );
    }
}
