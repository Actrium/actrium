use super::*;
use crate::lifecycle::IncomingMetadata;
use actr_protocol::{ActrId, DataChunk, PayloadType, RpcEnvelope};
use std::{collections::BTreeMap, sync::Arc};

fn front_type() -> ActrType {
    ActrType {
        publisher: "test".into(),
        name: "front".into(),
        version: "1.0.0".into(),
    }
}

fn front_id(serial_number: u64) -> ActrId {
    ActrId {
        realm: "test@example.com".into(),
        serial_number,
    }
}

fn front_metadata(front_type: ActrType) -> FrontSessionMetadata {
    FrontSessionMetadata {
        service_type: ActrType {
            name: "service".into(),
            ..front_type.clone()
        },
        front_actr_type: front_type,
        package_digest: vec![0; 32],
        guest_digest: vec![0; 32],
        protocol_fingerprint: vec![0; 32],
        runtime: actrium_runtime::Runtime {
            actrium_version: "1.0.0".into(),
            front_host_api: "1.0".into(),
            keel_api: "1.0".into(),
        },
        program_capabilities: BTreeSet::from(["service".into()]),
        routes: BTreeMap::new(),
    }
}

fn metadata_with(routes: &[&str], stream_grant: bool) -> FrontSessionMetadata {
    let mut metadata = front_metadata(front_type());
    metadata.routes = routes
        .iter()
        .map(|route| ((*route).to_owned(), BTreeSet::new()))
        .collect();
    if stream_grant {
        metadata
            .program_capabilities
            .insert(SERVICE_STREAM_SEND_CAPABILITY.to_owned());
    }
    metadata
}

/// A channel whose verified peer is `front`, as published by the transport after
/// the Actor mutual-authentication exchange.
fn verified_channel(front: &ActrId, channel_id: &str) -> Arc<VerifiedPeerContext> {
    Arc::new(VerifiedPeerContext {
        local_actr_id: front_id(999),
        peer_actr_id: front.clone(),
        peer_actr_type: front_type(),
        peer_member: "member".into(),
        peer_client_key: "client".into(),
        peer_role: "front".into(),
        peer_actr_public_key: vec![1; 32],
        channel_id: channel_id.into(),
        channel_generation: 1,
        transcript_digest: vec![2; 32],
        local_runtime_instance_id: "service".into(),
        peer_runtime_instance_id: "front".into(),
        peer_credential_expires_at_epoch_secs: u64::MAX,
        current_policy_binding: Vec::new(),
        current_state_binding: Vec::new(),
    })
}

