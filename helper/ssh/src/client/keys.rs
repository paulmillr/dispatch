use super::engine::{AuthOutcome, Engine, Key, Session};
#[cfg(target_os = "ios")]
use super::engine::SignCallback;
use super::error::{Code, Failure};
use super::public::PublicKey;
use super::{ed25519, mldsa, private};
use std::{collections::BTreeMap, ffi::{CStr, c_char}, sync::{Arc, Mutex}};

#[cfg(test)]
#[path = "keys.test.rs"]
mod tests;
#[cfg(test)]
#[path = "vectors.test.rs"]
mod vectors;

/// Pure helper-side inspection. Replay recomputes this from the caller's actual material; its secret fields are
/// projected only when recording/comparing, never restored from a journal.
pub fn inspect(params: &messages::api::SshKeyParams) -> std::io::Result<messages::api::SshKeyInfo> {
    inspect_with(params, super::engine::Engine::registered())
}

fn inspect_with(params: &messages::api::SshKeyParams, engine: Option<Engine>) -> std::io::Result<messages::api::SshKeyInfo> {
    use messages::api::{SshKeyMaterial as Material, SshKeySource as Source};
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "malformed_key: This key file is damaged");
    let comment = params.comment.as_deref();
    let mut encrypted = false;
    let mut verified = false;
    let mut seed = None;
    // The comment the source itself carries, shown unless the caller gives one. None: one that is not text.
    let mut found = Some(String::new());
    let public = match &params.source {
        Source::PublicBlob(value) => match PublicKey::decode(&value.data) {
            Some(key) if !key.mldsa() => key,
            _ => return mldsa::public(&value.data, comment).ok_or_else(invalid),
        },
        Source::PublicLine(value) => match PublicKey::line(&value.line) {
            Some((key, comment)) if !key.mldsa() => { found = Some(comment.to_owned()); key }
            _ => return mldsa::line(&value.line, comment).ok_or_else(invalid),
        },
        Source::P256Point(value) => PublicKey::ecdsa(&value.point).ok_or_else(invalid)?,
        Source::Material(value) => match &value.key {
            Material::Ed25519(value) => {
                let bytes: &[u8; 32] = value.seed.as_slice().try_into().map_err(|_| invalid())?;
                seed = Some(value.seed.clone());
                PublicKey::ed25519(&ed25519::public(bytes).ok_or_else(invalid)?)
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
                // A file this reader does not take may still be the engine's (a composite ML-DSA key).
                let Some(file) = private::read(text) else {
                    return mldsa::private(&value.file, value.passphrase.as_deref(), comment).unwrap_or_else(|| Err(invalid()));
                };
                if file.public.mldsa() { return mldsa::private(&value.file, value.passphrase.as_deref(), comment).unwrap_or_else(|| Err(invalid())); }
                encrypted = file.encrypted;
                if encrypted {
                    let Some(passphrase) = value.passphrase.as_deref().filter(|p| !p.is_empty()) else {
                        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "passphrase_required: This key is protected by a passphrase"));
                    };
                    // Only the public half is read here: the app's engine, which decrypts the file for every login,
                    // checks the passphrase, so a mistyped one is refused at import, not at the next login (0.1.11's
                    // import verified it). Without an engine (the helper's own tests) it stays unverified.
                    if let Some(engine) = engine {
                        let key = engine.parse_key(&value.file, Some(passphrase)).map_err(|failure| {
                            if failure.code == Code::WrongPassphrase {
                                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "passphrase_incorrect: The passphrase is incorrect")
                            } else {
                                std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("unsupported_key: {}", failure.message))
                            }
                        })?;
                        if key.fingerprint != file.public.fingerprint() || key.algorithm != file.public.algorithm { return Err(invalid()); }
                        verified = true;
                    }
                } else {
                    // The reader compared the two halves' public parts, and an Ed25519 seed with its key: all there is
                    // to check of that key, which the app then keeps as its seed. An ECDSA or RSA file is kept as it
                    // is and read by the engine at every login: whether its private number is its public key's, and
                    // whether the engine takes the file, its type and size at all, is the engine's to say, in its own
                    // words, at import and not at the first login. Without an engine (the helper's own tests) that
                    // stays unchecked.
                    seed = file.seed;
                    if seed.is_none() && let Some(engine) = engine {
                        let key = engine.parse_key(&value.file, None)
                            .map_err(|failure| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("unsupported_key: {}", failure.message)))?;
                        if key.fingerprint != file.public.fingerprint() || key.algorithm != file.public.algorithm { return Err(invalid()); }
                    }
                }
                // The existing inspector only exposes the comment for unencrypted Ed25519.
                if !encrypted && seed.is_some() { found = file.comment; }
                file.public
            }
            Material::CryptoKitP256(value) => {
                let (key, comment) = PublicKey::line(&value.public_key).ok_or_else(invalid)?;
                found = Some(comment.to_owned());
                key
            }
            Material::Unknown(..) => return Err(invalid()),
        },
        Source::Unknown(..) => return Err(invalid()),
    };
    let Some(comment) = params.comment.clone().or(found) else {
        if let Some(mut seed) = seed { crate::transport::zero(&mut seed); }
        return Err(invalid());
    };
    Ok(messages::api::SshKeyInfo {
        algorithm: public.algorithm.clone(), type_label: public.label.clone(), public_line: public.openssh(&comment), fingerprint: public.fingerprint(),
        public_key: public.blob, comment, encrypted, passphrase_verified: !encrypted || verified, ed25519_seed: seed,
    })
}

