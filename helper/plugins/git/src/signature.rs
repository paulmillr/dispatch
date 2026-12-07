//! The app's GitParsers signatures/signatureCheck rules, without running a verifier here.
use messages::api::{GitSignatureCheck, GitSignatureKind, GitVerdict};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Headers {
    pub signature: Option<GitSignatureKind>,
    pub author: Option<messages::api::GitPerson>,
    pub committer: Option<messages::api::GitPerson>,
}

/// Headers end at the first blank line; indented messages and signature continuations cannot pose as people.
pub fn headers(raw: &str) -> BTreeMap<String, Headers> {
    let mut out = BTreeMap::new();
    let mut hash = None;
    for line in raw.split('\n') {
        if let Some(name) = line.strip_prefix("commit ").and_then(|tail| tail.split(' ').find(|word| !word.is_empty())).filter(|word| super::object(word)) {
            out.insert(name.to_string(), Headers::default());
            hash = Some(name);
        } else if line.is_empty() { hash = None }
        else if let Some(header) = hash.and_then(|hash| out.get_mut(hash)) {
            if line.starts_with("gpgsig ") || line.starts_with("gpgsig-sha256 ") {
                header.signature = Some(if line.contains("SSH SIGNATURE") { GitSignatureKind::SSH } else if line.contains("SIGNED MESSAGE") { GitSignatureKind::X509 } else { GitSignatureKind::GPG });
            } else if let Some(text) = line.strip_prefix("author ") { header.author = person(text) }
            else if let Some(text) = line.strip_prefix("committer ") { header.committer = person(text) }
        }
    }
    out
}

fn person(text: &str) -> Option<messages::api::GitPerson> {
    let close = text.rfind('>')?;
    let open = text[..close].rfind('<')?;
    let when: Vec<_> = text[close + 1..].split(' ').filter(|word| !word.is_empty()).collect();
    let [date, zone] = when[..] else { return None };
    if zone.len() != 5 || !matches!(zone.as_bytes()[0], b'+' | b'-') || !zone.as_bytes()[1..].iter().all(u8::is_ascii_digit) { return None }
    Some(messages::api::GitPerson { name: text[..open].trim().into(), email: text[open + 1..close].into(), date: date.parse().ok()?, zone: zone.into() })
}

pub fn signatures(raw: &str) -> BTreeMap<String, GitSignatureKind> {
    headers(raw).into_iter().filter_map(|(hash, header)| header.signature.map(|signature| (hash, signature))).collect()
}

pub fn check(text: &str, status: i32) -> GitSignatureCheck {
    let lines: Vec<_> = text.lines().filter(|line| !line.is_empty()).map(str::trim).collect();
    let gnupg: Vec<_> = lines.iter().filter_map(|line| line.strip_prefix("[GNUPG:] ")).collect();
    if !gnupg.is_empty() {
        let mut check = GitSignatureCheck { verdict: GitVerdict::UNCHECKED, kind: Some(GitSignatureKind::GPG),
            message: Some(lines.iter().find(|line| !line.starts_with("[GNUPG:]")).copied().unwrap_or("gpg gave no verdict").into()), ..Default::default() };
        let mut certified = false;
        for line in gnupg {
            let words: Vec<_> = line.splitn(3, ' ').collect();
            let key = words.get(1).map(|s| s.to_string());
            match words[0] {
                "GOODSIG" | "BADSIG" | "EXPSIG" | "EXPKEYSIG" | "REVKEYSIG" => {
                    check.verdict = match words[0] { "GOODSIG" => GitVerdict::GOOD, "BADSIG" => GitVerdict::BAD, "EXPSIG" => GitVerdict::EXPIRED_SIGNATURE, "EXPKEYSIG" => GitVerdict::EXPIRED_KEY, _ => GitVerdict::REVOKED_KEY };
                    if words[0] != "GOODSIG" || check.key.is_none() { check.key = key }
                    check.signer = words.get(2).map(|s| s.to_string());
                }
                "ERRSIG" | "NO_PUBKEY" if check.verdict == GitVerdict::UNCHECKED => {
                    check.verdict = GitVerdict::UNKNOWN_KEY;
                    if check.key.is_none() { check.key = key }
                }
                "VALIDSIG" => check.key = key,
                "TRUST_FULLY" | "TRUST_ULTIMATE" => certified = true,
                _ => {}
            }
        }
        check.certified = check.verdict == GitVerdict::GOOD && certified;
        if check.verdict != GitVerdict::UNCHECKED { check.message = None }
        return check;
    }
    if let Some(good) = lines.iter().find(|line| line.starts_with("Good \"git\" signature")) {
        let signer = good.split_once(" for ").and_then(|(_, tail)| tail.split_once(" with ")).map(|(name, _)| name.into());
        let key = good.split_whitespace().last().filter(|key| key.starts_with("SHA256:")).map(Into::into);
        return GitSignatureCheck { verdict: GitVerdict::GOOD, certified: good.contains(" for "), kind: Some(GitSignatureKind::SSH), signer, key, message: None };
    }
    for (phrase, verdict) in [("No principal matched", GitVerdict::UNKNOWN_KEY), ("Could not verify signature", GitVerdict::BAD), ("Signature verification failed", GitVerdict::BAD)] {
        if lines.iter().any(|line| line.contains(phrase)) { return GitSignatureCheck { verdict, kind: Some(GitSignatureKind::SSH), ..Default::default() } }
    }
    let verdict = if status == 0 { GitVerdict::GOOD } else if lines.is_empty() { GitVerdict::UNSIGNED } else { GitVerdict::UNCHECKED };
    let message = (verdict == GitVerdict::UNCHECKED).then(|| lines.first().map(|s| s.strip_prefix("error: ").unwrap_or(s)).unwrap_or("git gave no verdict").into());
    GitSignatureCheck { verdict, message, ..Default::default() }
}
