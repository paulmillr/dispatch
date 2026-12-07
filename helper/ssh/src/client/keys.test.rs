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
               "unsupported_key: Only OpenSSH key files can be imported: run \u{201c}ssh-keygen -p -f <file>\u{201d} on this one, which saves it in OpenSSH format, and import it again.");
    assert_eq!(refusal("\u{FEFF}PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: sam@ppk.example\n"),
               "unsupported_key: PuTTY key files (.ppk) can\u{2019}t be imported: in PuTTYgen, choose Conversions \u{203a} Export OpenSSH key and import that file.");
    assert!(refusal("ssh-ed25519 AAAA comment").starts_with("not_openssh: "));
}
