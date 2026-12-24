//! Key inspection's answers over real key files (vectors/, written by ssh-keygen for these tests: fictional keys that
//! authorize nothing), hand-made public blobs and damaged inputs, as vectors/expected.txt records them. The file was
//! first written from the answers of the RustCrypto `ssh-key` crate (0.7.0-rc.11) that inspection used until
//! 2026-12-20, then compared line by line with this code's; the differences kept are listed in its header.
//! No engine is registered here, so a passphrase stays unverified and only an Ed25519 key's halves are compared.
//! A changed answer: read the temporary folder's `dispatch-key-vectors.txt` (written on a mismatch; `.each.txt` has
//! every case on a line of its own) against expected.txt.
use super::{inspect, signer_blob};
use messages::api::{SshKeyMaterial as Material, SshKeyMaterialEd25519, SshKeyMaterialOpenssh, SshKeyParams, SshKeySource as Source,
    SshKeySourceMaterial, SshKeySourceP256Point, SshKeySourcePublicBlob, SshKeySourcePublicLine};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const PASSPHRASE: &str = "correct horse";

fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().fold(0u32, |word, byte| word << 8 | *byte as u32) << (8 * (3 - chunk.len()));
        for index in 0..4 {
            out.push(if index <= chunk.len() { ALPHABET[(word >> (18 - 6 * index) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn decode(text: &str) -> Vec<u8> {
    let (mut out, mut word, mut bits) = (Vec::new(), 0u32, 0);
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        word = word << 6 | ALPHABET.iter().position(|letter| *letter == byte).unwrap() as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((word >> bits) as u8); }
    }
    out
}

/// SSH strings, one after another.
fn strings(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().flat_map(|part| [&(part.len() as u32).to_be_bytes()[..], part].concat()).collect()
}

enum Input { Key(SshKeyParams), Signer(String) }

/// A case's family and, in a numbered family, its place: neighbours with one answer are written as a range.
struct Case { family: String, index: Option<usize>, input: Input }

#[derive(Default)]
struct Cases(Vec<Case>);
impl Cases {
    fn key(&mut self, family: impl Into<String>, index: Option<usize>, source: Source, comment: Option<&str>) {
        self.0.push(Case { family: family.into(), index, input: Input::Key(SshKeyParams { source, comment: comment.map(str::to_owned) }) });
    }
    fn file(&mut self, family: impl Into<String>, index: Option<usize>, file: &[u8], passphrase: Option<&str>, comment: Option<&str>) {
        let key = Material::Openssh(SshKeyMaterialOpenssh { file: file.to_vec(), passphrase: passphrase.map(str::to_owned) });
        self.key(family, index, Source::Material(SshKeySourceMaterial { key }), comment);
    }
    fn line(&mut self, family: impl Into<String>, index: Option<usize>, line: &str, comment: Option<&str>) {
        self.key(family, index, Source::PublicLine(SshKeySourcePublicLine { line: line.to_owned() }), comment);
    }
    fn blob(&mut self, family: impl Into<String>, index: Option<usize>, data: &[u8], comment: Option<&str>) {
        self.key(family, index, Source::PublicBlob(SshKeySourcePublicBlob { data: data.to_vec() }), comment);
    }
    fn point(&mut self, family: impl Into<String>, point: &[u8], comment: Option<&str>) {
        self.key(family, None, Source::P256Point(SshKeySourceP256Point { point: point.to_vec() }), comment);
    }
    fn seed(&mut self, family: impl Into<String>, seed: &[u8], comment: Option<&str>) {
        let key = Material::Ed25519(SshKeyMaterialEd25519 { seed: seed.to_vec() });
        self.key(family, None, Source::Material(SshKeySourceMaterial { key }), comment);
    }
}

/// Where the armored body's letters are in a key file (the lines between BEGIN and END).
fn body(file: &str) -> Vec<usize> {
    let start = file.find('\n').unwrap() + 1;
    let end = file.rfind("-----END").unwrap();
    (start..end).filter(|index| file.as_bytes()[*index] != b'\n').collect()
}

/// The file with one letter of its body moved `by` places along the base64 alphabet.
fn moved(file: &str, at: usize, by: usize) -> Vec<u8> {
    let mut bytes = file.as_bytes().to_vec();
    bytes[at] = ALPHABET[(ALPHABET.iter().position(|letter| *letter == bytes[at]).unwrap_or(0) + by) % 64];
    bytes
}

fn private_files(cases: &mut Cases) {
    let files: [(&str, &str, bool); 12] = [
        ("test-key", include_str!("../../../../test/keys/dispatch-test-key"), false),
        ("ed25519", include_str!("vectors/ed25519"), false),
        ("ed25519-nocomment", include_str!("vectors/ed25519-nocomment"), false),
        ("ed25519-utf8", include_str!("vectors/ed25519-utf8"), false),
        ("ed25519-encrypted", include_str!("vectors/ed25519-encrypted"), true),
        ("ed25519-chacha", include_str!("vectors/ed25519-chacha"), true),
        ("ecdsa256", include_str!("vectors/ecdsa256"), false),
        ("ecdsa384", include_str!("vectors/ecdsa384"), false),
        ("ecdsa521", include_str!("vectors/ecdsa521"), false),
        ("ecdsa256-encrypted", include_str!("vectors/ecdsa256-encrypted"), true),
        ("rsa2048", include_str!("vectors/rsa2048"), false),
        ("rsa3072-gcm", include_str!("vectors/rsa3072-gcm"), true),
    ];
    for (name, file, encrypted) in files {
        let passphrase = encrypted.then_some(PASSPHRASE);
        cases.file(format!("file/{name}"), None, file.as_bytes(), None, None);
        cases.file(format!("file/{name}/passphrase-empty"), None, file.as_bytes(), Some(""), None);
        cases.file(format!("file/{name}/passphrase-right"), None, file.as_bytes(), Some(PASSPHRASE), None);
        cases.file(format!("file/{name}/passphrase-wrong"), None, file.as_bytes(), Some("battery staple"), None);
        cases.file(format!("file/{name}/label"), None, file.as_bytes(), passphrase, Some("label"));
        cases.file(format!("file/{name}/label-empty"), None, file.as_bytes(), passphrase, Some(""));
        let letters = body(file);
        // Every letter of the small files, every third of the RSA ones.
        for (index, at) in letters.iter().enumerate().step_by(if letters.len() > 700 { 3 } else { 1 }) {
            cases.file(format!("file/{name}/letter+1"), Some(index), &moved(file, *at, 1), passphrase, None);
        }
        if matches!(name, "ed25519" | "ecdsa256" | "ed25519-encrypted") {
            for (index, at) in letters.iter().enumerate() {
                cases.file(format!("file/{name}/letter+32"), Some(index), &moved(file, *at, 32), passphrase, None);
            }
        }
        // The body cut short, its END line kept.
        let step = if name.starts_with("ed25519") { 1 } else { 8 };
        for index in (0..letters.len()).step_by(step) {
            let cut = [&file[..letters[index]], "\n", &file[file.rfind("-----END").unwrap()..]].concat();
            cases.file(format!("file/{name}/cut"), Some(index), cut.as_bytes(), passphrase, None);
        }
        if !matches!(name, "ed25519" | "ecdsa256" | "rsa2048" | "ed25519-encrypted") { continue; }
        let lines: Vec<&str> = file.lines().collect();
        let (first, last, letters) = (lines[0], lines[lines.len() - 1], lines[1..lines.len() - 1].concat());
        let wrapped = |width: usize| letters.as_bytes().chunks(width).map(|line| std::str::from_utf8(line).unwrap()).collect::<Vec<_>>().join("\n");
        let variants = [
            ("crlf", file.replace('\n', "\r\n")),
            ("bom", format!("\u{feff}{file}")),
            ("indented", lines.iter().map(|line| format!("  {line} \n")).collect()),
            ("tabs", lines.iter().map(|line| format!("\t{line}\n")).collect()),
            ("text-before", format!("A key for the phone.\n\n{file}")),
            ("text-after", format!("{file}That was the key.\n")),
            ("no-final-newline", file.trim_end().to_owned()),
            ("no-end-line", lines[..lines.len() - 1].join("\n")),
            ("no-begin-line", lines[1..].join("\n")),
            ("wrapped-64", format!("{first}\n{}\n{last}\n", wrapped(64))),
            ("wrapped-76", format!("{first}\n{}\n{last}\n", wrapped(76))),
            ("one-line", format!("{first}\n{letters}\n{last}\n")),
            ("blank-lines", lines.join("\n\n")),
            ("blank-line-after-begin", format!("{first}\n\n{}\n", lines[1..].join("\n"))),
            ("twice", format!("{file}{file}")),
            ("lowercase-armor", file.replace("OPENSSH PRIVATE KEY", "openssh private key")),
            ("other-end-line", file.replace("-----END OPENSSH PRIVATE KEY-----", "-----END PRIVATE KEY-----")),
            ("empty-body", format!("{first}\n{last}\n")),
            ("nul-inside", file.replacen('\n', "\n\0", 1)),
            ("blank-lines-at-end", format!("{file}\n\n")),
            ("spaces-at-end", format!("{file}   \n")),
            ("ragged", format!("{first}\n{}\n{}\n{}\n{last}\n", &letters[..50], &letters[50..120], &letters[120..])),
            ("short-first-line", format!("{first}\n{}\n{}\n{last}\n", &letters[..12], &letters[12..])),
            ("space-in-body", format!("{first}\n{} {}\n{last}\n", &letters[..12], &letters[12..])),
            ("begin-twice", format!("{first}\n{file}")),
            ("end-twice", format!("{file}{last}\n")),
            ("padding-dropped", format!("{first}\n{}\n{last}\n", letters.trim_end_matches('='))),
            ("padding-added", format!("{first}\n{letters}=\n{last}\n")),
        ];
        for (variant, text) in variants { cases.file(format!("file/{name}/{variant}"), None, text.as_bytes(), passphrase, None); }
    }
    let others: [(&str, &[u8]); 9] = [
        ("empty", b""),
        ("not-utf8", b"\xff\xfe-----BEGIN OPENSSH PRIVATE KEY-----\n"),
        ("pkcs8", b"-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC\n-----END PRIVATE KEY-----\n"),
        ("encrypted-pkcs8", b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"),
        ("ec-pem", b"-----BEGIN EC PRIVATE KEY-----\nAAAA\n-----END EC PRIVATE KEY-----\n"),
        ("rsa-pem", b"-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n"),
        ("putty", b"PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: sam@ppk.example\n"),
        ("public-line", b"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBTl9Ks7bhuZ5w3i2h3+POIvWFcs3oZDJ2FRWkAngVrZ sam@phone.example\n"),
        ("words", b"This is not a key.\n"),
    ];
    for (name, file) in others {
        cases.file(format!("file/other/{name}"), None, file, None, None);
        cases.file(format!("file/other/{name}/passphrase"), None, file, Some(PASSPHRASE), None);
    }
}

fn public_keys(cases: &mut Cases) {
    let lines: [(&str, &str); 8] = [
        // The ed25519 key signed by a certificate authority made for this (ssh-keygen -s): a certificate is not a key.
        ("ed25519-cert", include_str!("vectors/ed25519-cert.pub")),
        ("ed25519", include_str!("vectors/ed25519.pub")),
        ("ed25519-nocomment", include_str!("vectors/ed25519-nocomment.pub")),
        ("ed25519-utf8", include_str!("vectors/ed25519-utf8.pub")),
        ("ecdsa256", include_str!("vectors/ecdsa256.pub")),
        ("ecdsa384", include_str!("vectors/ecdsa384.pub")),
        ("ecdsa521", include_str!("vectors/ecdsa521.pub")),
        ("rsa2048", include_str!("vectors/rsa2048.pub")),
    ];
    for (name, file) in lines {
        let line = file.trim_end();
        let mut fields = line.splitn(3, ' ');
        let (algorithm, letters, comment) = (fields.next().unwrap(), fields.next().unwrap(), fields.next().unwrap_or_default());
        let blob = decode(letters);
        let other = if algorithm == "ssh-rsa" { "ssh-ed25519" } else { "ssh-rsa" };
        let variants = [
            ("as-written", file.to_owned()),
            ("trimmed", line.to_owned()),
            ("crlf", format!("{line}\r\n")),
            ("leading-spaces", format!("  {line}")),
            ("tabs", format!("{algorithm}\t{letters}\t{comment}")),
            ("two-spaces", format!("{algorithm}  {letters}  {comment}")),
            ("no-comment", format!("{algorithm} {letters}")),
            ("no-comment-space", format!("{algorithm} {letters} ")),
            ("long-comment", format!("{algorithm} {letters}  the phone's  key, 2026 ")),
            ("options", format!("no-pty,command=\"date\" {line}")),
            ("two-keys", format!("{line}\n{line}\n")),
            ("only-algorithm", algorithm.to_owned()),
            ("only-letters", letters.to_owned()),
            ("other-algorithm", format!("{other} {letters} {comment}")),
            ("no-padding", format!("{algorithm} {} {comment}", letters.trim_end_matches('='))),
            ("more-padding", format!("{algorithm} {letters}== {comment}")),
            ("url-alphabet", format!("{algorithm} {} {comment}", letters.replace('+', "-").replace('/', "_"))),
            ("control-in-comment", format!("{algorithm} {letters} sam\u{7}phone")),
            ("upper-algorithm", format!("{} {letters} {comment}", algorithm.to_uppercase())),
        ];
        for (variant, text) in &variants {
            cases.line(format!("line/{name}/{variant}"), None, text, None);
            cases.0.push(Case { family: format!("signer/{name}/{variant}"), index: None, input: Input::Signer(text.clone()) });
        }
        for (variant, comment) in [("label", "label"), ("label-empty", ""), ("label-words", "the phone's key"), ("label-newline", "two\nlines"),
                                   ("label-spaces", "  padded  "), ("label-utf8", "téléphone"), ("label-control", "bell\u{7}")] {
            cases.line(format!("line/{name}/{variant}"), None, line, Some(comment));
            cases.blob(format!("blob/{name}/{variant}"), None, &blob, Some(comment));
        }
        cases.blob(format!("blob/{name}"), None, &blob, None);
        cases.blob(format!("blob/{name}/one-more-byte"), None, &[&blob[..], &[0]].concat(), None);
        let start = line.find(' ').unwrap() + 1;
        // Every place in the small keys, every second or third in the long ones.
        let step = match blob.len() { 0..=110 => 1, 111..=200 => 2, _ => 3 };
        for index in (0..letters.len()).step_by(step) {
            cases.line(format!("line/{name}/letter+1"), Some(index), &String::from_utf8(moved(line, start + index, 1)).unwrap(), None);
        }
        for index in (0..blob.len()).step_by(step) {
            let mut changed = blob.clone();
            changed[index] ^= 1;
            cases.blob(format!("blob/{name}/bit"), Some(index), &changed, None);
        }
        for index in 0..blob.len() { cases.blob(format!("blob/{name}/cut"), Some(index), &blob[..index], None); }
    }
}

fn made_blobs(cases: &mut Cases) {
    let p256 = decode(include_str!("vectors/ecdsa256.pub").split(' ').nth(1).unwrap());
    let p384 = decode(include_str!("vectors/ecdsa384.pub").split(' ').nth(1).unwrap());
    let p521 = decode(include_str!("vectors/ecdsa521.pub").split(' ').nth(1).unwrap());
    let rsa = decode(include_str!("vectors/rsa2048.pub").split(' ').nth(1).unwrap());
    let (point256, point384, point521) = (&p256[p256.len() - 65..], &p384[p384.len() - 97..], &p521[p521.len() - 133..]);
    // ssh-rsa: string name, mpint e (3 bytes), mpint n (a zero byte, then 256).
    let (e, n) = (&rsa[15..18], &rsa[22..]);
    assert_eq!((e, n.len(), n[0]), (&[1, 0, 1][..], 257, 0));
    let compressed = [&[2][..], &point256[1..33]].concat();
    let blobs: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("only-a-length", vec![0, 0, 0, 11]),
        ("name-longer-than-blob", [&[0, 0, 0, 40][..], b"ssh-ed25519"].concat()),
        ("name-not-utf8", strings(&[b"ssh-\xff\xfe", &[5; 32]])),
        ("name-with-nul", strings(&[b"ssh-ed25519\0", &[5; 32]])),
        ("name-empty", strings(&[b"", &[5; 32]])),
        ("unknown-name", strings(&[b"ssh-unknown", &[1, 2, 3]])),
        ("unknown-name-nothing-else", strings(&[b"ssh-unknown"])),
        ("opaque", strings(&[b"custom-key@example.com", &[1, 2, 3]])),
        ("opaque-nothing-else", strings(&[b"custom-key@example.com"])),
        ("opaque-two-strings", strings(&[b"custom-key@example.com", &[1, 2, 3], &[4, 5]])),
        ("opaque-loose-bytes", [&strings(&[b"custom-key@example.com"])[..], &[1, 2, 3]].concat()),
        ("certificate-name", strings(&[b"ssh-ed25519-cert-v01@openssh.com", &[0; 32]])),
        ("ed25519-31", strings(&[b"ssh-ed25519", &[5; 31]])),
        ("ed25519-33", strings(&[b"ssh-ed25519", &[5; 33]])),
        ("ed25519-empty", strings(&[b"ssh-ed25519", b""])),
        ("ed25519-no-key", strings(&[b"ssh-ed25519"])),
        ("ed25519-zeros", strings(&[b"ssh-ed25519", &[0; 32]])),
        ("sk-ed25519", strings(&[b"sk-ssh-ed25519@openssh.com", &[5; 32], b"ssh:"])),
        ("sk-ed25519-no-application", strings(&[b"sk-ssh-ed25519@openssh.com", &[5; 32]])),
        ("sk-ecdsa", strings(&[b"sk-ecdsa-sha2-nistp256@openssh.com", b"nistp256", point256, b"ssh:"])),
        ("sk-ecdsa-p384", strings(&[b"sk-ecdsa-sha2-nistp256@openssh.com", b"nistp384", point384, b"ssh:"])),
        ("sk-ecdsa-compressed", strings(&[b"sk-ecdsa-sha2-nistp256@openssh.com", b"nistp256", &compressed, b"ssh:"])),
        ("sk-ecdsa-identity", strings(&[b"sk-ecdsa-sha2-nistp256@openssh.com", b"nistp256", &[0], b"ssh:"])),
        ("sk-ecdsa-tag-5", strings(&[b"sk-ecdsa-sha2-nistp256@openssh.com", b"nistp256", &[&[5][..], &point256[1..33]].concat(), b"ssh:"])),
        ("sk-ed25519-application-not-utf8", strings(&[b"sk-ssh-ed25519@openssh.com", &[5; 32], b"ssh:\xff"])),
        ("sk-ed25519-33", strings(&[b"sk-ssh-ed25519@openssh.com", &[5; 33], b"ssh:"])),
        ("opaque-long-name", strings(&[&[&[b'k'; 50][..], b"@phone.example.com"].concat(), &[1, 2, 3]])),
        ("opaque-two-ats", strings(&[b"custom@key@example.com", &[1, 2, 3]])),
        ("opaque-no-domain", strings(&[b"custom-key@", &[1, 2, 3]])),
        ("opaque-not-ascii", strings(&["cl\u{e9}@example.com".as_bytes(), &[1, 2, 3]])),
        ("opaque-certificate-name", strings(&[b"custom-key-cert-v01@example.com", &[1, 2, 3]])),
        ("dss-negative", strings(&[b"ssh-dss", &[0x91; 128], &[0x45; 20], &[0x45; 128], &[0x23; 128]])),
        ("dss-zero", strings(&[b"ssh-dss", &[0x45; 128], b"", &[0x45; 128], &[0x23; 128]])),
        ("dss", strings(&[b"ssh-dss", &[&[0][..], &[0x91; 128]].concat(), &[&[0][..], &[0x83; 20]].concat(), &[0x45; 128], &[0x23; 128]])),
        ("dss-short", strings(&[b"ssh-dss", &[0x45; 16], &[0x45; 20]])),
        ("ecdsa-compressed", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", &compressed])),
        ("ecdsa-curve-name-384", strings(&[b"ecdsa-sha2-nistp256", b"nistp384", point256])),
        ("ecdsa-algorithm-384", strings(&[b"ecdsa-sha2-nistp384", b"nistp256", point256])),
        ("ecdsa-384-with-256-point", strings(&[b"ecdsa-sha2-nistp384", b"nistp384", point256])),
        ("ecdsa-256-with-384-point", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", point384])),
        ("ecdsa-unknown-curve", strings(&[b"ecdsa-sha2-nistp224", b"nistp224", &[4; 57]])),
        ("ecdsa-zero-point", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", &[&[4][..], &[0; 64]].concat()])),
        ("ecdsa-identity", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", &[0]])),
        ("ecdsa-tag-5", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", &[&[5][..], &point256[1..]].concat()])),
        ("ecdsa-no-tag", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", &point256[1..]])),
        ("ecdsa-empty-point", strings(&[b"ecdsa-sha2-nistp256", b"nistp256", b""])),
        ("ecdsa-521-point", strings(&[b"ecdsa-sha2-nistp521", b"nistp521", point521])),
        ("rsa-n-without-zero", strings(&[b"ssh-rsa", e, &n[1..]])),
        ("rsa-n-two-zeros", strings(&[b"ssh-rsa", e, &[&[0][..], n].concat()])),
        ("rsa-e-leading-zero", strings(&[b"ssh-rsa", &[0, 1, 0, 1], n])),
        ("rsa-e-empty", strings(&[b"ssh-rsa", b"", n])),
        ("rsa-n-empty", strings(&[b"ssh-rsa", e, b""])),
        ("rsa-n-one-byte", strings(&[b"ssh-rsa", e, &[3]])),
        ("rsa-n-first", strings(&[b"ssh-rsa", n, e])),
        ("rsa-n-1023", strings(&[b"ssh-rsa", e, &[&[0x7f][..], &[0xff; 127]].concat()])),
        ("rsa-n-1025", strings(&[b"ssh-rsa", e, &[&[1][..], &[0xff; 128]].concat()])),
        ("rsa-only-e", strings(&[b"ssh-rsa", e])),
        ("mldsa-65", strings(&[b"ssh-mldsa-65", &[3; 1952]])),
        ("mldsa-65-short", strings(&[b"ssh-mldsa-65", &[3; 1951]])),
        ("mldsa-87", strings(&[b"ssh-mldsa-87", &[3; 2592]])),
        ("mldsa-87-as-65", strings(&[b"ssh-mldsa-65", &[3; 2592]])),
        ("mldsa-44", strings(&[b"ssh-mldsa-44", &[3; 1312]])),
        ("mldsa87-p384", strings(&[b"ssh-mldsa87-p384", &[&[3; 2592][..], &strings(&[point384])].concat()])),
        ("mldsa87-p384-with-256-point", strings(&[b"ssh-mldsa87-p384", &[&[3; 2592][..], &strings(&[point256])].concat()])),
        ("mldsa87-p384-compressed", strings(&[b"ssh-mldsa87-p384", &[&[3; 2592][..], &strings(&[&[&[2][..], &point384[1..49]].concat()])].concat()])),
    ];
    for (name, blob) in &blobs {
        cases.blob(format!("blob/made/{name}"), None, blob, None);
        cases.blob(format!("blob/made/{name}/label"), None, blob, Some("label"));
        let line = format!("{} {} sam@phone.example", String::from_utf8_lossy(&blob[blob.len().min(4)..blob.len().min(4 + blob.get(3).copied().unwrap_or(0) as usize)]), encode(blob));
        cases.line(format!("line/made/{name}"), None, &line, None);
        cases.0.push(Case { family: format!("signer/made/{name}"), index: None, input: Input::Signer(line) });
    }
    let points: Vec<(&str, Vec<u8>)> = vec![
        ("p256", point256.to_vec()),
        ("p256-compressed-even", compressed.clone()),
        ("p256-compressed-odd", [&[3][..], &point256[1..33]].concat()),
        ("p384", point384.to_vec()),
        ("p521", point521.to_vec()),
        ("no-tag", point256[1..].to_vec()),
        ("tag-5", [&[5][..], &point256[1..]].concat()),
        ("zeros", [&[4][..], &[0; 64]].concat()),
        ("identity", vec![0]),
        ("empty", vec![]),
        ("one-byte-short", point256[..64].to_vec()),
        ("one-byte-long", [point256, &[0]].concat()),
    ];
    for (name, point) in &points {
        cases.point(format!("point/{name}"), point, None);
        cases.point(format!("point/{name}/label"), point, Some("Face ID key"));
    }
    // RFC 8032, 7.1, tests 1 to 3; then plain patterns and wrong sizes.
    let seeds: Vec<(&str, Vec<u8>)> = vec![
        ("rfc8032-1", decode("nWGxnUrvJUp/1Vopxc9O3UT7D7oH8P1ppAhXdqmFf2A=")),
        ("rfc8032-2", decode("TM0Imyj/ltqdtsNG7BFOD1uKMZ81q6Yk2oz27U+4pvs=")),
        ("rfc8032-3", decode("xaqN9D+fg3vtt0QvMdy3sWbThTUHbwlLhc46LgtEWPc=")),
        ("sevens", vec![7; 32]),
        ("twos", vec![2; 32]),
        ("zeros", vec![0; 32]),
        ("ones", vec![0xff; 32]),
        ("counting", (0..32).collect()),
        ("empty", vec![]),
        ("31-bytes", vec![7; 31]),
        ("33-bytes", vec![7; 33]),
        ("64-bytes", vec![7; 64]),
    ];
    for (name, seed) in &seeds {
        cases.seed(format!("seed/{name}"), seed, None);
        cases.seed(format!("seed/{name}/label"), seed, Some("Phone key"));
    }
}

fn answer(input: &Input) -> String {
    match input {
        Input::Signer(line) => match signer_blob(line) {
            Ok(blob) => format!("ok {}", encode(&blob)),
            Err(_) => "err".into(),
        },
        Input::Key(params) => match inspect(params) {
            Ok(info) => {
                let seed = info.ed25519_seed.as_deref().map(encode).unwrap_or_else(|| "-".into());
                let mut answer = format!("ok {} [{}] {} comment={:?} encrypted={} verified={} seed={seed}", info.algorithm, info.type_label,
                    info.fingerprint, info.comment, info.encrypted, info.passphrase_verified);
                // The fingerprint names the blob, and the line is the algorithm, the blob and the comment: written only when it is not.
                let line = [info.algorithm.as_str(), &encode(&info.public_key), &info.comment][..if info.comment.is_empty() { 2 } else { 3 }].join(" ");
                if info.public_line != line { answer += &format!(" line={:?} blob={}", info.public_line, encode(&info.public_key)); }
                answer
            }
            Err(error) => format!("err {error}"),
        },
    }
}

/// Every case with its answer, a family's neighbours with one answer on one line (`family#first..last`).
fn answers(ranges: bool) -> String {
    let mut cases = Cases::default();
    private_files(&mut cases);
    public_keys(&mut cases);
    made_blobs(&mut cases);
    let mut names = std::collections::BTreeSet::new();
    let mut rows: Vec<(String, usize, usize, String)> = Vec::new();
    for case in &cases.0 {
        assert!(names.insert((case.family.clone(), case.index)), "{} {:?} is there twice", case.family, case.index);
        let answer = answer(&case.input);
        match (case.index, rows.last_mut()) {
            (Some(index), Some(last)) if ranges && last.0 == case.family && last.3 == answer => last.2 = index,
            (index, _) => rows.push((case.family.clone(), index.unwrap_or(usize::MAX), index.unwrap_or(usize::MAX), answer)),
        }
    }
    rows.iter().map(|(family, first, last, answer)| match (*first, first == last) {
        (usize::MAX, _) => format!("{family}\t{answer}\n"),
        (_, true) => format!("{family}#{first}\t{answer}\n"),
        _ => format!("{family}#{first}..{last}\t{answer}\n"),
    }).collect()
}

#[test]
fn inspection_answers_as_recorded_for_every_key_file_blob_and_damaged_input() {
    let expected: String = include_str!("vectors/expected.txt").lines().filter(|line| !line.starts_with('#')).map(|line| format!("{line}\n")).collect();
    let actual = answers(true);
    if actual != expected {
        let folder = std::env::temp_dir();
        std::fs::write(folder.join("dispatch-key-vectors.txt"), &actual).unwrap();
        std::fs::write(folder.join("dispatch-key-vectors.each.txt"), answers(false)).unwrap();
        let line = actual.lines().zip(expected.lines()).position(|(actual, expected)| actual != expected).unwrap_or(actual.lines().count().min(expected.lines().count()));
        panic!("key inspection answers differ from vectors/expected.txt from line {} of the answers on:\n  now: {}\n  was: {}\nall of them: {}",
            line + 1, actual.lines().nth(line).unwrap_or("(none)"), expected.lines().nth(line).unwrap_or("(none)"), folder.join("dispatch-key-vectors.txt").display());
    }
}