/// The public blob for a key whose signer lives outside the helper.
pub(crate) fn signer_blob(line: &str) -> std::io::Result<Vec<u8>> {
    PublicKey::line(line).map(|(key, _)| key.blob).or_else(|| mldsa::line(line, None).map(|key| key.public_key))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "malformed_key: This public key does not read"))
}

/// One authenticated private-key owner: a key file the app's engine parsed, or (iOS) a CryptoKit key that signs here.
#[derive(Clone)]
pub(crate) enum Material {
    Software(Arc<Key>),
    #[cfg(target_os = "ios")]
    Hardware { key: Arc<super::platform::Key>, public: Arc<PublicKey> },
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
                let mut file = private::ed25519(seed, &ed25519::public(seed).ok_or_else(invalid)?);
                let key = engine.parse_key(file.as_bytes(), None);
                crate::transport::zero_string(&mut file);
                Self::Software(key?)
            }
            Input::CryptoKitP256(value) => {
                #[cfg(target_os = "ios")]
                {
                    let key = super::platform::Key::open(&value.reference)?;
                    let public = PublicKey::ecdsa(&key.public()?).ok_or_else(invalid)?;
                    let (expected, _) = PublicKey::line(&value.public_key).ok_or_else(invalid)?;
                    if public.blob != expected.blob { return Err(invalid()); }
                    Self::Hardware { key: Arc::new(key), public: Arc::new(public) }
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
                session.auth_signer(user, &public.blob, direct, sign).await
            }
        }
    }

    /// The public key's `SHA256:` fingerprint, which names it in KeyLogins (upstream key-logins.json `key`).
    pub fn fingerprint(&self) -> String {
        match self {
            Self::Software(key) => key.fingerprint.clone(),
            #[cfg(target_os = "ios")]
            Self::Hardware { public, .. } => public.fingerprint(),
        }
    }
}

/// What is kept for each client the app holds (its hosts' runs, `SshOpenParams.client`), from the app's word that the run
/// began to its word that it ended. An opening of a client that is not held keeps nothing: one the app cancelled can
/// still be on its way here when its run's end is heard, which does not come over the link.
struct Held<T>(Mutex<BTreeMap<String, Option<T>>>);
impl<T: Clone> Held<T> {
    const fn new() -> Self { Self(Mutex::new(BTreeMap::new())) }
    fn hold(&self, client: &str) { self.0.lock().unwrap().entry(client.to_owned()).or_insert(None); }
    // What goes is dropped after the lock: it frees the app's key.
    fn end(&self, client: &str) { let kept = self.0.lock().unwrap().remove(client); drop(kept); }
    /// Every client's value goes; the clients stay held.
    fn forget(&self) {
        let kept: Vec<_> = self.0.lock().unwrap().values_mut().filter_map(Option::take).collect();
        drop(kept);
    }
    /// The client's value while `current` takes it, else one `load` makes, kept if the client is held.
    #[cfg(any(target_os = "ios", test))]
    fn get<E>(&self, client: Option<&str>, current: impl Fn(&T) -> bool, load: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let Some(client) = client else { return load() };
        if let Some(Some(value)) = self.0.lock().unwrap().get(client) && current(value) { return Ok(value.clone()); }
        let value = load()?;
        let old = self.0.lock().unwrap().get_mut(client).and_then(|slot| slot.replace(value.clone()));
        drop(old);
        Ok(value)
    }
}

/// The hardware keys opened for the held clients: one key object serves a run's logins and reconnects.
static HARDWARE: Held<(messages::api::SshKeyMaterial, Material)> = Held::new();

/// The key a login of `client` uses.
pub(crate) fn load(engine: Engine, client: Option<&str>, input: &messages::api::SshKeyMaterial) -> Result<Material, Failure> {
    #[cfg(target_os = "ios")]
    if matches!(input, messages::api::SshKeyMaterial::CryptoKitP256(_)) {
        return HARDWARE.get(client, |(stored, _)| stored == input, || Ok((input.clone(), Material::load(engine, input)?))).map(|(_, key)| key);
    }
    let _ = client;
    Material::load(engine, input)
}

/// The app's word on a client's hardware keys: `held` when its run begins, not when it ended (its key is freed, once no
/// login uses it). A null client: every kept key goes (one was removed from the phone); held clients open theirs again.
///
/// # Safety
/// `client` is null or NUL-terminated text valid during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_ssh_client(client: *const c_char, held: bool) {
    if client.is_null() { return HARDWARE.forget(); }
    // SAFETY: the caller's contract above.
    let client = unsafe { CStr::from_ptr(client) }.to_string_lossy();
    if held { HARDWARE.hold(&client) } else { HARDWARE.end(&client) }
}
