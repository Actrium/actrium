use super::*;
use actr_hyper::actrium::ActriumPeerSession;
use actr_hyper::topology::TabTopology;
use std::sync::OnceLock;

#[derive(Default, Clone)]
struct Forwarder(Arc<OnceLock<Arc<ActriumPeerSession>>>);

impl Workload for Forwarder {
    type Dispatcher = Self;
}

#[async_trait]
impl MessageDispatcher for Forwarder {
    type Workload = Self;

    async fn dispatch<C: Context>(
        workload: &Self,
        envelope: RpcEnvelope,
        _ctx: &C,
    ) -> actr_protocol::ActrResult<Bytes> {
        let session = workload.0.get().unwrap();
        let payload = envelope.payload.unwrap_or_default().to_vec();
        session
            .call("echo", READ, payload, Duration::from_secs(5))
            .await
            .map(Bytes::from)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn topology_attached_forwarder_inherits_each_request_on_the_same_session() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let dirs = [
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    ];
    let sink_type = ActrType {
        name: "Sink".into(),
        ..service_type()
    };
    let forwarder = Forwarder::default();
    let front = start_front_node(&server, &dirs[0], Default::default()).await;
    let (middle, middle_id, _) = start_registered_service(
        register_node(&server, &dirs[1], service_type(), forwarder.clone()).await,
        Duration::from_secs(30),
    )
    .await;
    let (sink, sink_id, _) = start_registered_service(
        register_node(
            &server,
            &dirs[2],
            sink_type.clone(),
            EchoWorkload::default(),
        )
        .await,
        Duration::from_secs(30),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let tab = Arc::new(TabTopology::new(vec![
        (front_type(), service_type()),
        (service_type(), sink_type),
    ]));
    front.bind_tab_topology(tab.clone()).unwrap();
    let downstream = middle
        .attach_actrium(&sink_id, attach_params())
        .await
        .unwrap();
    assert!(forwarder.0.set(downstream.clone()).is_ok());
    let upstream = front
        .attach_actrium(&middle_id, attach_params())
        .await
        .unwrap();
    let full = tab.edges();
    let restricted = vec![(
        "test-publisher/ActriumFront".into(),
        "test-publisher/ActriumService".into(),
    )];
    // The sink has never seen this peer's graph on the first business call.
    for allowed in [false, true, false] {
        tab.select(if allowed {
            full.clone()
        } else {
            restricted.clone()
        })
        .unwrap();
        let result = upstream
            .call("echo", READ, b"forward".to_vec(), Duration::from_secs(10))
            .await;
        if allowed {
            assert_eq!(result.unwrap(), b"forward");
        } else {
            assert!(
                matches!(result, Err(actr_protocol::ActrError::PermissionDenied(_))),
                "{result:?}"
            );
        }
    }
    upstream.detach().await.unwrap();
    downstream.detach().await.unwrap();
    for node in [front, middle, sink] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}
