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
    let fingerprint = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(&seed)).public_key().fingerprint(HashAlg::Sha256).to_string();
    assert!(fingerprint.starts_with("SHA256:") && !fingerprint.ends_with('='), "{fingerprint}");
    assert_eq!(key.fingerprint(), fingerprint);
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
    use ssh_key::encoding::{Encode, base64::{Base64, Encoding}};
    for (algorithm, size) in [("ssh-mldsa-65", 1952), ("ssh-mldsa-87", 2592), ("ssh-mldsa87-p384", 2592)] {
        let mut key = vec![3u8; size];
        if algorithm == "ssh-mldsa87-p384" {
            // Uncompressed P-384 generator, the point of scalar 1.
            let point = Base64::decode_vec("BKqHyiK+iwU3jrHHHvMgrXRuHTtii6ebmFn3QeCCVCo4VQLyXb9VKWw6VF44cnYKtzYX3kqWJixvXZ6Yv5KS3Cn49B29KJoUfOnaMRO18LjACmCxzh1+gZ16Qx18kOoOXw==").unwrap();
            point.encode(&mut key).unwrap();
        }
        let mut blob = vec![];
        algorithm.encode(&mut blob).unwrap();
        key.encode(&mut blob).unwrap();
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
        assert!(mldsa::line(&format!("ssh-mldsa-44 {}", Base64::encode_string(&blob)), None).is_none());
        assert!(mldsa::public(&blob[..blob.len() - 1], None).is_none());
        blob.push(0);
        assert!(mldsa::public(&blob, None).is_none());
    }
}
