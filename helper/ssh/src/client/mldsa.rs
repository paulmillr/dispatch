//! ML-DSA keys in key inspection (ssh.key, including host trust and saved records). Their public framing is
//! `PublicKey`'s; here are the rules their lines and comments have had since they were added (any white space between
//! a line's fields, the comment without the white space around it and without control characters), and their private
//! files, which the registered Swift engine parses and signs with.
use super::engine::Engine;
use super::error::Code;
use super::public::PublicKey;
use super::wire::unbase64;
use messages::api::SshKeyInfo;
use std::io;

pub(super) fn public(blob: &[u8], comment: Option<&str>) -> Option<SshKeyInfo> {
    let key = PublicKey::decode(blob).filter(PublicKey::mldsa)?;
    let comment = comment.unwrap_or_default().trim();
    if comment.contains(char::is_control) { return None; }
    Some(SshKeyInfo {
        algorithm: key.algorithm.clone(), type_label: key.label.clone(), public_line: key.openssh(comment), fingerprint: key.fingerprint(),
        public_key: key.blob, comment: comment.into(), encrypted: false, passphrase_verified: true, ed25519_seed: None,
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
    let info = public(&unbase64(text.as_bytes())?, comment.or(Some(original)))?;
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
