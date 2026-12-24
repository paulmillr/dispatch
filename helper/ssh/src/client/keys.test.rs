use super::*;

/// What a direct login's outcome tells KeyLogins (upstream DirectKeyAnswer; the remembering is the app's,
/// Mobile/Transport KeyLogins): the server's answer as it is, an end of the connection or no answer in time unanswered,
/// a declined signer withdrawn.
#[test]
fn a_direct_logins_outcome_is_what_key_logins_hears() {
    use super::super::engine::Login;
    assert_eq!([Login::of_direct(&AuthOutcome::Success), Login::of_direct(&AuthOutcome::Failure { remaining: 2, partial: false }),
        Login::of_direct(&AuthOutcome::Error(Failure::new(Code::Timeout, "the login"))), Login::of_direct(&AuthOutcome::Error(Failure::new(Code::Closed, "x"))),
        Login::of_direct(&AuthOutcome::Error(Failure::new(Code::Cancelled, "x")))],
        [Login::DirectLoggedIn, Login::DirectRefused, Login::DirectUnanswered, Login::DirectUnanswered, Login::DirectWithdrawn]);
}

/// KeyLogins hears a key by the name upstream's key-logins.json saves (upstream KeyLogins Site.key = SSHKey.fingerprint):
/// `SHA256:` and the unpadded base64 of the public blob's SHA-256, as `ssh-keygen -lf` prints it, the one ssh.key shows.
#[test]
fn key_logins_name_a_key_by_its_fingerprint() {
    use messages::api::{SshKeyMaterial as Material, SshKeyMaterialEd25519};
    let seed = [7u8; 32];
    let key = super::Material::load(crate::openssh_engine::engine(), &Material::Ed25519(SshKeyMaterialEd25519 { seed: seed.to_vec() })).unwrap();
    // The engine's answer (here ssh-keygen's, for the file made of the seed) is the fingerprint of the seed's key, as
    // the RustCrypto crates gave it for this seed until 2026-12-20, and the one ssh.key shows.
    assert_eq!(key.fingerprint(), "SHA256:z/fSv0Z0RZS+Lccbc6ZoOWwt/fbj1VFJGSBKQbo4icE");
    let params = messages::api::SshKeyParams { source: messages::api::SshKeySource::Material(messages::api::SshKeySourceMaterial {
        key: Material::Ed25519(SshKeyMaterialEd25519 { seed: seed.to_vec() }) }), comment: None };
    assert_eq!(inspect(&params).unwrap().fingerprint, key.fingerprint());
}

/// Another kind of private key file is refused with the words upstream's app said (upstream OpenSSHPrivateKey.unarmor),
/// shown as is by the phone; a file that is no private key at all says so.
#[test]
fn another_private_key_format_is_refused_with_how_to_convert_it() {
    use messages::api::{SshKeyMaterial as Material, SshKeyMaterialOpenssh, SshKeyParams, SshKeySource as Source, SshKeySourceMaterial};
    let refusal = |file: &str| {
        let params = SshKeyParams { source: Source::Material(SshKeySourceMaterial { key: Material::Openssh(SshKeyMaterialOpenssh { file: file.as_bytes().to_vec(), passphrase: None }) }), comment: None };
        inspect(&params).unwrap_err().to_string()
    };
    assert_eq!(refusal("-----BEGIN RSA PRIVATE KEY-----\r\n  AAAA\r\n-----END RSA PRIVATE KEY-----\r\n"),
               "unsupported_key: Import an OpenSSH private key or an unencrypted PKCS#8 ML-DSA-65 or ML-DSA-87 seed. For older SSH keys, run “ssh-keygen -p -f <file>” to save in OpenSSH format.");
    assert_eq!(refusal("\u{FEFF}PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: sam@ppk.example\n"),
               "unsupported_key: PuTTY key files (.ppk) can\u{2019}t be imported: in PuTTYgen, choose Conversions \u{203a} Export OpenSSH key and import that file.");
    assert!(refusal("ssh-ed25519 AAAA comment").starts_with("not_openssh: "));
}

