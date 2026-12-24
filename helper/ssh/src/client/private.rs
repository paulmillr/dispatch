//! OpenSSH private key files (`openssh-key-v1`, OpenSSH's PROTOCOL.key), as key inspection reads them and as a key
//! the app made is handed to the engine:
//!
//!     "openssh-key-v1\0" | string cipher | string kdf | string kdf options | uint32 keys (1)
//!     | string public key blob | string private section [| tag, for the ciphers that have one]
//!
//! The private section, when no passphrase protects it: uint32 check | uint32 check | the key's private fields
//! | string comment | padding 1, 2, 3, ... to a multiple of 8 bytes.
//!
//! Nothing is decrypted here: of a protected file only the public blob is read, and the engine (which decrypts it for
//! every login) checks the passphrase. Of an open file the private fields are read for their framing, their public
//! parts must be the public blob's, and an Ed25519 seed must give that public key; that an ECDSA or RSA private
//! number belongs to its public key is the engine's check (key inspection asks it whenever one is registered).
//!
//! What reads here is what the RustCrypto `ssh-key` crate read until 2026-12-20 (vectors.test.rs holds its answers).
use super::public::PublicKey;
use super::wire::{Reader, Wipe, base64, string, unbase64};
use crate::transport::zero;

const BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
const END: &str = "-----END OPENSSH PRIVATE KEY-----";
const MAGIC: &[u8] = b"openssh-key-v1\0";

pub(crate) struct File {
    pub public: PublicKey,
    /// Protected by a passphrase: the comment and seed stay unread.
    pub encrypted: bool,
    /// An open file's comment. None: not UTF-8.
    pub comment: Option<String>,
    /// An open Ed25519 key's seed.
    pub seed: Option<Vec<u8>>,
}

/// The cipher's block size and tag size, by the name ssh-keygen writes (`-Z`).
fn cipher(name: &str) -> Option<(usize, usize)> {
    Some(match name {
        "aes128-cbc" | "aes192-cbc" | "aes256-cbc" | "aes128-ctr" | "aes192-ctr" | "aes256-ctr" => (16, 0),
        "aes128-gcm@openssh.com" | "aes256-gcm@openssh.com" => (16, 16),
        "chacha20-poly1305@openssh.com" => (8, 16),
        "3des-cbc" => (8, 0),
        _ => return None,
    })
}

/// The armored bytes: after any other text, the BEGIN line, base64 in lines of one width (the last may be shorter),
/// the END line and at most one empty line. White space around each line is not part of it.
fn unarmor(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines().map(str::trim).skip_while(|line| !line.starts_with("-----BEGIN "));
    if lines.next()? != BEGIN { return None; }
    // Pre-allocated to the input length so pushing lines never reallocates an unwiped copy; wiped on drop on every path.
    let mut letters = Wipe(Vec::with_capacity(text.len()));
    let (mut width, mut ended, mut after) = (None, false, 0);
    for line in lines {
        if ended { after += 1; if !line.is_empty() || after > 1 { return None; } continue; }
        if line == END { ended = true; continue; }
        if line.is_empty() { return None; }
        // A line shorter than the first ends the body: nothing but the END line follows it.
        match width {
            None => width = Some(line.len()),
            Some(width) if letters.0.len() % width != 0 || line.len() > width => return None,
            Some(_) => {}
        }
        letters.0.extend_from_slice(line.as_bytes());
    }
    ended.then(|| unbase64(&letters.0)).flatten()
}

/// The file's key. None: not an `openssh-key-v1` file this build reads.
pub(crate) fn read(text: &str) -> Option<File> {
    let bytes = Wipe(unarmor(text)?);
    envelope(&bytes.0)
}

fn envelope(bytes: &[u8]) -> Option<File> {
    let mut reader = Reader(bytes);
    if reader.take(MAGIC.len())? != MAGIC { return None; }
    let (cipher_name, kdf, options, keys) = (reader.text()?, reader.text()?, reader.string()?, reader.u32()?);
    if keys != 1 { return None; }
    let public = PublicKey::decode(reader.string()?)?;
    let section = reader.string()?;
    if cipher_name == "none" {
        if kdf != "none" || !options.is_empty() || !reader.done() { return None; }
        let (comment, seed) = private_section(section, &public)?;
        return Some(File { public, encrypted: false, comment, seed });
    }
    // bcrypt's options: string salt, uint32 rounds.
    let (block, tag) = cipher(cipher_name)?;
    let mut options = Reader(options);
    let (Some(salt), Some(rounds)) = (options.string(), options.u32()) else { return None; };
    if kdf != "bcrypt" || salt.is_empty() || rounds == 0 || !options.done() { return None; }
    if section.is_empty() || section.len() % block != 0 || reader.take(tag).is_none() || !reader.done() { return None; }
    Some(File { public, encrypted: true, comment: None, seed: None })
}

