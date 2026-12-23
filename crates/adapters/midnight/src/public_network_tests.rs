// SPDX-License-Identifier: Apache-2.0

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinSet,
};
use tokio_tungstenite::{
    accept_async, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

use super::*;

const GENESIS: [u8; 32] = [1; 32];
const INDEXED: [u8; 32] = [2; 32];
const FINALIZED: [u8; 32] = [3; 32];
const SPEC: u32 = 2_001_300;

#[derive(Clone, Copy, Debug, Default)]
enum Fault {
    #[default]
    MetadataUnavailable,
    WrongGenesis,
    IndexerUnavailable,
    IndexerAhead,
    IndexerBehind,
    IndexedHashUnavailable,
    IndexedHashMismatch,
    IndexedRuntimeUnavailable,
    IndexedRuntimeMismatch,
    StreamRejected,
    LedgerUnreported,
    LedgerIncompatible,
    TransactionVersionIncompatible,
    FinalizedRuntimeUnavailable,
}

fn node_result(request: &Value, fault: Fault) -> Option<Value> {
    let params = &request["params"];
    Some(match request["method"].as_str().unwrap() {
        "chain_getBlockHash" if params[0] == 0 => {
            let hash = if matches!(fault, Fault::WrongGenesis) {
                [9; 32]
            } else {
                GENESIS
            };
            json!(format!("0x{}", hex::encode(hash)))
        }
        "chain_getBlockHash" if matches!(fault, Fault::IndexedHashUnavailable) => Value::Null,
        "chain_getBlockHash" => json!(format!("0x{}", hex::encode(INDEXED))),
        "chain_getFinalizedHead" => json!(format!("0x{}", hex::encode(FINALIZED))),
        "chain_getHeader" => json!({
            "parentHash": format!("0x{}", hex::encode([4; 32])),
            "number": "0x64",
            "stateRoot": format!("0x{}", hex::encode([5; 32])),
            "extrinsicsRoot": format!("0x{}", hex::encode([6; 32])),
            "digest": {"logs": []}
        }),
        "state_getRuntimeVersion" => {
            let indexed = params[0] == format!("0x{}", hex::encode(INDEXED));
            if (indexed && matches!(fault, Fault::IndexedRuntimeUnavailable))
                || (!indexed && matches!(fault, Fault::FinalizedRuntimeUnavailable))
            {
                return None;
            }
            let spec = if indexed && matches!(fault, Fault::IndexedRuntimeMismatch) {
                SPEC - 1
            } else {
                SPEC
            };
            let transaction = if matches!(fault, Fault::TransactionVersionIncompatible) {
                5
            } else {
                4
            };
            json!({"specVersion": spec, "transactionVersion": transaction, "specName": "midnight"})
        }
        "midnight_ledgerVersion" if matches!(fault, Fault::LedgerUnreported) => return None,
        "midnight_ledgerVersion" if matches!(fault, Fault::LedgerIncompatible) => json!("2.0.0"),
        "midnight_ledgerVersion" => json!("1.0.2"),
        // The metadata case verifies that chain identity and compatible version strings
        // alone cannot authorize writes. The fixture never accepts transaction submissions.
        "state_getMetadata" | "state_call" => return None,
        method => panic!("unexpected admission RPC: {method}"),
    })
}

async fn serve_node(listener: TcpListener, fault: Fault) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = accept_async(stream).await.unwrap();
    while let Some(Ok(message)) = socket.next().await {
        let Message::Text(request) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(request.as_str()).unwrap();
        let reply = match node_result(&request, fault) {
            Some(result) => json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
            None => json!({"jsonrpc": "2.0", "id": request["id"],
                           "error": {"code": -32601, "message": "fixture unavailable"}}),
        };
        socket
            .send(Message::Text(reply.to_string().into()))
            .await
            .unwrap();
    }
}

async fn serve_indexer_http(listener: TcpListener, fault: Fault) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut request = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            assert!(!name.eq_ignore_ascii_case("project_id"));
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; length];
    request.read_exact(&mut body).await.unwrap();
    let request_body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        request_body["query"],
        include_str!("../queries/chain_identity_tip.graphql")
    );

    let mut stream = request.into_inner();
    if matches!(fault, Fault::IndexerUnavailable) {
        stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        return;
    }
    let height = match fault {
        Fault::IndexerAhead => 101,
        Fault::IndexerBehind => 80,
        _ => 99,
    };
    let hash = if matches!(fault, Fault::IndexedHashMismatch) {
        [9; 32]
    } else {
        INDEXED
    };
    let body = json!({"data": {"block": {
        "height": height,
        "hash": hex::encode(hash),
        "protocolVersion": SPEC,
    }}})
    .to_string();
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    stream.write_all(reply.as_bytes()).await.unwrap();
}

#[allow(clippy::result_large_err)] // tungstenite's callback controls the error type.
async fn serve_indexer_stream(listener: TcpListener, fault: Fault) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = accept_hdr_async(stream, |request: &Request, mut response: Response| {
        assert_eq!(
            request.headers()["Sec-WebSocket-Protocol"],
            "graphql-transport-ws"
        );
        response.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            "graphql-transport-ws".parse().unwrap(),
        );
        Ok(response)
    })
    .await
    .unwrap();
    let init = socket.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(init.to_text().unwrap()).unwrap()["type"],
        "connection_init"
    );
    let response = if matches!(fault, Fault::StreamRejected) {
        json!({"type": "connection_error"})
    } else {
        json!({"type": "connection_ack"})
    };
    socket
        .send(Message::Text(response.to_string().into()))
        .await
        .unwrap();
}

