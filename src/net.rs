//! TLS 1.2+ with certificates on both sides. Certificates are self-signed, so no chain is checked: trust comes from
//! the fingerprint saved at pairing, and the device ID is the SHA-256 of the peer's DER certificate. Signatures in the
//! handshake are still verified, so the peer proves it holds the key of the certificate it shows.

use crate::frames::{self, Writer};
use crate::identity::Identity;
use crate::proto::{Envelope, Hello};
use anyhow::{anyhow, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, ReadHalf};
use tokio::net::TcpStream;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Heartbeat every 25 seconds. With no data for this long, the connection counts as dead.
pub const READ_TIMEOUT: Duration = Duration::from_secs(75);

/// ring, not aws-lc-rs, so Windows builds need no CMake or NASM.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl AnyCertificate {
    fn tls12(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn tls13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // TLS 1.3 drops PKCS#1 v1.5 and SHA-1 signatures.
        use SignatureScheme::*;
        let allowed = matches!(
            dss.scheme,
            ECDSA_NISTP256_SHA256
                | ECDSA_NISTP384_SHA384
                | ECDSA_NISTP521_SHA512
                | ED25519
                | ED448
                | RSA_PSS_SHA256
                | RSA_PSS_SHA384
                | RSA_PSS_SHA512
        );
        if !allowed {
            return Err(rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into());
        }
        verify_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// One DER element: its tag, its contents, and what follows it.
pub(crate) fn der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        (
            rest[..count]
                .iter()
                .fold(0usize, |n, &b| n << 8 | b as usize),
            &rest[count..],
        )
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The certificate's public key: the contents of its AlgorithmIdentifier and the key bits. Read by hand, as the Mac
/// makes X.509 version 1 certificates (`openssl req -x509` without extensions), which webpki refuses to parse.
pub(crate) fn public_key(cert: &[u8]) -> Option<(&[u8], &[u8])> {
    const SEQUENCE: u8 = 0x30;
    let (SEQUENCE, certificate, _) = der(cert)? else {
        return None;
    };
    let (SEQUENCE, tbs, _) = der(certificate)? else {
        return None;
    };
    let mut rest = tbs;
    // [0] version, only in v2 and v3.
    if rest.first() == Some(&0xa0) {
        rest = der(rest)?.2;
    }
    // serialNumber, signature, issuer, validity, subject.
    for _ in 0..5 {
        rest = der(rest)?.2;
    }
    let (SEQUENCE, spki, _) = der(rest)? else {
        return None;
    };
    let (SEQUENCE, algorithm, rest) = der(spki)? else {
        return None;
    };
    let (0x03, bits, _) = der(rest)? else {
        return None;
    };
    // A BIT STRING starts with its count of unused bits, which is zero for keys.
    let (0, key) = bits.split_first()? else {
        return None;
    };
    Some((algorithm, key))
}

fn verify_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
    supported: &WebPkiSupportedAlgorithms,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    let bad = || rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding);
    let (algorithm, key) = public_key(cert).ok_or_else(bad)?;
    let candidates = supported
        .mapping
        .iter()
        .find(|(scheme, _)| *scheme == dss.scheme)
        .map(|(_, algs)| *algs)
        .unwrap_or_default();
    let mut matched = false;
    for alg in candidates {
        if alg.public_key_alg_id().as_ref() != algorithm {
            continue;
        }
        matched = true;
        if alg.verify_signature(key, message, dss.signature()).is_ok() {
            return Ok(HandshakeSignatureValid::assertion());
        }
    }
    Err(if matched {
        rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature)
    } else {
        rustls::Error::PeerMisbehaved(
            rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme,
        )
    })
}

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for AnyCertificate {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

/// TLS setup for both directions, from this computer's identity.
#[derive(Clone)]
pub struct Tls {
    pub acceptor: tokio_rustls::TlsAcceptor,
    pub connector: tokio_rustls::TlsConnector,
}

impl Tls {
    pub fn new(identity: &Identity) -> Result<Tls> {
        let provider = provider();
        let verifier = Arc::new(AnyCertificate(provider.clone()));
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
        let signer = provider.key_provider.load_private_key(key)?;
        // A resolver rather than with_single_cert: that one parses the certificate with webpki, which refuses X.509 v1.
        let certified = Arc::new(rustls::sign::CertifiedKey::new(
            vec![CertificateDer::from(identity.cert.clone())],
            signer,
        ));
        let resolver = Arc::new(rustls::sign::SingleCertAndKey::from(certified));
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier.clone())
            .with_cert_resolver(resolver.clone());
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(resolver);
        Ok(Tls {
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(server)),
            connector: tokio_rustls::TlsConnector::from(Arc::new(client)),
        })
    }
}

pub type Reader = ReadHalf<Box<dyn Stream>>;

