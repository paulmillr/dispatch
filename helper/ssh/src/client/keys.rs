use super::engine::{AuthOutcome, Engine, Key, Session};
#[cfg(target_os = "ios")]
use super::engine::SignCallback;
use super::error::{Code, Failure};
use super::mldsa;
use signature::{Signer, Verifier};
use ssh_key::{Algorithm, HashAlg, PrivateKey, PublicKey};
use std::sync::Arc;

#[cfg(test)]
#[path = "keys.test.rs"]
mod tests;

/// Pure helper-side inspection. Replay recomputes this from the caller's actual material; its secret fields are
/// projected only when recording/comparing, never restored from a journal.
pub fn inspect(params: &messages::api::SshKeyParams) -> std::io::Result<messages::api::SshKeyInfo> {
    use messages::api::{SshKeyMaterial as Material, SshKeySource as Source};
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "malformed_key: This key file is damaged");
    let comment = params.comment.as_deref();
    let mut encrypted = false;
    let mut verified = false;
    let mut seed = None;
    let mut public = match &params.source {
        Source::PublicBlob(value) => match PublicKey::from_bytes(&value.data) {
            Ok(key) => key,
            Err(_) => return mldsa::public(&value.data, comment).ok_or_else(invalid),
        },
        Source::PublicLine(value) => match PublicKey::from_openssh(&value.line) {
            Ok(key) => key,
            Err(_) => return mldsa::line(&value.line, comment).ok_or_else(invalid),
        },
        Source::P256Point(value) => PublicKey::from(ssh_key::public::EcdsaPublicKey::from_sec1_bytes(&value.point).map_err(|_| invalid())?),
        Source::Material(value) => match &value.key {
            Material::Ed25519(value) => {
                let bytes: &[u8; 32] = value.seed.as_slice().try_into().map_err(|_| invalid())?;
                let key = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(bytes));
                seed = Some(value.seed.clone());
                key.public_key().clone()
            }
            Material::Openssh(value) => {
                let text = std::str::from_utf8(&value.file).map_err(|_| invalid())?;
                // Match KeyFile.parse's optional UTF-8 BOM, including pasted PKCS#8 keys.
                let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                if text.trim_start().starts_with("-----BEGIN PRIVATE KEY-----")
                    && let Some(result) = mldsa::private(&value.file, None, comment) {
                    return result;
                }
                if !text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
                    // Give format-specific recovery advice before trying the OpenSSH decoder.
                    let (code, message) = if text.lines().map(str::trim).any(|line| line.starts_with("-----BEGIN ") && line.ends_with("PRIVATE KEY-----")) {
                        ("unsupported_key", "Import an OpenSSH private key or an unencrypted PKCS#8 ML-DSA-65 or ML-DSA-87 seed. For older SSH keys, run “ssh-keygen -p -f <file>” to save in OpenSSH format.")
                    } else if text.contains("PuTTY-User-Key-File-") {
                        ("unsupported_key", "PuTTY key files (.ppk) can’t be imported: in PuTTYgen, choose Conversions › Export OpenSSH key and import that file.")
                    } else { ("not_openssh", "This is not an OpenSSH private key") };
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{code}: {message}")));
                }
                // Wipe the normalized copy even when ssh-key hands a composite file back to Swift.
                let mut normalized = text.lines().map(str::trim).collect::<Vec<_>>().join("\n").into_bytes();
                let parsed = PrivateKey::from_openssh(&normalized);
                crate::transport::zero(&mut normalized);
                let Ok(key) = parsed else {
                    return mldsa::private(&value.file, value.passphrase.as_deref(), comment).unwrap_or_else(|| Err(invalid()));
                };
                encrypted = key.is_encrypted();
                if encrypted {
                    let Some(passphrase) = value.passphrase.as_deref().filter(|p| !p.is_empty()) else {
                        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "passphrase_required: This key is protected by a passphrase"));
                    };
                    // ssh-key here reads only the public half: the app's engine, which decrypts it for every login,
                    // checks the passphrase, so a mistyped one is refused at import, not at the next login (0.1.11's
                    // import verified it). Without an engine (the helper's own tests) it stays unverified.
                    if let Some(engine) = super::engine::Engine::registered() {
                        engine.parse_key(&value.file, Some(passphrase))
                            .map_err(|_| std::io::Error::new(std::io::ErrorKind::PermissionDenied, "passphrase_incorrect: The passphrase is incorrect"))?;
                        verified = true;
                    }
                } else {
                    validate(&key).map_err(|_| invalid())?;
                    seed = key.key_data().ed25519().map(|k| k.private.to_bytes().to_vec());
                }
                let mut public = key.public_key().clone();
                // The existing inspector only exposes the comment for unencrypted Ed25519.
                if encrypted || seed.is_none() { public.set_comment(""); }
                public
            }
            Material::CryptoKitP256(value) => PublicKey::from_openssh(&value.public_key).map_err(|_| invalid())?,
            Material::Unknown(..) => return Err(invalid()),
        },
        Source::Unknown(..) => return Err(invalid()),
    };
    if let Some(comment) = &params.comment { public.set_comment(comment.clone()); }
    let type_label = match public.algorithm() {
        Algorithm::Ed25519 => "ED25519".to_owned(),
        Algorithm::Ecdsa { curve } => format!("ECDSA P-{}", match curve {
            ssh_key::EcdsaCurve::NistP256 => 256,
            ssh_key::EcdsaCurve::NistP384 => 384,
            ssh_key::EcdsaCurve::NistP521 => 521,
        }),
        Algorithm::Rsa { .. } => {
            let bytes = public.key_data().rsa().ok_or_else(invalid)?.n().as_positive_bytes().ok_or_else(invalid)?;
            let top = bytes.first().ok_or_else(invalid)?;
            format!("RSA {}", (bytes.len() - 1) * 8 + (u8::BITS - top.leading_zeros()) as usize)
        }
        Algorithm::SkEd25519 => "ED25519-SK".into(),
        Algorithm::SkEcdsaSha2NistP256 => "ECDSA-SK".into(),
        other => other.as_str().to_owned(),
    };
    Ok(messages::api::SshKeyInfo {
        algorithm: public.algorithm().as_str().to_owned(), type_label,
        public_key: public.to_bytes().map_err(|_| invalid())?,
        public_line: public.to_openssh().map_err(|_| invalid())?,
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        comment: public.comment().as_str().map_err(|_| invalid())?.to_owned(), encrypted, passphrase_verified: !encrypted || verified, ed25519_seed: seed,
    })
}

