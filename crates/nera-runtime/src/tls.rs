//! The TLS connection core: rustls on aws-lc-rs, driven without any I/O.
//!
//! A [`TlsCore`] never touches a socket. The caller hands it the bytes the peer
//! sent and gets back the plaintext to deliver and the bytes to send. That keeps
//! one TLS implementation under every backend: the Unix reactor, Windows and the
//! blocking fallback all move bytes through `gen_tcp`, and only `ssl.erl` knows
//! how. The client and the server side are the same type.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{aws_lc_rs, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, Connection, DigitallySignedStruct, Error,
    PeerIncompatible, ProtocolVersion, RootCertStore, ServerConfig, ServerConnection,
    SignatureScheme, SupportedCipherSuite,
};
use std::io::{BufRead, Cursor, Write};
use std::sync::Arc;

/// What the peer's private key is encoded as, as `public_key:pem_decode/1`
/// names the entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Pkcs1,
    Sec1,
    Pkcs8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Tls12,
    Tls13,
}

/// Everything a client connection is built from.
pub struct ClientParams {
    /// The name the certificate must cover, and the SNI value when `sni` is set.
    pub server_name: String,
    pub sni: bool,
    /// false is `verify_none`: the chain is accepted whatever it is.
    pub verify: bool,
    /// Whether the certificate must cover `server_name`. OTP skips the check
    /// for a socket upgraded with no host name and when SNI is disabled.
    pub check_name: bool,
    /// DER trust anchors; ignored with `verify` false.
    pub roots: Vec<Vec<u8>>,
    pub versions: Vec<Version>,
    pub alpn: Vec<Vec<u8>>,
    /// DER chain and key for client authentication.
    pub identity: Option<(Vec<Vec<u8>>, KeyKind, Vec<u8>)>,
    /// IANA names (`TLS13_AES_256_GCM_SHA384`); `None` keeps rustls' list.
    pub suites: Option<Vec<String>>,
}

/// Configuration used to create a server connection.
pub struct ServerParams {
    pub roots: Vec<Vec<u8>>,
    pub verify: bool,
    pub require_client_cert: bool,
    pub versions: Vec<Version>,
    pub alpn: Vec<Vec<u8>>,
    pub identity: (Vec<Vec<u8>>, KeyKind, Vec<u8>),
    pub suites: Option<Vec<String>>,
}

/// The ClientHello fields used before a server handshake is continued.
pub struct Hello {
    pub server_name: Option<String>,
    pub alpn: Option<Vec<Vec<u8>>>,
}

/// Inspect a buffered ClientHello without advancing the connection that will
/// later consume the same bytes. rustls validates the handshake framing.
pub fn client_hello(data: &[u8]) -> Result<Option<Hello>, String> {
    let mut acceptor = rustls::server::Acceptor::default();
    let mut input = Cursor::new(data);
    while (input.position() as usize) < data.len() {
        if acceptor.read_tls(&mut input).map_err(|e| e.to_string())? == 0 {
            break;
        }
        match acceptor.accept() {
            Ok(Some(accepted)) => {
                let hello = accepted.client_hello();
                return Ok(Some(Hello {
                    server_name: hello.server_name().map(str::to_owned),
                    alpn: hello
                        .alpn()
                        .map(|protocols| protocols.map(<[u8]>::to_vec).collect()),
                }));
            }
            Ok(None) => {}
            Err((err, _)) => return Err(err.to_string()),
        }
    }
    Ok(None)
}

/// A failed step. `out` holds what must still be sent: the alert rustls queued.
#[derive(Debug)]
pub struct Failure {
    pub out: Vec<u8>,
    /// The alert's name as `ssl` spells it, such as `unknown_ca`.
    pub alert: String,
    pub text: String,
    /// Whether the peer sent the alert, rather than this side raising it.
    pub from_peer: bool,
    /// Records that were complete and valid before the failure, in order, so a
    /// caller can hand them over before it reports the error.
    pub plain: Vec<Vec<u8>>,
}

#[derive(Debug, Default)]
pub struct Step {
    /// The application data received, one entry per TLS record, in order.
    pub plain: Vec<Vec<u8>>,
    pub out: Vec<u8>,
    pub handshake_done: bool,
    /// The peer's close_notify arrived: no more data will follow.
    pub peer_closed: bool,
}

