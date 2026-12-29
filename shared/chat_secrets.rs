//! Recognizable credentials at chat and attachment boundaries. The vault accepts the original bytes.
pub const REJECTED: &str = "消息或附件中含有密钥，请通过保险箱保存。";

// Longest-matching vendor first: `sk-ant-` is also `sk-`. New kinds go at the end: the package
// scan (`scripts/public_content.py`) knows how the first rows sit side by side in a program.
const TOKENS: &[(&str, &str)] = &[
    ("sk-ant-", "ANTHROPIC_API_KEY"),
    ("sk-", "OPENAI_API_KEY"),
    ("github_pat_", "GITHUB_TOKEN"),
    ("ghp_", "GITHUB_TOKEN"),
    ("gho_", "GITHUB_TOKEN"),
    ("glpat-", "GITLAB_TOKEN"),
    ("xoxb-", "SLACK_TOKEN"),
    ("xoxp-", "SLACK_TOKEN"),
    ("AKIA", "AWS_ACCESS_KEY_ID"),
    ("AIza", "GOOGLE_API_KEY"),
    ("ya29.", "GOOGLE_TOKEN"),
    ("ntn_", "NOTION_TOKEN"),
    ("hf_", "HUGGINGFACE_TOKEN"),
    ("npm_", "NPM_TOKEN"),
    ("ghu_", "GITHUB_TOKEN"),
    ("ghs_", "GITHUB_TOKEN"),
    ("ghr_", "GITHUB_TOKEN"),
    ("xoxa-", "SLACK_TOKEN"),
    ("xoxr-", "SLACK_TOKEN"),
    ("xoxe.", "SLACK_TOKEN"),
    ("xoxe-", "SLACK_TOKEN"),
    ("xapp-", "SLACK_TOKEN"),
    ("sk_live_", "STRIPE_SECRET_KEY"),
    ("rk_live_", "STRIPE_SECRET_KEY"),
    ("gsk_", "GROQ_API_KEY"),
];

// Public keys, certificates, fingerprints and the words "private key" in prose are not key material.
const PRIVATE_LABELS: &[&str] = &[
    "OPENSSH PRIVATE KEY",
    "RSA PRIVATE KEY",
    "EC PRIVATE KEY",
    "DSA PRIVATE KEY",
    "PRIVATE KEY",
    "ENCRYPTED PRIVATE KEY",
    "PGP PRIVATE KEY BLOCK",
];

fn private_label(after_begin: &str) -> Option<&'static str> {
    PRIVATE_LABELS.iter().copied().find(|label| {
        after_begin
            .strip_prefix(label)
            .is_some_and(|rest| rest.starts_with("-----"))
    })
}

fn private_text(text: &str) -> bool {
    text.contains("openssh-key-v1\0")
        || text
            .match_indices("-----BEGIN ")
            .any(|(at, header)| private_label(&text[at + header.len()..]).is_some())
}

#[allow(
    dead_code,
    reason = "Vault storage classifies private keys on the server"
)]
pub fn private_key(bytes: &[u8]) -> bool {
    bytes.utf8_chunks().any(|chunk| private_text(chunk.valid()))
}

pub(crate) fn vendor_token(word: &str) -> Option<&'static str> {
    let body = |prefix: &str| word.len() >= prefix.len() + 16;
    TOKENS
        .iter()
        .find(|(prefix, _)| word.starts_with(prefix) && body(prefix))
        .filter(|_| word.bytes().any(|b| b.is_ascii_digit()))
        .map(|(_, name)| *name)
}

fn token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

// Export also hides public AWS access-key identifiers. In chat an identifier alone is safe to discuss.
fn credential(word: &str) -> bool {
    let word = word.trim_end_matches('.');
    // OpenSSH security-key algorithm names precede @openssh.com in public keys and certificates.
    if word.len() < 19
        || word.starts_with("AKIA")
        || matches!(
            word,
            "sk-ecdsa-sha2-nistp256"
                | "sk-ssh-ed25519"
                | "sk-ecdsa-sha2-nistp256-cert-v01"
                | "sk-ssh-ed25519-cert-v01"
        )
    {
        return false;
    }
    vendor_token(word).is_some()
        || TOKENS.iter().any(|(prefix, _)| {
            word.strip_prefix(prefix).is_some_and(|body| {
                body.len() >= 32 && body.bytes().any(|b| b.is_ascii_uppercase())
            })
        })
}

// Only explicit credential assignments and HTTP authorization headers qualify. Plain prose,
// documentation placeholders, public identifiers and environment references may be sent.
fn assigned_credential(text: &str) -> bool {
    for (at, separator) in text.match_indices([':', '=']) {
        let field = text[..at]
            .trim_end_matches([' ', '\t', '"', '\''])
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
            .next()
            .unwrap_or_default();
        let rest = text[at + separator.len()..].trim_start_matches([' ', '\t', '"', '\'']);
        let value = if field.eq_ignore_ascii_case("authorization") {
            if !rest
                .get(..6)
                .is_some_and(|head| head.eq_ignore_ascii_case("Bearer"))
                || !matches!(rest.as_bytes().get(6), Some(b' ' | b'\t'))
            {
                continue;
            }
            rest[6..].trim_start_matches([' ', '\t'])
        } else if [
            "api_key",
            "api-key",
            "access_token",
            "refresh_token",
            "client_secret",
            "aws_secret_access_key",
        ]
        .iter()
        .any(|name| field.eq_ignore_ascii_case(name))
        {
            rest
        } else {
            continue;
        };
        let sample = &value[..value.floor_char_boundary(value.len().min(1025))];
        let value = sample
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '\'' | '"' | '\x60' | ',' | ';' | ')' | '}' | '&')
            })
            .next()
            .unwrap_or_default();
        if (16..=1024).contains(&value.len())
            && value
                .bytes()
                .all(|b| token_char(b) || matches!(b, b'+' | b'/' | b'='))
            && !value.contains("..")
            && ![
                "your_",
                "your-",
                "example",
                "placeholder",
                "redacted",
                "process.env.",
                "env.",
            ]
            .iter()
            .any(|prefix| {
                value
                    .get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            })
            && value.bytes().any(|b| b.is_ascii_alphabetic())
            && (value.bytes().any(|b| b.is_ascii_digit())
                || (value.len() >= 32
                    && value.bytes().any(|b| b.is_ascii_lowercase())
                    && value.bytes().any(|b| b.is_ascii_uppercase())))
        {
            return true;
        }
    }
    false
}

