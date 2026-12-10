use std::sync::{Arc, Mutex};

use crate::ZeroizingHolderProofJwt;

use oxid_identity_application::{
    AcceptedCredentialIssuanceContext, AcceptedCredentialIssuanceFlow,
    CredentialIssuanceAuthorityPort, CredentialIssuanceClockPort, CredentialIssuanceFlowError,
    CredentialIssuanceFlowService, DidDocumentMetadataView, DidDocumentView, DidOperationError,
    DidRecordQuery, DidRecordView, DidRefreshAvailability, PublicJwkView, VerificationMethodView,
    VerificationRelationshipView,
};
use oxid_identity_domain::{IdentityProfileId, MidnightDid};
use oxid_protocol_application::{
    CredentialHolderProofPort, HolderProofError, HolderProofFuture, HolderProofJwt,
    PrepareIssuanceRequest,
};
use oxid_protocol_domain::ProtocolProfileId;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

use super::*;

#[cfg(feature = "development-dynamic-preprod-issuers")]
#[test]
fn dynamic_preprod_urls_are_exact_tenant_scoped_and_public_only() {
    let issuer = validate_dynamic_public_issuer("https://issuer.example/tenant/pat")
        .expect("canonical tenant issuer");
    assert_eq!(
        well_known_url(&issuer, "openid-credential-issuer")
            .expect("issuer discovery")
            .as_str(),
        "https://issuer.example/.well-known/openid-credential-issuer/tenant/pat"
    );
    assert_eq!(
        well_known_url(&issuer, "oauth-authorization-server")
            .expect("authorization discovery")
            .as_str(),
        "https://issuer.example/.well-known/oauth-authorization-server/tenant/pat"
    );
    assert!(
        validate_dynamic_endpoint("https://issuer.example/tenant/pat/api/credentials", &issuer)
            .is_ok()
    );
    for endpoint in [
        "https://issuer.example/tenant/other/api/credentials",
        "https://other.example/tenant/pat/api/credentials",
        "https://issuer.example/tenant/pat/api/credentials?forward=1",
    ] {
        assert!(
            validate_dynamic_endpoint(endpoint, &issuer).is_err(),
            "{endpoint}"
        );
    }
    for issuer in [
        "http://issuer.example",
        "https://127.0.0.1",
        "https://issuer.localhost",
        "https://issuer.example/tenant/../other",
        "https://issuer.example/tenant/pat/",
    ] {
        assert!(validate_dynamic_public_issuer(issuer).is_err(), "{issuer}");
    }
    for address in [
        "127.0.0.1",
        "10.0.0.1",
        "100.64.0.1",
        "169.254.1.1",
        "192.168.1.1",
        "::1",
        "fd00::1",
        "fe80::1",
        "2001:db8::1",
    ] {
        assert!(
            !address_is_public(address.parse().expect("IP")),
            "{address}"
        );
    }
    assert!(address_is_public("93.184.216.34".parse().expect("IP")));
    assert!(address_is_public(
        "2606:2800:220:1:248:1893:25c8:1946".parse().expect("IP")
    ));
}

#[cfg(feature = "development-dynamic-preprod-issuers")]
#[test]
fn dynamic_admission_factory_is_preprod_only_and_offer_parsing_is_passive() {
    let admitted = |network| {
        let manifest = public_deployment(network);
        let bytes = serde_json::to_vec(&manifest).expect("manifest");
        PortalDeploymentManifest::from_public_bytes(
            &bytes,
            &sha256_hex(&bytes),
            network,
            &format!("{}{ISSUER_METADATA_PATH}", manifest.issuer_origin),
            &manifest.issuer_resolver_origin,
        )
        .expect("authenticated public manifest")
    };
    let preprod = PortalOid4vciClientFactory::new(admitted(MidnightNetwork::Preprod))
        .expect("factory")
        .with_development_dynamic_preprod_issuers();
    assert!(preprod.is_ok());
    let preview = PortalOid4vciClientFactory::new(admitted(MidnightNetwork::Preview))
        .expect("factory")
        .with_development_dynamic_preprod_issuers();
    assert!(matches!(
        preview,
        Err(PortalDeploymentManifestError::DynamicIssuerUnavailable)
    ));

    let offered = "https://pat.example/tenant";
    let parsed = parse_supported_portal_offer(&offer(offered)).expect("supported passive offer");
    assert_eq!(parsed.issuer, offered);
    assert_eq!(parsed.configuration_ids, [PORTAL_CONFIGURATION_ID]);
}

#[cfg(feature = "development-dynamic-preprod-issuers")]
#[test]
fn dynamic_authorization_metadata_keeps_token_in_the_exact_tenant() {
    let issuer = "https://issuer.example/tenant/pat";
    let valid = json!({
        "grant_types_supported": [PRE_AUTHORIZED_GRANT],
        "issuer": issuer,
        "pre-authorized_grant_anonymous_access_supported": true,
        "token_endpoint": "https://issuer.example/tenant/pat/api/token"
    });
    assert_eq!(
        parse_dynamic_authorization_metadata(valid.to_string().as_bytes(), issuer),
        Ok("https://issuer.example/tenant/pat/api/token".to_owned())
    );
    let switched = json!({
        "grant_types_supported": [PRE_AUTHORIZED_GRANT],
        "issuer": issuer,
        "pre-authorized_grant_anonymous_access_supported": true,
        "token_endpoint": "https://issuer.example/tenant/other/api/token"
    });
    assert!(parse_dynamic_authorization_metadata(switched.to_string().as_bytes(), issuer).is_err());
}

#[test]
fn deployment_resolver_base_accepts_the_exact_tailnet_prefix() {
    assert_eq!(
        validate_origin("https://oxid-demo.tail1234.ts.net:9443"),
        Ok(())
    );
    assert_eq!(
        validate_resolver_base("https://oxid-demo.tail1234.ts.net:9443/issuer-resolver"),
        Ok(())
    );
}