fn envelope(request_id: &str, route_key: &str) -> RpcEnvelope {
    RpcEnvelope {
        request_id: request_id.into(),
        direction: Some(Direction::Tell as i32),
        route_key: route_key.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn ordinary_policy_requires_a_verified_channel_not_a_type_claim() {
    let guard = OrdinaryServiceGuard::new(metadata_with(&["echo"], false));
    let front = front_id(1);
    let claimed_type = front_type();
    // The transport-recorded type alone must not admit anything: it originates
    // from Signaling's `source_type`, not from a local authentication exchange.
    let caller = Some((&front, Some(&claimed_type)));
    let tell = envelope("req-1", "echo");
    let error = guard
        .check(IncomingDispatchRequest::new(&tell, caller))
        .await
        .unwrap_err();
    assert_eq!(error.code, IncomingGuardErrorCode::PermissionDenied);

    let channel = verified_channel(&front, "channel-1");
    assert!(
        guard
            .check(
                IncomingDispatchRequest::new(&tell, caller)
                    .with_peer_context(Some(channel.clone()))
            )
            .await
            .is_ok()
    );

    let undeclared = envelope("req-2", "undeclared");
    assert!(
        guard
            .check(
                IncomingDispatchRequest::new(&undeclared, caller)
                    .with_peer_context(Some(channel.clone()))
            )
            .await
            .is_err()
    );

    // A verified channel for a different Actr type is not this Front.
    let mut other_type = (*channel).clone();
    other_type.peer_actr_type = ActrType {
        name: "other".into(),
        ..front_type()
    };
    assert!(
        guard
            .check(
                IncomingDispatchRequest::new(&tell, caller)
                    .with_peer_context(Some(Arc::new(other_type)))
            )
            .await
            .is_err()
    );

    // The recorded caller may not disagree with the authenticated peer.
    let impersonated = front_id(2);
    assert!(
        guard
            .check(
                IncomingDispatchRequest::new(&tell, Some((&impersonated, Some(&claimed_type))))
                    .with_peer_context(Some(channel))
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ordinary_guard_requires_replies_on_the_request_channel() {
    let guard = OrdinaryServiceGuard::new(metadata_with(&["echo"], false));
    // `ingress_reply_channel` applies this to each request's own ingress
    // context; the dual-route e2e asserts which wire actually carried a reply.
    assert!(guard.binds_replies_to_ingress());

    let front = front_id(1);
    let channel = verified_channel(&front, "channel-1");
    let mut request = envelope("req-1", "echo");
    request.direction = Some(Direction::Request as i32);
    guard
        .check(
            IncomingDispatchRequest::new(&request, Some((&front, None)))
                .with_peer_context(Some(channel)),
        )
        .await
        .unwrap();

    // Admission keeps no per-request state: a response is never stamped with
    // channel metadata, which the peer-facing reply path would not enforce
    // anyway, and requests sharing a request id have nothing to share.
    let mut response = RpcEnvelope {
        request_id: "req-1".into(),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    guard.authenticate_response(&mut response).await.unwrap();
    assert!(response.metadata.is_empty());
    guard
        .finish("req-1", IncomingMetadata::new(&response.metadata))
        .await
        .unwrap();
}

#[tokio::test]
async fn ordinary_guard_denies_streams_without_a_signed_grant() {
    let guard = OrdinaryServiceGuard::new(front_metadata(front_type()));
    let front = front_id(1);

    let error = guard
        .check_stream(
            IncomingStreamChunk::new(&mut DataChunk::default(), &front)
                .with_peer_context(Some(verified_channel(&front, "channel-1"))),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, IncomingGuardErrorCode::PermissionDenied);
}

#[tokio::test]
async fn ordinary_streams_require_the_senders_verified_channel() {
    let guard = OrdinaryServiceGuard::new(metadata_with(&[], true));
    let front = front_id(1);
    let unknown = front_id(2);
    let mut chunk = DataChunk::default();

    // A granted capability is insufficient without an authenticated channel.
    assert!(
        guard
            .check_stream(IncomingStreamChunk::new(&mut chunk, &front))
            .await
            .is_err()
    );
    assert!(
        guard
            .check_stream(
                IncomingStreamChunk::new(&mut chunk, &front)
                    .with_peer_context(Some(verified_channel(&front, "channel-1")))
            )
            .await
            .is_ok()
    );
    // The chunk's sender must be the peer the channel authenticated.
    assert!(
        guard
            .check_stream(
                IncomingStreamChunk::new(&mut chunk, &unknown)
                    .with_peer_context(Some(verified_channel(&front, "channel-1")))
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ordinary_streams_are_bound_to_the_registering_front() {
    let first = front_id(1);
    let second = front_id(2);
    let registry = crate::inbound::DataChunkRegistry::new();
    let guard = OrdinaryServiceGuard::new(metadata_with(&[], true));
    registry.set_incoming_guard(Some(Arc::new(guard)));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let callback: crate::inbound::DataChunkCallback = Arc::new(move |chunk, sender| {
        tx.send((chunk.stream_id, sender)).unwrap();
        Box::pin(async { Ok(()) })
    });
    for (stream, owner) in [("one", &first), ("two", &second)] {
        registry
            .register_for_caller(stream.into(), callback.clone(), Some(owner))
            .unwrap();
    }
    assert!(
        registry
            .register_for_caller("one".into(), callback, Some(&second))
            .is_err()
    );
    assert!(
        registry
            .unregister_for_caller("one", Some(&second))
            .is_err()
    );

    for (stream, sender) in [("one", &second), ("one", &first), ("two", &second)] {
        registry
            .dispatch_with_context(
                DataChunk {
                    stream_id: stream.into(),
                    ..DataChunk::default()
                },
                sender.clone(),
                Some(verified_channel(sender, "channel-1")),
                PayloadType::StreamReliable,
            )
            .await;
    }
    let mut delivered = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        vec![rx.recv().await.unwrap(), rx.recv().await.unwrap()]
    })
    .await
    .unwrap();
    delivered.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        delivered,
        vec![("one".into(), first), ("two".into(), second)]
    );
    registry.shutdown().await;
}
