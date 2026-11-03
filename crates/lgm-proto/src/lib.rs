use std::path::Path;

use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};
use tower::service_fn;

pub const API_VERSION: u32 = 20;

// tonic's generated client methods return `tonic::Status` by value. That API is
// generated upstream and cannot be changed locally without breaking the RPC
// contract.
#[allow(clippy::result_large_err)]
pub mod daemon {
    tonic::include_proto!("lgmod.daemon.v1");
}

pub async fn connect_uds(path: impl AsRef<Path>) -> Result<Channel, tonic::transport::Error> {
    let path = path.as_ref().to_path_buf();
    Endpoint::try_from("http://[::]:50051")?
        .connect_with_connector(service_fn(move |_: Uri| {
            let path = path.clone();
            async move { UnixStream::connect(path).await.map(TokioIo::new) }
        }))
        .await
}
