use crate::Result;
use std::{
    io::{Read, Write},
    net::TcpStream,
};

#[cfg(feature = "tls")]
mod tls;
#[cfg(feature = "tls")]
pub use tls::Credentials;
#[cfg(feature = "tls")]
pub(crate) use tls::{ClientTls, ServerTls};

pub trait Duplex: Read + Write + Send {}
impl<T: Read + Write + Send> Duplex for T {}
pub(crate) type Socket = Box<dyn Duplex>;

#[cfg(not(feature = "tls"))]
pub(crate) enum ClientTls {}

#[cfg(not(feature = "tls"))]
impl ClientTls {
    pub fn connect(&self, _: TcpStream) -> Result<Socket> {
        match *self {}
    }
}

pub(crate) fn connect(stream: TcpStream, tls: Option<&ClientTls>) -> Result<Socket> {
    match tls {
        Some(tls) => tls.connect(stream),
        None => Ok(Box::new(stream)),
    }
}
