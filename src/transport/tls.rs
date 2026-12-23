use super::Socket;
use crate::Result;
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
    server::WebPkiClientVerifier,
};
use std::{net::TcpStream, sync::Arc};

pub struct Credentials {
    ca: CertificateDer<'static>,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    server_name: String,
}

pub(crate) struct ClientTls {
    config: Arc<ClientConfig>,
    server_name: ServerName<'static>,
}

pub(crate) struct ServerTls(Arc<ServerConfig>);

impl Credentials {
    pub fn expecting_server(mut self, name: impl Into<String>) -> Self {
        self.server_name = name.into();
        self
    }
    pub fn new(ca: Vec<u8>, cert: Vec<u8>, key: Vec<u8>) -> Self {
        Self {
            ca: ca.into(),
            cert: cert.into(),
            key: key.into(),
            server_name: "localhost".into(),
        }
    }
    fn roots(&self) -> Result<RootCertStore> {
        let mut roots = RootCertStore::empty();
        roots.add(self.ca.clone())?;
        Ok(roots)
    }
    pub(crate) fn server(self) -> Result<ServerTls> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verify =
            WebPkiClientVerifier::builder_with_provider(self.roots()?.into(), provider.clone())
                .build()?;
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verify)
            .with_single_cert(vec![self.cert], self.key.into())?;
        Ok(ServerTls(config.into()))
    }
    pub(crate) fn client(self) -> Result<ClientTls> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(self.roots()?)
            .with_client_auth_cert(vec![self.cert], self.key.into())?;
        Ok(ClientTls {
            config: config.into(),
            server_name: self.server_name.try_into()?,
        })
    }
}

impl ServerTls {
    pub fn accept(&self, stream: TcpStream) -> Result<Socket> {
        Ok(Box::new(StreamOwned::new(
            ServerConnection::new(self.0.clone())?,
            stream,
        )))
    }
}

impl ClientTls {
    pub fn connect(&self, stream: TcpStream) -> Result<Socket> {
        Ok(Box::new(StreamOwned::new(
            ClientConnection::new(self.config.clone(), self.server_name.clone())?,
            stream,
        )))
    }
}
