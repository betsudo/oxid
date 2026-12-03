// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

use std::{
    fs,
    io::{self, BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use futures::{SinkExt as _, StreamExt as _};
#[cfg(feature = "development-did-approval-fixture")]
use oxid_adapter_openid4vci::standalone_credential_offer;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        http::HeaderValue,
    },
};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
// Crypto fixtures exceeded 30 seconds under parallel test load.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);
// Slow status responses share this wall-clock budget; 200 fast replies also cap polling.
const SHIELDED_SYNC_TIMEOUT: Duration = Duration::from_secs(120);
// A successful quit should exit promptly; do not spend the response budget again.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

struct ProcessHarness {
    child: Child,
    input: Option<ChildStdin>,
    responses: Receiver<Result<String, (io::ErrorKind, Option<i32>)>>,
    reaped: bool,
}

impl ProcessHarness {
    fn spawn(store_path: &PathBuf) -> Self {
        Self::spawn_with_environment(store_path, &[])
    }

    fn spawn_with_environment(store_path: &PathBuf, environment: &[(&str, &str)]) -> Self {
        Self::spawn_executable_with_environment(
            env!("CARGO_BIN_EXE_oxid-headless"),
            store_path,
            environment,
        )
    }

    #[cfg(feature = "development-did-approval-fixture")]
    fn spawn_with_development_did_approval(store_path: &PathBuf) -> Self {
        Self::spawn_executable_with_environment(
            env!("CARGO_BIN_EXE_oxid-headless-development-did-approval-fixture"),
            store_path,
            &[],
        )
    }

    fn spawn_executable_with_environment(
        executable: &str,
        store_path: &PathBuf,
        environment: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(executable);
        command
            .env("OXID_PROFILE_STORE_PATH", store_path)
            .env(
                "OXID_DID_STORE_PATH",
                store_path
                    .parent()
                    .expect("profile store should have a parent")
                    .join("private/did-records.json"),
            )
            .env_remove("OXID_MIDNIGHT_NETWORK_ID")
            .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
            .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
            .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
            .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
            .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
            .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
            .env_remove("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_SUBMISSION_JOURNAL_PATH")
            .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
            .env_remove("OXID_PASSPORT_VAULT_STORE_PATH")
            .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
            .env_remove("OXID_CREDENTIAL_STORE_PATH")
            .env_remove("OXID_CREDENTIAL_KEY_PATH");
        command.env_remove("OXID_MIDNIGHT_DID_RESOLVER_URL");
        for (key, value) in environment {
            command.env(key, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("headless wallet should start");
        let input = child.stdin.take().expect("stdin should be piped");
        let output = child.stdout.take().expect("stdout should be piped");
        let (response_sender, responses) = mpsc::sync_channel(1);
        // Detach the reader so timeout cleanup never waits on inherited stdout.
        let _ = thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let mut line = String::new();
                match output.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if response_sender.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = response_sender.send(Err((error.kind(), error.raw_os_error())));
                        break;
                    }
                }
            }
        });

        Self {
            child,
            input: Some(input),
            responses,
            reaped: false,
        }
    }

    fn request(&mut self, request: Value) -> Value {
        self.request_with_timeout(request, RESPONSE_TIMEOUT, "response timeout")
    }

    fn request_with_timeout(
        &mut self,
        request: Value,
        timeout: Duration,
        timeout_context: &str,
    ) -> Value {
        let input = self
            .input
            .as_mut()
            .expect("request input should remain open");
        serde_json::to_writer(&mut *input, &request).expect("request should serialize");
        input
            .write_all(b"\n")
            .and_then(|()| input.flush())
            .expect("request should be written");

        let line = match self.responses.recv_timeout(timeout) {
            Ok(Ok(line)) => line,
            Ok(Err((kind, os_code))) => {
                self.stop_child();
                panic!("response should be readable: {kind} (OS code {os_code:?})");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.stop_child();
                panic!("headless wallet did not respond before the {timeout_context}");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.stop_child();
                panic!("headless wallet ended before responding");
            }
        };
        serde_json::from_str(&line).expect("response should be JSON")
    }

    fn stop_child(&mut self) {
        if self.reaped {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }

    fn quit(mut self) {
        let response = self.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "quit",
            "method": "system.quit",
            "params": {}
        }));
        assert_eq!(response["ok"], true);
        drop(self.input.take());
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("headless wallet should exit") {
                break status;
            }
            if Instant::now() >= deadline {
                self.stop_child();
                panic!("headless wallet did not exit before the shutdown timeout");
            }
            thread::sleep(Duration::from_millis(10));
        };
        self.reaped = true;
        assert!(status.success());
    }
}

impl Drop for ProcessHarness {
    fn drop(&mut self) {
        self.stop_child();
    }
}

fn wait_for_shielded_sync(process: &mut ProcessHarness, prefix: &str) -> Value {
    let deadline = Instant::now() + SHIELDED_SYNC_TIMEOUT;
    for attempt in 0..200 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "shielded worker exceeded its deadline"
        );
        let response = process.request_with_timeout(
            json!({
                "protocol": "oxid.headless.v1",
                "id": format!("{prefix}-{attempt}"),
                "method": "wallet.shielded.sync.status",
                "params": {}
            }),
            remaining,
            "shielded worker deadline",
        );
        let state = response["result"]["shieldedSync"]["state"]
            .as_str()
            .expect("shielded status should have a state");
        if !matches!(state, "syncing" | "cached") {
            return response;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("shielded worker did not reach a terminal state");
}

const LIVE_ADDRESS: &str =
    "mn_addr_undeployed1asujt0dayj4pelgq97wv75hjhscqv9epmzzpapkf8sy8c87jhh9smkp9zh";
const NIGHT_TOKEN_TYPE: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const FOREIGN_ZSWAP_OUTPUT: &str = "6d69646e696768743a6576656e745b7631345d3a0400a90200000000000000000000000000000000000000000000000000000000000000000000000001fcb001e04bcaaa5da661ad53ec08043a9664f5451cf522ba1ba028eea5d73b03010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000050001e524a8e02b8022f243db6c992f48c866dff4fa3b1c01624f9f2c1d269e110170100";

struct AccountIndexerFixture {
    shutdown: oneshot::Sender<()>,
    server: thread::JoinHandle<()>,
}

impl AccountIndexerFixture {
    fn finish(self) {
        let _ = self.shutdown.send(());
        self.server
            .join()
            .expect("indexer fixture should finish cleanly");
    }
}

// The upstream handshake callback fixes a large HTTP response as its error
// type; this test must use that signature to negotiate the GraphQL subprotocol.
#[allow(clippy::result_large_err)]
fn spawn_indexer_fixture() -> (String, AccountIndexerFixture) {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .expect("fixture listener should bind");
    listener
        .set_nonblocking(true)
        .expect("fixture listener should become nonblocking");
    let port = listener
        .local_addr()
        .expect("fixture address should be available")
        .port();
    let endpoint = format!("ws://127.0.0.1:{port}/api/v4/graphql/ws");
    let (shutdown, shutdown_requested) = oneshot::channel();
    let server = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("fixture runtime should build");
        runtime.block_on(async move {
            let listener =
                tokio::net::TcpListener::from_std(listener).expect("listener should convert");
            let serve = async {
                loop {
                    let (stream, _) = listener
                        .accept()
                        .await
                        .expect("fixture should accept client");
                    let callback = |request: &Request, mut response: Response| {
                        assert_eq!(
                            request
                                .headers()
                                .get("Sec-WebSocket-Protocol")
                                .and_then(|value| value.to_str().ok()),
                            Some("graphql-transport-ws")
                        );
                        response.headers_mut().insert(
                            "Sec-WebSocket-Protocol",
                            HeaderValue::from_static("graphql-transport-ws"),
                        );
                        Ok(response)
                    };
                    let mut socket = accept_hdr_async(stream, callback)
                        .await
                        .expect("fixture handshake should succeed");
                    let init = socket
                        .next()
                        .await
                        .expect("connection init should arrive")
                        .expect("connection init should be readable");
                    let init: Value = serde_json::from_str(
                        init.into_text()
                            .expect("connection init should be text")
                            .as_str(),
                    )
                    .expect("connection init should be JSON");
                    assert_eq!(init["type"], "connection_init");
                    socket
                        .send(Message::Text(
                            json!({ "type": "connection_ack" }).to_string().into(),
                        ))
                        .await
                        .expect("ack should send");

                    let subscribe = socket
                        .next()
                        .await
                        .expect("subscribe should arrive")
                        .expect("subscribe should be readable");
                    let subscribe: Value = serde_json::from_str(
                        subscribe
                            .into_text()
                            .expect("subscribe should be text")
                            .as_str(),
                    )
                    .expect("subscribe should be JSON");
                    assert_eq!(subscribe["type"], "subscribe");

                    let Some(subscribed_address) = subscribe["payload"]["variables"]["address"]
                        .as_str()
                        .map(str::to_owned)
                    else {
                        assert!(
                            subscribe["payload"]["query"]
                                .as_str()
                                .is_some_and(|query| query.contains("zswapLedgerEvents"))
                        );
                        socket
                            .send(Message::Text(
                                json!({ "type": "complete", "id": "oxid-shielded" })
                                    .to_string()
                                    .into(),
                            ))
                            .await
                            .expect("shielded completion should send");
                        continue;
                    };
                    assert!(subscribed_address.starts_with("mn_addr_undeployed1"));
                    let transaction_id = subscribe["payload"]["variables"]["transactionId"]
                        .as_i64()
                        .expect("unshielded subscription should specify a cursor");
                    assert!(matches!(transaction_id, 0 | 3));
                    assert!(subscribe["payload"]["query"].as_str().is_some_and(|query| {
                        query.contains("highestTransactionId")
                            && query.contains("fees")
                            && query.contains("paidFees")
                    }));

                    send_fixture_event(
                        &mut socket,
                        json!({
                            "unshieldedTransactions": {
                                "__typename": "UnshieldedTransactionsProgress",
                                "highestTransactionId": 2
                            }
                        }),
                    )
                    .await;
                    if transaction_id == 0 {
                        send_fixture_event(
                            &mut socket,
                            transaction_event(
                                1,
                                "11",
                                41,
                                vec![utxo(&subscribed_address, "aa", 0, "3000000")],
                                vec![],
                                "SUCCESS",
                                "100",
                            ),
                        )
                        .await;
                        send_fixture_event(
                            &mut socket,
                            transaction_event(
                                2,
                                "22",
                                42,
                                vec![utxo(&subscribed_address, "bb", 0, "2500000")],
                                vec![utxo(&subscribed_address, "aa", 0, "3000000")],
                                "SUCCESS",
                                "1500",
                            ),
                        )
                        .await;
                    }

                    let complete = socket
                        .next()
                        .await
                        .expect("complete should arrive")
                        .expect("complete should be readable");
                    let complete: Value = serde_json::from_str(
                        complete
                            .into_text()
                            .expect("complete should be text")
                            .as_str(),
                    )
                    .expect("complete should be JSON");
                    assert_eq!(complete["type"], "complete");
                }
            };
            tokio::select! {
                biased;
                _ = shutdown_requested => (),
                _ = serve => (),
            }
        });
    });
    (endpoint, AccountIndexerFixture { shutdown, server })
}