#[test]
fn ml_dsa_public_keys_keep_the_wire_identity_through_inspection() {
    use messages::api::{SshKeyParams, SshKeySource as Source, SshKeySourcePublicBlob, SshKeySourcePublicLine};
    use super::super::wire::{base64, string, unbase64};
    for (algorithm, size) in [("ssh-mldsa-65", 1952), ("ssh-mldsa-87", 2592), ("ssh-mldsa87-p384", 2592)] {
        let mut key = vec![3u8; size];
        if algorithm == "ssh-mldsa87-p384" {
            // Uncompressed P-384 generator, the point of scalar 1.
            let point = unbase64(b"BKqHyiK+iwU3jrHHHvMgrXRuHTtii6ebmFn3QeCCVCo4VQLyXb9VKWw6VF44cnYKtzYX3kqWJixvXZ6Yv5KS3Cn49B29KJoUfOnaMRO18LjACmCxzh1+gZ16Qx18kOoOXw==").unwrap();
            string(&mut key, &point);
        }
        let mut blob = vec![];
        string(&mut blob, algorithm.as_bytes());
        string(&mut blob, &key);
        let info = inspect(&SshKeyParams {
            source: Source::PublicBlob(SshKeySourcePublicBlob { data: blob.clone() }), comment: Some("example".into()),
        }).unwrap();
        assert_eq!(info.algorithm, algorithm);
        assert_eq!(info.public_key, blob);
        assert!(info.public_line.ends_with(" example"));
        let reread = inspect(&SshKeyParams {
            source: Source::PublicLine(SshKeySourcePublicLine { line: info.public_line.clone() }), comment: None,
        }).unwrap();
        assert_eq!(reread, info);
        assert_eq!(signer_blob(&info.public_line).unwrap(), blob);
        // Consent replaces the comment. A second key must not disappear as part of that replacement.
        let two = format!("{}\n{}", info.public_line, info.public_line);
        assert!(inspect(&SshKeyParams {
            source: Source::PublicLine(SshKeySourcePublicLine { line: two }), comment: Some(String::new()),
        }).is_err());
        assert!(mldsa::line(&format!("ssh-mldsa-44 {}", base64(&blob, true)), None).is_none());
        assert!(mldsa::public(&blob[..blob.len() - 1], None).is_none());
        blob.push(0);
        assert!(mldsa::public(&blob, None).is_none());
    }
}

#[test]
fn vendor_algorithm_names_refuse_whitespace_controls_and_commas() {
    use messages::api::{SshKeyParams, SshKeySource as Source, SshKeySourcePublicBlob};
    use super::super::wire::string;
    let blob = |name: &[u8]| {
        let mut out = Vec::new();
        string(&mut out, name);
        string(&mut out, &[1, 2, 3]);
        out
    };
    for bad in [
        &b"command=\"id\" ssh-ed25519@example.com"[..],
        b"a\nssh-ed25519@example.com",
        b"a\rb@example.com",
        b"a\tb@example.com",
        b"a\0b@example.com",
        b"a\x1bb@example.com",
        b"a\x7fb@example.com",
        b"a,b@example.com",
    ] {
        assert!(inspect(&SshKeyParams { source: Source::PublicBlob(SshKeySourcePublicBlob { data: blob(bad) }), comment: None }).is_err(), "{bad:?}");
    }
    let ok = inspect(&SshKeyParams { source: Source::PublicBlob(SshKeySourcePublicBlob { data: blob(b"custom-key@example.com") }), comment: None }).unwrap();
    assert_eq!(ok.algorithm, "custom-key@example.com");
}

#[test]
fn encrypted_key_options_require_non_empty_salt_and_positive_rounds() {
    use super::super::wire::{base64, string};
    let make = |salt: &[u8], rounds: u32| {
        let public = PublicKey::ed25519(&[9; 32]);
        let mut options = Vec::new();
        string(&mut options, salt);
        options.extend_from_slice(&rounds.to_be_bytes());
        let mut bytes = b"openssh-key-v1\0".to_vec();
        string(&mut bytes, b"aes256-ctr");
        string(&mut bytes, b"bcrypt");
        string(&mut bytes, &options);
        bytes.extend_from_slice(&1u32.to_be_bytes());
        string(&mut bytes, &public.blob);
        string(&mut bytes, &[0u8; 32]);
        format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n", base64(&bytes, true))
    };
    assert!(private::read(&make(b"", 16)).is_none());
    assert!(private::read(&make(&[1; 16], 0)).is_none());
    assert!(private::read(&make(&[1; 16], 16)).is_some_and(|file| file.encrypted));
}