#[derive(Debug)]
pub struct Info {
    pub version: &'static str,
    pub suite: String,
    pub alpn: Option<Vec<u8>>,
    pub peer_certs: Vec<Vec<u8>>,
}

pub struct TlsCore {
    conn: Connection,
    peer_closed: bool,
    handshake_done: bool,
}

/// Accepts every chain, as `verify_none` asks, but still checks that the
/// handshake signature is the certificate's own.
#[derive(Debug)]
struct AcceptAny(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Checks the chain against the trust anchors and, unless `check_name` is
/// unset, the name too.
#[derive(Debug)]
struct NameOptional {
    inner: Arc<dyn ServerCertVerifier>,
    check_name: bool,
}

impl ServerCertVerifier for NameOptional {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
        {
            Err(Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) if !self.check_name => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub fn suite_name(suite: &SupportedCipherSuite) -> String {
    format!("{:?}", suite.suite())
}

fn provider(suites: &Option<Vec<String>>) -> Result<CryptoProvider, String> {
    let mut provider = aws_lc_rs::default_provider();
    if let Some(names) = suites {
        let chosen: Vec<SupportedCipherSuite> = aws_lc_rs::ALL_CIPHER_SUITES
            .iter()
            .filter(|s| names.contains(&suite_name(s)))
            .copied()
            .collect();
        if chosen.is_empty() {
            return Err("no_cipher_suite".into());
        }
        provider.cipher_suites = chosen;
    }
    Ok(provider)
}

fn protocol_versions(versions: &[Version]) -> Vec<&'static rustls::SupportedProtocolVersion> {
    versions
        .iter()
        .map(|v| match v {
            Version::Tls12 => &rustls::version::TLS12,
            Version::Tls13 => &rustls::version::TLS13,
        })
        .collect()
}

fn root_store(roots: &[Vec<u8>]) -> RootCertStore {
    let mut store = RootCertStore::empty();
    for der in roots {
        // A malformed anchor is skipped; chains it would have anchored fail verification.
        let _ = store.add(CertificateDer::from(der.clone()));
    }
    store
}

fn private_key(kind: KeyKind, der: &[u8]) -> PrivateKeyDer<'static> {
    let der = der.to_vec();
    match kind {
        KeyKind::Pkcs1 => PrivateKeyDer::Pkcs1(der.into()),
        KeyKind::Sec1 => PrivateKeyDer::Sec1(der.into()),
        KeyKind::Pkcs8 => PrivateKeyDer::Pkcs8(der.into()),
    }
}

impl TlsCore {
    /// A client connection with its ClientHello queued: call [`TlsCore::flush`].
    pub fn client(params: &ClientParams) -> Result<TlsCore, String> {
        let provider = Arc::new(provider(&params.suites)?);
        let versions = protocol_versions(&params.versions);
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&versions)
            .map_err(|_| "no_version".to_string())?;
        let builder = if params.verify {
            let inner = rustls::client::WebPkiServerVerifier::builder_with_provider(
                Arc::new(root_store(&params.roots)),
                provider,
            )
            .build()
            .map_err(|_| "no_trust_anchor".to_string())?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NameOptional {
                    inner,
                    check_name: params.check_name,
                }))
        } else {
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        };
        let mut config = match &params.identity {
            Some((chain, kind, key)) => builder
                .with_client_auth_cert(
                    chain
                        .iter()
                        .map(|c| CertificateDer::from(c.clone()))
                        .collect(),
                    private_key(*kind, key),
                )
                .map_err(|_| "bad_client_key".to_string())?,
            None => builder.with_no_client_auth(),
        };
        config.enable_sni = params.sni;
        config.alpn_protocols = params.alpn.clone();
        let name = ServerName::try_from(params.server_name.clone())
            .map_err(|_| "bad_server_name".to_string())?;
        let conn =
            ClientConnection::new(Arc::new(config), name).map_err(|_| "bad_config".to_string())?;
        Ok(TlsCore {
            conn: Connection::Client(conn),
            peer_closed: false,
            handshake_done: false,
        })
    }

    /// Create a server connection without performing socket I/O.
    pub fn server(params: &ServerParams) -> Result<TlsCore, String> {
        let provider = Arc::new(provider(&params.suites)?);
        let versions = protocol_versions(&params.versions);
        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&versions)
            .map_err(|_| "no_version".to_string())?;
        let builder = if params.verify {
            let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                Arc::new(root_store(&params.roots)),
                provider,
            );
            let verifier = if params.require_client_cert {
                verifier
            } else {
                verifier.allow_unauthenticated()
            };
            builder.with_client_cert_verifier(
                verifier
                    .build()
                    .map_err(|_| "no_trust_anchor".to_string())?,
            )
        } else {
            builder.with_no_client_auth()
        };
        let (chain, kind, key) = &params.identity;
        let mut config = builder
            .with_single_cert(
                chain
                    .iter()
                    .map(|c| CertificateDer::from(c.clone()))
                    .collect(),
                private_key(*kind, key),
            )
            .map_err(|_| "bad_server_key".to_string())?;
        config.alpn_protocols = params.alpn.clone();
        let conn = ServerConnection::new(Arc::new(config)).map_err(|_| "bad_config".to_string())?;
        Ok(TlsCore {
            conn: Connection::Server(conn),
            peer_closed: false,
            handshake_done: false,
        })
    }

    /// The bytes waiting to be sent, such as the ClientHello.
    pub fn flush(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        out
    }

    /// Take bytes from the peer. Any amount, at any boundary, may be passed.
    pub fn feed(&mut self, data: &[u8]) -> Result<Step, Failure> {
        let mut plain = Vec::new();
        if let Err(mut failure) = self.feed_into(data, &mut plain) {
            failure.plain = plain;
            return Err(failure);
        }
        let done = !self.conn.is_handshaking();
        let newly_done = done && !self.handshake_done;
        self.handshake_done = done;
        Ok(Step {
            plain,
            out: self.flush(),
            handshake_done: newly_done,
            peer_closed: self.peer_closed,
        })
    }

    fn feed_into(&mut self, data: &[u8], plain: &mut Vec<Vec<u8>>) -> Result<(), Failure> {
        let mut input = Cursor::new(data);
        while (input.position() as usize) < data.len() {
            match self.conn.read_tls(&mut input) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return Err(self.fail_io(e)),
            }
            if let Err(e) = self.conn.process_new_packets() {
                // Records that decrypted before the bad one are still valid.
                let _ = self.drain(plain);
                return Err(self.fail(e));
            }
            self.drain(plain)?;
        }
        Ok(())
    }

    /// Takes the plaintext one record at a time: rustls keeps each record's
    /// payload as its own chunk, and `read` would join them.
    fn drain(&mut self, plain: &mut Vec<Vec<u8>>) -> Result<(), Failure> {
        loop {
            let mut reader = self.conn.reader();
            match reader.fill_buf() {
                Ok([]) => {
                    self.peer_closed = true;
                    return Ok(());
                }
                Ok(chunk) => {
                    let n = chunk.len();
                    plain.push(chunk.to_vec());
                    reader.consume(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Err(Failure {
                        out: self.flush(),
                        alert: "closed".into(),
                        text: "connection closed without close_notify".into(),
                        from_peer: true,
                        plain: Vec::new(),
                    })
                }
                Err(e) => return Err(self.fail_io(e)),
            }
        }
    }

    /// Encrypt application data; the result is what to send.
    ///
    /// rustls queues at most 64 KiB of plaintext before the records are
    /// taken out, so a larger write goes in pieces with a flush between them
    /// and the records leave in order.
    pub fn write(&mut self, data: &[u8]) -> Result<Vec<u8>, Failure> {
        let mut out = Vec::new();
        let mut rest = data;
        while !rest.is_empty() {
            let taken = match self.conn.writer().write(rest) {
                Ok(0) => {
                    out.extend(self.flush());
                    match self.conn.writer().write(rest) {
                        Ok(0) => 0,
                        Ok(n) => n,
                        Err(e) => return Err(self.fail_write(e, out)),
                    }
                }
                Ok(n) => n,
                Err(e) => return Err(self.fail_write(e, out)),
            };
            if taken == 0 {
                let e =
                    std::io::Error::new(std::io::ErrorKind::WriteZero, "TLS write queue is full");
                return Err(self.fail_write(e, out));
            }
            rest = &rest[taken..];
            out.extend(self.flush());
        }
        Ok(out)
    }

    fn fail_write(&mut self, e: std::io::Error, mut sent: Vec<u8>) -> Failure {
        let mut failure = self.fail_io(e);
        sent.append(&mut failure.out);
        failure.out = sent;
        failure
    }

    /// Queue close_notify and return it: the write side of the connection ends.
    pub fn close_notify(&mut self) -> Vec<u8> {
        self.conn.send_close_notify();
        self.flush()
    }

    pub fn info(&self) -> Option<Info> {
        let suite = self.conn.negotiated_cipher_suite()?;
        let version = match self.conn.protocol_version()? {
            ProtocolVersion::TLSv1_3 => "tlsv1.3",
            ProtocolVersion::TLSv1_2 => "tlsv1.2",
            _ => "unknown",
        };
        Some(Info {
            version,
            suite: suite_name(&suite),
            alpn: self.conn.alpn_protocol().map(<[u8]>::to_vec),
            peer_certs: self
                .conn
                .peer_certificates()
                .map(|c| c.iter().map(|d| d.as_ref().to_vec()).collect())
                .unwrap_or_default(),
        })
    }

    fn fail_io(&mut self, e: std::io::Error) -> Failure {
        Failure {
            out: self.flush(),
            alert: "internal_error".into(),
            text: e.to_string(),
            from_peer: false,
            plain: Vec::new(),
        }
    }

    fn fail(&mut self, error: Error) -> Failure {
        let (alert, text, from_peer) = describe(&error);
        // rustls queues the alert it raises; sending it is the caller's part.
        Failure {
            out: self.flush(),
            alert,
            text,
            from_peer,
            plain: Vec::new(),
        }
    }
}