pub fn contains(bytes: &[u8]) -> bool {
    bytes.utf8_chunks().any(|chunk| {
        let text = chunk.valid();
        if text.len() < b"openssh-key-v1\0".len() {
            return false;
        }
        private_text(text)
            || assigned_credential(text)
            || text
                .as_bytes()
                .split(|b| !token_char(*b))
                .any(|word| word.len() >= 19 && std::str::from_utf8(word).is_ok_and(credential))
    })
}

/// A form may safely prefill the complete value. An accompanying request or a partial paste stays out.
#[allow(dead_code, reason = "Rune alone prefills a complete pasted credential")]
pub fn standalone(text: &str) -> Option<&str> {
    let candidate = text.trim();
    if candidate.bytes().all(token_char) && credential(candidate) {
        return Some(candidate);
    }
    let mut lines = candidate.lines();
    let label = lines
        .next()?
        .strip_prefix("-----BEGIN ")?
        .strip_suffix("-----")?;
    if !PRIVATE_LABELS.contains(&label) || lines.next_back()? != format!("-----END {label}-----") {
        return None;
    }
    let mut body = false;
    for line in lines {
        // Traditional encrypted PEM and ASCII-armored PGP keys can include metadata before the body.
        if !body
            && (line.is_empty()
                || line.starts_with("Proc-Type: ")
                || line.starts_with("DEK-Info: ")
                || line.starts_with("Version: ")
                || line.starts_with("Comment: "))
        {
            continue;
        }
        if line.is_empty()
            || !line
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return None;
        }
        body = true;
    }
    // Match on trimmed text but preserve every byte of the pasted key, including its newline.
    body.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_secrets_block_private_headers_without_confusing_them_with_public_keys() {
        for label in PRIVATE_LABELS {
            let header = format!("-----BEGIN {label}-----");
            assert!(contains(header.as_bytes()));
            assert_eq!(standalone(&header), None);
            let key = format!("{header}\r\nZml4dHVyZQ==\r\n-----END {label}-----");
            assert!(private_key(key.as_bytes()));
            assert_eq!(standalone(&key), Some(key.as_str()));
            let with_final_newline = format!("{key}\n");
            assert_eq!(
                standalone(&with_final_newline),
                Some(with_final_newline.as_str())
            );
            let with_whitespace = format!(" \r\n{key}\r\n\t");
            assert_eq!(standalone(&with_whitespace), Some(with_whitespace.as_str()),);
            assert_eq!(standalone(&format!("save this: {key}")), None);
            assert!(contains(
                &[&[0xff][..], header.as_bytes(), &[0xff]].concat()
            ));
        }
        for safe in [
            "ssh-ed25519 Zml4dHVyZQ== deployment",
            "sk-ecdsa-sha2-nistp256@openssh.com Zml4dHVyZQ== deployment",
            "sk-ssh-ed25519-cert-v01@openssh.com Zml4dHVyZQ== hardware key",
            "-----BEGIN PUBLIC KEY-----",
            "-----BEGIN CERTIFICATE-----",
            "use an OpenSSH private key for deployment",
            "API_KEY=<key>",
            "password=changeme",
            concat!("AKIA", "1234567890123456"),
        ] {
            assert!(!contains(safe.as_bytes()));
        }
    }

    #[test]
    fn chat_secrets_detect_known_credentials_in_messages_and_standalone_values() {
        let value = ["ghp_", "Ab5cdef0123456789abcd777"].concat();
        assert!(contains(format!("use `{value}` to sign in").as_bytes()));
        assert_eq!(standalone(&value), Some(value.as_str()));
        assert_eq!(standalone(&format!("here: {value}")), None);
        assert!(!private_key(value.as_bytes()));
        for prefix in TOKENS.iter().map(|(prefix, _)| *prefix) {
            let value = [prefix, "Ab5cdef0123456789abcd777"].concat();
            // An AWS access-key identifier alone may be discussed in chat.
            assert_eq!(
                contains(format!("use `{value}` to sign in").as_bytes()),
                prefix != "AKIA",
                "{prefix}"
            );
        }
        assert!(contains(b"Authorization: Bearer 12345678abcdEFGH90"));
        assert!(contains(br#"{"api_key":"12345678AbCdEfGh9012"}"#));
        for example in [
            "API_KEY=your_test_key_12345678",
            "Authorization: Bearer ${access_token}",
            "API_KEY=process.env.api_key_v2",
        ] {
            assert!(!contains(example.as_bytes()));
        }
    }
}