/// An open private section's comment and Ed25519 seed, its public parts being `public`'s.
fn private_section(section: &[u8], public: &PublicKey) -> Option<(Option<String>, Option<Vec<u8>>)> {
    if section.len() % 8 != 0 { return None; }
    let mut reader = Reader(section);
    if reader.u32()? != reader.u32()? { return None; }
    let start = reader.0;
    let algorithm = reader.text()?;
    if algorithm != public.algorithm { return None; }
    // The public parts, as the blob has them after its name; then the private numbers.
    let mut seed: Option<&[u8]> = None;
    let parts = match algorithm {
        "ssh-ed25519" => {
            let key = reader.string()?;
            let both = reader.string()?;
            if both.len() != 64 || both[32..] != *key { return None; }
            let mut first: [u8; 32] = both[..32].try_into().ok()?;
            let derived = super::ed25519::public(&first);
            zero(&mut first);
            if derived? != *key { return None; }
            seed = Some(&both[..32]);
            reader.0.len() + both.len() + 4
        }
        "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => {
            let (_curve, point) = (reader.string()?, reader.string()?);
            let rest = reader.0.len();
            // The private number: no longer than a coordinate, plus the zero byte a set top bit takes.
            let size = point.len().saturating_sub(1) / if point.first() == Some(&4) { 2 } else { 1 };
            let number = reader.positive()?;
            if number.len() > size { return None; }
            rest
        }
        "ssh-rsa" => {
            // Here the modulus comes first (the blob has the exponent first), then d, iqmp, p and q.
            let (modulus, exponent) = (reader.string()?, reader.string()?);
            let mut blob = Vec::new();
            string(&mut blob, b"ssh-rsa");
            string(&mut blob, exponent);
            string(&mut blob, modulus);
            if blob != public.blob { return None; }
            for _ in 0..4 { reader.positive()?; }
            return Some((ending(reader)?, None));
        }
        _ => return None,
    };
    // Every other type repeats the blob's fields as they are.
    let repeated = &start[..start.len() - parts];
    if repeated != &public.blob[..] { return None; }
    Some((ending(reader)?, seed.map(<[u8]>::to_vec)))
}

/// The comment (None inside: not UTF-8), then the padding 1, 2, 3, ... (at most 7 bytes) to the end.
fn ending(mut reader: Reader) -> Option<Option<String>> {
    let comment = String::from_utf8(reader.string()?.to_vec()).ok();
    (reader.0.len() < 8 && reader.0.iter().enumerate().all(|(index, byte)| usize::from(*byte) == index + 1)).then_some(comment)
}

/// An Ed25519 key as an open `openssh-key-v1` file without a comment: the form the engine reads a key the app made
/// in (it holds the seed only).
pub(crate) fn ed25519(seed: &[u8; 32], key: &[u8; 32]) -> String {
    let public = PublicKey::ed25519(key);
    // Exact capacities so no buffer reallocates after the seed is written, and every temporary copy is wiped on drop.
    let section_len = (8 + public.blob.len() + 4 + 64 + 4).next_multiple_of(8);
    let mut section = Wipe(Vec::with_capacity(section_len));
    // The check number only has to be there twice (it tells a wrong passphrase from a right one in a protected file).
    let check = [key[0], key[1], key[2], key[3]];
    section.0.extend_from_slice(&check);
    section.0.extend_from_slice(&check);
    section.0.extend_from_slice(&public.blob);
    section.0.extend_from_slice(&64u32.to_be_bytes());
    section.0.extend_from_slice(seed);
    section.0.extend_from_slice(key);
    string(&mut section.0, b"");
    for pad in 1..=(8 - section.0.len() % 8) % 8 { section.0.push(pad as u8); }
    debug_assert_eq!(section.0.len(), section_len);
    let bytes_len = MAGIC.len() + (4 + 4) + (4 + 4) + 4 + 4 + (4 + public.blob.len()) + (4 + section.0.len());
    let mut bytes = Wipe(Vec::with_capacity(bytes_len));
    bytes.0.extend_from_slice(MAGIC);
    for field in [&b"none"[..], b"none", b""] { string(&mut bytes.0, field); }
    bytes.0.extend_from_slice(&1u32.to_be_bytes());
    string(&mut bytes.0, &public.blob);
    string(&mut bytes.0, &section.0);
    debug_assert_eq!(bytes.0.len(), bytes_len);
    let letters = Wipe(base64(&bytes.0, true).into_bytes());
    let file_len = BEGIN.len() + 1 + letters.0.len() + letters.0.len().div_ceil(70) + END.len() + 1;
    let mut file = String::with_capacity(file_len);
    file.push_str(BEGIN);
    file.push('\n');
    for line in letters.0.chunks(70) { file.push_str(std::str::from_utf8(line).unwrap_or_default()); file.push('\n'); }
    file.push_str(END);
    file.push('\n');
    debug_assert_eq!(file.len(), file_len);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file made of a seed is, byte for byte, the file ssh-keygen wrote for that key without a comment
    /// (vectors/ed25519-nocomment), but for the check number ssh-keygen draws at random: the engine, which reads
    /// ssh-keygen's files, reads this one.
    #[test]
    fn a_seeds_file_is_the_one_ssh_keygen_writes_for_the_key() {
        let written = include_str!("vectors/ed25519-nocomment");
        let theirs = unarmor(written).unwrap();
        let file = read(written).unwrap();
        let seed: [u8; 32] = file.seed.clone().unwrap().try_into().unwrap();
        let key: [u8; 32] = file.public.blob[file.public.blob.len() - 32..].try_into().unwrap();
        let made = ed25519(&seed, &key);
        let ours = unarmor(&made).unwrap();
        // The check number, twice, opens the private section: after the magic, three strings, the count, the public
        // blob and the section's length.
        let check = MAGIC.len() + (4 + 4) + (4 + 4) + 4 + 4 + (4 + file.public.blob.len()) + 4;
        assert_eq!(ours.len(), theirs.len());
        assert_eq!((&ours[..check], &ours[check + 8..]), (&theirs[..check], &theirs[check + 8..]));
        assert_eq!(ours[check..check + 4], ours[check + 4..check + 8]);
        assert!(made.lines().all(|line| line.len() <= 70) && made.ends_with("-----END OPENSSH PRIVATE KEY-----\n"));
        let again = read(&made).unwrap();
        assert_eq!((again.seed, again.comment, again.encrypted, again.public.blob), (file.seed, Some(String::new()), false, file.public.blob));
    }
}