struct ShieldedFixtureControl {
    refresh_starts: Receiver<i64>,
    release_rebuild: oneshot::Sender<()>,
}

// The upstream handshake callback fixes a large HTTP response as its error
// type; this test must use that signature to negotiate the GraphQL subprotocol.
#[allow(clippy::result_large_err)]
fn spawn_shielded_indexer_fixture() -> (String, ShieldedFixtureControl, thread::JoinHandle<()>) {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .expect("shielded fixture listener should bind");
    listener
        .set_nonblocking(true)
        .expect("shielded fixture listener should become nonblocking");
    let port = listener
        .local_addr()
        .expect("shielded fixture address should be available")
        .port();
    let endpoint = format!("ws://127.0.0.1:{port}/api/v4/graphql/ws");
    let (refresh_started, refresh_starts) = mpsc::channel();
    let (release_rebuild, rebuild_release) = oneshot::channel();
    let handle = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("shielded fixture runtime should build");
        runtime.block_on(async move {
            let listener =
                tokio::net::TcpListener::from_std(listener).expect("listener should convert");
            let mut rebuild_release = Some(rebuild_release);
            for expected_start in [0, 3] {
                let (stream, _) = listener
                    .accept()
                    .await
                    .expect("shielded fixture should accept client");
                let callback = |request: &Request, mut response: Response| {
                    assert_eq!(
                        request
                            .headers()
                            .get("Sec-WebSocket-Protocol")
                            .and_then(|value| value.to_str().ok()),
                        Some("graphql-transport-ws")
                    );
                    response.headers_mut().insert(
                        "Sec-WebSocket-Protocol",
                        HeaderValue::from_static("graphql-transport-ws"),
                    );
                    Ok(response)
                };
                let mut socket = accept_hdr_async(stream, callback)
                    .await
                    .expect("shielded fixture handshake should succeed");
                let _ = socket
                    .next()
                    .await
                    .expect("connection init should arrive")
                    .expect("connection init should be readable");
                socket
                    .send(Message::Text(
                        json!({ "type": "connection_ack" }).to_string().into(),
                    ))
                    .await
                    .expect("ack should send");
                let subscribe = socket
                    .next()
                    .await
                    .expect("subscribe should arrive")
                    .expect("subscribe should be readable");
                let subscribe: Value = serde_json::from_str(
                    subscribe
                        .into_text()
                        .expect("subscribe should be text")
                        .as_str(),
                )
                .expect("subscribe should be JSON");
                let observed_start = subscribe["payload"]["variables"]["id"]
                    .as_i64()
                    .expect("shielded subscription cursor should be an integer");
                assert!(
                    subscribe["payload"]["query"]
                        .as_str()
                        .is_some_and(|query| query.contains("zswapLedgerEvents"))
                );
                refresh_started
                    .send(observed_start)
                    .expect("test should still observe the shielded refresh");
                if expected_start == 0 {
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        rebuild_release
                            .take()
                            .expect("rebuild release should be consumed exactly once"),
                    )
                    .await
                    .expect("test should release the initial rebuild event before idle timeout")
                    .expect("test should release the initial rebuild event");
                    socket
                        .send(Message::Text(
                            json!({
                                "type": "next",
                                "id": "oxid-shielded",
                                "payload": {
                                    "data": {
                                        "zswapLedgerEvents": {
                                            "__typename": "ZswapLedgerEvent",
                                            "id": 2,
                                            "maxId": 2,
                                            "raw": FOREIGN_ZSWAP_OUTPUT
                                        }
                                    }
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .expect("shielded event should send");
                } else {
                    socket
                        .send(Message::Text(
                            json!({ "type": "complete", "id": "oxid-shielded" })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .expect("shielded completion should send");
                }
                let _ = socket.next().await;
            }
        });
    });
    (
        endpoint,
        ShieldedFixtureControl {
            refresh_starts,
            release_rebuild,
        },
        handle,
    )
}

async fn send_fixture_event<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>, data: Value)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(
            json!({
                "type": "next",
                "id": "oxid-account",
                "payload": { "data": data }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("fixture event should send");
}

fn transaction_event(
    id: i64,
    hash_byte: &str,
    height: i64,
    created: Vec<Value>,
    spent: Vec<Value>,
    status: &str,
    fee: &str,
) -> Value {
    json!({
        "unshieldedTransactions": {
            "__typename": "UnshieldedTransaction",
            "transaction": {
                "id": id,
                "hash": hash_byte.repeat(32),
                "block": {
                    "height": height,
                    "timestamp": 1_700_000_000_000_i64 + height
                },
                "__typename": "RegularTransaction",
                "transactionResult": { "status": status },
                "fees": { "paidFees": fee }
            },
            "createdUtxos": created,
            "spentUtxos": spent
        }
    })
}

fn utxo(owner: &str, intent_byte: &str, output_index: i64, value: &str) -> Value {
    json!({
        "owner": owner,
        "tokenType": NIGHT_TOKEN_TYPE,
        "value": value,
        "intentHash": intent_byte.repeat(32),
        "outputIndex": output_index,
        "ctime": 1_700_000_000,
        "registeredForDustGeneration": false
    })
}

struct TestStore {
    root: PathBuf,
    path: PathBuf,
}

// Keep this boundary structural: public values may coincidentally contain words
// associated with secrets, but the derived-account schema must never represent
// secret-bearing fields.
fn assert_public_derived_account(account: &Value) {
    let account = account
        .as_object()
        .expect("derived account should be a JSON object");
    assert_eq!(
        account.len(),
        8,
        "derived account must not expose extra fields"
    );
    for field in [
        "networkId",
        "accountId",
        "accountIndex",
        "addressIndex",
        "receiveAddress",
        "addresses",
        "transactionKeyRef",
        "custodyMode",
    ] {
        assert!(
            account.contains_key(field),
            "derived account must expose {field}"
        );
    }
    let network_id = account["networkId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .expect("network id should be non-empty public metadata");
    let account_index = account["accountIndex"]
        .as_u64()
        .expect("account index should be public numeric metadata");
    let address_index = account["addressIndex"]
        .as_u64()
        .expect("address index should be public numeric metadata");
    assert_eq!(
        account["accountId"],
        format!("midnight_account_{account_index}_{address_index}"),
        "account id should encode only its public coordinates"
    );
    assert!(
        account["transactionKeyRef"]
            .as_str()
            .is_some_and(|value| value.starts_with("key_") && value.len() > 4),
        "transaction key reference should remain opaque public metadata"
    );
    assert_eq!(account["custodyMode"], "development_only");

    let assert_public_address = |address: &Value| {
        let address = address
            .as_object()
            .expect("derived account address should be a JSON object");
        assert_eq!(address.len(), 2, "address must not expose extra fields");
        let expected_prefix = match address["kind"].as_str() {
            Some("unshielded") => format!("mn_addr_{network_id}1"),
            Some("shielded") => format!("mn_shield-addr_{network_id}1"),
            _ => panic!("derived account should expose only supported public address kinds"),
        };
        assert!(
            address["value"]
                .as_str()
                .is_some_and(|value| value.starts_with(&expected_prefix)),
            "address should contain only the public network-qualified encoding"
        );
    };
    assert_public_address(&account["receiveAddress"]);
    let addresses = account["addresses"]
        .as_array()
        .expect("derived account addresses should be an array");
    assert!(
        !addresses.is_empty(),
        "derived account should expose an address"
    );
    for address in addresses {
        assert_public_address(address);
    }
}

#[test]
fn derived_account_secret_boundary_allows_public_seed_substrings_and_rejects_secret_fields() {
    let public_account = json!({
        "networkId": "undeployed",
        "accountId": "midnight_account_0_0",
        "accountIndex": 0,
        "addressIndex": 0,
        "receiveAddress": { "kind": "unshielded", "value": "mn_addr_undeployed1public_seed_value" },
        "addresses": [{ "kind": "unshielded", "value": "mn_addr_undeployed1public_seed_value" }],
        "transactionKeyRef": "key_ref_public",
        "custodyMode": "development_only"
    });

    assert_public_derived_account(&public_account);

    for forbidden_field in [
        "seed",
        "privateKey",
        "privateMaterial",
        "proof",
        "token",
        "credential",
        "capability",
    ] {
        let mut secret_bearing_account = public_account.clone();
        secret_bearing_account[forbidden_field] = json!("must-not-be-serialized");
        assert!(
            std::panic::catch_unwind(|| {
                assert_public_derived_account(&secret_bearing_account);
            })
            .is_err()
        );
    }

    for (field, secret_value) in [
        ("networkId", "secret-network-material"),
        ("accountId", "secret-account-material"),
        ("transactionKeyRef", "secret-private-key-material"),
        ("custodyMode", "secret-custody-material"),
    ] {
        let mut secret_bearing_account = public_account.clone();
        secret_bearing_account[field] = json!(secret_value);
        assert!(
            std::panic::catch_unwind(|| {
                assert_public_derived_account(&secret_bearing_account);
            })
            .is_err()
        );
    }

    for address_path in ["receiveAddress", "addresses"] {
        let mut secret_bearing_account = public_account.clone();
        if address_path == "receiveAddress" {
            secret_bearing_account[address_path]["value"] = json!("secret-address-material");
        } else {
            secret_bearing_account[address_path][0]["value"] = json!("secret-address-material");
        }
        assert!(
            std::panic::catch_unwind(|| {
                assert_public_derived_account(&secret_bearing_account);
            })
            .is_err()
        );
    }
}

impl TestStore {
    fn new() -> Self {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oxid-headless-process-test-{}-{sequence}",
            std::process::id()
        ));
        Self {
            path: root.join("wallet-profiles.json"),
            root,
        }
    }
}

impl Drop for TestStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn executable_restores_profile_selection_in_a_new_process() {
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn(&store.path);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Persistent flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier")
        .to_owned();
    let selected = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "select",
        "method": "wallet.profile.select",
        "params": { "profileId": profile_id }
    }));
    assert_eq!(
        selected["result"]["profile"]["displayName"],
        "Persistent flow"
    );
    first_process.quit();

    let mut second_process = ProcessHarness::spawn(&store.path);
    let restored = second_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "active",
        "method": "wallet.profile.active",
        "params": {}
    }));
    assert_eq!(restored["result"]["profile"]["id"], profile_id);
    assert_eq!(
        restored["result"]["profile"]["displayName"],
        "Persistent flow"
    );
    second_process.quit();
}