const HOLDER_DID: &str =
    "did:midnight:undeployed:1111111111111111111111111111111111111111111111111111111111111111";
const AUTH_METHOD: &str =
    "did:midnight:undeployed:1111111111111111111111111111111111111111111111111111111111111111#auth";
const BINDING_METHOD: &str = "did:midnight:undeployed:1111111111111111111111111111111111111111111111111111111111111111#assert";
const POSITIVE_ROOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../fixtures/laceid-portal/76e8edf394a4cb37ca822037272d543c68f25f71/openid4vci-final"
);
const FIXTURE_HOLDER_DID: &str = "did:example:synthetic-holder";
const FIXTURE_BINDING_METHOD: &str = "did:example:synthetic-holder#assert";

struct Proof;

struct IssuanceClock;
impl CredentialIssuanceClockPort for IssuanceClock {
    fn now(&self) -> Result<oxid_foundation::UnixTimestampMillis, CredentialIssuanceFlowError> {
        Ok(oxid_foundation::UnixTimestampMillis::new(1))
    }
}

fn authority(profile: &ProtocolProfileId, session_id: &str) -> AcceptedCredentialIssuanceFlow {
    CredentialIssuanceFlowService::new(Arc::new(IssuanceClock))
        .mint(AcceptedCredentialIssuanceContext::new(
            IdentityProfileId::parse(profile.as_str().to_owned()).expect("identity profile"),
            MidnightDid::parse(HOLDER_DID).expect("authority DID"),
            AUTH_METHOD.to_owned(),
            OID4VCI_CREDENTIAL_ISSUANCE_FLOW_ID,
            session_id,
        ))
        .expect("authority")
}

impl CredentialHolderProofPort for Proof {
    fn create<'a>(&'a self, request: HolderProofRequest<'a>) -> HolderProofFuture<'a> {
        Box::pin(async move {
            if request.holder_did == HOLDER_DID
                && request.method_id == AUTH_METHOD
                && !request.nonce.is_empty()
            {
                Ok(Box::new(ZeroizingHolderProofJwt(Zeroizing::new(
                    "SYNTHETIC.JWT.PROOF".to_owned(),
                ))) as Box<dyn HolderProofJwt>)
            } else {
                Err(HolderProofError::Rejected)
            }
        })
    }
}

struct Did;

impl GetDidRecordUseCase for Did {
    fn execute(&self, query: DidRecordQuery) -> Result<DidRecordView, DidOperationError> {
        let did = query.did;
        let network = MidnightDid::parse(did.as_str())
            .expect("fixture DID")
            .network();
        let auth_method = format!("{did}#auth");
        let binding_method = format!("{did}#assert");
        Ok(DidRecordView {
            local_details: None,
            refresh_availability: DidRefreshAvailability::Unavailable,
            document: DidDocumentView {
                contexts: vec![],
                id: did.clone(),
                network: network.as_str().to_owned(),
                also_known_as: vec![],
                verification_methods: vec![
                    VerificationMethodView {
                        id: auth_method.clone(),
                        controller: did.clone(),
                        public_key_jwk: PublicJwkView {
                            key_type: "OKP".to_owned(),
                            curve: "Ed25519".to_owned(),
                            x: general_purpose::URL_SAFE_NO_PAD.encode([3_u8; 32]),
                            y: None,
                        },
                    },
                    VerificationMethodView {
                        id: binding_method.clone(),
                        controller: did,
                        public_key_jwk: PublicJwkView {
                            key_type: "EC".to_owned(),
                            curve: "Jubjub".to_owned(),
                            x: general_purpose::URL_SAFE_NO_PAD.encode([4_u8; 32]),
                            y: Some(general_purpose::URL_SAFE_NO_PAD.encode([5_u8; 32])),
                        },
                    },
                ],
                relationships: vec![
                    VerificationRelationshipView {
                        relationship: "authentication".to_owned(),
                        method_ids: vec![auth_method.clone()],
                    },
                    VerificationRelationshipView {
                        relationship: "assertionMethod".to_owned(),
                        method_ids: vec![binding_method.clone()],
                    },
                ],
                services: vec![],
            },
            document_metadata: DidDocumentMetadataView {
                created: None,
                updated: None,
                deactivated: Some(false),
                version_id: None,
                next_update: None,
                next_version_id: None,
                equivalent_ids: vec![],
                canonical_id: None,
            },
            content_type: None,
            source: "managed".to_owned(),
            managed_method_ids: vec![auth_method, binding_method],
        })
    }
}

struct Decoder;

impl PortalCredentialMaterialDecoder for Decoder {
    fn decode(
        &self,
        signed_credential: &[u8],
        private_json: &[u8],
        expected_binding_method: &str,
    ) -> Result<Vec<u8>, PortalCredentialMaterialError> {
        if signed_credential == b"synthetic-signed-bytes"
            && private_json == br#"{"synthetic":"private-parts-contract-value"}"#
            && matches!(
                expected_binding_method,
                BINDING_METHOD | FIXTURE_BINDING_METHOD
            )
        {
            Ok(b"decoded-private".to_vec())
        } else {
            Err(PortalCredentialMaterialError::Invalid)
        }
    }
}

struct UnavailableDecoder;

impl PortalCredentialMaterialDecoder for UnavailableDecoder {
    fn decode(
        &self,
        _: &[u8],
        _: &[u8],
        _: &str,
    ) -> Result<Vec<u8>, PortalCredentialMaterialError> {
        Err(PortalCredentialMaterialError::Unavailable)
    }
}

