use super::*;
use async_trait::async_trait;
use webrtc::data_channel::{DataChannelEvent, RTCDataChannelMessage, RTCDataChannelState};

struct PathRotationTestChannel {
    events: tokio::sync::Mutex<mpsc::Receiver<DataChannelEvent>>,
    polls: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl LaneDataChannel for PathRotationTestChannel {
    async fn label(&self) -> Result<String, RtcError> {
        Ok("RPC_RELIABLE".into())
    }
    async fn negotiated(&self) -> Result<bool, RtcError> {
        Ok(false)
    }
    async fn ready_state(&self) -> Result<RTCDataChannelState, RtcError> {
        Ok(RTCDataChannelState::Open)
    }
    async fn send(&self, _: bytes::BytesMut) -> Result<(), RtcError> {
        Ok(())
    }
    async fn send_text(&self, _: &str) -> Result<(), RtcError> {
        Ok(())
    }
    async fn poll(&self) -> Option<DataChannelEvent> {
        let _ = self.polls.send(());
        self.events.lock().await.recv().await
    }
    async fn close(&self) -> Result<(), RtcError> {
        Ok(())
    }
}

fn fragment(id: u32, index: u16, count: u16, body: &[u8]) -> DataChannelEvent {
    let mut frame = Vec::new();
    crate::transport::encode_fragment_header(&mut frame, id, index, count);
    frame.extend_from_slice(body);
    DataChannelEvent::OnMessage(RTCDataChannelMessage {
        is_string: false,
        data: bytes::BytesMut::from(&frame[..]),
    })
}

#[tokio::test]
async fn multi_fragment_message_across_rotate_path_keeps_first_fragment_binding() {
    let (events_tx, events_rx) = mpsc::channel(4);
    let (polls_tx, mut polls_rx) = mpsc::unbounded_channel();
    let channel = Arc::new(PathRotationTestChannel {
        events: tokio::sync::Mutex::new(events_rx),
        polls: polls_tx,
    });
    let gate = Arc::new(InboundGenerationGate::with_generation(1));
    let secure = gate.security(1);
    let initial_binding = secure.verified_peer().unwrap().transport_binding.clone();
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let inbound = Arc::new(InboundRouter::new(Arc::new(move |message, _lease| {
        sink.lock().unwrap().push(message);
    })));
    let (lane_tx, _lane_rx) = mpsc::channel(4);
    let pump = tokio::spawn(lane_pump(
        1,
        LaneKind::RpcReliable,
        channel,
        LanePlumbing {
            peer_id: ActrId {
                realm: "test@example.com".into(),
                serial_number: 2,
            },
            lane_tx,
            inbound,
            inbound_generation: gate,
            reassembly_limits: crate::transport::ReassemblyLimits::default(),
        },
        CancellationToken::new(),
        None,
    ));

    let wait = std::time::Duration::from_secs(5);
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();
    events_tx.send(fragment(42, 0, 2, b"hello-")).await.unwrap();
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();

    secure.rotate_path(1, 2);
    let rotated_binding = secure.verified_peer().unwrap().transport_binding.clone();
    assert_ne!(initial_binding, rotated_binding);

    events_tx.send(fragment(42, 1, 2, b"world")).await.unwrap();
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();
    events_tx.send(DataChannelEvent::OnClose).await.unwrap();
    tokio::time::timeout(wait, pump).await.unwrap().unwrap();

    let received = received.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].payload.as_ref(), b"hello-world");
    assert_eq!(
        received[0].peer_context.as_ref().unwrap().transport_binding,
        initial_binding
    );
}