#[cfg(feature = "development-did-approval-fixture")]
#[test]
fn executable_restores_encrypted_credentials_in_a_new_process() {
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-create-profile",
        "method": "wallet.profile.create", "params": { "displayName": "Credential owner" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "credential-select-profile",
            "method": "wallet.profile.select", "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "credential-security",
            "method": "wallet.security.initialize", "params": {}
        }))["ok"],
        true
    );
    let did_record = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-holder-did",
        "method": "did.create", "params": {}
    }));
    let document = &did_record["result"]["didRecord"]["document"];
    let holder_did = document["id"].as_str().expect("holder DID");
    let method_id = document["relationships"]
        .as_array()
        .expect("DID relationships")
        .iter()
        .find(|relationship| relationship["relationship"] == "authentication")
        .and_then(|relationship| relationship["methodIds"][0].as_str())
        .expect("authentication method");
    let holder_binding_method_id = document["verificationMethods"]
        .as_array()
        .expect("verification methods")
        .iter()
        .find(|method| method["publicKeyJwk"]["crv"] == "Jubjub")
        .and_then(|method| method["id"].as_str())
        .expect("managed Jubjub holder-binding method");
    let prepared = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-offer",
        "method": "credential.issuance.prepare",
        "params": { "offer": standalone_credential_offer() }
    }));
    assert_eq!(prepared["result"]["issuance"]["state"], "awaiting_consent");
    let issuance_id = prepared["result"]["issuance"]["id"]
        .as_str()
        .expect("issuance id");
    let issued = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-accept",
        "method": "credential.issuance.accept",
        "params": {
            "issuanceId": issuance_id,
            "holderDid": holder_did,
            "methodId": method_id,
            "holderBindingMethodId": holder_binding_method_id,
            "confirmed": true,
            "intent": "ACCEPT_CREDENTIAL_ISSUANCE"
        }
    }));
    assert_eq!(issued["result"]["issuance"]["state"], "succeeded");
    let credential_id = issued["result"]["issuance"]["credentialId"]
        .as_str()
        .expect("credential id")
        .to_owned();
    assert!(!issued.to_string().contains("pre-authorized"));
    assert!(!issued.to_string().contains("signedBytes"));
    assert!(!issued.to_string().contains("detachedProof"));
    let disclosure = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-disclosure",
        "method": "credential.disclosure.candidates",
        "params": { "credentialId": credential_id.clone() }
    }));
    assert_eq!(
        disclosure["result"]["disclosure"]["schemaId"],
        "digital-passport:v1"
    );
    assert_eq!(
        disclosure["result"]["disclosure"]["candidates"]
            .as_array()
            .map(Vec::len),
        Some(5)
    );
    assert!(!disclosure.to_string().contains("Alice"));
    first_process.quit();

    let encrypted_path = store.root.join("private/credentials.enc");
    let key_path = store.root.join("private/credentials.key");
    let encrypted = fs::read(&encrypted_path).expect("encrypted credential store");
    assert!(encrypted.starts_with(b"OXIDVC01"));
    assert!(
        !encrypted
            .windows(b"Digital Passport".len())
            .any(|window| window == b"Digital Passport")
    );
    for secret in [b"Alice".as_slice(), b"Example", b"AB1234567"] {
        assert!(
            !encrypted
                .windows(secret.len())
                .any(|window| window == secret)
        );
    }
    for protected in [
        include_str!("../../../fixtures/credentials/standalone-digital-passport-compact-body.b64")
            .trim()
            .as_bytes(),
        include_str!("../../../fixtures/credentials/standalone-digital-passport-compact-proof.b64")
            .trim()
            .as_bytes(),
    ] {
        assert!(
            !encrypted
                .windows(protected.len())
                .any(|window| window == protected),
            "encrypted store must not expose Compact body or proof bytes"
        );
    }
    assert_eq!(
        fs::read(&key_path).expect("development wrapping key").len(),
        32
    );

    let mut second_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let listed = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-list-restored",
        "method": "credential.list", "params": {}
    }));
    assert_eq!(listed["result"]["credentials"][0]["id"], credential_id);
    assert_eq!(
        listed["result"]["credentials"][0]["format"],
        "midnight_compact_vc"
    );
    assert_eq!(
        listed["result"]["credentials"][0]["verification"]["outcome"],
        "valid"
    );
    let restored_disclosure = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-disclosure-restored",
        "method": "credential.disclosure.preview",
        "params": {
            "credentialId": credential_id,
            "revealClaimPaths": ["/credentialSubject/firstName"],
            "predicates": [{
                "claimPath": "/credentialSubject/dateOfBirth",
                "kind": "age_over",
                "threshold": 21
            }]
        }
    }));
    assert_eq!(
        restored_disclosure["result"]["plan"]["outcome"],
        "local_preview_ready"
    );
    assert_eq!(
        restored_disclosure["result"]["plan"]["presentationGenerated"],
        false
    );
    let reverified = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-reverify-restored",
        "method": "credential.reverify", "params": { "credentialId": credential_id }
    }));
    assert_eq!(
        reverified["result"]["credential"]["verification"]["outcome"],
        "valid"
    );
    assert_eq!(
        reverified["result"]["credential"]["format"],
        "midnight_compact_vc"
    );
    let stages = reverified["result"]["credential"]["verification"]["stages"]
        .as_array()
        .expect("verification stages");
    let stage_status = |name: &str| {
        stages
            .iter()
            .find(|stage| stage["name"] == name)
            .and_then(|stage| stage["status"].as_str())
    };
    assert_eq!(stage_status("issuer"), Some("passed"));
    assert_eq!(stage_status("temporal"), Some("passed"));
    assert_eq!(stage_status("trust"), Some("passed"));
    assert_eq!(stage_status("status"), Some("not_checked"));
    assert!(!reverified.to_string().contains("detachedProof"));
    let restored_presentation = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-presentation-restored",
        "method": "credential.presentation.prepare",
        "params": { "request": oxid_composition::standalone_openid4vp_request() }
    }));
    let restored_presentation_id = restored_presentation["result"]["presentation"]["id"]
        .as_str()
        .expect("restored presentation id");
    let restored_candidate_id =
        restored_presentation["result"]["presentation"]["candidates"][0]["credentialId"]
            .as_str()
            .expect("restored presentation candidate");
    let presentation_after_restart = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-presentation-restored-accept",
        "method": "credential.presentation.accept",
        "params": {
            "presentationId": restored_presentation_id,
            "credentialId": restored_candidate_id,
            "confirmed": true,
            "intent": "ACCEPT_CREDENTIAL_PRESENTATION"
        }
    }));
    assert_eq!(
        presentation_after_restart["error"]["code"],
        "proof_unavailable"
    );
    assert!(!presentation_after_restart.to_string().contains("vp_token"));
    let deleted = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-delete-restored",
        "method": "credential.delete",
        "params": {
            "credentialId": credential_id.clone(),
            "confirmed": true,
            "intent": "DELETE_CREDENTIAL"
        }
    }));
    assert_eq!(deleted["result"]["deleted"], true);
    let removed_disclosure = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-disclosure-deleted",
        "method": "credential.disclosure.candidates",
        "params": { "credentialId": credential_id }
    }));
    assert_eq!(removed_disclosure["error"]["code"], "not_found");
    second_process.quit();

    let mut third_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let removed_after_restart = third_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "credential-list-after-delete",
        "method": "credential.list", "params": {}
    }));
    assert!(
        removed_after_restart["result"]["credentials"]
            .as_array()
            .expect("credentials")
            .is_empty()
    );
    third_process.quit();
}