/// The public blob for a key whose signer lives outside the helper.
pub(crate) fn signer_blob(line: &str) -> std::io::Result<Vec<u8>> {
    match PublicKey::from_openssh(line) {
        Ok(key) => key.to_bytes().map_err(std::io::Error::other),
        Err(error) => mldsa::line(line, None).map(|key| key.public_key).ok_or_else(|| std::io::Error::other(error)),
    }
}

/// One authenticated private-key owner: a key file the app's engine parsed, or (iOS) a CryptoKit key that signs here.
#[derive(Clone)]
pub(crate) enum Material {
    Software(Arc<Key>),
    #[cfg(target_os = "ios")]
    Hardware { key: Arc<super::platform::Key>, public: PublicKey },
}
impl Material {
    pub fn load(engine: Engine, material: &messages::api::SshKeyMaterial) -> Result<Self, Failure> {
        use messages::api::SshKeyMaterial as Input;
        let invalid = || Failure::new(Code::InvalidKey, "malformed_key: This key file is damaged");
        Ok(match material {
            Input::Openssh(value) => Self::Software(engine.parse_key(&value.file, value.passphrase.as_deref())?),
            Input::Ed25519(value) => {
                // The seed as the OpenSSH file the engine reads (upstream SSHKey keeps raw keys in the same form).
                let seed: &[u8; 32] = value.seed.as_slice().try_into().map_err(|_| invalid())?;
                let file = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(seed)).to_openssh(ssh_key::LineEnding::LF).map_err(|_| invalid())?;
                Self::Software(engine.parse_key(file.as_bytes(), None)?)
            }
            Input::CryptoKitP256(value) => {
                #[cfg(target_os = "ios")]
                {
                    let key = super::platform::Key::open(&value.reference)?;
                    let public = PublicKey::from(ssh_key::public::EcdsaPublicKey::from_sec1_bytes(&key.public()?).map_err(|_| invalid())?);
                    let expected = PublicKey::from_openssh(&value.public_key).map_err(|_| invalid())?;
                    if public.key_data() != expected.key_data() { return Err(invalid()); }
                    Self::Hardware { key: Arc::new(key), public }
                }
                #[cfg(not(target_os = "ios"))]
                { let _ = value; return Err(Failure::new(Code::Unsupported, "Hardware keys require iOS")); }
            }
            Input::Unknown(..) => return Err(invalid()),
        })
    }
    /// `direct`: the signed request without the query.
    pub async fn authenticate(self, session: &Session, user: &str, direct: bool) -> AuthOutcome {
        match self {
            Self::Software(key) => session.auth_key(user, &key, direct).await,
            #[cfg(target_os = "ios")]
            Self::Hardware { key, public } => {
                let sign: SignCallback = Box::new(move |data| {
                    let key = key.clone();
                    Box::pin(async move { key.sign(&data).ok() })
                });
                let Ok(blob) = public.to_bytes() else { return AuthOutcome::Error(Failure::new(Code::InvalidKey, "malformed_key: This key file is damaged")) };
                session.auth_signer(user, &blob, direct, sign).await
            }
        }
    }

    /// The public key's `SHA256:` fingerprint, which names it in KeyLogins (upstream key-logins.json `key`).
    pub fn fingerprint(&self) -> String {
        match self {
            Self::Software(key) => key.fingerprint.clone(),
            #[cfg(target_os = "ios")]
            Self::Hardware { public, .. } => public.fingerprint(HashAlg::Sha256).to_string(),
        }
    }
}

