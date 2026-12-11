//! Echo Service for the built-in ASP OCI package.

use actr_framework::{Context, MessageDispatcher, Workload};
use actr_protocol::{ActrError, ActrResult, RpcEnvelope};
use bytes::Bytes;
use prost::Message;

struct Echo;

#[derive(Message)]
struct EchoRequest {
    #[prost(string, tag = "1")]
    message: String,
}

#[derive(Message)]
struct EchoResponse {
    #[prost(string, tag = "1")]
    reply: String,
}

#[async_trait::async_trait]
impl Workload for Echo {
    type Dispatcher = Self;
}

#[async_trait::async_trait]
impl MessageDispatcher for Echo {
    type Workload = Self;

    async fn dispatch<C: Context>(_: &Self, request: RpcEnvelope, _: &C) -> ActrResult<Bytes> {
        if request.route_key != "echo.EchoService.Echo" {
            return Err(ActrError::UnknownRoute(request.route_key));
        }
        let request = EchoRequest::decode(request.payload.unwrap_or_default())
            .map_err(|error| ActrError::InvalidArgument(error.to_string()))?;
        Ok(EchoResponse {
            reply: format!("Echo: {}", request.message),
        }
        .encode_to_vec()
        .into())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ActrResult<()> {
    actr_framework::guest::oci::run(Echo).await
}