fn deployment(origin: &str) -> PortalDeploymentManifest {
    let jwk = PortalPublicJwk {
        curve: "Jubjub".to_owned(),
        key_type: "EC".to_owned(),
        x: general_purpose::URL_SAFE_NO_PAD.encode([7_u8; 32]),
        y: general_purpose::URL_SAFE_NO_PAD.encode([9_u8; 32]),
    };
    let jwk_digest = sha256_hex(&serde_json::to_vec(&jwk).expect("jwk"));
    let manifest = PortalDeploymentManifest {
            integration_commit: PORTAL_INTEGRATION_COMMIT.to_owned(),
            integration_tree: PORTAL_INTEGRATION_TREE.to_owned(),
            issuer_did: "did:midnight:undeployed:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            issuer_jubjub_jwk: jwk,
            issuer_jubjub_jwk_sha256: jwk_digest,
            issuer_method: "did:midnight:undeployed:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef#key-assert".to_owned(),
            issuer_origin: origin.to_owned(),
            issuer_resolver_origin: origin.to_owned(),
            provenance_sha256: PORTAL_PROVENANCE_SHA256.to_owned(),
            schema: "oxid-portal-deployment-v3".to_owned(),
            routes: PortalManifestRoutes::Local,
        };
    let bytes = serde_json::to_vec(&manifest).expect("manifest");
    PortalDeploymentManifest::from_bytes(&bytes, &sha256_hex(&bytes)).expect("deployment")
}

fn public_deployment(network: MidnightNetwork) -> PortalDeploymentManifest {
    let mut manifest = deployment("http://127.0.0.1:18090");
    manifest.integration_commit = LEDGER9_SOURCE.commit.to_owned();
    manifest.integration_tree = LEDGER9_SOURCE.tree.to_owned();
    manifest.provenance_sha256 = LEDGER9_SOURCE.provenance_sha256.to_owned();
    manifest.issuer_did = format!("did:midnight:{}:{}", network.as_str(), "ba".repeat(32));
    manifest.issuer_method = format!("{}#key-assert", manifest.issuer_did);
    manifest.issuer_origin = "https://issuer.example.test".to_owned();
    manifest.issuer_resolver_origin = "https://resolver.example.test/issuer".to_owned();
    manifest
}

#[test]
fn admits_public_ledger9_manifest_only_against_exact_signed_inputs() {
    for network in [MidnightNetwork::Preview, MidnightNetwork::Preprod] {
        let manifest = public_deployment(network);
        let bytes = serde_json::to_vec(&manifest).expect("canonical manifest");
        let digest = sha256_hex(&bytes);
        let issuer_metadata = format!("{}{ISSUER_METADATA_PATH}", manifest.issuer_origin);
        let resolver = manifest.issuer_resolver_origin.as_str();
        let parse = |expected_digest: &str, network, metadata: &str, resolver: &str| {
            PortalDeploymentManifest::from_public_bytes(
                &bytes,
                expected_digest,
                network,
                metadata,
                resolver,
            )
        };
        let admitted = parse(digest.as_str(), network, &issuer_metadata, resolver)
            .expect("trusted public manifest");
        assert!(admitted.uses_ledger9_jubjub_jwk());
        assert!(admitted.is_public_network());
        assert!(!admitted.is_ledger9_tailnet());
        assert_eq!(admitted.issuer_did(), manifest.issuer_did);
        assert!(PortalOid4vciClientFactory::new(admitted).is_ok());

        assert_eq!(
            parse(&"00".repeat(32), network, &issuer_metadata, resolver),
            Err(PortalDeploymentManifestError::DigestMismatch)
        );
        let other_network = if network == MidnightNetwork::Preview {
            MidnightNetwork::Preprod
        } else {
            MidnightNetwork::Preview
        };
        assert_eq!(
            parse(&digest, other_network, &issuer_metadata, resolver),
            Err(PortalDeploymentManifestError::InvalidIssuer)
        );
        assert_eq!(
            parse(
                &digest,
                MidnightNetwork::Mainnet,
                &issuer_metadata,
                resolver
            ),
            Err(PortalDeploymentManifestError::InvalidIssuer)
        );
        for (metadata, did_resolver) in [
            (
                "https://elsewhere.example.test/.well-known/openid-credential-issuer",
                resolver,
            ),
            (
                "https://issuer.example.test/not-the-metadata-route",
                resolver,
            ),
            (
                &issuer_metadata,
                "https://resolver.example.test/another-issuer",
            ),
        ] {
            assert_eq!(
                parse(&digest, network, metadata, did_resolver),
                Err(PortalDeploymentManifestError::InvalidOrigin)
            );
        }
        assert_eq!(
            PortalDeploymentManifest::from_bytes(&bytes, &digest),
            Err(PortalDeploymentManifestError::InvalidOrigin)
        );
    }
}

#[test]
fn public_admission_rejects_legacy_provenance_and_local_routes() {
    let network = MidnightNetwork::Preview;
    let parse = |manifest: &PortalDeploymentManifest| {
        let bytes = serde_json::to_vec(manifest).expect("canonical manifest");
        PortalDeploymentManifest::from_public_bytes(
            &bytes,
            &sha256_hex(&bytes),
            network,
            &format!("{}{ISSUER_METADATA_PATH}", manifest.issuer_origin),
            &manifest.issuer_resolver_origin,
        )
    };
    let mut manifest = public_deployment(network);
    manifest.integration_commit = BUNDLED_SOURCE.commit.to_owned();
    manifest.integration_tree = BUNDLED_SOURCE.tree.to_owned();
    manifest.provenance_sha256 = BUNDLED_SOURCE.provenance_sha256.to_owned();
    assert_eq!(
        parse(&manifest),
        Err(PortalDeploymentManifestError::SourceLockMismatch)
    );

    for origin in [
        "http://127.0.0.1:8090",
        "https://127.0.0.1",
        "https://[::1]",
        "https://issuer.localhost.",
    ] {
        let mut manifest = public_deployment(network);
        manifest.issuer_origin = origin.to_owned();
        assert_eq!(
            parse(&manifest),
            Err(PortalDeploymentManifestError::InvalidOrigin)
        );
    }
}