#[test]
fn engine_key_verification_checks_identity_and_preserves_non_passphrase_errors() {
    use super::super::engine::{Bytes, Table, dispatch_ssh_key_parsed};
    use messages::api::{SshKeyMaterial as Material, SshKeyMaterialOpenssh, SshKeyParams, SshKeySource as Source, SshKeySourceMaterial};
    use std::cell::RefCell;
    use std::ffi::{CString, c_void};
    use std::sync::OnceLock;

    type Answer = Result<(String, String), (Code, String)>;
    thread_local! { static NEXT: RefCell<Option<Answer>> = const { RefCell::new(None) }; }

    unsafe extern "C" fn parse_key(_: *mut c_void, _: *const u8, _: usize, _: Bytes<'_>, token: *mut c_void) -> *mut c_void {
        match NEXT.with(|cell| cell.borrow_mut().take()).expect("mock parse_key answer") {
            Ok((algorithm, fingerprint)) => {
                let (algorithm, fingerprint) = (CString::new(algorithm).unwrap(), CString::new(fingerprint).unwrap());
                unsafe { dispatch_ssh_key_parsed(token, 0, std::ptr::null(), algorithm.as_ptr(), c"".as_ptr(), fingerprint.as_ptr()) };
                Box::into_raw(Box::new(())).cast()
            }
            Err((code, message)) => {
                let message = CString::new(message).unwrap();
                unsafe { dispatch_ssh_key_parsed(token, code as i32, message.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()) };
                std::ptr::null_mut()
            }
        }
    }
    unsafe extern "C" fn release_key(_: *mut c_void, handle: *mut c_void) {
        if !handle.is_null() { drop(unsafe { Box::from_raw(handle.cast::<()>()) }); }
    }

    static TABLE: OnceLock<&'static Table> = OnceLock::new();
    let engine = Engine(TABLE.get_or_init(|| Box::leak(Box::new(Table {
        parse_key, release_key, ..*crate::openssh_engine::engine().0
    }))));

    let encrypted = include_str!("vectors/ed25519-encrypted");
    let expected = private::read(encrypted).unwrap().public;
    let call = |file: &str, passphrase: Option<&str>, answer: Answer| {
        NEXT.with(|cell| *cell.borrow_mut() = Some(answer));
        inspect_with(&SshKeyParams {
            source: Source::Material(SshKeySourceMaterial {
                key: Material::Openssh(SshKeyMaterialOpenssh { file: file.as_bytes().to_vec(), passphrase: passphrase.map(str::to_owned) }),
            }),
            comment: None,
        }, Some(engine))
    };

    let ok = call(encrypted, Some("correct horse"), Ok((expected.algorithm.clone(), expected.fingerprint()))).unwrap();
    assert!(ok.encrypted && ok.passphrase_verified);

    let wrong = call(encrypted, Some("wrong"), Err((Code::WrongPassphrase, "wrong passphrase".into()))).unwrap_err();
    assert_eq!(wrong.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(wrong.to_string().starts_with("passphrase_incorrect: "));

    let refused = call(encrypted, Some("correct horse"), Err((Code::InvalidKey, "bcrypt rounds exceed limit".into()))).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(refused.to_string(), "unsupported_key: bcrypt rounds exceed limit");

    let bad_fp = call(encrypted, Some("correct horse"), Ok((expected.algorithm.clone(), "SHA256:other".into()))).unwrap_err();
    assert!(bad_fp.to_string().starts_with("malformed_key: "));

    let bad_alg = call(encrypted, Some("correct horse"), Ok(("ssh-rsa".into(), expected.fingerprint()))).unwrap_err();
    assert!(bad_alg.to_string().starts_with("malformed_key: "));

    let ecdsa = include_str!("vectors/ecdsa256");
    let ecdsa_pub = private::read(ecdsa).unwrap().public;
    let bad_unenc_alg = call(ecdsa, None, Ok(("ssh-rsa".into(), ecdsa_pub.fingerprint()))).unwrap_err();
    assert!(bad_unenc_alg.to_string().starts_with("malformed_key: "));
}

/// A run's logins share one key object; it goes with the run, and an opening that reaches the helper after its run ended
/// (or of a client the app never held) keeps none.
#[test]
fn a_clients_key_is_kept_only_while_the_app_holds_the_client() {
    let held: Held<Arc<u8>> = Held::new();
    let get = |client: Option<&str>, wanted: u8| held.get(client, |value| **value == wanted, || Ok::<_, ()>(Arc::new(wanted))).unwrap();
    held.hold("a");
    held.hold("b");
    let (a, b) = (get(Some("a"), 1), get(Some("b"), 2));
    assert!(Arc::ptr_eq(&a, &get(Some("a"), 1)), "a reconnect uses the same key");
    held.hold("a");
    assert!(Arc::ptr_eq(&a, &get(Some("a"), 1)), "holding again keeps it");
    let other = get(Some("a"), 3);
    assert_eq!((Arc::strong_count(&a), Arc::strong_count(&other)), (1, 2), "another key replaces it");

    held.end("a");
    assert_eq!((Arc::strong_count(&other), Arc::strong_count(&b)), (1, 2), "only the ended client's key goes");
    for client in [Some("a"), Some("never"), None] { assert_eq!(Arc::strong_count(&get(client, 1)), 1, "{client:?}"); }
    assert_eq!(held.0.lock().unwrap().keys().collect::<Vec<_>>(), ["b"]);

    held.forget();
    assert_eq!(Arc::strong_count(&b), 1, "a removed key goes from every client");
    assert_eq!(Arc::strong_count(&get(Some("b"), 2)), 2, "a held client keeps the key it opens next");
    assert!(held.get(Some("b"), |_| false, || Err::<Arc<u8>, _>(())).is_err());
    held.end("b");
    assert!(held.0.lock().unwrap().is_empty());
}