#[cfg(feature = "development-did-approval-fixture")]
#[test]
fn executable_restores_standalone_vault_accounting_and_claim_replay_in_a_new_process() {
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-profile",
        "method": "wallet.profile.create", "params": { "displayName": "Vault owner" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "vault-persist-select",
            "method": "wallet.profile.select", "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "vault-persist-security",
            "method": "wallet.security.initialize", "params": {}
        }))["ok"],
        true
    );
    let did_record = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-did",
        "method": "did.create", "params": {}
    }));
    let document = &did_record["result"]["didRecord"]["document"];
    let holder_did = document["id"].as_str().expect("holder DID");
    let method_id = document["relationships"]
        .as_array()
        .expect("relationships")
        .iter()
        .find(|relationship| relationship["relationship"] == "authentication")
        .and_then(|relationship| relationship["methodIds"][0].as_str())
        .expect("authentication method");
    let holder_binding_method_id = document["verificationMethods"]
        .as_array()
        .expect("methods")
        .iter()
        .find(|method| method["publicKeyJwk"]["crv"] == "Jubjub")
        .and_then(|method| method["id"].as_str())
        .expect("Jubjub method");
    let prepared = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-offer",
        "method": "credential.issuance.prepare",
        "params": { "offer": standalone_credential_offer() }
    }));
    let issuance_id = prepared["result"]["issuance"]["id"]
        .as_str()
        .expect("issuance id");
    let issued = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-accept",
        "method": "credential.issuance.accept",
        "params": {
            "issuanceId": issuance_id,
            "holderDid": holder_did,
            "methodId": method_id,
            "holderBindingMethodId": holder_binding_method_id,
            "confirmed": true,
            "intent": "ACCEPT_CREDENTIAL_ISSUANCE"
        }
    }));
    let credential_id = issued["result"]["issuance"]["credentialId"]
        .as_str()
        .expect("credential id")
        .to_owned();

    let capabilities = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-capabilities",
        "method": "system.capabilities", "params": {}
    }));
    assert_eq!(
        capabilities["result"]["passportVaultState"]["persistence"],
        "owner_private_atomic_file"
    );
    assert_eq!(
        capabilities["result"]["passportVaultState"]["settlesOnMidnight"],
        false
    );

    let lock = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-create",
        "method": "vault.lock.create",
        "params": {
            "minimumAgeYears": 18,
            "requiredIssuingState": "US",
            "requiredDocumentNumber": "AB1234567",
            "maximumClaimAmount": "40",
            "initialAmount": "100",
            "confirmed": true,
            "intent": "CREATE_PASSPORT_VAULT_LOCK"
        }
    }));
    assert_eq!(lock["result"]["lock"]["lockId"], 0);
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "vault-persist-deposit",
            "method": "vault.deposit",
            "params": {"lockId": 0, "amount": "20", "confirmed": true, "intent": "DEPOSIT_TO_PASSPORT_VAULT"}
        }))["result"]["lock"]["remaining"],
        "120"
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "vault-persist-claim",
            "method": "vault.claim",
            "params": {"lockId": 0, "credentialId": credential_id.clone(), "amount": "40", "confirmed": true, "intent": "CLAIM_FROM_PASSPORT_VAULT"}
        }))["result"]["lock"]["remaining"],
        "80"
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "vault-persist-withdraw",
            "method": "vault.withdraw",
            "params": {"lockId": 0, "amount": "10", "confirmed": true, "intent": "WITHDRAW_FROM_PASSPORT_VAULT"}
        }))["result"]["lock"]["remaining"],
        "70"
    );
    first_process.quit();

    let vault_path = store.root.join("private/passport-vault.json");
    let stored = fs::read_to_string(&vault_path).expect("standalone vault store");
    assert!(stored.contains("\"schemaVersion\": 1"));
    assert!(!stored.contains(&credential_id));
    for forbidden in [
        "signedBytes",
        "detachedProof",
        "privateMaterial",
        "holderDid",
    ] {
        assert!(!stored.contains(forbidden));
    }

    let mut second_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let restored = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-restored",
        "method": "vault.locks.list", "params": {}
    }));
    assert_eq!(restored["result"]["vault"]["source"], "standalone");
    assert_eq!(restored["result"]["vault"]["totalDeposited"], "120");
    assert_eq!(restored["result"]["vault"]["totalReleased"], "50");
    assert_eq!(restored["result"]["vault"]["totalLocked"], "70");
    assert_eq!(restored["result"]["vault"]["claimCount"], 1);
    assert_eq!(restored["result"]["vault"]["locks"][0]["remaining"], "70");

    let replay = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-replay",
        "method": "vault.claim",
        "params": {"lockId": 0, "credentialId": credential_id.clone(), "amount": "1", "confirmed": true, "intent": "CLAIM_FROM_PASSPORT_VAULT"}
    }));
    assert_eq!(replay["error"]["code"], "conflict");
    let next_lock = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-next-lock",
        "method": "vault.lock.create",
        "params": {
            "minimumAgeYears": 21,
            "maximumClaimAmount": "5",
            "initialAmount": "5",
            "confirmed": true,
            "intent": "CREATE_PASSPORT_VAULT_LOCK"
        }
    }));
    assert_eq!(next_lock["result"]["lock"]["lockId"], 1);
    second_process.quit();

    let mut third_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let final_state = third_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "vault-persist-final",
        "method": "vault.locks.list", "params": {}
    }));
    assert_eq!(
        final_state["result"]["vault"]["locks"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(final_state["result"]["vault"]["claimCount"], 1);
    third_process.quit();
}

#[test]
fn executable_restores_profile_scoped_did_inventory_in_a_new_process() {
    const FIXTURE_DID: &str =
        "did:midnight:undeployed:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn(&store.path);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-create-profile",
        "method": "wallet.profile.create", "params": { "displayName": "DID owner" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "did-select-profile",
            "method": "wallet.profile.select", "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    let resolved = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-resolve",
        "method": "did.resolve", "params": { "did": FIXTURE_DID }
    }));
    assert_eq!(resolved["ok"], true);
    assert_eq!(
        resolved["result"]["didRecord"]["document"]["id"],
        FIXTURE_DID
    );
    assert_eq!(resolved["result"]["didRecord"]["source"], "standalone");
    assert_eq!(
        resolved["result"]["didRecord"]["document"]["verificationMethods"]
            .as_array()
            .expect("methods")
            .len(),
        2
    );
    let unknown = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-unknown", "method": "did.resolve",
        "params": { "did": format!("did:midnight:undeployed:{}", "f".repeat(64)) }
    }));
    assert_eq!(unknown["error"]["code"], "not_found");
    first_process.quit();

    let mut second_process = ProcessHarness::spawn(&store.path);
    let inventory = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-list", "method": "did.list", "params": {}
    }));
    assert_eq!(
        inventory["result"]["didRecords"][0]["document"]["id"],
        FIXTURE_DID
    );
    assert_eq!(inventory["result"]["didRecords"][0]["source"], "stored");
    assert_eq!(second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-get", "method": "did.get", "params": { "did": FIXTURE_DID }
    }))["ok"], true);
    assert_eq!(second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-forget", "method": "did.forget", "params": { "did": FIXTURE_DID }
    }))["result"]["forgotten"], true);
    assert!(second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "did-list-empty", "method": "did.list", "params": {}
    }))["result"]["didRecords"].as_array().expect("records").is_empty());
    second_process.quit();
}

#[cfg(feature = "development-did-approval-fixture")]
#[test]
fn executable_restores_managed_did_ownership_after_restart() {
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "managed-create-profile",
        "method": "wallet.profile.create", "params": { "displayName": "Managed DID" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "managed-select",
            "method": "wallet.profile.select", "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1", "id": "managed-security",
            "method": "wallet.security.initialize", "params": {}
        }))["ok"],
        true
    );
    let created_did = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "managed-did-create",
        "method": "did.create", "params": {}
    }));
    assert_eq!(
        created_did["ok"], true,
        "unexpected response: {created_did}"
    );
    let did = created_did["result"]["didRecord"]["document"]["id"]
        .as_str()
        .expect("created did")
        .to_owned();
    let updated = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "managed-did-update",
        "method": "did.update", "params": {
            "operation": "addAlsoKnownAs",
            "did": did,
            "value": "https://example.test/managed"
        }
    }));
    assert_eq!(updated["ok"], true, "unexpected response: {updated}");
    assert_eq!(
        updated["result"]["didRecord"]["documentMetadata"]["versionId"],
        "standalone-2"
    );
    assert!(!updated.to_string().contains("key_"));
    first_process.quit();

    let mut second_process = ProcessHarness::spawn_with_development_did_approval(&store.path);
    let restored = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "managed-did-get",
        "method": "did.get", "params": { "did": did }
    }));
    assert_eq!(restored["result"]["didRecord"]["source"], "stored");
    assert_eq!(
        restored["result"]["didRecord"]["document"]["alsoKnownAs"][0],
        "https://example.test/managed"
    );
    let updated_after_restart = second_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "managed-did-update-after-restart",
        "method": "did.update", "params": {
            "operation": "removeAlsoKnownAs",
            "did": did,
            "value": "https://example.test/managed"
        }
    }));
    assert_eq!(
        updated_after_restart["ok"], true,
        "unexpected response: {updated_after_restart}"
    );
    assert_eq!(
        updated_after_restart["result"]["didRecord"]["document"]["alsoKnownAs"],
        json!([])
    );
    second_process.quit();
}