fn offer(origin: &str) -> String {
    let embedded = json!({
        "credential_issuer": origin,
        "credential_configuration_ids": [PORTAL_CONFIGURATION_ID],
        "grants": {PRE_AUTHORIZED_GRANT: {"pre-authorized_code": "SECRET_CODE"}}
    });
    let mut url = Url::parse("openid-credential-offer://").expect("offer URL");
    url.query_pairs_mut()
        .append_pair("credential_offer", &embedded.to_string());
    url.into()
}

fn response_for(path: &str, origin: &str) -> String {
    match path {
            "/.well-known/openid-credential-issuer" => json!({
                "authorization_servers": [origin],
                "credential_configurations_supported": {
                    PORTAL_CONFIGURATION_ID: {
                        "credential_metadata": {"display": [{"locale":"en","name":"Digital Passport"}]},
                        "cryptographic_binding_methods_supported": ["did"],
                        "format": PORTAL_FORMAT,
                        "proof_types_supported": {"jwt":{"proof_signing_alg_values_supported":["EdDSA","ES256"]}},
                        "scope": "digital-passport"
                    }
                },
                "credential_endpoint": format!("{origin}/api/issuer/credentials"),
                "credential_issuer": origin,
                "nonce_endpoint": format!("{origin}/api/issuer/nonce")
            }).to_string(),
            "/.well-known/oauth-authorization-server" => json!({
                "grant_types_supported": [PRE_AUTHORIZED_GRANT],
                "issuer": origin,
                "pre-authorized_grant_anonymous_access_supported": true,
                "token_endpoint": format!("{origin}/api/issuer/token")
            }).to_string(),
            "/api/issuer/token" => json!({
                "access_token":"SECRET_ACCESS_TOKEN","expires_in":300,"token_type":"Bearer"
            }).to_string(),
            "/api/issuer/nonce" => json!({"c_nonce":"SECRET_NONCE","c_nonce_expires_in":300}).to_string(),
            "/api/issuer/credentials" => json!({"credentials":[{
                "credential": general_purpose::URL_SAFE_NO_PAD.encode(b"synthetic-signed-bytes"),
                "midnight": {
                    "credentialFamily": PORTAL_FAMILY,
                    "credentialPrivateParts":{"synthetic":"private-parts-contract-value"},
                    "credentialProof":{"encoding":PORTAL_ENCODING,"payload":general_purpose::URL_SAFE_NO_PAD.encode(b"synthetic-proof")},
                    "encoding":PORTAL_ENCODING,
                    "expiresAt":"2030-12-15T00:00:00Z",
                    "hasExpiration":true,
                    "holderBinding":{"challenge":"SECRET_NONCE","holderDidMethod":{"did":HOLDER_DID,"keyType":"jubjub","methodId":BINDING_METHOD},"method":"explicit_did_method"},
                    "schemaId":PORTAL_SCHEMA_ID,"schemaVersion":PORTAL_SCHEMA_VERSION
                }
            }]}).to_string(),
            _ => panic!("unexpected request path"),
        }
}

