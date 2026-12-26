//! The fake gNMI device of the workbench example on its own, for reference
//! captures of the Electron build: `cargo run -p muxus-app --example scenes -- management_device 57400`.

use crate::support::device;

#[tokio::main]
pub async fn main() {
    let port = crate::args()
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or(57400);
    let port = device::Device::new().listen(port).await;
    println!("fake gNMI device on 127.0.0.1:{port}");
    std::future::pending::<()>().await;
}