/// `HandshakeFailure` as `handshake_failure`; a run of capitals, as in
/// `UnknownCA`, stays one word.
fn snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let after_lower = i > 0 && chars[i - 1].is_ascii_lowercase();
            let ends_run = i > 0
                && chars[i - 1].is_ascii_uppercase()
                && chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            if after_lower || ends_run {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(*c);
        }
    }
    out
}

/// The alert `ssl` would report, a detail for its text, and whether the peer
/// sent it. The detail follows OTP's `{bad_cert, _}` wording where there is one.
fn describe(error: &Error) -> (String, String, bool) {
    use CertificateError as C;
    let local = |alert: &str, detail: &str| (alert.to_string(), detail.to_string(), false);
    match error {
        Error::AlertReceived(alert) => (snake(&format!("{alert:?}")), String::new(), true),
        Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer | C::UnknownRevocationStatus => local("unknown_ca", ""),
            C::Expired
            | C::ExpiredContext { .. }
            | C::NotValidYet
            | C::NotValidYetContext { .. } => {
                local("certificate_expired", "{bad_cert,cert_expired}")
            }
            C::Revoked => local("certificate_revoked", "{bad_cert,revoked}"),
            C::NotValidForName | C::NotValidForNameContext { .. } => {
                local("bad_certificate", "{bad_cert,hostname_check_failed}")
            }
            C::BadSignature | C::UnsupportedSignatureAlgorithmContext { .. } => {
                local("bad_certificate", "{bad_cert,invalid_signature}")
            }
            _ => local("bad_certificate", ""),
        },
        Error::PeerIncompatible(PeerIncompatible::Tls12NotOffered)
        | Error::PeerIncompatible(PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig)
        | Error::PeerIncompatible(PeerIncompatible::Tls13RequiredForQuic) => {
            local("protocol_version", "")
        }
        Error::PeerIncompatible(_) | Error::NoApplicationProtocol => local("handshake_failure", ""),
        Error::PeerMisbehaved(_)
        | Error::InvalidMessage(_)
        | Error::InappropriateMessage { .. }
        | Error::InappropriateHandshakeMessage { .. } => local("unexpected_message", ""),
        Error::DecryptError => local("bad_record_mac", ""),
        other => ("internal_error".into(), other.to_string(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject;
    use rustls::{ServerConfig, ServerConnection};
    use std::io::Read;

    const CA: &[u8] = include_bytes!("../../../tests/ssl_fixtures/ca.pem");
    const OTHER_CA: &[u8] = include_bytes!("../../../tests/ssl_fixtures/other_ca.pem");
    const SERVER: &[u8] = include_bytes!("../../../tests/ssl_fixtures/server.pem");
    const SERVER_KEY: &[u8] = include_bytes!("../../../tests/ssl_fixtures/server_key.pem");
    const WRONGNAME: &[u8] = include_bytes!("../../../tests/ssl_fixtures/wrongname.pem");
    const WRONGNAME_KEY: &[u8] = include_bytes!("../../../tests/ssl_fixtures/wrongname_key.pem");
    const CLIENT: &[u8] = include_bytes!("../../../tests/ssl_fixtures/client.pem");
    const CLIENT_KEY: &[u8] = include_bytes!("../../../tests/ssl_fixtures/client_key.pem");

    fn certs(pem: &[u8]) -> Vec<Vec<u8>> {
        CertificateDer::pem_slice_iter(pem)
            .map(|c| c.unwrap().as_ref().to_vec())
            .collect()
    }

    fn server(cert: &[u8], key: &[u8], alpn: &[&[u8]], want_client: bool) -> ServerConnection {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap();
        let builder = if want_client {
            let mut roots = RootCertStore::empty();
            for c in certs(CA) {
                roots.add(CertificateDer::from(c)).unwrap();
            }
            let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                Arc::new(roots),
                provider,
            )
            .build()
            .unwrap();
            builder.with_client_cert_verifier(verifier)
        } else {
            builder.with_no_client_auth()
        };
        let chain = certs(cert).into_iter().map(CertificateDer::from).collect();
        let key = PrivateKeyDer::from_pem_slice(key).unwrap();
        let mut config = builder.with_single_cert(chain, key).unwrap();
        config.alpn_protocols = alpn.iter().map(|a| a.to_vec()).collect();
        ServerConnection::new(Arc::new(config)).unwrap()
    }

    fn params(name: &str, roots: &[u8]) -> ClientParams {
        ClientParams {
            server_name: name.into(),
            sni: true,
            verify: true,
            check_name: true,
            roots: certs(roots),
            versions: vec![Version::Tls12, Version::Tls13],
            alpn: vec![],
            identity: None,
            suites: None,
        }
    }

    /// Carries bytes between the core and a rustls server, `chunk` bytes at a
    /// time, until the client side is done or fails.
    fn handshake(
        core: &mut TlsCore,
        server: &mut ServerConnection,
        chunk: usize,
    ) -> Result<Vec<u8>, Failure> {
        let mut to_server = core.flush();
        let mut plain = Vec::new();
        for _ in 0..200 {
            let mut input = Cursor::new(to_server.clone());
            to_server.clear();
            while (input.position() as usize) < input.get_ref().len() {
                server.read_tls(&mut input).unwrap();
                if server.process_new_packets().is_err() {
                    break;
                }
            }
            let mut from_server = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut from_server).unwrap();
            }
            if from_server.is_empty() {
                assert!(!server.is_handshaking(), "the server is still handshaking");
                assert!(core.info().is_some(), "the client is still handshaking");
                return Ok(plain);
            }
            for piece in from_server.chunks(chunk) {
                let step = core.feed(piece)?;
                plain.extend(step.plain.concat());
                to_server.extend(step.out);
            }
            if to_server.is_empty() && !server.is_handshaking() {
                assert!(core.info().is_some(), "the client is still handshaking");
                return Ok(plain);
            }
        }
        panic!("handshake did not settle");
    }

    #[test]
    fn paused_client_hello_requires_the_complete_record_and_reports_sni_and_alpn() {
        let mut client_params = params("localhost", CA);
        client_params.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let mut client = TlsCore::client(&client_params).unwrap();
        let bytes = client.flush();
        for end in 0..bytes.len() {
            assert!(client_hello(&bytes[..end]).unwrap().is_none());
        }
        let hello = client_hello(&bytes).unwrap().unwrap();
        assert_eq!(hello.server_name.as_deref(), Some("localhost"));
        assert_eq!(hello.alpn, Some(vec![b"h2".to_vec(), b"http/1.1".to_vec()]));
    }

    #[test]
    fn server_core_exchanges_data_with_a_verified_client() {
        let key = PrivateKeyDer::from_pem_slice(SERVER_KEY).unwrap();
        let (kind, key) = match key {
            PrivateKeyDer::Pkcs1(key) => (KeyKind::Pkcs1, key.secret_pkcs1_der().to_vec()),
            PrivateKeyDer::Sec1(key) => (KeyKind::Sec1, key.secret_sec1_der().to_vec()),
            PrivateKeyDer::Pkcs8(key) => (KeyKind::Pkcs8, key.secret_pkcs8_der().to_vec()),
            _ => panic!("unsupported fixture key"),
        };
        let mut srv = TlsCore::server(&ServerParams {
            roots: vec![],
            verify: false,
            require_client_cert: false,
            versions: vec![Version::Tls12, Version::Tls13],
            alpn: vec![b"h2".to_vec()],
            identity: (certs(SERVER), kind, key),
            suites: None,
        })
        .unwrap();
        let mut client_params = params("localhost", CA);
        client_params.alpn = vec![b"h2".to_vec()];
        let mut client = TlsCore::client(&client_params).unwrap();
        let mut outbound = client.flush();
        for _ in 0..10 {
            let response = srv.feed(&outbound).unwrap().out;
            let step = client.feed(&response).unwrap();
            outbound = step.out;
            if outbound.is_empty() {
                break;
            }
        }
        assert_eq!(srv.info().unwrap().alpn.as_deref(), Some(&b"h2"[..]));
        let encrypted = client.write(b"hello server").unwrap();
        assert_eq!(
            srv.feed(&encrypted).unwrap().plain,
            vec![b"hello server".to_vec()]
        );
        let encrypted = srv.write(b"hello client").unwrap();
        assert_eq!(
            client.feed(&encrypted).unwrap().plain,
            vec![b"hello client".to_vec()]
        );
    }

    #[test]
    fn handshake_succeeds_and_reports_the_peer_certificate_and_alpn() {
        let mut p = params("localhost", CA);
        p.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[b"h2"], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let info = core.info().unwrap();
        assert_eq!(info.version, "tlsv1.3");
        assert_eq!(info.alpn.as_deref(), Some(&b"h2"[..]));
        assert_eq!(info.peer_certs, certs(SERVER));
    }

    #[test]
    fn a_record_split_at_every_byte_still_decrypts() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1).unwrap();
        srv.writer().write_all(b"hello from the server").unwrap();
        let mut wire = Vec::new();
        while srv.wants_write() {
            srv.write_tls(&mut wire).unwrap();
        }
        let mut plain = Vec::new();
        for byte in wire.chunks(1) {
            plain.extend(core.feed(byte).unwrap().plain.concat());
        }
        assert_eq!(plain, b"hello from the server");
    }

    #[test]
    fn written_data_reaches_the_server_and_close_notify_is_seen() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let mut wire = core.write(b"ping").unwrap();
        wire.extend(core.close_notify());
        let mut input = Cursor::new(wire);
        while (input.position() as usize) < input.get_ref().len() {
            srv.read_tls(&mut input).unwrap();
            srv.process_new_packets().unwrap();
        }
        let mut got = Vec::new();
        let mut buf = [0u8; 16];
        loop {
            match srv.reader().read(&mut buf) {
                Ok(0) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) => panic!("{e}"),
            }
        }
        assert_eq!(got, b"ping");
    }

    #[test]
    fn a_write_larger_than_the_rustls_queue_arrives_whole_and_in_order() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let wire = core.write(&data).unwrap();
        let mut input = Cursor::new(wire);
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while (input.position() as usize) < input.get_ref().len() {
            srv.read_tls(&mut input).unwrap();
            srv.process_new_packets().unwrap();
            loop {
                match srv.reader().read(&mut buf) {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
        }
        assert_eq!(got.len(), data.len());
        assert!(got == data, "the bytes differ or are out of order");
    }

    #[test]
    fn records_that_arrive_together_stay_separate_entries() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let mut wire = Vec::new();
        for text in [&b"one"[..], b"two", b"three"] {
            srv.writer().write_all(text).unwrap();
            while srv.wants_write() {
                srv.write_tls(&mut wire).unwrap();
            }
        }
        let step = core.feed(&wire).unwrap();
        assert_eq!(
            step.plain,
            vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
        );
    }

    #[test]
    fn the_servers_close_notify_ends_the_stream_without_an_error() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        srv.writer().write_all(b"last").unwrap();
        srv.send_close_notify();
        let mut wire = Vec::new();
        while srv.wants_write() {
            srv.write_tls(&mut wire).unwrap();
        }
        let step = core.feed(&wire).unwrap();
        assert_eq!(step.plain.concat(), b"last");
        assert!(step.peer_closed);
    }

    #[test]
    fn a_record_that_fails_to_decrypt_is_a_local_bad_record_mac() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        srv.writer().write_all(b"payload").unwrap();
        let mut wire = Vec::new();
        while srv.wants_write() {
            srv.write_tls(&mut wire).unwrap();
        }
        *wire.last_mut().unwrap() ^= 0xff;
        let failure = core.feed(&wire).unwrap_err();
        assert_eq!(failure.alert, "bad_record_mac");
        assert!(!failure.from_peer);
        assert!(
            !failure.out.is_empty(),
            "the fatal alert is still to be sent"
        );
    }

    #[test]
    fn records_before_a_bad_record_in_the_same_input_are_kept() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let mut wire = Vec::new();
        for text in [&b"first"[..], b"second"] {
            srv.writer().write_all(text).unwrap();
            while srv.wants_write() {
                srv.write_tls(&mut wire).unwrap();
            }
        }
        *wire.last_mut().unwrap() ^= 0xff;
        let failure = core.feed(&wire).unwrap_err();
        assert_eq!(failure.alert, "bad_record_mac");
        assert_eq!(failure.plain, vec![b"first".to_vec()]);
    }

    #[test]
    fn a_chain_from_another_ca_is_unknown_ca_and_the_alert_is_queued() {
        let mut core = TlsCore::client(&params("localhost", OTHER_CA)).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        let failure = handshake(&mut core, &mut srv, 1 << 16).unwrap_err();
        assert_eq!(failure.alert, "unknown_ca");
        assert!(!failure.from_peer);
        assert!(
            !failure.out.is_empty(),
            "the fatal alert is still to be sent"
        );
    }

    #[test]
    fn a_certificate_for_another_name_is_a_hostname_failure() {
        let mut core = TlsCore::client(&params("localhost", CA)).unwrap();
        let mut srv = server(WRONGNAME, WRONGNAME_KEY, &[], false);
        let failure = handshake(&mut core, &mut srv, 1 << 16).unwrap_err();
        assert_eq!(failure.alert, "bad_certificate");
        assert_eq!(failure.text, "{bad_cert,hostname_check_failed}");
    }

    #[test]
    fn a_wrong_name_passes_when_the_name_is_not_checked_but_a_wrong_ca_does_not() {
        let mut p = params("localhost", CA);
        p.check_name = false;
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(WRONGNAME, WRONGNAME_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let mut p = params("localhost", OTHER_CA);
        p.check_name = false;
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        assert_eq!(
            handshake(&mut core, &mut srv, 1 << 16).unwrap_err().alert,
            "unknown_ca"
        );
    }

    #[test]
    fn verify_none_accepts_an_unknown_chain_and_a_wrong_name() {
        let mut p = params("localhost", OTHER_CA);
        p.verify = false;
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(WRONGNAME, WRONGNAME_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        assert!(core.info().is_some());
    }

    #[test]
    fn a_client_certificate_is_sent_when_the_server_asks() {
        let mut p = params("localhost", CA);
        p.identity = Some((certs(CLIENT), KeyKind::Sec1, {
            PrivateKeyDer::from_pem_slice(CLIENT_KEY)
                .unwrap()
                .secret_der()
                .to_vec()
        }));
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], true);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        assert_eq!(srv.peer_certificates().unwrap().len(), 1);
    }

    #[test]
    fn a_suite_filter_restricts_the_negotiation_to_tls_1_2() {
        let mut p = params("localhost", CA);
        p.versions = vec![Version::Tls12];
        p.suites = Some(vec!["TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256".into()]);
        let mut core = TlsCore::client(&p).unwrap();
        let mut srv = server(SERVER, SERVER_KEY, &[], false);
        handshake(&mut core, &mut srv, 1 << 16).unwrap();
        let info = core.info().unwrap();
        assert_eq!(
            (info.version, info.suite.as_str()),
            ("tlsv1.2", "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256")
        );
    }

    #[test]
    fn alert_names_follow_ssl_spelling() {
        assert_eq!(snake("HandshakeFailure"), "handshake_failure");
        assert_eq!(snake("UnknownCA"), "unknown_ca");
        assert_eq!(snake("NoApplicationProtocol"), "no_application_protocol");
    }
}