async fn spawn_server(
    requests: usize,
    status: StatusCode,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("address");
    let origin = format!("http://{address}");
    let journal = Arc::new(Mutex::new(Vec::new()));
    let task_origin = origin.clone();
    let task_journal = Arc::clone(&journal);
    let task = tokio::spawn(async move {
        for _ in 0..requests {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut bytes = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                let read = socket.read(&mut buffer).await.expect("read");
                assert_ne!(read, 0, "complete request headers");
                bytes.extend_from_slice(&buffer[..read]);
                if let Some(position) = bytes.windows(4).position(|value| value == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let headers = std::str::from_utf8(&bytes[..header_end]).expect("headers");
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            while bytes.len() - header_end < content_length {
                let read = socket.read(&mut buffer).await.expect("body");
                assert_ne!(read, 0, "complete request body");
                bytes.extend_from_slice(&buffer[..read]);
            }
            let request = String::from_utf8(bytes).expect("request UTF-8");
            let first = request.lines().next().expect("request line");
            let path = first.split_whitespace().nth(1).expect("path").to_owned();
            task_journal.lock().expect("journal").push(request);
            let body = if status == StatusCode::OK {
                response_for(&path, &task_origin)
            } else {
                "HOSTILE_SECRET_RESPONSE_BODY".to_owned()
            };
            let location = if status.is_redirection() {
                format!("Location: {task_origin}/redirected\r\n")
            } else {
                String::new()
            };
            let response = format!(
                "HTTP/1.1 {} {}\r\n{location}Content-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("Error"),
                body.len(),
                body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("response");
        }
    });
    (origin, journal, task)
}

fn protocol(origin: &str) -> PortalOid4vciClient {
    PortalOid4vciClient::new(
        deployment(origin),
        Arc::new(Proof),
        Arc::new(Did),
        Arc::new(Decoder),
    )
    .expect("client")
}

#[test]
fn exact_public_positive_and_negative_profile_fixtures_are_final_only() {
    let offer = std::fs::read_to_string(format!("{POSITIVE_ROOT}/positive/credential-offer.txt"))
        .expect("offer");
    parse_portal_offer(offer.trim(), "https://issuer.example").expect("positive offer");
    let issuer = std::fs::read(format!(
        "{POSITIVE_ROOT}/positive/credential-issuer-metadata.json"
    ))
    .expect("issuer metadata");
    validate_portal_issuer_metadata_shape(&issuer).expect("exact positive issuer metadata shape");
    let issuer = parse_issuer_metadata(&issuer, EndpointPolicy::StandaloneLoopback)
        .expect("positive issuer metadata");
    validate_portal_endpoint(
        &issuer.credential_endpoint,
        "https://issuer.example",
        "/api/issuer/credentials",
    )
    .expect("credential endpoint");
    let authorization = std::fs::read(format!(
        "{POSITIVE_ROOT}/positive/authorization-server-metadata.json"
    ))
    .expect("authorization metadata");
    parse_portal_authorization_metadata(&authorization, "https://issuer.example")
        .expect("positive authorization metadata");
    let response = std::fs::read(format!("{POSITIVE_ROOT}/positive/credential-response.json"))
        .expect("credential response");
    let issued = parse_portal_credential_response(
        &response,
        FIXTURE_HOLDER_DID,
        FIXTURE_BINDING_METHOD,
        "SYNTHETIC_NONCE",
        &Decoder,
    )
    .expect("positive credential response");
    assert_eq!(issued.signed_bytes, b"synthetic-signed-bytes");
    assert_eq!(issued.detached_proof, Some(b"synthetic-proof".to_vec()));
    assert_eq!(issued.private_material, Some(b"decoded-private".to_vec()));

    for negative in ["legacy-singular-response.json", "malformed-proof.json"] {
        let bytes = std::fs::read(format!("{POSITIVE_ROOT}/negative/{negative}"))
            .expect("negative fixture");
        assert!(
            parse_portal_credential_response(
                &bytes,
                FIXTURE_HOLDER_DID,
                FIXTURE_BINDING_METHOD,
                "SYNTHETIC_NONCE",
                &Decoder
            )
            .is_err()
        );
    }
}

#[test]
fn credential_response_rejects_duplicate_fields_and_preserves_decoder_errors() {
    let response = std::fs::read(format!("{POSITIVE_ROOT}/positive/credential-response.json"))
        .expect("credential response");
    let duplicate = String::from_utf8(response.clone())
        .expect("fixture UTF-8")
        .replacen(
            "\"credentials\": [",
            "\"credentials\": [],\"credentials\": [",
            1,
        );
    assert!(
        parse_portal_credential_response(
            duplicate.as_bytes(),
            FIXTURE_HOLDER_DID,
            FIXTURE_BINDING_METHOD,
            "SYNTHETIC_NONCE",
            &Decoder,
        )
        .is_err()
    );
    assert_eq!(
        parse_portal_credential_response(
            &vec![b' '; MAX_CREDENTIAL_BYTES + 1],
            FIXTURE_HOLDER_DID,
            FIXTURE_BINDING_METHOD,
            "SYNTHETIC_NONCE",
            &Decoder,
        ),
        Err(IssuanceProtocolError::InvalidCredentialResponse),
    );

    let too_deep = String::from_utf8(response.clone())
        .expect("fixture UTF-8")
        .replacen(
            r#""private-parts-contract-value""#,
            &format!(
                "{}0{}",
                "[".repeat(super::super::MAX_JSON_DEPTH),
                "]".repeat(super::super::MAX_JSON_DEPTH)
            ),
            1,
        );
    assert_eq!(
        parse_portal_credential_response(
            too_deep.as_bytes(),
            FIXTURE_HOLDER_DID,
            FIXTURE_BINDING_METHOD,
            "SYNTHETIC_NONCE",
            &Decoder,
        ),
        Err(IssuanceProtocolError::InvalidCredentialResponse),
    );
    assert_eq!(
        parse_portal_credential_response(
            &response,
            FIXTURE_HOLDER_DID,
            FIXTURE_BINDING_METHOD,
            "SYNTHETIC_NONCE",
            &UnavailableDecoder,
        ),
        Err(IssuanceProtocolError::ProtectionUnavailable),
    );
}

#[tokio::test]
async fn well_formed_offer_for_another_issuer_never_contacts_configured_issuer() {
    let (origin, journal, server) = spawn_server(2, StatusCode::OK).await;
    let client = protocol(&origin);
    let offered_origin = "https://other-issuer.example";
    let other_offer = offer(offered_origin);

    parse_portal_offer(&other_offer, offered_origin).expect("well-formed Portal offer");
    let result = client
        .prepare(PrepareIssuanceRequest {
            profile_id: ProtocolProfileId::parse("profile_1").expect("profile"),
            offer: other_offer,
        })
        .await;

    assert_eq!(
        result.expect_err("another issuer is unconfigured"),
        IssuanceProtocolError::IssuerNotConfigured
    );
    assert!(journal.lock().expect("journal").is_empty());
    assert!(client.sessions().expect("sessions").is_empty());
    server.abort();
}

#[tokio::test]
async fn request_sequence_is_exact_and_refusal_makes_no_secret_posts() {
    let (origin, journal, server) = spawn_server(2, StatusCode::OK).await;
    let client = protocol(&origin);
    let profile = ProtocolProfileId::parse("profile_1").expect("profile");
    let prepared = client
        .prepare(PrepareIssuanceRequest {
            profile_id: profile,
            offer: offer(&origin),
        })
        .await
        .expect("prepare");
    client.discard(&prepared.id).expect("discard");
    server.await.expect("server");
    let journal = journal.lock().expect("journal");
    assert_eq!(journal.len(), 2);
    assert!(journal[0].starts_with("GET /.well-known/openid-credential-issuer "));
    assert!(journal[1].starts_with("GET /.well-known/oauth-authorization-server "));
    assert!(
        journal
            .iter()
            .all(|request| !request.contains("SECRET_CODE"))
    );
}

#[tokio::test]
async fn unmanaged_authentication_is_rejected_before_token_nonce_or_credential_calls() {
    let (origin, journal, server) = spawn_server(2, StatusCode::OK).await;
    let client = protocol(&origin);
    let profile = ProtocolProfileId::parse("profile_1").expect("profile");
    let prepared = client
        .prepare(PrepareIssuanceRequest {
            profile_id: profile.clone(),
            offer: offer(&origin),
        })
        .await
        .expect("prepare");
    let error = client
        .issue(ProtocolIssueRequest {
            authority: authority(&profile, prepared.id.as_str()),
            profile_id: profile,
            issuance_id: prepared.id,
            holder_did: HOLDER_DID.to_owned(),
            method_id: "did:example:synthetic-holder#unmanaged".to_owned(),
            holder_binding_method_id: BINDING_METHOD.to_owned(),
        })
        .await
        .expect_err("unmanaged authentication method must fail");
    assert_eq!(error, IssuanceProtocolError::InvalidProof);
    server.await.expect("server");
    assert_eq!(journal.lock().expect("journal").len(), 2);
}

#[tokio::test]
async fn wrong_network_holder_is_rejected_before_secret_posts() {
    let (origin, journal, server) = spawn_server(2, StatusCode::OK).await;
    let client = protocol(&origin);
    let profile = ProtocolProfileId::parse("profile_1").expect("profile");
    let prepared = client
        .prepare(PrepareIssuanceRequest {
            profile_id: profile.clone(),
            offer: offer(&origin),
        })
        .await
        .expect("prepare");
    let error = client
        .issue(ProtocolIssueRequest {
            authority: authority(&profile, prepared.id.as_str()),
            profile_id: profile,
            issuance_id: prepared.id,
            holder_did: HOLDER_DID.replacen(":undeployed:", ":preview:", 1),
            method_id: AUTH_METHOD.replacen(":undeployed:", ":preview:", 1),
            holder_binding_method_id: BINDING_METHOD.replacen(":undeployed:", ":preview:", 1),
        })
        .await
        .expect_err("holder DID from another network must fail");
    assert_eq!(error, IssuanceProtocolError::HolderNetworkMismatch);
    assert!(client.sessions().expect("sessions").is_empty());
    server.await.expect("server");
    assert_eq!(journal.lock().expect("journal").len(), 2);
}

#[tokio::test]
async fn exact_http_flow_uses_form_token_post_nonce_managed_proof_and_distinct_jubjub_binding() {
    let (origin, journal, server) = spawn_server(5, StatusCode::OK).await;
    let client = protocol(&origin);
    let profile = ProtocolProfileId::parse("profile_1").expect("profile");
    let prepared = client
        .prepare(PrepareIssuanceRequest {
            profile_id: profile.clone(),
            offer: offer(&origin),
        })
        .await
        .expect("prepare");
    let issued = client
        .issue(ProtocolIssueRequest {
            authority: authority(&profile, prepared.id.as_str()),
            profile_id: profile,
            issuance_id: prepared.id,
            holder_did: HOLDER_DID.to_owned(),
            method_id: AUTH_METHOD.to_owned(),
            holder_binding_method_id: BINDING_METHOD.to_owned(),
        })
        .await
        .expect("issue");
    server.await.expect("server");
    assert_eq!(issued.signed_bytes, b"synthetic-signed-bytes");
    assert_eq!(issued.detached_proof, Some(b"synthetic-proof".to_vec()));
    assert_eq!(issued.private_material, Some(b"decoded-private".to_vec()));

    let journal = journal.lock().expect("journal");
    assert_eq!(journal.len(), 5);
    assert!(journal[2].starts_with("POST /api/issuer/token "));
    assert!(journal[2].contains("content-type: application/x-www-form-urlencoded"));
    assert!(journal[2].contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Apre-authorized_code&pre-authorized_code=SECRET_CODE"));
    assert!(journal[3].starts_with("POST /api/issuer/nonce "));
    assert_eq!(
        journal[3].split("\r\n\r\n").nth(1),
        Some(""),
        "Portal's nonce handler rejects any request body"
    );
    assert!(journal[4].starts_with("POST /api/issuer/credentials "));
    let split = journal[4].split("\r\n\r\n").nth(1).expect("body");
    let body = parse_strict_json(split.as_bytes()).expect("request JSON");
    assert_eq!(body["proofs"]["jwt"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["proofs"]["jwt"][0], "SYNTHETIC.JWT.PROOF");
    assert_eq!(body["midnight"]["holderBindingMethod"], BINDING_METHOD);
    assert_ne!(AUTH_METHOD, BINDING_METHOD);
    assert!(
        journal[4]
            .to_ascii_lowercase()
            .contains("authorization: bearer secret_access_token")
    );
    assert!(journal[..4].iter().all(|request| {
        !request
            .to_ascii_lowercase()
            .contains("authorization: bearer")
    }));
}

#[tokio::test]
async fn status_and_redirect_errors_are_payload_free_and_never_retried() {
    for status in [StatusCode::INTERNAL_SERVER_ERROR, StatusCode::FOUND] {
        let (origin, journal, server) = spawn_server(1, status).await;
        let client = protocol(&origin);
        let error = client
            .prepare(PrepareIssuanceRequest {
                profile_id: ProtocolProfileId::parse("profile_1").expect("profile"),
                offer: offer(&origin),
            })
            .await
            .expect_err("status must fail");
        server.await.expect("server");
        assert_eq!(journal.lock().expect("journal").len(), 1);
        assert!(!format!("{error:?} {error}").contains("HOSTILE_SECRET_RESPONSE_BODY"));
    }
}

#[tokio::test]
async fn service_unavailable_status_is_payload_free_and_not_retried() {
    let (origin, journal, server) = spawn_server(1, StatusCode::SERVICE_UNAVAILABLE).await;
    let error = protocol(&origin)
        .prepare(PrepareIssuanceRequest {
            profile_id: ProtocolProfileId::parse("profile_1").expect("profile"),
            offer: offer(&origin),
        })
        .await
        .expect_err("service unavailability must fail");
    server.await.expect("server");

    assert_eq!(error, IssuanceProtocolError::Unavailable);
    assert_eq!(journal.lock().expect("journal").len(), 1);
    assert!(!format!("{error:?} {error}").contains("HOSTILE_SECRET_RESPONSE_BODY"));
}

#[tokio::test]
async fn whole_request_timeout_is_payload_free_and_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let task_calls = Arc::clone(&calls);
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        task_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut buffer = [0_u8; 1024];
        let _ = socket.read(&mut buffer).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    });
    let mut client = protocol(&origin);
    client.client = Client::builder()
        .tls_certs_only(std::iter::empty::<reqwest::Certificate>())
        .no_proxy()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_millis(10))
        .timeout(Duration::from_millis(10))
        .build()
        .expect("test client");
    let error = client
        .prepare(PrepareIssuanceRequest {
            profile_id: ProtocolProfileId::parse("profile_1").expect("profile"),
            offer: offer(&origin),
        })
        .await
        .expect_err("timeout must fail");
    server.await.expect("server");
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(error, IssuanceProtocolError::Unavailable);
}

