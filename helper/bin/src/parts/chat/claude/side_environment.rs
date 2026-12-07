//! Claude side launch settings selected from the verified parent.
use std::{collections::{BTreeMap,BTreeSet},path::{Path,PathBuf},io::{self,Read}};
use codegen::json::Json;

/// The parent's variables every side takes (docs/security.md, Side conversations), read from the
/// parent process (upstream CodexProcess.sideEnvironment): the process basics an `apiKeyHelper`
/// or a credential process needs (PATH lookup, home, user, shell, locale, zone), Claude's config
/// folder, Anthropic's API, OAuth and model variables, the cloud providers' selectors, proxies,
/// certificates, and the telemetry opt-outs. A selector set in the parent adds its provider's
/// variables (PROVIDERS); the parent's settings add what their credential commands name.
pub const ENVIRONMENT: [&str; 46] = [
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "CLAUDE_CONFIG_DIR",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_API_KEY_HELPER_TTL_MS",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
    "CLAUDE_CODE_USE_MANTLE",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
    "NODE_USE_SYSTEM_CA",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CLAUDE_CODE_CLIENT_CERT",
    "CLAUDE_CODE_CLIENT_KEY",
    "CLAUDE_CODE_CLIENT_KEY_PASSPHRASE",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    "DISABLE_AUTOUPDATER",
    "DISABLE_TELEMETRY",
    "DISABLE_ERROR_REPORTING",
    DECLARED,
];

/// The parent's list of further variables its sides need (names separated by spaces, commas or
/// colons), e.g. what a credential script reads; it is not passed on.
pub const DECLARED: &str = "DISPATCH_SIDE_ENVIRONMENT";

const AWS: [&str; 18] = [
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_ROLE_ARN",
    "AWS_ROLE_SESSION_NAME",
    "AWS_CA_BUNDLE",
    "AWS_ENDPOINT_URL",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
];
const GOOGLE: [&str; 7] = [
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CONFIG",
    "CLOUDSDK_CORE_PROJECT",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "CLOUD_ML_REGION",
];

/// Each cloud provider's own variables, taken when the parent sets its selector.
pub const PROVIDERS: [(&str, &[&str]); 6] = [
    (
        "CLAUDE_CODE_USE_BEDROCK",
        &[
            "ANTHROPIC_BEDROCK_BASE_URL",
            "ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION",
            "AWS_ENDPOINT_URL_BEDROCK_RUNTIME",
            "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
        ],
    ),
    (
        "CLAUDE_CODE_USE_ANTHROPIC_AWS",
        &["ANTHROPIC_AWS_API_KEY", "ANTHROPIC_AWS_BASE_URL", "ANTHROPIC_AWS_WORKSPACE_ID", "CLAUDE_CODE_SKIP_ANTHROPIC_AWS_AUTH"],
    ),
    (
        "CLAUDE_CODE_USE_MANTLE",
        &["ANTHROPIC_BEDROCK_MANTLE_BASE_URL", "CLAUDE_CODE_SKIP_MANTLE_AUTH"],
    ),
    (
        "CLAUDE_CODE_USE_VERTEX",
        &["ANTHROPIC_VERTEX_PROJECT_ID", "ANTHROPIC_VERTEX_BASE_URL", "CLAUDE_CODE_SKIP_VERTEX_AUTH"],
    ),
    (
        "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
        &[
            "ANTHROPIC_GOOGLE_CLOUD_BASE_URL",
            "ANTHROPIC_GOOGLE_CLOUD_LOCATION",
            "ANTHROPIC_GOOGLE_CLOUD_PROJECT",
            "ANTHROPIC_GOOGLE_CLOUD_WORKSPACE_ID",
            "CLAUDE_CODE_SKIP_ANTHROPIC_GOOGLE_CLOUD_AUTH",
        ],
    ),
    (
        "CLAUDE_CODE_USE_FOUNDRY",
        &[
            "ANTHROPIC_FOUNDRY_API_KEY",
            "ANTHROPIC_FOUNDRY_AUTH_TOKEN",
            "ANTHROPIC_FOUNDRY_BASE_URL",
            "ANTHROPIC_FOUNDRY_RESOURCE",
            "CLAUDE_CODE_SKIP_FOUNDRY_AUTH",
            "AZURE_CLIENT_ID",
            "AZURE_TENANT_ID",
            "AZURE_CLIENT_SECRET",
            "AZURE_CLIENT_CERTIFICATE_PATH",
            "AZURE_FEDERATED_TOKEN_FILE",
            "AZURE_AUTHORITY_HOST",
            "AZURE_CONFIG_DIR",
        ],
    ),
];

/// Settings whose shell commands Claude runs for credentials and headers.
const HELPERS: [&str; 6] = [
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "otelHeadersHelper",
    "proxyAuthHelper",
];

