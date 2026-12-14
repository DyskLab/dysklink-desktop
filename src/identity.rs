//! This computer's self-signed certificate. Its SHA-256 is the device ID phones paired with, so it must survive
//! updates: it's kept as `identity.p12` with its password in `identity.key`, the same files the earlier Kotlin build
//! of this app wrote, so moving to this build keeps the ID and every pairing.

use anyhow::{anyhow, bail, Context, Result};
use p12_keystore::{
    Certificate, KeyStore, KeyStoreEntry, Pkcs12ImportPolicy, PrivateKey, PrivateKeyChain,
};
use std::fs;
use std::path::Path;

const ALIAS: &str = "phonelink";

pub struct Identity {
    /// The certificate, DER.
    pub cert: Vec<u8>,
    /// The private key, PKCS#8 DER (ECDSA P-256).
    pub key: Vec<u8>,
    pub device_id: String,
}

impl Identity {
    fn new(cert: Vec<u8>, key: Vec<u8>) -> Identity {
        let device_id = crate::sha256_hex(&cert);
        Identity {
            cert,
            key,
            device_id,
        }
    }

    /// The saved identity, or a new one when there is none. A saved one that can't be read is an error, never
    /// replaced: a new certificate would be a new device and drop every pairing.
    pub fn load_or_create(directory: &Path) -> Result<Identity> {
        let store_file = directory.join("identity.p12");
        let password_file = directory.join("identity.key");
        if store_file.exists() && password_file.exists() {
            return Self::load(&store_file, &password_file).with_context(|| {
                format!("Can't read this PC's identity in {}", store_file.display())
            });
        }
        let identity = Self::create()?;
        identity.save(&store_file, &password_file)?;
        Ok(identity)
    }

    fn load(store_file: &Path, password_file: &Path) -> Result<Identity> {
        let password = fs::read_to_string(password_file)?;
        let data = fs::read(store_file)?;
        let store = KeyStore::from_pkcs12(
            &data,
            password.trim_end_matches(['\r', '\n']),
            Pkcs12ImportPolicy::Relaxed,
        )
        .map_err(|e| anyhow!("{e:?}"))?;
        let (_, chain) = store
            .private_key_chain()
            .ok_or_else(|| anyhow!("No key in the keystore"))?;
        let cert = chain
            .certs()
            .first()
            .ok_or_else(|| anyhow!("No certificate with the key"))?;
        let key = with_public_key(chain.key().as_der(), cert.as_der());
        Ok(Identity::new(cert.as_der().to_vec(), key))
    }

    pub(crate) fn create() -> Result<Identity> {
        use rcgen::{
            CertificateParams, DistinguishedName, DnType, KeyPair, SerialNumber,
            PKCS_ECDSA_P256_SHA256,
        };
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "PhoneLink");
        params.distinguished_name = name;
        let year = 1970 + (crate::now_ms() / 1000 / 31_556_952) as i32;
        params.not_before = rcgen::date_time_ymd(year - 1, 1, 1);
        params.not_after = rcgen::date_time_ymd(year + 20, 1, 1);
        let mut serial: [u8; 16] = crate::cpace::random_bytes();
        serial[0] &= 0x7f;
        params.serial_number = Some(SerialNumber::from_slice(&serial));
        let cert = params.self_signed(&key)?;
        Ok(Identity::new(cert.der().to_vec(), key.serialize_der()))
    }

    fn save(&self, store_file: &Path, password_file: &Path) -> Result<()> {
        if let Some(parent) = store_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let secret: [u8; 32] = crate::cpace::random_bytes();
        let password = crate::proto::b64_encode(&secret);
        let key = PrivateKey::from_der(&self.key).map_err(|e| anyhow!("{e:?}"))?;
        let cert = Certificate::from_der(&self.cert).map_err(|e| anyhow!("{e:?}"))?;
        let mut store = KeyStore::new();
        store.add_entry(
            ALIAS,
            KeyStoreEntry::PrivateKeyChain(PrivateKeyChain::new(ALIAS, key, [cert])),
        );
        let bytes = store
            .writer(&password)
            .write()
            .map_err(|e| anyhow!("{e:?}"))?;
        write_private(store_file, &bytes)?;
        write_private(password_file, password.as_bytes())?;
        if Self::load(store_file, password_file)?.device_id != self.device_id {
            bail!("The saved identity reads back differently");
        }
        Ok(())
    }
}

/// DER for one element, with a definite length.
fn der_element(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = contents.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|&b| b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(contents);
    out
}