#[test]
fn executable_restores_public_submission_status_in_a_new_process() {
    let store = TestStore::new();
    let journal_path = store.root.join("private/submission-journal.json");
    let journal_path = journal_path
        .to_str()
        .expect("fixture journal path should be Unicode");
    let environment = [("OXID_MIDNIGHT_SUBMISSION_JOURNAL_PATH", journal_path)];
    let mut first_process = ProcessHarness::spawn_with_environment(&store.path, &environment);
    let created = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Submission recovery" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "submission-select",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "submission-initialize",
            "method": "wallet.security.initialize",
            "params": {}
        }))["ok"],
        true
    );
    let derived = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-derive",
        "method": "wallet.account.derive",
        "params": {}
    }));
    let recipient = derived["result"]["account"]["receiveAddress"]["value"]
        .as_str()
        .expect("derived receive address should be public")
        .to_owned();
    assert_eq!(
        first_process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "submission-sync",
            "method": "wallet.connect",
            "params": {}
        }))["ok"],
        true
    );
    let prepared = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-prepare",
        "method": "wallet.transaction.prepare_unshielded",
        "params": {
            "recipientAddress": recipient,
            "amountAtomicUnits": "1500000"
        }
    }));
    let transfer = &prepared["result"]["transfer"];
    let draft_id = transfer["draftId"]
        .as_str()
        .expect("draft identifier should be public")
        .to_owned();
    let challenge = transfer["authorizationChallenge"]
        .as_str()
        .expect("authorization challenge should be public")
        .to_owned();
    let denied_authorization = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-authorize",
        "method": "wallet.transaction.authorize_unshielded",
        "params": {
            "draftId": draft_id,
            "authorizationChallenge": challenge,
            "confirmation": {
                "title": "Authorize NIGHT transfer",
                "summary": "Public input is not trusted approval",
                "confirmed": true
            }
        }
    }));
    assert_eq!(
        denied_authorization["error"]["code"],
        "approval_unavailable"
    );
    assert!(denied_authorization.get("result").is_none());
    let submitted = first_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-submit",
        "method": "wallet.transaction.submit_unshielded",
        "params": {
            "draftId": draft_id,
            "confirmation": {
                "title": "Submit NIGHT transfer",
                "summary": "Submit the persistent submission fixture",
                "confirmed": true
            }
        }
    }));
    assert_eq!(submitted["ok"], false);
    assert!(submitted.get("result").is_none());
    let before_restart = first_process.request(json!({
        "protocol": "oxid.headless.v1", "id": "denied-history",
        "method": "wallet.transaction.submission_history", "params": {}
    }));
    let before_restart = before_restart["result"]["submissions"]
        .as_array()
        .expect("public pending draft status is returned");
    assert_eq!(before_restart.len(), 1);
    assert_eq!(before_restart[0]["draftId"], draft_id);
    assert_eq!(before_restart[0]["state"], "not_started");
    assert!(before_restart[0]["transactionId"].is_null());
    first_process.quit();

    // A public included-receipt fixture exercises restart reads independently
    // of authority to originate a transaction. Trusted positive movement is
    // covered by the explicit in-memory composition in capability_contracts.
    let transaction_id = "ab".repeat(32);
    let journal = json!({
        "version": 2,
        "records": [{
            "profile_id": profile_id,
            "network_id": "undeployed",
            "draft_id": draft_id,
            "planning_fingerprint": "12".repeat(32),
            "expires_at_millis": 1_700_003_600_000_u64,
            "updated_at_millis": 1_700_000_000_000_u64,
            "fee_specks": "42",
            "transaction_hash": transaction_id,
            "anchor_block_hash": "34".repeat(32),
            "block_hash": "cd".repeat(32),
            "block_height": 42,
            "state": "included",
            "mode": "simulated"
        }]
    });
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut fixture = options
        .open(journal_path)
        .expect("private receipt fixture opens");
    serde_json::to_writer(&mut fixture, &journal).expect("public receipt fixture serializes");
    fixture
        .sync_all()
        .expect("receipt fixture is durable before restart");
    drop(fixture);

    let mut second_process = ProcessHarness::spawn_with_environment(&store.path, &environment);
    let history = second_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-history",
        "method": "wallet.transaction.submission_history",
        "params": {}
    }));
    assert_eq!(history["result"]["submissions"][0]["draftId"], draft_id);
    assert_eq!(history["result"]["submissions"][0]["state"], "included");
    assert_eq!(
        history["result"]["submissions"][0]["transactionId"],
        transaction_id
    );
    assert_eq!(
        history["result"]["submissions"][0]["reconciliationAllowed"],
        false
    );
    let restored = second_process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "submission-status",
        "method": "wallet.transaction.submission_status",
        "params": { "draftId": draft_id }
    }));
    assert_eq!(restored["result"]["submissionStatus"]["state"], "included");
    assert_eq!(
        restored["result"]["submissionStatus"]["transactionId"],
        transaction_id
    );
    second_process.quit();
}

#[test]
fn executable_fails_startup_on_partial_live_configuration_without_echoing_values() {
    let store = TestStore::new();
    let output = Command::new(env!("CARGO_BIN_EXE_oxid-headless"))
        .env("OXID_PROFILE_STORE_PATH", &store.path)
        .env("OXID_MIDNIGHT_NETWORK_ID", "undeployed")
        .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
        .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
        .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
        .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
        .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
        .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
        .env_remove("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_SUBMISSION_JOURNAL_PATH")
        .env_remove("OXID_MIDNIGHT_DID_RESOLVER_URL")
        .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
        .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
        .output()
        .expect("headless wallet should report startup failure");

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("startup error should be UTF-8");
    assert!(stderr.contains("requires the read-only indexer values"));
    assert!(!stderr.contains(LIVE_ADDRESS));
}

#[test]
fn executable_requires_standalone_routes_for_authenticated_vault_replay() {
    let store = TestStore::new();
    let output = Command::new(env!("CARGO_BIN_EXE_oxid-headless"))
        .env("OXID_PROFILE_STORE_PATH", &store.path)
        .env("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT", "42")
        .env_remove("OXID_MIDNIGHT_NETWORK_ID")
        .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
        .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
        .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
        .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
        .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
        .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
        .env_remove("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH")
        .env_remove("OXID_MIDNIGHT_SUBMISSION_JOURNAL_PATH")
        .env_remove("OXID_MIDNIGHT_DID_RESOLVER_URL")
        .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
        .output()
        .expect("headless wallet should report startup failure");

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("startup error should be UTF-8");
    assert!(stderr.contains("canonical replay requires the complete standalone Midnight routes"));
    assert!(!stderr.contains("42"));
}

#[test]
fn executable_fails_startup_on_partial_credential_configuration_without_echoing_values() {
    let store = TestStore::new();
    let private_route = store.root.join("private/do-not-echo-credentials.enc");
    let output = Command::new(env!("CARGO_BIN_EXE_oxid-headless"))
        .env("OXID_PROFILE_STORE_PATH", &store.path)
        .env("OXID_CREDENTIAL_STORE_PATH", &private_route)
        .env_remove("OXID_CREDENTIAL_KEY_PATH")
        .env_remove("OXID_MIDNIGHT_NETWORK_ID")
        .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
        .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
        .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
        .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
        .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
        .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
        .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
        .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
        .output()
        .expect("headless wallet should report startup failure");

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("startup error should be UTF-8");
    assert!(stderr.contains("credential store and key paths must be configured together"));
    assert!(!stderr.contains("do-not-echo-credentials"));
}

#[test]
fn executable_rejects_a_relative_vault_store_without_echoing_the_path() {
    let store = TestStore::new();
    let output = Command::new(env!("CARGO_BIN_EXE_oxid-headless"))
        .env("OXID_PROFILE_STORE_PATH", &store.path)
        .env(
            "OXID_PASSPORT_VAULT_STORE_PATH",
            "relative-do-not-echo-passport-vault.json",
        )
        .env_remove("OXID_MIDNIGHT_NETWORK_ID")
        .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
        .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
        .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
        .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
        .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
        .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
        .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
        .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
        .output()
        .expect("headless wallet should report startup failure");

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("startup error should be UTF-8");
    assert!(stderr.contains("must be a normalized absolute file path"));
    assert!(!stderr.contains("relative-do-not-echo"));
}

#[test]
fn executable_rejects_insecure_did_resolver_without_echoing_the_route() {
    let store = TestStore::new();
    let output = Command::new(env!("CARGO_BIN_EXE_oxid-headless"))
        .env("OXID_PROFILE_STORE_PATH", &store.path)
        .env(
            "OXID_MIDNIGHT_DID_RESOLVER_URL",
            "http://resolver.example/sensitive-route-name",
        )
        .env_remove("OXID_MIDNIGHT_NETWORK_ID")
        .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
        .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
        .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
        .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
        .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
        .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
        .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
        .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
        .output()
        .expect("headless wallet should report startup failure");

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("startup error should be UTF-8");
    assert!(stderr.contains("non-loopback DID resolver URLs must use HTTPS"));
    assert!(!stderr.contains("sensitive-route-name"));
    assert!(!stderr.contains("resolver.example"));
}

