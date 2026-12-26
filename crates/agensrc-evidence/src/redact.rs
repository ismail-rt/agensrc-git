//! Redaction of build output and environment before anything is stored.
//!
//! agensrc never collects signing credentials, private keys or secret-looking environment
//! variables: the child process gets a sanitized environment and its output is scrubbed.

use regex::Regex;
use std::sync::OnceLock;

pub fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    // Public CA bundle paths are not secrets. Withholding them breaks TLS for
    // Gradle/Maven (and other HTTPS tools) on runners that set SSL_CERT_FILE.
    if matches!(
        n.as_str(),
        "SSL_CERT_FILE"
            | "SSL_CERT_DIR"
            | "CURL_CA_BUNDLE"
            | "REQUESTS_CA_BUNDLE"
            | "NODE_EXTRA_CA_CERTS"
            | "CARGO_HTTP_CAINFO"
            | "GIT_SSL_CAINFO"
    ) {
        return false;
    }
    [
        "TOKEN",
        "SECRET",
        "PASSW",
        "CREDENTIAL",
        "PRIVATE_KEY",
        "API_KEY",
        "APIKEY",
        "AUTH",
        "SIGNING",
        "KEYSTORE",
        "CERT",
        "PASSPHRASE",
        "SESSION_KEY",
        "ACCESS_KEY",
    ]
    .iter()
    .any(|p| n.contains(p))
}

/// Environment for a child process: everything except secret-looking variables.
/// Returns (kept env, names of removed variables).
pub fn sanitized_env() -> (Vec<(String, String)>, Vec<String>) {
    let mut keep = Vec::new();
    let mut removed = Vec::new();
    for (k, v) in std::env::vars() {
        if is_secret_name(&k) {
            removed.push(k);
        } else {
            keep.push((k, v));
        }
    }
    removed.sort();
    (keep, removed)
}

struct Patterns {
    private_key: Regex,
    kv_secret: Regex,
    aws: Regex,
    github: Regex,
    openai: Regex,
    slack: Regex,
    signing_identity: Regex,
    bearer: Regex,
    users: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        private_key: Regex::new(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----").unwrap(),
        kv_secret: Regex::new(r#"(?i)\b([\w.\-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|storePassword|keyPassword)[\w.\-]*)(\s*[:=]\s*)("[^"]*"|'[^']*'|\S+)"#).unwrap(),
        aws: Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
        github: Regex::new(r"\bgh[pousr]_[A-Za-z0-9]{30,}\b").unwrap(),
        openai: Regex::new(r"\bsk-[A-Za-z0-9_\-]{20,}\b").unwrap(),
        slack: Regex::new(r"\bxox[abprs]-[A-Za-z0-9\-]{10,}\b").unwrap(),
        signing_identity: Regex::new(r#"(?:iPhone|Apple|Mac|Developer ID|3rd Party Mac Developer)[A-Za-z ]*(?:Distribution|Development|Application|Installer)?: [^\n"(]+\([A-Z0-9]{10}\)"#).unwrap(),
        bearer: Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._\-]{12,}").unwrap(),
        users: Regex::new(r"/(Users|home)/[^/\s:]+").unwrap(),
    })
}

/// Scrub `text`. `extra_secrets` are literal values to remove (secret env values).
pub fn redact(text: &str) -> String {
    let p = patterns();
    let mut out = text.to_string();
    // literal values of secret-named env vars (>= 8 chars to avoid mangling short words)
    for (k, v) in std::env::vars() {
        if v.len() >= 8 && is_secret_name(&k) {
            out = out.replace(&v, "[REDACTED]");
        }
    }
    out = p
        .private_key
        .replace_all(&out, "[REDACTED PRIVATE KEY]")
        .into_owned();
    out = p
        .signing_identity
        .replace_all(&out, "[REDACTED signing identity]")
        .into_owned();
    out = p.aws.replace_all(&out, "[REDACTED]").into_owned();
    out = p.github.replace_all(&out, "[REDACTED]").into_owned();
    out = p.openai.replace_all(&out, "[REDACTED]").into_owned();
    out = p.slack.replace_all(&out, "[REDACTED]").into_owned();
    out = p.bearer.replace_all(&out, "Bearer [REDACTED]").into_owned();
    out = p.kv_secret.replace_all(&out, "$1$2[REDACTED]").into_owned();
    // user names in home paths: keep the structure, drop the identity
    out = p.users.replace_all(&out, "/$1/<user>").into_owned();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_common_secrets() {
        let t = "storePassword=hunter2hunter2\nBearer abcdefghijklmnop1234\nAKIAABCDEFGHIJKLMNOP\n\
                 ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD\nsigning with iPhone Distribution: Jane Doe (ABCDE12345)\n\
                 /Users/jane/Projects/app/Foo.swift:3:4: error: x\n-----BEGIN RSA PRIVATE KEY-----\nMIIB\n-----END RSA PRIVATE KEY-----\n";
        let r = redact(t);
        assert!(!r.contains("hunter2"));
        assert!(!r.contains("abcdefghijklmnop1234"));
        assert!(!r.contains("AKIA"));
        assert!(!r.contains("ghp_"));
        assert!(!r.contains("Jane Doe"));
        assert!(!r.contains("jane"));
        assert!(!r.contains("MIIB"));
        assert!(r.contains("/Users/<user>/Projects/app/Foo.swift:3:4: error: x"));
        assert!(r.contains("storePassword=[REDACTED]"));
        let linux = redact("/home/jane/src/Main.kt:1: error: x");
        assert!(linux.contains("/home/<user>/src/Main.kt:1: error: x"), "{linux}");
        assert!(!linux.contains("jane"));
    }

    #[test]
    fn leaves_ordinary_output_alone() {
        let t = "Compiling Greeter.swift\nTest Case passed (0.001 seconds)\nerror: cannot find 'x' in scope";
        assert_eq!(redact(t), t);
    }

    #[test]
    fn secret_names() {
        assert!(is_secret_name("GITHUB_TOKEN"));
        assert!(is_secret_name("MATCH_PASSWORD"));
        assert!(is_secret_name("SSH_AUTH_SOCK"));
        assert!(!is_secret_name("PATH"));
        assert!(!is_secret_name("JAVA_HOME"));
        assert!(!is_secret_name("DEVELOPER_DIR"));
        assert!(!is_secret_name("SSL_CERT_FILE"));
        assert!(!is_secret_name("SSL_CERT_DIR"));
        assert!(!is_secret_name("CURL_CA_BUNDLE"));
        assert!(!is_secret_name("REQUESTS_CA_BUNDLE"));
        assert!(!is_secret_name("NODE_EXTRA_CA_CERTS"));
        assert!(!is_secret_name("CARGO_HTTP_CAINFO"));
        assert!(!is_secret_name("GIT_SSL_CAINFO"));
        assert!(is_secret_name("ANDROID_KEYSTORE_CERT"));
    }
}