async fn loopback() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

#[tokio::test]
async fn read_admission_survives_write_incompatibility_and_rejects_chain_disagreement() {
    use Check::{Disagreement, Incompatible, Ready, Unavailable, WrongNetwork};
    use Fault::*;

    for (fault, node, http, stream, transactions, replay) in [
        (
            WrongGenesis,
            WrongNetwork,
            WrongNetwork,
            WrongNetwork,
            WrongNetwork,
            false,
        ),
        (
            IndexerUnavailable,
            Ready,
            Unavailable,
            Check::Checking,
            Unavailable,
            false,
        ),
        (
            IndexerAhead,
            Ready,
            Check::IndexerBehind,
            Check::Checking,
            Check::IndexerBehind,
            false,
        ),
        (
            IndexerBehind,
            Ready,
            Ready,
            Ready,
            Check::IndexerBehind,
            true,
        ),
        (
            IndexedHashUnavailable,
            Ready,
            Unavailable,
            Check::Checking,
            Unavailable,
            false,
        ),
        (
            IndexedHashMismatch,
            Ready,
            Disagreement,
            Check::Checking,
            Disagreement,
            false,
        ),
        (
            IndexedRuntimeUnavailable,
            Ready,
            Unavailable,
            Check::Checking,
            Unavailable,
            false,
        ),
        (
            IndexedRuntimeMismatch,
            Ready,
            Disagreement,
            Check::Checking,
            Disagreement,
            false,
        ),
        (
            StreamRejected,
            Ready,
            Ready,
            Unavailable,
            Unavailable,
            false,
        ),
        (LedgerUnreported, Ready, Ready, Ready, Unavailable, false),
        (LedgerIncompatible, Ready, Ready, Ready, Incompatible, false),
        (
            TransactionVersionIncompatible,
            Ready,
            Ready,
            Ready,
            Incompatible,
            true,
        ),
        (
            FinalizedRuntimeUnavailable,
            Ready,
            Ready,
            Ready,
            Unavailable,
            true,
        ),
        (MetadataUnavailable, Ready, Ready, Ready, Unavailable, true),
    ] {
        let node_listener = loopback().await;
        let http_listener = loopback().await;
        let ws_listener = loopback().await;
        let config = MidnightStandaloneConfig::new_without_unshielded_address(
            "preview",
            format!("ws://{}", ws_listener.local_addr().unwrap()),
            format!("http://{}/graphql", http_listener.local_addr().unwrap()),
            format!("ws://{}", node_listener.local_addr().unwrap()),
            "http://127.0.0.1:1",
        )
        .unwrap();
        let mut fixtures = JoinSet::new();
        fixtures.spawn(serve_node(node_listener, fault));
        fixtures.spawn(serve_indexer_http(http_listener, fault));
        fixtures.spawn(serve_indexer_stream(ws_listener, fault));

        let access = PublicNetworkAccess::default();
        let report = timeout(
            Duration::from_secs(3),
            access.check(&config, &GENESIS, None),
        )
        .await
        .expect("loopback admission should not block");
        assert_eq!(
            (
                report.node,
                report.indexer_http,
                report.indexer_stream,
                report.transactions
            ),
            (node, http, stream, transactions),
            "{fault:?}",
        );
        assert_eq!(
            access.credential_for(PublicService::Node).is_ok(),
            node == Ready,
            "{fault:?}"
        );
        assert_eq!(
            access.credential_for(PublicService::IndexerHttp).is_ok(),
            http == Ready,
            "{fault:?}"
        );
        assert_eq!(access.replay_allowed(), replay, "{fault:?}");
        assert_eq!(report.prover, Unavailable);
        assert!(access.write_runtime().is_err(), "{fault:?}");

        fixtures.abort_all();
        while let Some(result) = fixtures.join_next().await {
            if let Err(error) = result {
                assert!(
                    error.is_cancelled(),
                    "fixture failed for {fault:?}: {error}"
                );
            }
        }
    }
}

#[tokio::test]
async fn absent_preprod_access_and_stale_observations_close_admission() {
    let config = MidnightStandaloneConfig::new_without_unshielded_address(
        "preprod",
        "ws://127.0.0.1:1",
        "http://127.0.0.1:1",
        "ws://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();
    let access = PublicNetworkAccess::default();
    let report = access.check(&config, &GENESIS, None).await;
    assert_eq!(report.node, Check::AccessRequired);
    assert_eq!(report.indexer_http, Check::AccessRequired);
    assert_eq!(report.indexer_stream, Check::AccessRequired);
    assert!(access.credential_for(PublicService::Node).is_err());
    assert!(!access.replay_allowed());

    access.publish(
        NetworkCompatibility {
            node: Check::Ready,
            indexer_http: Check::Ready,
            indexer_stream: Check::Ready,
            transactions: Check::Ready,
            prover: Check::Ready,
            runtime_spec: Some(SPEC),
            ledger_api: Some(LEDGER_WIRE_VERSION),
            ..NetworkCompatibility::default()
        },
        None,
    );
    access.0.lock().unwrap().checked_at = Instant::now().checked_sub(MAX_EVIDENCE_AGE);
    let stale = access.report();
    assert_eq!(stale.node, Check::Checking);
    assert_eq!(stale.transactions, Check::Checking);
    assert!(access.credential_for(PublicService::IndexerHttp).is_err());
    assert!(access.write_runtime().is_err());
    assert!(!access.replay_allowed());

    let expired = access.deployment_expired();
    assert_eq!(expired.node, Check::AccessRequired);
    assert_eq!(expired.transactions, Check::AccessRequired);
}