#[test]
fn executable_accepts_private_checkpoints_only_for_supported_live_stacks() {
    let store = TestStore::new();
    let dust_path = store.root.join("private/dust-checkpoints.bin");
    let dust_path = dust_path
        .to_str()
        .expect("fixture checkpoint path is Unicode");
    let shielded_path = store.root.join("private/shielded-checkpoints.bin");
    let shielded_path = shielded_path
        .to_str()
        .expect("fixture checkpoint path is Unicode");
    for (variable, path) in [
        ("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH", dust_path),
        ("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH", shielded_path),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oxid-headless"));
        command
            .env("OXID_PROFILE_STORE_PATH", &store.path)
            .env_remove("OXID_MIDNIGHT_NETWORK_ID")
            .env_remove("OXID_MIDNIGHT_INDEXER_WS_URL")
            .env_remove("OXID_MIDNIGHT_UNSHIELDED_ADDRESS")
            .env_remove("OXID_MIDNIGHT_INDEXER_HTTP_URL")
            .env_remove("OXID_MIDNIGHT_NODE_WS_URL")
            .env_remove("OXID_MIDNIGHT_PROOF_SERVER_URL")
            .env_remove("OXID_MIDNIGHT_PROVING_CACHE_DIR")
            .env_remove("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH")
            .env_remove("OXID_MIDNIGHT_SUBMISSION_JOURNAL_PATH")
            .env_remove("OXID_PASSPORT_VAULT_DEPLOYMENT_HEIGHT")
            .env_remove("OXID_PRESENTATION_ARTIFACTS_DIR")
            .env(variable, path);
        let output = command
            .output()
            .expect("headless wallet reports an incomplete live boundary");
        assert!(!output.status.success());
        assert!(
            String::from_utf8(output.stderr)
                .expect("startup error is UTF-8")
                .contains("requires the read-only indexer values")
        );
    }

    let process = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            (
                "OXID_MIDNIGHT_INDEXER_WS_URL",
                "ws://127.0.0.1:18088/api/v1/graphql/ws",
            ),
            (
                "OXID_MIDNIGHT_INDEXER_HTTP_URL",
                "http://127.0.0.1:18088/api/v1/graphql",
            ),
            ("OXID_MIDNIGHT_NODE_WS_URL", "ws://127.0.0.1:19944"),
            ("OXID_MIDNIGHT_PROOF_SERVER_URL", "http://127.0.0.1:16300"),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
            ("OXID_MIDNIGHT_DUST_CHECKPOINT_PATH", dust_path),
            ("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH", shielded_path),
        ],
    );
    process.quit();

    let process = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            (
                "OXID_MIDNIGHT_INDEXER_WS_URL",
                "ws://127.0.0.1:18088/api/v1/graphql/ws",
            ),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
            ("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH", shielded_path),
        ],
    );
    process.quit();
}

#[test]
fn executable_rebuilds_resumes_and_refreshes_a_live_shielded_checkpoint() {
    let store = TestStore::new();
    let private_directory = store.root.join("private");
    fs::create_dir_all(&private_directory).expect("private fixture directory is created");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        fs::set_permissions(&store.root, fs::Permissions::from_mode(0o700))
            .expect("public fixture directory permissions are restricted");
        fs::set_permissions(&private_directory, fs::Permissions::from_mode(0o700))
            .expect("private fixture directory permissions are restricted");
    }
    let shielded_path = private_directory.join("shielded-checkpoints.bin");
    fs::write(&shielded_path, b"corrupt-shielded-checkpoint")
        .expect("corrupt fixture checkpoint is written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        fs::set_permissions(&shielded_path, fs::Permissions::from_mode(0o600))
            .expect("private fixture checkpoint permissions are restricted");
    }
    let shielded_path_text = shielded_path
        .to_str()
        .expect("fixture checkpoint path is Unicode");
    let (endpoint, fixture, server) = spawn_shielded_indexer_fixture();
    let mut process = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            ("OXID_MIDNIGHT_INDEXER_WS_URL", &endpoint),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
            ("OXID_MIDNIGHT_SHIELDED_CHECKPOINT_PATH", shielded_path_text),
        ],
    );
    let created = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "shielded-live-create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Live shielded flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("profile has an identifier");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "shielded-live-select",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "shielded-live-initialize",
            "method": "wallet.security.initialize",
            "params": {}
        }))["result"]["security"]["state"],
        "unlocked"
    );

    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "shielded-live-start",
            "method": "wallet.shielded.sync.start",
            "params": {}
        }))["result"]["shieldedSync"]["state"],
        "syncing"
    );
    assert_eq!(
        fixture
            .refresh_starts
            .recv_timeout(Duration::from_secs(15))
            .expect("rebuild subscription should reach the fixture"),
        0
    );
    fixture
        .release_rebuild
        .send(())
        .expect("fixture should still be waiting to deliver the rebuild event");
    let rebuilt = wait_for_shielded_sync(&mut process, "shielded-live-rebuild");
    let rebuilt = &rebuilt["result"]["shieldedSync"];
    assert_eq!(rebuilt["state"], "synced");
    assert_eq!(rebuilt["currentCursor"], 2);
    assert_eq!(rebuilt["targetCursor"], 2);
    assert_eq!(rebuilt["eventsProcessed"], 1);
    assert_eq!(rebuilt["ownedNoteCount"], 0);
    assert_eq!(rebuilt["commitmentCount"], 1);
    assert_eq!(rebuilt["balances"], json!([]));
    assert!(
        fs::metadata(&shielded_path)
            .expect("replacement checkpoint exists")
            .len()
            > b"corrupt-shielded-checkpoint".len() as u64
    );

    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "shielded-live-resume",
            "method": "wallet.shielded.sync.start",
            "params": {}
        }))["result"]["shieldedSync"]["state"],
        "syncing"
    );
    assert_eq!(
        fixture
            .refresh_starts
            .recv_timeout(Duration::from_secs(15))
            .expect("refresh subscription should reach the fixture before status is observed"),
        3
    );
    let refreshed = wait_for_shielded_sync(&mut process, "shielded-live-current");
    let refreshed = &refreshed["result"]["shieldedSync"];
    assert_eq!(refreshed["state"], "synced");
    assert_eq!(refreshed["currentCursor"], 2);
    assert_eq!(refreshed["targetCursor"], 2);
    assert_eq!(refreshed["eventsProcessed"], 0);
    assert_eq!(refreshed["ownedNoteCount"], 0);
    assert_eq!(refreshed["commitmentCount"], 1);
    assert_eq!(refreshed["failure"], Value::Null);
    let encoded = serde_json::to_string(refreshed).expect("shielded response serializes");
    assert!(!encoded.contains(shielded_path_text));
    assert!(!encoded.contains(FOREIGN_ZSWAP_OUTPUT));
    assert!(!encoded.contains("seed"));

    server.join().expect("shielded fixture exits");
    process.quit();
}

#[test]
fn executable_exercises_the_standalone_protected_key_flow() {
    let store = TestStore::new();
    let mut process = ProcessHarness::spawn(&store.path);
    let created = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Standalone secure flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "select",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );

    let initial_status = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "status",
        "method": "wallet.security.status",
        "params": {}
    }));
    assert_eq!(
        initial_status["result"]["security"]["state"],
        "uninitialized"
    );
    let initialized = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "initialize",
        "method": "wallet.security.initialize",
        "params": {}
    }));
    assert_eq!(initialized["result"]["security"]["state"], "unlocked");
    assert_eq!(
        initialized["result"]["security"]["protection"],
        "development_only"
    );

    let ed25519 = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "generate-ed25519",
        "method": "wallet.key.generate",
        "params": {
            "label": "Authentication key",
            "algorithm": "ed25519",
            "purpose": "authentication"
        }
    }));
    let ed25519_ref = ed25519["result"]["key"]["keyRef"]
        .as_str()
        .expect("opaque Ed25519 reference should be returned")
        .to_owned();
    assert_eq!(
        ed25519["result"]["key"]["publicKey"]["encoding"],
        "ed25519-compressed"
    );
    let p256 = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "generate-p256",
        "method": "wallet.key.generate",
        "params": {
            "label": "Assertion key",
            "algorithm": "p256",
            "purpose": "assertion"
        }
    }));
    let p256_ref = p256["result"]["key"]["keyRef"]
        .as_str()
        .expect("opaque P-256 reference should be returned")
        .to_owned();
    assert_eq!(
        p256["result"]["key"]["publicKey"]["encoding"],
        "sec1-compressed"
    );
    let jubjub = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "generate-jubjub",
        "method": "wallet.key.generate",
        "params": {
            "label": "Compact holder presentation",
            "algorithm": "jubjub",
            "purpose": "assertion"
        }
    }));
    let jubjub_ref = jubjub["result"]["key"]["keyRef"]
        .as_str()
        .expect("opaque Jubjub reference should be returned")
        .to_owned();
    assert_eq!(
        jubjub["result"]["key"]["publicKey"]["encoding"],
        "jubjub-compressed"
    );
    assert_eq!(
        jubjub["result"]["key"]["publicKey"]["bytesHex"]
            .as_str()
            .map(str::len),
        Some(64)
    );

    for (algorithm, key_ref, _signature_hex_length) in [
        ("ed25519", &ed25519_ref, 128),
        ("p256", &p256_ref, 128),
        ("jubjub", &jubjub_ref, 192),
    ] {
        let signed = process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": format!("sign-{algorithm}"),
            "method": "wallet.key.sign",
            "params": {
                "keyRef": key_ref,
                "payloadHex": "7374616e64616c6f6e652d6368616c6c656e6765",
                "confirmation": {
                    "title": "Sign conformance challenge",
                    "summary": "Authorize the public standalone test payload",
                    "confirmed": true
                }
            }
        }));
        assert_eq!(signed["error"]["code"], "approval_unavailable");
    }

    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "lock",
            "method": "wallet.security.lock",
            "params": {}
        }))["result"]["security"]["state"],
        "locked"
    );
    let locked_sign = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "locked-sign",
        "method": "wallet.key.sign",
        "params": {
            "keyRef": ed25519_ref,
            "payloadHex": "00",
            "confirmation": {
                "title": "Sign while locked",
                "summary": "This operation must fail closed",
                "confirmed": true
            }
        }
    }));
    assert_eq!(locked_sign["error"]["code"], "approval_unavailable");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "unlock",
            "method": "wallet.security.unlock",
            "params": {}
        }))["result"]["security"]["state"],
        "unlocked"
    );

    let denied_delete = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "delete-denied",
        "method": "wallet.key.delete",
        "params": {
            "keyRef": ed25519_ref,
            "confirmation": {
                "title": "Delete test key",
                "summary": "Remove the ephemeral test key",
                "confirmed": false
            }
        }
    }));
    assert_eq!(denied_delete["error"]["code"], "approval_unavailable");
    for key_ref in [&ed25519_ref, &p256_ref, &jubjub_ref] {
        let deleted = process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "delete",
            "method": "wallet.key.delete",
            "params": {
                "keyRef": key_ref,
                "confirmation": {
                    "title": "Delete test key",
                    "summary": "Remove the ephemeral test key",
                    "confirmed": true
                }
            }
        }));
        assert_eq!(deleted["error"]["code"], "approval_unavailable");
    }
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "list",
            "method": "wallet.key.list",
            "params": {}
        }))["result"]["keys"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    process.quit();
}