async fn oversized_metadata_response(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buffer = [0_u8; 1024];
        let _ = socket.read(&mut buffer).await;
        socket.write_all(&response).await.expect("response");
    });
    (origin, server)
}

#[tokio::test]
async fn declared_and_streamed_metadata_limits_are_enforced() {
    let declared = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_METADATA_BYTES + 1
        )
        .into_bytes();
    let streamed_body = vec![b' '; MAX_METADATA_BYTES + 1];
    let mut streamed = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
            streamed_body.len()
        )
        .into_bytes();
    streamed.extend_from_slice(&streamed_body);
    streamed.extend_from_slice(b"\r\n0\r\n\r\n");

    for response in [declared, streamed] {
        let (origin, server) = oversized_metadata_response(response).await;
        let error = protocol(&origin)
            .prepare(PrepareIssuanceRequest {
                profile_id: ProtocolProfileId::parse("profile_1").expect("profile"),
                offer: offer(&origin),
            })
            .await
            .expect_err("oversized response must fail");
        server.await.expect("server");
        assert_eq!(error, IssuanceProtocolError::InvalidMetadata);
    }
}

#[test]
fn native_transport_source_disables_ambient_routing_and_automatic_replay() {
    let source = include_str!("portal.rs");
    for required in [
        ".no_proxy()",
        ".redirect(Policy::none())",
        ".retry(reqwest::retry::never())",
        "http_client_builder_for(&endpoint)",
    ] {
        assert!(
            source.contains(required),
            "missing transport lock: {required}"
        );
    }
    for forbidden_feature in ["gzip", "brotli", "deflate", "zstd", "cookies"] {
        assert!(!source.contains(&format!(".{forbidden_feature}(")));
    }
}

