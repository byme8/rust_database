#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Credentials, Database, RemotePeer, Result, SegmentServer,
    discussion::{Author, AuthorKind},
};
use std::{fs, path::Path, process::Command, time::Duration};

fn cert(path: &Path, name: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    let run = |args: &[&str]| -> Result<()> {
        let r = Command::new("openssl")
            .current_dir(path)
            .args(args)
            .output()?;
        if !r.status.success() {
            return Err(String::from_utf8_lossy(&r.stderr).into_owned().into());
        }
        Ok(())
    };
    let key = format!("{name}.key");
    let csr = format!("{name}.csr");
    let crt = format!("{name}.crt");
    run(&[
        "req",
        "-new",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-subj",
        &format!("/CN={name}"),
        "-keyout",
        &key,
        "-out",
        &csr,
    ])?;
    if name == "ca" {
        run(&[
            "x509", "-req", "-in", &csr, "-signkey", &key, "-extfile", "ca.ext", "-out", &crt,
        ])?;
    } else {
        run(&[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-extfile",
            "leaf.ext",
            "-out",
            &crt,
        ])?;
    }
    run(&["x509", "-in", &crt, "-outform", "DER", "-out", "cert.der"])?;
    run(&[
        "pkcs8", "-topk8", "-nocrypt", "-in", &key, "-outform", "DER", "-out", "key.der",
    ])?;
    Ok((
        fs::read(path.join("cert.der"))?,
        fs::read(path.join("key.der"))?,
    ))
}
#[test]
fn authenticated_commands_and_streams() -> Result<()> {
    let f = Fixture::new()?;
    let p = &f.0;
    fs::write(
        p.join("ca.ext"),
        "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n",
    )?;
    fs::write(
        p.join("leaf.ext"),
        "subjectAltName=DNS:localhost\nbasicConstraints=critical,CA:FALSE\n",
    )?;
    let ca = cert(p, "ca")?.0;
    let credentials = |name| -> Result<_> {
        let (c, k) = cert(p, name)?;
        Ok(Credentials::new(ca.clone(), c, k))
    };
    let db = Database::builder()
        .collection::<Author>()
        .open(p.join("db"))?;
    let server = SegmentServer::writer(&p.join("pub"), credentials("server")?, db, |tx, body| {
        let id = tx.collection::<Author>()?.create(
            0,
            &Author {
                name: String::from_utf8(body.to_vec())?,
                kind: AuthorKind::Agent,
            },
        )?;
        Ok(id.raw().to_be_bytes().to_vec())
    })?;
    assert!(RemotePeer::connect(server.addr(), &p.join("plain"), 0).is_err());
    let peer = RemotePeer::connect_tls(server.addr(), &p.join("cache"), 0, credentials("client")?)?;
    let feed = peer.follow(Duration::from_millis(10))?;
    let receipt = peer.submit(12, b"alex")?;
    assert!(!receipt.replayed);
    assert_eq!(receipt.value, 1u64.to_be_bytes());
    assert!(peer.submit(12, b"alex")?.replayed);
    assert!(peer.submit(12, b"other").is_err());
    feed.wait_until(1, Duration::from_secs(5))?;
    assert_eq!(
        peer.snapshot()
            .resolve(rust_database::Id::<Author>::new(1))?
            .unwrap()
            .name,
        "alex"
    );
    peer.set_online(false);
    assert!(peer.submit(13, b"offline").is_err());
    Ok(())
}