#[test]
fn executable_restores_two_wallet_profiles_in_one_realm_after_restart() {
    let store = TestStore::new();
    let mut first_process = ProcessHarness::spawn(&store.path);
    let mut expected = Vec::new();

    for (suffix, display_name) in [("first", "First wallet"), ("second", "Second wallet")] {
        let created = first_process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": format!("create-{suffix}"),
            "method": "wallet.profile.create",
            "params": { "displayName": display_name }
        }));
        let profile_id = created["result"]["profile"]["id"]
            .as_str()
            .expect("created profile should have an identifier")
            .to_owned();
        assert_eq!(
            first_process.request(json!({
                "protocol": "oxid.headless.v1",
                "id": format!("select-{suffix}"),
                "method": "wallet.profile.select",
                "params": { "profileId": &profile_id }
            }))["ok"],
            true
        );
        assert_eq!(
            first_process.request(json!({
                "protocol": "oxid.headless.v1",
                "id": format!("initialize-{suffix}"),
                "method": "wallet.security.initialize",
                "params": {}
            }))["result"]["security"]["state"],
            "unlocked"
        );
        let derived = first_process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": format!("derive-{suffix}"),
            "method": "wallet.account.derive",
            "params": { "accountIndex": 0, "addressIndex": 0 }
        }));
        assert_eq!(derived["ok"], true, "unexpected response: {derived}");
        expected.push((
            profile_id,
            derived["result"]["account"]["receiveAddress"]["value"]
                .as_str()
                .expect("public address should be returned")
                .to_owned(),
            derived["result"]["account"]["transactionKeyRef"]
                .as_str()
                .expect("opaque transaction key should be returned")
                .to_owned(),
        ));
    }
    assert_ne!(expected[0].1, expected[1].1);
    first_process.quit();

    let mut restarted = ProcessHarness::spawn(&store.path);
    for (profile_id, address, key_reference) in expected {
        assert_eq!(
            restarted.request(json!({
                "protocol": "oxid.headless.v1",
                "id": format!("restart-select-{profile_id}"),
                "method": "wallet.profile.select",
                "params": { "profileId": &profile_id }
            }))["ok"],
            true
        );
        assert_eq!(
            restarted.request(json!({
                "protocol": "oxid.headless.v1",
                "id": format!("restart-status-{profile_id}"),
                "method": "wallet.security.status",
                "params": {}
            }))["result"]["security"]["state"],
            "unlocked"
        );
        let derived = restarted.request(json!({
            "protocol": "oxid.headless.v1",
            "id": format!("restart-derive-{profile_id}"),
            "method": "wallet.account.derive",
            "params": { "accountIndex": 0, "addressIndex": 0 }
        }));
        assert_eq!(
            derived["result"]["account"]["receiveAddress"]["value"],
            address
        );
        assert_eq!(
            derived["result"]["account"]["transactionKeyRef"],
            key_reference
        );
        assert_eq!(
            restarted.request(json!({
                "protocol": "oxid.headless.v1",
                "id": format!("restart-sign-{profile_id}"),
                "method": "wallet.key.sign",
                "params": {
                    "keyRef": &key_reference,
                    "payloadHex": "726573746172742d636f6e74696e75697479",
                    "confirmation": {
                        "title": "Verify restart continuity",
                        "summary": "Authorize a bounded public regression-test payload",
                        "confirmed": true
                    }
                }
            }))["error"]["code"],
            "approval_unavailable"
        );
    }
    restarted.quit();
}

#[test]
fn executable_exercises_midnight_account_parity_without_secret_input() {
    let store = TestStore::new();
    let mut process = ProcessHarness::spawn(&store.path);
    let created = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "account-create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Standalone account flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "account-select-profile",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );

    let networks = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "networks",
        "method": "wallet.network.list",
        "params": {}
    }));
    assert_eq!(networks["result"]["selectedNetworkId"], "undeployed");
    assert!(
        networks["result"]["networks"]
            .as_array()
            .is_some_and(|items| items.len() == 4)
    );

    let before_initialize = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "derive-before-initialize",
        "method": "wallet.account.derive",
        "params": {}
    }));
    assert_eq!(before_initialize["error"]["code"], "failed_precondition");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "account-security-initialize",
            "method": "wallet.security.initialize",
            "params": {}
        }))["result"]["security"]["state"],
        "unlocked"
    );
    let derived = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "derive-account",
        "method": "wallet.account.derive",
        "params": { "accountIndex": 0, "addressIndex": 0 }
    }));
    assert_eq!(derived["ok"], true, "unexpected response: {derived}");
    assert_eq!(
        derived["result"]["account"]["accountId"],
        "midnight_account_0_0"
    );
    assert_eq!(
        derived["result"]["account"]["custodyMode"],
        "development_only"
    );
    let derived_address = derived["result"]["account"]["receiveAddress"]["value"]
        .as_str()
        .expect("derived public address should be returned")
        .to_owned();
    let transaction_key_ref = derived["result"]["account"]["transactionKeyRef"]
        .as_str()
        .expect("opaque transaction key reference should be returned")
        .to_owned();
    assert!(derived_address.starts_with("mn_addr_undeployed1"));
    assert_public_derived_account(&derived["result"]["account"]);

    let repeated = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "derive-account-again",
        "method": "wallet.account.derive",
        "params": { "accountIndex": 0, "addressIndex": 0 }
    }));
    assert_eq!(
        repeated["result"]["account"]["transactionKeyRef"],
        transaction_key_ref
    );
    assert_eq!(
        repeated["result"]["account"]["receiveAddress"]["value"],
        derived_address
    );
    let signed = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "sign-derived-account",
        "method": "wallet.key.sign",
        "params": {
            "keyRef": transaction_key_ref,
            "payloadHex": "4d69646e69676874207472616e73616374696f6e20696e74656e74",
            "confirmation": {
                "title": "Sign Midnight transaction intent",
                "summary": "Authorize the bounded public headless conformance payload",
                "confirmed": true
            }
        }
    }));
    assert_eq!(signed["error"]["code"], "approval_unavailable");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "derive-account-out-of-bounds",
            "method": "wallet.account.derive",
            "params": { "addressIndex": 2147483648_u64 }
        }))["error"]["code"],
        "invalid_argument"
    );

    let before = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "account-before-sync",
        "method": "wallet.account.get",
        "params": {}
    }));
    assert_eq!(before["result"]["account"]["source"], "simulated");
    assert_eq!(
        before["result"]["account"]["addresses"][0]["value"],
        derived_address
    );
    let balances_before = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "balances-before-sync",
        "method": "wallet.balance.snapshot",
        "params": {}
    }));
    let automatic_sync_state = before["result"]["account"]["sync"]["state"]
        .as_str()
        .expect("account sync state should be present");
    match automatic_sync_state {
        "never_synced" => assert_eq!(before["result"]["account"]["balances"], json!([])),
        "synced" => {
            assert_eq!(
                before["result"]["account"]["balances"][0]["atomicUnits"],
                "12000000000000000"
            );
            assert_eq!(
                before["result"]["account"]["balances"][1]["atomicUnits"],
                "5000000"
            );
        }
        state => panic!("unexpected automatic account sync state: {state}"),
    }
    match balances_before["result"]["sync"]["state"].as_str() {
        Some("never_synced") => assert_eq!(balances_before["result"]["balances"], json!([])),
        Some("synced") => {
            assert_eq!(
                balances_before["result"]["balances"][0]["atomicUnits"],
                "12000000000000000"
            );
            assert_eq!(
                balances_before["result"]["balances"][1]["atomicUnits"],
                "5000000"
            );
        }
        Some(state) => panic!("unexpected automatic balance sync state: {state}"),
        None => panic!("balance sync state should be present"),
    }

    let connected = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "connect",
        "method": "wallet.connect",
        "params": {}
    }));
    assert_eq!(connected["result"]["account"]["sync"]["state"], "synced");
    assert_eq!(connected["result"]["account"]["sync"]["chainTipHeight"], 42);
    assert_eq!(
        connected["result"]["account"]["balances"][0]["atomicUnits"],
        "12000000000000000"
    );
    assert_eq!(
        connected["result"]["account"]["balances"][1]["atomicUnits"],
        "5000000"
    );
    let repeated_after_sync = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "derive-account-after-sync",
        "method": "wallet.account.derive",
        "params": { "accountIndex": 0, "addressIndex": 0 }
    }));
    assert_eq!(
        repeated_after_sync["result"]["account"]["transactionKeyRef"],
        transaction_key_ref
    );
    let balances_after = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "balances-after-sync",
        "method": "wallet.balance.snapshot",
        "params": {}
    }));
    assert_eq!(
        balances_after["result"]["balances"][0]["atomicUnits"],
        "12000000000000000"
    );
    assert_eq!(balances_after["result"]["sync"]["state"], "synced");

    let history = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "history",
        "method": "wallet.transaction.history",
        "params": {}
    }));
    assert_eq!(history["result"]["source"], "simulated");
    assert_eq!(
        history["result"]["transactions"][0]["transactionId"],
        "simulated_outgoing"
    );
    assert_eq!(
        history["result"]["transactions"][0]["direction"],
        "outgoing"
    );

    let prepared = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "transfer-prepare",
        "method": "wallet.transaction.prepare_unshielded",
        "params": {
            "recipientAddress": derived_address,
            "amountAtomicUnits": "1500000"
        }
    }));
    assert_eq!(prepared["ok"], true, "unexpected response: {prepared}");
    assert_eq!(prepared["result"]["transfer"]["state"], "prepared");
    assert_eq!(prepared["result"]["transfer"]["inputCount"], 1);
    assert_eq!(
        prepared["result"]["transfer"]["change"]["atomicUnits"],
        "500000"
    );
    assert_eq!(prepared["result"]["transfer"]["submissionReady"], false);
    let draft_id = prepared["result"]["transfer"]["draftId"]
        .as_str()
        .expect("draft id should be returned")
        .to_owned();
    let challenge = prepared["result"]["transfer"]["authorizationChallenge"]
        .as_str()
        .expect("authorization challenge should be returned")
        .to_owned();
    let authorized = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "transfer-authorize",
        "method": "wallet.transaction.authorize_unshielded",
        "params": {
            "draftId": draft_id,
            "authorizationChallenge": challenge,
            "confirmation": {
                "title": "Authorize NIGHT transfer",
                "summary": "Send 1.5 NIGHT; proving and submission remain pending",
                "confirmed": true
            }
        }
    }));
    assert_eq!(authorized["error"]["code"], "approval_unavailable");
    assert!(authorized.get("result").is_none());
    assert!(!authorized.to_string().contains("signatureHex"));
    assert!(!authorized.to_string().contains("transactionHex"));
    let retained = process.request(json!({
        "protocol": "oxid.headless.v1", "id": "denied-transfer-draft",
        "method": "wallet.transaction.draft", "params": { "draftId": draft_id }
    }));
    assert_eq!(retained["result"]["transfer"]["state"], "prepared");
    assert_eq!(retained["result"]["transfer"]["submissionReady"], false);

    let preprod = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "select-preprod",
        "method": "wallet.network.select",
        "params": { "networkId": "preprod" }
    }));
    assert_eq!(preprod["result"]["selectedNetworkId"], "preprod");
    let preprod_unbound = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "preprod-unbound-account",
        "method": "wallet.account.get",
        "params": {}
    }));
    assert_eq!(preprod_unbound["error"]["code"], "capability_unavailable");
    let preprod_derived = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "preprod-account-derive",
        "method": "wallet.account.derive",
        "params": { "accountIndex": 0, "addressIndex": 0 }
    }));
    assert_eq!(
        preprod_derived["ok"], true,
        "unexpected response: {preprod_derived}"
    );
    assert!(
        preprod_derived["result"]["account"]["receiveAddress"]["value"]
            .as_str()
            .is_some_and(|address| address.starts_with("mn_addr_preprod1"))
    );
    let preprod_address = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "preprod-address",
        "method": "wallet.address.unshielded",
        "params": {}
    }));
    assert!(
        preprod_address["result"]["address"]["value"]
            .as_str()
            .is_some_and(|address| address.starts_with("mn_addr_preprod1"))
    );
    assert_eq!(preprod_address["result"]["source"], "simulated");

    let rejected = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "unknown-network",
        "method": "wallet.network.select",
        "params": { "networkId": "unknown" }
    }));
    assert_eq!(rejected["error"]["code"], "unsupported_network");
    process.quit();
}