/// The key as rustls needs it. Java (so the earlier Kotlin build) may save an EC key in PKCS#8 without the public
/// key inside, which ring refuses; the public key is then taken from the certificate. ring checks that the two
/// belong together when the key is loaded, so a mismatch still fails then. Any other key is returned as it was.
fn with_public_key(pkcs8: &[u8], cert: &[u8]) -> Vec<u8> {
    use crate::net::der;
    let rebuilt = (|| {
        let (0x30, info, _) = der(pkcs8)? else {
            return None;
        };
        let (0x02, _version, rest) = der(info)? else {
            return None;
        };
        let (0x30, algorithm, rest) = der(rest)? else {
            return None;
        };
        let (0x04, inner, _) = der(rest)? else {
            return None;
        };
        let (0x30, ec_key, _) = der(inner)? else {
            return None;
        };
        let (0x02, ec_version, rest) = der(ec_key)? else {
            return None;
        };
        let (0x04, secret, mut rest) = der(rest)? else {
            return None;
        };
        // [0] parameters (repeating the curve) may be there; [1] is the public key.
        if rest.first() == Some(&0xa0) {
            rest = der(rest)?.2;
        }
        if rest.first() == Some(&0xa1) {
            return None;
        }
        let (cert_algorithm, point) = crate::net::public_key(cert)?;
        if cert_algorithm != algorithm {
            return None;
        }
        let mut bits = vec![0u8];
        bits.extend_from_slice(point);
        let mut fields = der_element(0x02, ec_version);
        fields.extend(der_element(0x04, secret));
        fields.extend(der_element(0xa1, &der_element(0x03, &bits)));
        let mut body = der_element(0x02, &[0]);
        body.extend(der_element(0x30, algorithm));
        body.extend(der_element(0x04, &der_element(0x30, &fields)));
        Some(der_element(0x30, &body))
    })();
    rebuilt.unwrap_or_else(|| pkcs8.to_vec())
}

/// Only this user can read it, where the system has file modes.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_identity_is_saved_and_read_back() {
        let dir = std::env::temp_dir().join(format!("dysklink-id-{}", uuid::Uuid::new_v4()));
        let first = Identity::load_or_create(&dir).unwrap();
        let again = Identity::load_or_create(&dir).unwrap();
        assert_eq!(first.device_id, again.device_id);
        assert_eq!(first.device_id.len(), 64);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The earlier build's keys, as Java saved them: PKCS#8 without the public key. rustls must still take them.
    #[test]
    fn takes_a_key_saved_without_its_public_key() {
        use crate::net::der;
        let ours = Identity::create().unwrap();
        // Rebuild our key the way Java writes it: the same secret, no [1] public key.
        let (_, info, _) = der(&ours.key).unwrap();
        let (_, version, rest) = der(info).unwrap();
        let (_, algorithm, rest) = der(rest).unwrap();
        let (_, inner, _) = der(rest).unwrap();
        let (_, ec_key, _) = der(inner).unwrap();
        let (_, ec_version, rest) = der(ec_key).unwrap();
        let (_, secret, _) = der(rest).unwrap();
        let mut fields = der_element(0x02, ec_version);
        fields.extend(der_element(0x04, secret));
        let mut body = der_element(0x02, version);
        body.extend(der_element(0x30, algorithm));
        body.extend(der_element(0x04, &der_element(0x30, &fields)));
        let java = der_element(0x30, &body);

        let bare = Identity {
            key: java.clone(),
            ..Identity::new(ours.cert.clone(), Vec::new())
        };
        assert!(
            crate::net::Tls::new(&bare).is_err(),
            "rustls refuses the bare key"
        );
        let fixed = Identity::new(ours.cert.clone(), with_public_key(&java, &ours.cert));
        assert!(crate::net::Tls::new(&fixed).is_ok());
        assert_eq!(
            with_public_key(&ours.key, &ours.cert),
            ours.key,
            "a full key stays as it was"
        );

        // Another certificate's public key doesn't fit the secret: still refused.
        let other = Identity::create().unwrap();
        let wrong = Identity::new(other.cert.clone(), with_public_key(&java, &other.cert));
        assert!(crate::net::Tls::new(&wrong).is_err());
    }

    /// A keystore written by Java's PKCS12 (as the Kotlin build saved it) reads, and gives the same device ID that
    /// Java computes. Runs only where `keytool` is installed.
    #[test]
    fn reads_a_java_keystore() {
        let dir = std::env::temp_dir().join(format!("dysklink-java-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let store = dir.join("identity.p12");
        let password = "c2VjcmV0LXBhc3N3b3JkLWZvci10ZXN0cw==";
        let made = std::process::Command::new("keytool")
            .args([
                "-genkeypair",
                "-alias",
                "phonelink",
                "-keyalg",
                "EC",
                "-groupname",
                "secp256r1",
                "-sigalg",
                "SHA256withECDSA",
            ])
            .args([
                "-dname",
                "CN=PhoneLink",
                "-validity",
                "7300",
                "-storetype",
                "PKCS12",
                "-storepass",
                password,
                "-keystore",
            ])
            .arg(&store)
            .output();
        let Ok(made) = made else { return };
        if !made.status.success() {
            return;
        }
        fs::write(dir.join("identity.key"), password).unwrap();
        let exported = std::process::Command::new("keytool")
            .args([
                "-exportcert",
                "-alias",
                "phonelink",
                "-storetype",
                "PKCS12",
                "-storepass",
                password,
                "-keystore",
            ])
            .arg(&store)
            .output()
            .unwrap();
        let identity = Identity::load_or_create(&dir).unwrap();
        assert_eq!(identity.cert, exported.stdout);
        assert_eq!(identity.device_id, crate::sha256_hex(&exported.stdout));
        fs::remove_dir_all(&dir).unwrap();
    }
}