/// Verify possession against the parsed public identity, including private/header inconsistencies. The challenge is
/// that key's own public encoding, stays local, and is never a signature supplied by a peer.
fn validate(key: &PrivateKey) -> Result<(), ()> {
    let public = key.public_key();
    let data = public.to_bytes().map_err(|_| ())?;
    let signature: ssh_key::Signature = key.try_sign(&data).map_err(|_| ())?;
    Verifier::verify(public, &data, &signature).map_err(|_| ())
}

/// Retained by one helper provider, shared by its logical client's reconnects and dropped with that provider.
#[derive(Default)]
pub(crate) struct Cache {
    #[cfg(target_os = "ios")]
    keys: std::sync::Mutex<std::collections::BTreeMap<String, (messages::api::SshKeyMaterial, Material)>>,
}

impl Cache {
    pub fn load(&self, engine: Engine, client: Option<&str>, input: &messages::api::SshKeyMaterial) -> Result<Material, Failure> {
        #[cfg(target_os = "ios")]
        if matches!(input, messages::api::SshKeyMaterial::CryptoKitP256(_)) {
            let client = client.ok_or_else(|| Failure::new(Code::InvalidKey, "Hardware keys require a client owner"))?;
            let mut keys = self.keys.lock().unwrap();
            if let Some((stored, key)) = keys.get(client) && stored == input { return Ok(key.clone()); }
            let key = Material::load(engine, input)?;
            keys.insert(client.to_owned(), (input.clone(), key.clone()));
            return Ok(key);
        }
        let _ = client;
        Material::load(engine, input)
    }
}
