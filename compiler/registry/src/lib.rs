mod h2;
mod oci_http;
pub mod advisory;

pub use h2::{http2_transport, install_http2_transport, load_ca_cert, registry_client_builds};
pub use oci_http::install_artifact_transport;

/// Installs the HTTP/2 registry transport and the reqwest artifact
/// transport. Building either client stays lazy: no reqwest client (and
/// no TLS runtime thread) exists until the first request.
pub fn install_transports() {
    install_http2_transport();
    install_artifact_transport();
}