#[test]
fn token_and_nonce_responses_remain_strictly_typed() {
    assert_eq!(
        parse_token_response(br#"{"access_token":"token","expires_in":300,"token_type":"Bearer"}"#)
            .as_ref()
            .map(|value| value.as_str()),
        Ok("token")
    );
    assert_eq!(
        parse_nonce_response(br#"{"c_nonce":"nonce","c_nonce_expires_in":300}"#)
            .as_ref()
            .map(|value| value.as_str()),
        Ok("nonce")
    );
    assert_eq!(
        parse_nonce_response(br#"{"c_nonce":"nonce"}"#)
            .as_ref()
            .map(|value| value.as_str()),
        Ok("nonce")
    );
    assert_eq!(
        parse_token_response(
            br#"{"access_token":"token","expires_in":300,"token_type":"B\u0065arer"}"#
        )
        .as_ref()
        .map(|value| value.as_str()),
        Ok("token")
    );

    for response in [
        br#"{"access_token":"token","expires_in":"300","token_type":"Bearer"}"#.as_slice(),
        br#"{"access_token":"token","expires_in":300,"token_type":"Basic"}"#,
        br#"{"access_token":"","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":7,"expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"token","expires_in":300,"token_type":"Bearer","extra":true}"#,
        br#"{"expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"token","token_type":"Bearer"}"#,
        br#"{"access_token":"token","expires_in":300}"#,
    ] {
        assert_eq!(
            parse_token_response(response),
            Err(IssuanceProtocolError::IssuerRejected)
        );
    }
    for response in [
        br#"{"c_nonce":"nonce","c_nonce_expires_in":"300"}"#.as_slice(),
        br#"{"c_nonce":"","c_nonce_expires_in":300}"#,
        br#"{"c_nonce":7,"c_nonce_expires_in":300}"#,
        br#"{"c_nonce":"nonce","c_nonce_expires_in":300,"extra":true}"#,
        br#"{"c_nonce_expires_in":300}"#,
    ] {
        assert_eq!(
            parse_nonce_response(response),
            Err(IssuanceProtocolError::IssuerRejected)
        );
    }
}

#[test]
fn secret_response_strings_decode_escaped_ascii_and_unicode_without_serde_ownership() {
    assert_eq!(
        parse_token_response(
            br#"{"access_token":"quote:\" slash:\\ solidus:\/ controls:\b\f\n\r\t","expires_in":300,"token_type":"Bearer"}"#
        )
        .as_ref()
        .map(|value| value.as_str()),
        Ok("quote:\" slash:\\ solidus:/ controls:\u{0008}\u{000c}\n\r\t")
    );
    assert_eq!(
        parse_nonce_response(
            br#"{"c_nonce":"caf\u00e9-\u6c34-\ud83d\ude80","c_nonce_expires_in":300}"#
        )
        .as_ref()
        .map(|value| value.as_str()),
        Ok("café-水-🚀")
    );
    assert_eq!(
        parse_nonce_response(
            "{\"c_nonce\":\"direct-水-🚀\",\"c_nonce_expires_in\":300}".as_bytes()
        )
        .as_ref()
        .map(|value| value.as_str()),
        Ok("direct-水-🚀")
    );
}

#[test]
fn secret_response_strings_reject_malformed_escapes_and_decoded_bounds() {
    for response in [
        br#"{"access_token":"prefix\xsuffix","expires_in":300,"token_type":"Bearer"}"#.as_slice(),
        br#"{"access_token":"prefix\u12","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"prefix\ud800suffix","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"prefix\ud800\u0041","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"prefix\udc00","expires_in":300,"token_type":"Bearer"}"#,
    ] {
        assert_eq!(
            parse_token_response(response),
            Err(IssuanceProtocolError::InvalidMetadata)
        );
    }

    let oversized_ascii = format!(
        r#"{{"access_token":"{}","expires_in":300,"token_type":"Bearer"}}"#,
        "a".repeat(MAX_SECRET_BYTES + 1)
    );
    assert_eq!(
        parse_token_response(oversized_ascii.as_bytes()),
        Err(IssuanceProtocolError::IssuerRejected)
    );

    let oversized_escaped = format!(
        r#"{{"c_nonce":"{}","c_nonce_expires_in":300}}"#,
        "\\u00e9".repeat(MAX_SECRET_BYTES / 2 + 1)
    );
    assert_eq!(
        parse_nonce_response(oversized_escaped.as_bytes()),
        Err(IssuanceProtocolError::IssuerRejected)
    );
}

#[test]
fn secret_response_partial_failures_and_full_document_limits_are_payload_free() {
    for response in [
        br#"{"access_token":"decoded\nsecret","expires_in":300,"token_type":"Basic"}"#.as_slice(),
        br#"{"access_token":"borrowed\u0020secret","expires_in":"invalid","token_type":"Bearer"}"#,
    ] {
        let error = parse_token_response(response).expect_err("response must be rejected");
        assert_eq!(error, IssuanceProtocolError::IssuerRejected);
        assert_eq!(error.code(), "issuer_rejected");
    }
    let nonce_error = parse_nonce_response(
        br#"{"c_nonce":"borrowed\ud83d\ude80secret","c_nonce_expires_in":"invalid"}"#,
    )
    .expect_err("partially parsed nonce response must be rejected");
    assert_eq!(nonce_error, IssuanceProtocolError::IssuerRejected);
    assert_eq!(nonce_error.code(), "issuer_rejected");

    for response in [
        br#"{"access_token":"borrowed-secret","expires_in":300,"token_type":"Bearer"} trailing"#.as_slice(),
        br#"{"access_token":"partially\xsensitive","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"first","access_token":"second","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"first","\u0061ccess_token":"second","expires_in":300,"token_type":"Bearer"}"#,
        br#"{"access_token":"borrowed-secret","expires_in":300,"token_type":"Bearer","extra":{"key":1,"key":2}}"#,
    ] {
        let error = parse_token_response(response).expect_err("response must be rejected");
        assert_eq!(error, IssuanceProtocolError::InvalidMetadata);
        assert_eq!(error.code(), "invalid_metadata");
    }
    assert_eq!(
        parse_nonce_response(br#"{"c_nonce":"first","c_nonce":"second","c_nonce_expires_in":300}"#),
        Err(IssuanceProtocolError::InvalidMetadata)
    );

    let nesting = super::super::MAX_JSON_DEPTH;
    let too_deep = format!(
        r#"{{"access_token":"borrowed-secret","expires_in":300,"token_type":"Bearer","extra":{}0{}}}"#,
        "[".repeat(nesting),
        "]".repeat(nesting)
    );
    assert_eq!(
        parse_token_response(too_deep.as_bytes()),
        Err(IssuanceProtocolError::InvalidMetadata)
    );
    let stack_hostile = format!(
        r#"{{"access_token":"borrowed-secret","expires_in":300,"token_type":"Bearer","extra":{}0{}}}"#,
        "[".repeat(4_096),
        "]".repeat(4_096)
    );
    assert_eq!(
        parse_token_response(stack_hostile.as_bytes()),
        Err(IssuanceProtocolError::InvalidMetadata),
        "depth must be rejected before recursively traversing a size-bounded hostile value"
    );
    let at_depth_limit = format!(
        r#"{{"access_token":"borrowed-secret","expires_in":300,"token_type":"Bearer","extra":{}0{}}}"#,
        "[".repeat(nesting - 1),
        "]".repeat(nesting - 1)
    );
    assert_eq!(
        parse_token_response(at_depth_limit.as_bytes()),
        Err(IssuanceProtocolError::IssuerRejected),
        "a structurally valid response at the old depth limit reaches semantic validation"
    );

    let oversized_response = format!(
        r#"{{"access_token":"token","expires_in":300,"token_type":"Bearer","extra":"{}"}}"#,
        "x".repeat(super::super::MAX_PROTOCOL_RESPONSE_BYTES)
    );
    assert_eq!(
        parse_token_response(oversized_response.as_bytes()),
        Err(IssuanceProtocolError::InvalidMetadata)
    );
}

#[test]
fn hostile_urls_content_types_sizes_and_legacy_shapes_fail_closed() {
    for url in [
        "http://issuer.example/api/issuer/token",
        "https://user:pass@issuer.example/api/issuer/token",
        "https://issuer.example/api/issuer/token#fragment",
        "https://issuer.example/other",
    ] {
        assert!(
            validate_portal_endpoint(url, "https://issuer.example", "/api/issuer/token").is_err()
        );
    }
    for content_type in [
        "text/json",
        "application/json; charset=iso-8859-1",
        "application/json; charset=utf-8; profile=hostile",
    ] {
        assert!(validate_json_content_type(content_type).is_err());
    }
    assert!(validate_json_content_type("application/json").is_ok());
    assert!(validate_json_content_type("application/json; charset=UTF-8").is_ok());
    assert_eq!(
        parse_token_response(include_bytes!(
            "../../../../fixtures/laceid-portal/76e8edf394a4cb37ca822037272d543c68f25f71/openid4vci-final/negative/legacy-json-token-request.json"
        )),
        Err(IssuanceProtocolError::IssuerRejected)
    );
    assert_eq!(
        parse_strict_json(&vec![b' '; MAX_CREDENTIAL_BYTES + 1]),
        Err(IssuanceProtocolError::InvalidMetadata)
    );
}
