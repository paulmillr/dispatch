//! ssh-key only admits an unknown algorithm when its name contains '@'. The SSH ML-DSA
//! names are registered names. Handle their public framing here for ssh.key (including host
//! trust and saved records). The registered Swift engine owns private parsing and signing.
use super::engine::Engine;
use super::error::Code;
use messages::api::SshKeyInfo;
use ssh_key::encoding::{Decode, Reader, base64::{Base64, Base64Unpadded, Encoding}};
use ssh_key::sha2::{Digest, Sha256};
use std::io;

pub(super) fn public(blob: &[u8], comment: Option<&str>) -> Option<SshKeyInfo> {
    let mut reader = blob;
    let mut name = [0; 64];
    let algorithm = reader.read_string(&mut name).ok()?;
    let size = usize::decode(&mut reader).ok()?;
    if reader.len() != size { return None; }
    let type_label = match (algorithm, size) {
        ("ssh-mldsa-65", 1952) => "ML-DSA-65",
        ("ssh-mldsa-87", 2592) => "ML-DSA-87",
        ("ssh-mldsa87-p384", 2693) => {
            // 2592 raw bytes followed by a string containing an uncompressed P-384 point.
            if !reader[2592..].starts_with(&[0, 0, 0, 97, 4]) { return None; }
            ssh_key::public::EcdsaPublicKey::from_sec1_bytes(&reader[2596..]).ok()?;
            "ML-DSA-87 + ECDSA P-384"
        }
        _ => return None,
    };
    let comment = comment.unwrap_or_default().trim();
    if comment.contains(char::is_control) { return None; }
    let mut public_line = format!("{algorithm} {}", Base64::encode_string(blob));
    if !comment.is_empty() {
        public_line.push(' ');
        public_line.push_str(comment);
    }
    Some(SshKeyInfo {
        algorithm: algorithm.into(), type_label: type_label.into(), public_key: blob.to_vec(), public_line,
        fingerprint: format!("SHA256:{}", Base64Unpadded::encode_string(&Sha256::digest(blob))),
        comment: comment.into(), encrypted: false, passphrase_verified: true, ed25519_seed: None,
    })
}

pub(super) fn line(line: &str, comment: Option<&str>) -> Option<SshKeyInfo> {
    let line = line.trim();
    if line.contains(['\r', '\n']) { return None; }
    let (name, rest) = line.split_once(char::is_whitespace)?;
    if !name.starts_with("ssh-mldsa") { return None; }
    let rest = rest.trim_start();
    let (text, original) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if text.len() > 4096 { return None; }
    let info = public(&Base64::decode_vec(text).ok()?, comment.or(Some(original)))?;
    (info.algorithm == name).then_some(info)
}

/// An OpenSSH composite file or a standalone ML-DSA seed in PKCS#8. Probe without
/// the passphrase first so a supplied password never marks a plaintext key encrypted.
pub(super) fn private(file: &[u8], passphrase: Option<&str>, comment: Option<&str>) -> Option<io::Result<SshKeyInfo>> {
    let engine = Engine::registered()?;
    let (key, encrypted) = match engine.parse_key(file, None) {
        Ok(key) => (key, false),
        Err(error) if error.code == Code::WrongPassphrase => {
            let Some(password) = passphrase.filter(|p| !p.is_empty()) else {
                return Some(Err(io::Error::new(io::ErrorKind::PermissionDenied, "passphrase_required: This key is protected by a passphrase")));
            };
            match engine.parse_key(file, Some(password)) {
                Ok(key) => (key, true),
                Err(error) if error.code == Code::WrongPassphrase => {
                    return Some(Err(io::Error::new(io::ErrorKind::PermissionDenied, "passphrase_incorrect: The passphrase is incorrect")));
                }
                Err(_) => return None,
            }
        }
        Err(_) => return None,
    };
    // The engine returns the decrypted file comment on the authorized_keys line.
    // As with other encrypted OpenSSH keys, only a caller-supplied label may be published.
    let comment = if encrypted { Some(comment.unwrap_or_default()) } else { comment };
    let mut info = line(&key.public, comment)?;
    if info.algorithm != key.algorithm || info.fingerprint != key.fingerprint { return None; }
    info.encrypted = encrypted;
    Some(Ok(info))
}