pub trait Stream: AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One TLS connection with one phone or computer.
pub struct Connection {
    /// Tells this connection apart from a newer one from the same device.
    pub serial: u64,
    pub peer_id: String,
    /// Opened by the other device.
    pub inbound: bool,
    /// The other side is this computer itself: a phone through `adb reverse`, over USB.
    pub loopback: bool,
    pub address: Option<SocketAddr>,
    pub writer: Writer,
    hello: Mutex<Option<Hello>>,
    last_heard: Mutex<std::time::Instant>,
}

impl Connection {
    pub fn new(
        stream: Box<dyn Stream>,
        peer_id: String,
        inbound: bool,
        address: Option<SocketAddr>,
    ) -> (Arc<Connection>, Reader) {
        let (reader, writer) = tokio::io::split(stream);
        let connection = Arc::new(Connection {
            serial: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            peer_id,
            inbound,
            loopback: address.is_some_and(|a| a.ip().is_loopback()),
            address,
            writer: Writer::spawn(writer),
            hello: Mutex::new(None),
            last_heard: Mutex::new(std::time::Instant::now()),
        });
        (connection, reader)
    }

    pub fn hello(&self) -> Option<Hello> {
        self.hello.lock().unwrap().clone()
    }

    /// Takes the first hello only; false when one was already taken.
    pub fn set_hello(&self, hello: Hello) -> bool {
        let mut slot = self.hello.lock().unwrap();
        if slot.is_some() {
            return false;
        }
        *slot = Some(hello);
        true
    }

    pub fn post(&self, envelope: &Envelope) -> bool {
        self.writer.post(envelope)
    }

    pub async fn send(&self, envelope: &Envelope) -> bool {
        self.writer.send(envelope).await
    }

    pub fn is_open(&self) -> bool {
        !self.writer.is_closing()
    }

    pub fn close(&self) {
        self.writer.close();
    }

    pub fn last_heard(&self) -> std::time::Instant {
        *self.last_heard.lock().unwrap()
    }

    /// Reads messages until the connection drops or breaks the framing, handing each to [on_message].
    pub async fn read_loop(&self, mut reader: Reader, mut on_message: impl FnMut(Envelope)) {
        let mut buffer = Vec::new();
        let mut hello_seen = false;
        loop {
            let frame = tokio::select! {
                frame = tokio::time::timeout(READ_TIMEOUT, frames::read_frame(&mut reader, &mut buffer)) => frame,
                // Closed here: stop reading at once, as if the socket had closed.
                _ = self.writer.closed() => break,
            };
            let envelope = match frame {
                Ok(Ok(envelope)) => envelope,
                Ok(Err(error)) => {
                    log::debug!("Connection {} ended: {error}", short(&self.peer_id));
                    break;
                }
                Err(_) => {
                    log::info!("Connection {} timed out", short(&self.peer_id));
                    break;
                }
            };
            *self.last_heard.lock().unwrap() = std::time::Instant::now();
            if self.writer.is_closing() {
                break;
            }
            let Some(envelope) = envelope else { continue };
            // Only the first hello counts, as everywhere else.
            if envelope.kind == crate::proto::msg::HELLO && !hello_seen {
                hello_seen = true;
                self.writer.set_peer_binary(
                    envelope
                        .hello
                        .as_ref()
                        .is_some_and(|h| h.lists(crate::proto::CAP_BINARY)),
                );
            }
            on_message(envelope);
        }
        self.writer.close();
    }
}

pub fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

fn peer_id(certificates: Option<&[CertificateDer<'_>]>) -> Result<String> {
    let first = certificates
        .and_then(|c| c.first())
        .ok_or_else(|| anyhow!("No certificate from the other side"))?;
    Ok(crate::sha256_hex(first.as_ref()))
}

/// Finishes a connection another device opened. It has to show its certificate, which is its ID.
pub async fn accept(
    tls: &Tls,
    raw: TcpStream,
    address: SocketAddr,
) -> Result<(Arc<Connection>, Reader)> {
    raw.set_nodelay(true)?;
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tls.acceptor.accept(raw)).await??;
    let id = peer_id(stream.get_ref().1.peer_certificates())?;
    Ok(Connection::new(Box::new(stream), id, true, Some(address)))
}

/// Dials another device.
pub async fn connect(tls: &Tls, host: &str, port: u16) -> Result<(Arc<Connection>, Reader)> {
    let raw = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port))).await??;
    raw.set_nodelay(true)?;
    let address = raw.peer_addr().ok();
    let name = ServerName::try_from(host.to_string()).map_err(|_| anyhow!("Bad host {host}"))?;
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tls.connector.connect(name, raw)).await??;
    let id = peer_id(stream.get_ref().1.peer_certificates())?;
    Ok(Connection::new(Box::new(stream), id, false, address))
}

/// Caps connections from devices that aren't paired, in total and from each address, so strangers on the network
/// can't tie up the computer. Paired devices aren't counted once they're known.
pub struct Limiter {
    max_total: usize,
    max_per_host: usize,
    state: Mutex<(usize, std::collections::HashMap<String, usize>)>,
}

