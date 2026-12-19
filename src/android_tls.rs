//! Android has no stable NDK OpenSSL API. Share the same rustls root set
//! for upstream GitHub connections and DoH. TLS stays private to the app.
use super::*;
use tokio_rustls::rustls::{self, pki_types::ServerName};

pub(super) struct TlsConnector(tokio_rustls::TlsConnector);

pub(super) fn tls_connector(http2: bool, sni: bool) -> Result<TlsConnector> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut client = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    client.enable_sni = sni;
    if http2 {
        client.alpn_protocols.push(b"h2".to_vec());
    }
    client.alpn_protocols.push(b"http/1.1".to_vec());
    Ok(TlsConnector(Arc::new(client).into()))
}

impl TlsConnector {
    pub async fn connect(
        &self,
        host: &str,
        stream: TcpStream,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        Ok(self
            .0
            .connect(ServerName::try_from(host.to_owned())?, stream)
            .await?)
    }
}
