//! SSH public keys as key inspection names them: the wire blob (RFC 4253, 6.6 and the algorithms' own RFCs), the
//! `authorized_keys` line, the `SHA256:` fingerprint and the label the app shows. Only the framing is checked (names,
//! lengths, shortest integers, nothing left over): whether a point is on its curve or a signature verifies is the
//! engine's, which is given the same blob. What is accepted is kept byte for byte, so a key's record, its fingerprint
//! and the blob a server sees are one value.
//!
//! The accepted forms are those of the RustCrypto `ssh-key` crate that did this until 2026-12-20 (vectors.test.rs holds
//! its answers), with ML-DSA's registered names (draft-sfluhrer-ssh-mldsa) beside them.
use super::wire::{Reader, base64, string, unbase64};

pub(crate) struct PublicKey {
    /// The algorithm's name, the blob's first string.
    pub algorithm: String,
    pub blob: Vec<u8>,
    /// How the app names the key's type.
    pub label: String,
}

/// The field size of a NIST curve by the name SSH gives it.
fn curve(name: &str) -> Option<(usize, &'static str)> {
    Some(match name {
        "nistp256" => (32, "ECDSA P-256"),
        "nistp384" => (48, "ECDSA P-384"),
        "nistp521" => (66, "ECDSA P-521"),
        _ => return None,
    })
}

/// A SEC 1 point of a curve with `size`-byte coordinates: both coordinates, or one and the other's parity.
fn point(bytes: &[u8], size: usize) -> bool {
    matches!(bytes, [4, rest @ ..] if rest.len() == 2 * size) || matches!(bytes, [2 | 3, rest @ ..] if rest.len() == size)
}

/// Any form SEC 1 names for a point: also the point at infinity (one zero byte) and the compact form (5 and x).
fn any_point(bytes: &[u8], size: usize) -> bool {
    point(bytes, size) || bytes == [0] || matches!(bytes, [5, rest @ ..] if rest.len() == size)
}

impl PublicKey {
    /// The key a wire blob holds. None: not a public key this build names.
    pub fn decode(blob: &[u8]) -> Option<PublicKey> {
        let mut reader = Reader(blob);
        let algorithm = reader.text()?;
        let label = match algorithm {
            "ssh-ed25519" => { (reader.string()?.len() == 32).then_some(())?; "ED25519".to_owned() }
            "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => {
                let name = reader.text()?;
                let (size, label) = curve(name)?;
                (algorithm.strip_prefix("ecdsa-sha2-") == Some(name) && point(reader.string()?, size)).then_some(())?;
                label.to_owned()
            }
            "ssh-rsa" => {
                reader.positive()?;
                let modulus = reader.positive()?;
                format!("RSA {}", (modulus.len() - 1) * 8 + (u8::BITS - modulus[0].leading_zeros()) as usize)
            }
            "ssh-dss" => { for _ in 0..4 { reader.positive()?; } algorithm.to_owned() }
            "sk-ssh-ed25519@openssh.com" => {
                (reader.string()?.len() == 32).then_some(())?;
                reader.text()?;
                "ED25519-SK".to_owned()
            }
            "sk-ecdsa-sha2-nistp256@openssh.com" => {
                (reader.text()? == "nistp256" && any_point(reader.string()?, 32)).then_some(())?;
                reader.text()?;
                "ECDSA-SK".to_owned()
            }
            "ssh-mldsa-65" => { (reader.string()?.len() == 1952).then_some(())?; "ML-DSA-65".to_owned() }
            "ssh-mldsa-87" => { (reader.string()?.len() == 2592).then_some(())?; "ML-DSA-87".to_owned() }
            "ssh-mldsa87-p384" => {
                // 2592 bytes of ML-DSA-87, then a string holding an uncompressed P-384 point.
                let key = reader.string()?;
                let mut second = Reader(key.get(2592..)?);
                (matches!(second.string()?, [4, rest @ ..] if rest.len() == 96) && second.done()).then_some(())?;
                "ML-DSA-87 + ECDSA P-384".to_owned()
            }
            // Another vendor's algorithm (`name@domain`, RFC 4251, 6): one string, kept as it is. A certificate is
            // not a key. RFC 4251 §6 restricts names to printable non-whitespace US-ASCII (0x21..=0x7E) without ','.
            other => {
                let (name, domain) = other.split_once('@')?;
                let valid = other.bytes().all(|byte| matches!(byte, b'!'..=b'~') && byte != b',');
                (other.len() <= 64 && valid && !name.is_empty() && !domain.is_empty() && !domain.contains('@')).then_some(())?;
                (!name.ends_with("-cert-v01")).then_some(())?;
                reader.string()?;
                other.to_owned()
            }
        };
        reader.done().then(|| PublicKey { algorithm: algorithm.to_owned(), blob: blob.to_vec(), label })
    }

    /// An ML-DSA key, alone or with ECDSA: its lines and comments have rules of their own (`mldsa.rs`).
    pub fn mldsa(&self) -> bool { self.algorithm.starts_with("ssh-mldsa") }

    /// An ECDSA key from its point alone: the curve is the one whose coordinates have the point's size.
    pub fn ecdsa(point: &[u8]) -> Option<PublicKey> {
        let size = match point { [4, rest @ ..] => rest.len() / 2, [_, rest @ ..] => rest.len(), [] => return None };
        let name = match size { 32 => "nistp256", 48 => "nistp384", 66 => "nistp521", _ => return None };
        let mut blob = Vec::new();
        string(&mut blob, format!("ecdsa-sha2-{name}").as_bytes());
        string(&mut blob, name.as_bytes());
        string(&mut blob, point);
        PublicKey::decode(&blob)
    }

    pub fn ed25519(key: &[u8; 32]) -> PublicKey {
        let mut blob = Vec::new();
        string(&mut blob, b"ssh-ed25519");
        string(&mut blob, key);
        PublicKey { algorithm: "ssh-ed25519".into(), blob, label: "ED25519".into() }
    }

    /// An `authorized_keys` line without options: the algorithm, the blob in base64 and, after one more space, the
    /// comment (whatever follows: the white space at the line's end is not part of it). Returns the key and that comment.
    pub fn line(line: &str) -> Option<(PublicKey, &str)> {
        let field = |text: &mut &str| -> Option<String> {
            let end = text.bytes().position(|byte| !matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'/' | b'=' | b'@' | b'.')).unwrap_or(text.len());
            let (field, rest) = text.split_at(end);
            *text = match rest.as_bytes() { [] => rest, [b' ', ..] => &rest[1..], _ => return None };
            (!field.is_empty()).then(|| field.to_owned())
        };
        let mut rest = line.trim_end();
        let (algorithm, letters) = (field(&mut rest)?, field(&mut rest)?);
        let key = PublicKey::decode(&unbase64(letters.as_bytes())?)?;
        (key.algorithm == algorithm).then_some((key, rest))
    }

    /// `SHA256:` and the blob's SHA-256 in base64 without padding, as `ssh-keygen -l` prints it.
    pub fn fingerprint(&self) -> String {
        format!("SHA256:{}", base64(&messages::sha256::hash(&self.blob), false))
    }

    /// The `authorized_keys` line with this comment (none: no third field).
    pub fn openssh(&self, comment: &str) -> String {
        let mut line = format!("{} {}", self.algorithm, base64(&self.blob, true));
        if !comment.is_empty() { line.push(' '); line.push_str(comment); }
        line
    }
}