/// A variable a side may take from its parent: a portable name, never the dynamic loader's
/// (`DYLD_*`, `LD_*`) or Dispatch's own (`DISPATCH_*`).
pub fn forwardable(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 128
        && bytes.next().is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
        && !["DYLD_", "LD_", "DISPATCH_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The settings files a side of a Claude in `directory` loads that can hold credential commands:
/// the user's (`$CLAUDE_CONFIG_DIR`, else `~/.claude`), the project's shared and local ones, and
/// the machine's managed settings.
pub fn settings(environment: &BTreeMap<String, Vec<u8>>, directory: &Path, os: &str) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let path = |name: &str| {
        environment
            .get(name)
            .map(|value| PathBuf::from(std::ffi::OsStr::from_bytes(value)))
            .filter(|path| path.is_absolute())
    };
    let user = path("CLAUDE_CONFIG_DIR").or_else(|| path("HOME").map(|home| home.join(".claude")));
    let managed = match os {
        "linux" => "/etc/claude-code/managed-settings.json",
        _ => "/Library/Application Support/ClaudeCode/managed-settings.json",
    };
    user.map(|user| user.join("settings.json"))
        .into_iter()
        .chain([
            directory.join(".claude/settings.json"),
            directory.join(".claude/settings.local.json"),
            PathBuf::from(managed),
        ])
        .collect()
}

/// What the side's settings files name (the native "file.json.references" job): the variables
/// their credential commands expand, and the cloud selectors their `env` sets.
#[derive(Debug, Default)]
pub struct References {
    pub names: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// The variables a side needs beyond ENVIRONMENT: those of each cloud provider whose selector
/// the parent sets, in its environment or its settings' `env` (to anything but empty, `0` or
/// `false`), the names the parent's credential commands use (`references`), and the parent's
/// DECLARED names; each once, never a name ENVIRONMENT has.
pub fn referenced(environment: &BTreeMap<String, Vec<u8>>, references: &References) -> Vec<String> {
    let mut names = Vec::new();
    let truthy = |value: &[u8]| !matches!(value, b"" | b"0" | b"false");
    let set = |name: &str| {
        environment.get(name).is_some_and(|value| truthy(value))
            || references.env.get(name).is_some_and(|value| truthy(value.as_bytes()))
    };
    for (selector, own) in PROVIDERS {
        if set(selector) {
            let cloud: &[&str] = match selector {
                "CLAUDE_CODE_USE_VERTEX" | "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD" => &GOOGLE,
                "CLAUDE_CODE_USE_FOUNDRY" => &[],
                _ => &AWS,
            };
            names.extend(cloud.iter().chain(own).map(|name| (*name).to_owned()));
        }
    }
    names.extend(references.names.iter().cloned());
    let mut seen = BTreeSet::new();
    let mut keep = |name: &str| {
        forwardable(name) && !ENVIRONMENT.contains(&name) && seen.insert(name.to_owned())
    };
    names.retain(|name| keep(name));
    if let Some(value) = environment.get(DECLARED) {
        let declared = String::from_utf8_lossy(value).into_owned();
        names.extend(
            declared
                .split(|c: char| c.is_whitespace() || c == ',' || c == ':')
                .filter(|name| keep(name))
                .take(64)
                .map(str::to_owned),
        );
    }
    names.truncate(256);
    names
}

/// The variables a shell command expands, in order: `$NAME` and `${NAME…}` (not `$1`, `$$`).
fn expansions(command: &str) -> Vec<String> {
    let bytes = command.as_bytes();
    let mut names = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'$' {
            index += 1;
            continue;
        }
        let start = index + 1 + usize::from(bytes.get(index + 1) == Some(&b'{'));
        let mut end = start;
        while end < bytes.len() && (bytes[end] == b'_' || bytes[end].is_ascii_alphanumeric()) {
            end += 1;
        }
        if end > start && !bytes[start].is_ascii_digit() {
            names.push(command[start..end].to_owned());
        }
        index = end.max(index + 1);
    }
    names
}

/// Scan only the command references and provider selectors from the settings the side itself loads.
fn references(paths: &[PathBuf]) -> References {
    let mut result = References::default();
    let mut seen = BTreeSet::new();
    for path in paths {
        let Ok(file) = std::fs::File::open(path) else { continue };
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) { continue }
        let mut bytes = Vec::new();
        if (&file).take(1_048_577).read_to_end(&mut bytes).is_err() || bytes.len() > 1_048_576 { continue }
        let Ok(document) = crate::parts::chat::json::read(&bytes) else { continue };
        for key in HELPERS {
            if let Some(command) = document.get(key).and_then(Json::text) {
                for name in expansions(command) {
                    if result.names.len() < 256 && seen.insert(name.clone()) { result.names.push(name); }
                }
            }
        }
        for (name, _) in PROVIDERS {
            let value = document.get("env").and_then(|env| env.get(name));
            let text = match value {
                Some(Json::Text(text)) => Some(text.clone()),
                Some(value @ (Json::Bool(_) | Json::Number(_) | Json::Decimal(_))) => Some(value.write()),
                _ => None,
            };
            if let Some(text) = text { result.env.insert(name.into(), text); }
        }
    }
    result
}

pub(super) fn inherit(parent: &messages::api::SshProcess, directory: &Path, mut environment: BTreeMap<String,Vec<u8>>) -> io::Result<BTreeMap<String,Vec<u8>>> {
    let references = references(&settings(&environment, directory, std::env::consts::OS));
    let names = referenced(&environment, &references);
    if !names.is_empty() { environment.extend(crate::process::variables(parent, &names.iter().map(String::as_str).collect::<Vec<_>>())?); }
    environment.remove(DECLARED);
    Ok(environment)
}

#[cfg(test)]
#[path = "side_environment.test.rs"]
mod tests;