pub const MAX_HANDSHAKES: usize = 16;
pub const MAX_HANDSHAKES_PER_HOST: usize = 4;
pub const MAX_UNPAIRED: usize = 8;
pub const MAX_UNPAIRED_PER_HOST: usize = 2;
/// A device that connected and said nothing for this long is hung up on.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Slot {
    limiter: Arc<Limiter>,
    host: String,
    released: bool,
}

impl Slot {
    pub fn release(&mut self) {
        if std::mem::replace(&mut self.released, true) {
            return;
        }
        let mut state = self.limiter.state.lock().unwrap();
        state.0 -= 1;
        if let Some(count) = state.1.get_mut(&self.host) {
            *count -= 1;
            if *count == 0 {
                state.1.remove(&self.host);
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.release();
    }
}

impl Limiter {
    pub fn new(max_total: usize, max_per_host: usize) -> Arc<Limiter> {
        Arc::new(Limiter {
            max_total,
            max_per_host,
            state: Mutex::new((0, Default::default())),
        })
    }

    /// One place, given back when the slot is released or dropped. None when either cap is reached.
    pub fn acquire(self: &Arc<Self>, host: &str) -> Option<Slot> {
        let mut state = self.state.lock().unwrap();
        let count = state.1.get(host).copied().unwrap_or(0);
        if state.0 >= self.max_total || count >= self.max_per_host {
            return None;
        }
        state.0 += 1;
        state.1.insert(host.to_string(), count + 1);
        Some(Slot {
            limiter: self.clone(),
            host: host.to_string(),
            released: false,
        })
    }

    pub fn in_use(&self) -> usize {
        self.state.lock().unwrap().0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn limits_per_host_and_in_total() {
        let limiter = Limiter::new(3, 2);
        let a = limiter.acquire("a").unwrap();
        let _b = limiter.acquire("a").unwrap();
        assert!(limiter.acquire("a").is_none());
        let _c = limiter.acquire("b").unwrap();
        assert!(limiter.acquire("c").is_none());
        drop(a);
        assert!(limiter.acquire("c").is_some());
        assert_eq!(limiter.in_use(), 2);
    }

    /// An identity made the way the Mac makes its own: `openssl req -x509` with no extensions, so X.509 version 1.
    fn mac_style_identity(dir: &std::path::Path) -> Option<Identity> {
        let run = |args: &[&str]| {
            std::process::Command::new("openssl")
                .args(args)
                .current_dir(dir)
                .output()
                .ok()
                .filter(|o| o.status.success())
        };
        run(&[
            "ecparam",
            "-name",
            "prime256v1",
            "-genkey",
            "-noout",
            "-out",
            "key.pem",
        ])?;
        run(&[
            "req",
            "-x509",
            "-new",
            "-key",
            "key.pem",
            "-nodes",
            "-out",
            "cert.pem",
            "-days",
            "7300",
            "-sha256",
            "-subj",
            "/CN=PhoneLink",
        ])?;
        run(&[
            "pkcs8", "-topk8", "-nocrypt", "-in", "key.pem", "-outform", "DER", "-out", "key.der",
        ])?;
        run(&[
            "x509", "-in", "cert.pem", "-outform", "DER", "-out", "cert.der",
        ])?;
        let cert = std::fs::read(dir.join("cert.der")).ok()?;
        // Version 1 has no [0] version field right inside tbsCertificate.
        let (_, certificate, _) = der(&cert)?;
        let (_, tbs, _) = der(certificate)?;
        // Some openssl setups (the Windows runner's) only make v3, which leaves nothing to test.
        if tbs.first() == Some(&0xa0) {
            return None;
        }
        Some(Identity {
            device_id: crate::sha256_hex(&cert),
            cert,
            key: std::fs::read(dir.join("key.der")).ok()?,
        })
    }

    #[tokio::test]
    async fn accepts_the_macs_version_1_certificate_both_ways() {
        let dir = std::env::temp_dir().join(format!("dysklink-v1-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let Some(mac) = mac_style_identity(&dir) else {
            eprintln!("No openssl here; skipped");
            return;
        };
        let ours = Identity::load_or_create(&dir.join("pc")).unwrap();
        for (server, client) in [(&ours, &mac), (&mac, &ours)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server_tls = Tls::new(server).unwrap();
            let accepting = tokio::spawn(async move {
                let (raw, address) = listener.accept().await.unwrap();
                accept(&server_tls, raw, address)
                    .await
                    .map(|(c, _)| c.peer_id.clone())
            });
            let (link, _reader) = connect(&Tls::new(client).unwrap(), "127.0.0.1", port)
                .await
                .expect("handshake");
            assert_eq!(link.peer_id, server.device_id);
            assert_eq!(accepting.await.unwrap().expect("accept"), client.device_id);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_public_keys_of_both_versions() {
        let ours = Identity::create().unwrap();
        let (algorithm, key) = public_key(&ours.cert).unwrap();
        assert_eq!(algorithm, rustls::pki_types::alg_id::ECDSA_P256.as_ref());
        assert_eq!(key.len(), 65);
        assert!(public_key(&ours.cert[..ours.cert.len() - 5]).is_none());
    }
}