#[test]
fn executable_derives_and_syncs_a_live_account_without_secret_input() {
    let (endpoint, server) = spawn_indexer_fixture();
    let store = TestStore::new();
    let mut process = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            ("OXID_MIDNIGHT_INDEXER_WS_URL", endpoint.as_str()),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
        ],
    );
    let created = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Live indexer flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "live-select",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );

    let unbound = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-unbound",
        "method": "wallet.account.get",
        "params": {}
    }));
    assert_eq!(unbound["error"]["code"], "not_found");
    assert_eq!(
        process.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "live-security-initialize",
            "method": "wallet.security.initialize",
            "params": {}
        }))["result"]["security"]["state"],
        "unlocked"
    );
    let derived = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-account-derive",
        "method": "wallet.account.derive",
        "params": {}
    }));
    let derived_address = derived["result"]["account"]["receiveAddress"]["value"]
        .as_str()
        .expect("derived live address should be returned")
        .to_owned();
    assert!(derived_address.starts_with("mn_addr_undeployed1"));

    let before = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-before",
        "method": "wallet.account.get",
        "params": {}
    }));
    assert_eq!(before["result"]["account"]["networkId"], "undeployed");
    let before_account = &before["result"]["account"];
    assert!(
        matches!(
            (
                before_account["source"].as_str(),
                before_account["sync"]["state"].as_str(),
            ),
            (Some("live"), Some("never_synced" | "syncing"))
                | (Some("cached"), Some("syncing" | "synced"))
        ),
        "unexpected account before explicit sync: {before}"
    );
    assert_eq!(
        before["result"]["account"]["addresses"][0]["value"],
        derived_address
    );

    let connected = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-connect",
        "method": "wallet.connect",
        "params": {}
    }));
    assert_eq!(connected["ok"], true, "unexpected response: {connected}");
    assert_eq!(connected["result"]["account"]["source"], "live");
    assert_eq!(connected["result"]["account"]["sync"]["state"], "synced");
    assert_eq!(connected["result"]["account"]["sync"]["currentCursor"], 2);
    assert_eq!(connected["result"]["account"]["sync"]["targetCursor"], 2);
    assert_eq!(
        connected["result"]["account"]["sync"]["chainTipHeight"],
        Value::Null,
        "a WebSocket-only indexer fixture must not present the latest wallet transaction as the authoritative network tip"
    );
    assert_eq!(
        connected["result"]["account"]["balances"][0]["atomicUnits"],
        "2500000"
    );

    let cached = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-cached",
        "method": "wallet.balance.snapshot",
        "params": {}
    }));
    assert_eq!(cached["result"]["source"], "cached");
    assert_eq!(cached["result"]["balances"][0]["symbol"], "NIGHT");
    assert_eq!(cached["result"]["balances"][0]["atomicUnits"], "2500000");

    let history = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-history",
        "method": "wallet.transaction.history",
        "params": {}
    }));
    assert_eq!(history["result"]["source"], "cached");
    assert_eq!(
        history["result"]["transactions"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(history["result"]["transactions"][0]["blockHeight"], 42);
    assert_eq!(
        history["result"]["transactions"][0]["direction"],
        "outgoing"
    );
    assert_eq!(
        history["result"]["transactions"][0]["fee"]["atomicUnits"],
        "1500"
    );

    let refreshed = process.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "live-refresh",
        "method": "wallet.sync.force",
        "params": {}
    }));
    assert_eq!(refreshed["ok"], true, "unexpected response: {refreshed}");
    assert_eq!(refreshed["result"]["account"]["sync"]["state"], "synced");
    assert_eq!(refreshed["result"]["account"]["sync"]["currentCursor"], 2);
    assert_eq!(
        refreshed["result"]["account"]["balances"],
        connected["result"]["account"]["balances"]
    );

    server.finish();
    process.quit();
}

#[test]
fn executable_restores_a_public_account_checkpoint_with_custody() {
    let store = TestStore::new();
    let checkpoint_path = store.root.join("midnight-account-checkpoints.json");
    let checkpoint = checkpoint_path
        .to_str()
        .expect("checkpoint fixture path should be Unicode");

    let (first_endpoint, first_server) = spawn_indexer_fixture();
    let mut first = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            ("OXID_MIDNIGHT_INDEXER_WS_URL", first_endpoint.as_str()),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
            ("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH", checkpoint),
        ],
    );
    let created = first.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "checkpoint-create",
        "method": "wallet.profile.create",
        "params": { "displayName": "Checkpoint flow" }
    }));
    let profile_id = created["result"]["profile"]["id"]
        .as_str()
        .expect("created profile should have an identifier")
        .to_owned();
    assert_eq!(
        first.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "checkpoint-select",
            "method": "wallet.profile.select",
            "params": { "profileId": profile_id }
        }))["ok"],
        true
    );
    assert_eq!(
        first.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "checkpoint-security-initialize",
            "method": "wallet.security.initialize",
            "params": {}
        }))["result"]["security"]["state"],
        "unlocked"
    );
    assert_eq!(
        first.request(json!({
            "protocol": "oxid.headless.v1",
            "id": "checkpoint-account-derive",
            "method": "wallet.account.derive",
            "params": {}
        }))["ok"],
        true
    );
    let synchronized = first.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "checkpoint-sync",
        "method": "wallet.connect",
        "params": {}
    }));
    assert_eq!(
        synchronized["result"]["account"]["sync"]["currentCursor"],
        2
    );
    assert_eq!(
        synchronized["result"]["account"]["balances"][0]["atomicUnits"],
        "2500000"
    );
    first_server.finish();
    first.quit();
    assert!(checkpoint_path.is_file());

    let mut second = ProcessHarness::spawn_with_environment(
        &store.path,
        &[
            ("OXID_MIDNIGHT_NETWORK_ID", "undeployed"),
            ("OXID_MIDNIGHT_INDEXER_WS_URL", first_endpoint.as_str()),
            ("OXID_MIDNIGHT_UNSHIELDED_ADDRESS", LIVE_ADDRESS),
            ("OXID_MIDNIGHT_ACCOUNT_CHECKPOINT_PATH", checkpoint),
        ],
    );
    let restored = second.request(json!({
        "protocol": "oxid.headless.v1",
        "id": "checkpoint-restored",
        "method": "wallet.account.get",
        "params": {}
    }));
    assert_eq!(restored["ok"], true, "unexpected response: {restored}");
    assert_eq!(restored["result"]["account"]["source"], "cached");
    assert_eq!(restored["result"]["account"]["sync"]["currentCursor"], 2);
    assert_eq!(
        restored["result"]["account"]["balances"][0]["atomicUnits"],
        "2500000"
    );
    second.quit();
}
