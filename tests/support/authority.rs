//! Certificates that a test makes for itself, so that the repository holds no key.

use std::net::Ipv4Addr;
use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs::default_provider;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::{RootCertStore, ServerConfig, SupportedProtocolVersion};

/// A certificate is valid from the start of one year to the start of another.
pub type Years = [u16; 2];

/// The years of a certificate that is valid when a test runs.
pub const NOW: Years = [2020, 9999];

/// A certificate authority.
pub struct Authority {
    name: String,
    key: Ed25519KeyPair,
    /// The roots of a client that trusts only this authority.
    pub roots: RootCertStore,
    /// The certificate of the authority, as a file of trusted roots holds it.
    pub pem: String,
}

impl Authority {
    pub fn new(name: &str) -> Authority {
        let (_, key) = new_key();
        // The basic constraints, which are critical, say that it is an authority.
        let constraints = der(SEQUENCE, &der(BOOLEAN, &[0xff]));
        let extension =
            [id(&[0x55, 0x1d, 19]), der(BOOLEAN, &[0xff]), der(OCTET_STRING, &constraints)];
        let certificate = certificate((name, &key), (name, &key), NOW, &extension.concat());
        let mut roots = RootCertStore::empty();
        roots.add(certificate.clone()).unwrap();
        Authority { name: name.to_owned(), key, roots, pem: pem(&certificate) }
    }

    /// Returns what accepts TLS connections with a certificate for the host.
    pub fn acceptor(
        &self,
        host: &str,
        years: Years,
        versions: &[&'static SupportedProtocolVersion],
    ) -> TlsAcceptor {
        let (document, key) = new_key();
        // The alternative names of the subject: here, one address or one DNS name.
        let name = match host.parse::<Ipv4Addr>() {
            Ok(address) => der(0x87, &address.octets()),
            Err(_) => der(0x82, host.as_bytes()),
        };
        let extension = [id(&[0x55, 0x1d, 17]), der(OCTET_STRING, &der(SEQUENCE, &name))];
        let issuer = (self.name.as_str(), &self.key);
        let certificate = certificate(issuer, ("server", &key), years, &extension.concat());
        let mut config = ServerConfig::builder_with_provider(default_provider().into())
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], document.into())
            .unwrap();
        // A server that prefers HTTP/2 must be told that the client speaks HTTP/1.1.
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Arc::new(config).into()
    }
}

/// Returns a new key, and the document that gives it to a server.
fn new_key() -> (PrivatePkcs8KeyDer<'static>, Ed25519KeyPair) {
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
    (document.as_ref().to_vec().into(), key)
}

/// Returns a certificate for the name and the key of the subject, signed with the key of the
/// issuer. RFC 5280 names its parts, and RFC 8410 the algorithm Ed25519.
fn certificate(
    issuer: (&str, &Ed25519KeyPair),
    subject: (&str, &Ed25519KeyPair),
    years: Years,
    extension: &[u8],
) -> CertificateDer<'static> {
    let algorithm = der(SEQUENCE, &id(&[0x2b, 0x65, 0x70]));
    let name = |name: &str| {
        let common_name = [id(&[0x55, 0x04, 3]), der(UTF8_STRING, name.as_bytes())];
        der(SEQUENCE, &der(SET, &der(SEQUENCE, &common_name.concat())))
    };
    let bits = |bytes: &[u8]| der(BIT_STRING, &[&[0], bytes].concat());
    let public_key = [algorithm.clone(), bits(subject.1.public_key().as_ref())];
    let signed = [
        // Version 3 and the serial number 1.
        der(0xa0, &der(INTEGER, &[2])),
        der(INTEGER, &[1]),
        algorithm.clone(),
        name(issuer.0),
        der(SEQUENCE, &years.map(start_of).concat()),
        name(subject.0),
        der(SEQUENCE, &public_key.concat()),
        der(0xa3, &der(SEQUENCE, &der(SEQUENCE, extension))),
    ];
    let signed = der(SEQUENCE, &signed.concat());
    let signature = bits(issuer.1.sign(&signed).as_ref());
    der(SEQUENCE, &[signed, algorithm, signature].concat()).into()
}

// The tags of DER, the encoding of a certificate.
const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OBJECT_IDENTIFIER: u8 = 0x06;
const UTF8_STRING: u8 = 0x0c;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// Returns a value in DER: its tag, its length, and its content.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut value = vec![tag];
    match u16::try_from(content.len()).unwrap().to_be_bytes() {
        [0, length @ 0..0x80] => value.push(length),
        [0, length] => value.extend([0x81, length]),
        [high, low] => value.extend([0x82, high, low]),
    }
    value.extend(content);
    value
}

fn id(bytes: &[u8]) -> Vec<u8> {
    der(OBJECT_IDENTIFIER, bytes)
}

/// Returns the first second of a year. A certificate gives a year before 2050 in two digits.
fn start_of(year: u16) -> Vec<u8> {
    if year < 2050 {
        der(UTC_TIME, format!("{:02}0101000000Z", year % 100).as_bytes())
    } else {
        der(GENERALIZED_TIME, format!("{year}0101000000Z").as_bytes())
    }
}

/// Returns a certificate as a PEM file holds it, in Base64.
fn pem(certificate: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut pem = "-----BEGIN CERTIFICATE-----\n".to_owned();
    for line in certificate.chunks(48) {
        for group in line.chunks(3) {
            let mut bytes = [0; 4];
            bytes[1..=group.len()].copy_from_slice(group);
            let bits = u32::from_be_bytes(bytes);
            for place in 0..4 {
                let digit = DIGITS[(bits >> (18 - 6 * place)) as usize & 0x3f];
                pem.push(if place <= group.len() { digit.into() } else { '=' });
            }
        }
        pem.push('\n');
    }
    pem + "-----END CERTIFICATE-----\n"
}
