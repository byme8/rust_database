use crate::{Result, transport::Socket};
use std::net::TcpStream;

pub(super) enum Secure {}

impl Secure {
    pub fn accept(&self, _: TcpStream) -> Result<Socket> {
        match *self {}
    }

    pub fn respond(&self, _: Socket, _: [u8; 33]) -> Result<()> {
        match *self {}
    }
}
