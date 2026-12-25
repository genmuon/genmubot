use super::*;
use genmubot_client_core::SandboxedPage;
use serde_json::{Value, json};

const SCOPE: &str = "0123456789abcdef0123456789abcdef";

fn mail() -> ContentSpec {
    ContentSpec::Mail {
        island: "inbox-1".into(),
        letter: "message-1".into(),
        folder: "INBOX".into(),
        address: "owner@example.invalid".into(),
    }
}

fn policy(spec: ContentSpec) -> ContentPolicy {
    ContentPolicy::new(spec, SCOPE.into()).unwrap()
}

fn page(csp: &str) -> SandboxedPage {
    SandboxedPage {
        headers: vec![
            ("Content-Type".into(), "text/html; charset=utf-8".into()),
            ("Content-Security-Policy".into(), csp.into()),
            ("Referrer-Policy".into(), "no-referrer".into()),
            ("Cache-Control".into(), "no-store".into()),
        ],
        body: b"<!doctype html><p>fixture</p>".to_vec(),
    }
}

// The backend's mail policy (server/src/mail.rs page_route), as it is sent.
const MAIL_CSP: &str = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'none'; img-src https: data:; style-src 'unsafe-inline'; font-src data:; script-src 'none'; object-src 'none'; frame-src 'none'";
const LOCAL_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'nonce-fixture'; style-src 'unsafe-inline'; img-src data: blob:; media-src blob:; worker-src blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

#[test]
fn manifest_encodes_queries_and_never_accepts_a_route_from_a_document() {
    let path = ContentSpec::Mail {
        island: "inbox?escape=1".into(),
        letter: "信#件".into(),
        folder: "送信済み&desktop=0".into(),
        address: "owner@example.invalid".into(),
    }
    .backend_path()
    .unwrap()
    .unwrap();
    assert!(path.starts_with("/mail/inbox%3Fescape=1/page/"));
    let url = url::Url::parse(&format!("https://invalid.test{path}")).unwrap();
    let values = url.query_pairs().collect::<Vec<_>>();
    assert_eq!(
        values,
        vec![
            ("folder".into(), "送信済み&desktop=0".into()),
            ("desktop".into(), "1".into())
        ]
    );
    for island in ["", ".", "..", "one/two", "one\\two", "one\0two"] {
        assert!(
            ContentSpec::Mail {
                island: island.into(),
                letter: "1".into(),
                folder: "INBOX".into(),
                address: "owner@example.invalid".into(),
            }
            .backend_path()
            .is_err()
        );
    }
}

#[test]
fn documents_are_exact_and_custom_protocol_fetches_are_not_general_proxies() {
    let p = policy(mail());
    assert!(p.matches_document(p.document_url()));
    assert!(p.matches_document(&format!("{}#card", p.document_url())));
    assert!(p.accepts_request("GET", p.resource_url()));
    assert!(!p.accepts_request("POST", p.resource_url()));
    assert!(!p.accepts_request("GET", &format!("{}#card", p.resource_url())));
    assert!(!p.matches_document(&format!("{}&desktop=0", p.document_url())));
    assert!(!p.matches_document("http://127.0.0.1:4317/"));
    assert!(!p.accepts_request("GET", "genmubot-content://localhost/api/bootstrap"));
    assert!(
        !p.matches_document(
            &p.document_url()
                .replace(SCOPE, "ffffffffffffffffffffffffffffffff")
        )
    );
}

#[test]
fn backend_policy_rejects_weaker_sandbox_missing_headers_and_duplicate_directives() {
    for csp in [
        MAIL_CSP.replace(
            "allow-same-origin allow-popups",
            "allow-same-origin allow-scripts",
        ),
        MAIL_CSP.replace("frame-src 'none'", "frame-src https:"),
        format!("{MAIL_CSP}; sandbox allow-scripts"),
    ] {
        assert!(Document::from_backend(&mail(), page(&csp)).is_err());
    }
    let mut missing = page(MAIL_CSP);
    missing.headers.retain(|(key, _)| key != "Referrer-Policy");
    assert!(Document::from_backend(&mail(), missing).is_err());
    let mut duplicate = page(MAIL_CSP);
    duplicate.headers.push((
        "content-security-policy".into(),
        "sandbox allow-same-origin".into(),
    ));
    assert!(Document::from_backend(&mail(), duplicate).is_err());
    let mut large = page(MAIL_CSP);
    large.body = vec![0; super::policy::DOCUMENT_LIMIT + 1];
    let refused = Document::from_backend(&mail(), large).err();
    assert_eq!(refused.as_deref(), Some("内容太大"));
}

#[test]
fn mail_requires_no_scripts_objects_or_frames() {
    assert!(Document::from_backend(&mail(), page(MAIL_CSP)).is_ok());
    for csp in [
        MAIL_CSP.replace("script-src 'none'", "script-src 'unsafe-inline'"),
        MAIL_CSP.replace("object-src 'none'", "object-src https:"),
        MAIL_CSP.replace("frame-src 'none'", "frame-src *"),
    ] {
        assert!(Document::from_backend(&mail(), page(&csp)).is_err());
    }
}

#[test]
fn routed_backend_documents_satisfy_native_policy() {
    let Some(dir) = std::env::var_os("RUNE_DOCUMENT_FIXTURES") else {
        // Standalone native unit tests have no server process. The full acceptance
        // gate always sets this and must consume the preceding server test output.
        return;
    };
    let revision = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("read native acceptance revision");
    assert!(revision.status.success());
    let revision = String::from_utf8(revision.stdout).unwrap();
    let (name, spec, route, marker) = (
        "backend-mail-document.json",
        mail(),
        "/api/mail/",
        "NATIVE_MAIL_DOCUMENT",
    );
    {
        let file = std::path::PathBuf::from(&dir).join(name);
        let fixture: Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap_or_else(|error| {
                panic!("missing current server fixture {}: {error}", file.display())
            }))
            .unwrap();
        assert_eq!(
            fixture["revision"],
            revision.trim(),
            "stale server fixture {name}"
        );
        assert_eq!(
            fixture["dirty"], false,
            "server fixture must identify clean source"
        );
        assert_eq!(fixture["source"], "workbench router and guard");
        let path = fixture["route"].as_str().unwrap();
        assert!(path.starts_with(route) && path.contains("desktop=1"));
        let response = |key: &str| {
            assert_eq!(fixture[key]["status"], 200);
            SandboxedPage {
                headers: serde_json::from_value(fixture[key]["headers"].clone()).unwrap(),
                body: fixture[key]["body"].as_str().unwrap().as_bytes().to_vec(),
            }
        };
        let desktop = response("desktop");
        assert!(String::from_utf8_lossy(&desktop.body).contains(marker));
        assert!(Document::from_backend(&spec, desktop).is_ok(), "{name}");
        let document = Document::from_backend(&spec, response("desktop")).unwrap();
        let p = policy(spec.clone());
        let links: Vec<_> = [
            "https://example.test/report",
            "https://example.test/blank",
            "https://example.test/open",
            "javascript:window.widgetLinkExecuted=true",
            "file:///not-an-owned-file",
            "https://user:synthetic@example.test/private",
            "http://127.0.0.1/api/bootstrap",
            "http://localhost./api/bootstrap",
            "http://[::1]/api/bootstrap",
            "data:text/html,not-an-owned-document",
            "genmubot://open",
        ]
        .into_iter()
        .map(|target| json!({"target":target,"offer":p.proposed_link(target)}))
        .collect();
        let exported = json!({
            "revision":fixture["revision"],"dirty":fixture["dirty"],
            "server_source":fixture["source"],"server_route":fixture["route"],
            "policy_source":include_str!("policy.rs"),
            "document_url":p.document_url(),"resource_url":p.resource_url(),"scope":p.scope(),
            "headers":document.headers,"body":String::from_utf8(document.body).unwrap(),
            "link_cases":links,
        });
        std::fs::write(
            std::path::PathBuf::from(&dir).join("native-mail-document.json"),
            serde_json::to_vec(&exported).unwrap(),
        )
        .unwrap();
        let mut framed = response("desktop");
        let csp = &mut framed
            .headers
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case("content-security-policy"))
            .unwrap()
            .1;
        *csp = csp.replace("frame-src 'none'", "frame-src https:");
        assert!(Document::from_backend(&spec, framed).is_err());
        let mut origin = response("desktop");
        let csp = &mut origin
            .headers
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case("content-security-policy"))
            .unwrap()
            .1;
        *csp = csp.replace("script-src 'none'", "script-src 'unsafe-inline'");
        assert!(Document::from_backend(&spec, origin).is_err());
    }
}

#[test]
fn local_document_accepts_nonce_renderer_and_blob_pdf_worker_but_no_network_or_eval() {
    assert!(Document::from_local(page(LOCAL_CSP)).is_ok());
    for csp in [
        LOCAL_CSP.replace("'nonce-fixture'", "'unsafe-inline'"),
        LOCAL_CSP.replace("'nonce-fixture'", "'unsafe-eval'"),
        LOCAL_CSP.replace("connect-src 'none'", "connect-src https:"),
        LOCAL_CSP.replace("worker-src blob:", "worker-src https:"),
        LOCAL_CSP.replace("img-src data: blob:", "img-src https:"),
        LOCAL_CSP.replace(
            "sandbox allow-scripts",
            "sandbox allow-scripts allow-same-origin",
        ),
    ] {
        assert!(Document::from_local(page(&csp)).is_err());
    }
}

#[test]
fn code_preview_policy_allows_offline_srcdoc_but_blocks_network_eval_and_same_origin() {
    let html_preview_csp = "sandbox allow-scripts; default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-fixture'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'self' about:; object-src 'none'; base-uri 'none'; form-action 'none'";
    let non_html_preview_csp = "sandbox allow-scripts; default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-fixture'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
    assert!(Document::from_code_preview(page(html_preview_csp)).is_ok());
    assert!(Document::from_code_preview(page(non_html_preview_csp)).is_ok());
    for bad in [
        html_preview_csp.replace("'nonce-fixture'", "'unsafe-inline'"),
        html_preview_csp.replace("'nonce-fixture'", "'unsafe-eval'"),
        html_preview_csp.replace("connect-src 'none'", "connect-src https:"),
        html_preview_csp.replace("frame-src 'self' about:", "frame-src https:"),
        html_preview_csp.replace("frame-src 'self' about:", "frame-src 'self' data:"),
        html_preview_csp.replace("frame-src 'self' about:", "frame-src 'self' blob:"),
        html_preview_csp.replace("frame-src 'self' about:", "frame-src 'none' 'self'"),
        html_preview_csp.replace(
            "sandbox allow-scripts",
            "sandbox allow-scripts allow-same-origin",
        ),
        html_preview_csp.replace(
            "sandbox allow-scripts",
            "sandbox allow-scripts allow-top-navigation",
        ),
    ] {
        assert!(Document::from_code_preview(page(&bad)).is_err(), "{bad}");
    }

    let preview_policy = policy(ContentSpec::CodePreview {
        key: "code-preview-1".into(),
    });
    assert!(preview_policy.allows_navigation("about:srcdoc"));
    assert!(preview_policy.allows_subframe_navigation("about:srcdoc"));
    assert!(preview_policy.allows_subframe_navigation("ABOUT:SRCDOC"));
    assert!(!preview_policy.matches_document("about:srcdoc"));
    assert!(!preview_policy.allows_navigation("https://example.invalid/"));
    assert!(!preview_policy.allows_subframe_navigation("https://example.invalid/"));
    assert!(!preview_policy.allows_subframe_navigation("data:text/html,x"));
    assert!(!preview_policy.allows_subframe_navigation("blob:null/1"));

    // Untrusted CodePreview JS must never trigger Rune's external-link confirmation prompt.
    for target in [
        "https://phishing.test/",
        "http://example.test/open",
        "mailto:owner@example.test",
        "javascript:alert(1)",
    ] {
        assert!(
            preview_policy.proposed_link(target).is_none(),
            "CodePreview must not propose external link: {target}"
        );
    }

    let local_policy = policy(ContentSpec::LocalDocument {
        key: "attachment-1".into(),
    });
    assert!(!local_policy.allows_navigation("about:srcdoc"));
    assert!(!local_policy.allows_subframe_navigation("about:srcdoc"));
    assert!(!policy(mail()).allows_subframe_navigation("about:srcdoc"));
}

#[test]
fn mail_links_are_offers_only_and_never_local_files_or_credentials() {
    let p = policy(mail());
    assert_eq!(
        p.proposed_link("https://example.test/letter"),
        Some("https://example.test/letter".into())
    );
    for target in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://user@example.test/",
        "https://127.0.0.1/",
        "http://localhost/",
        "data:text/html,x",
        "genmubot-content://localhost/other",
    ] {
        assert!(p.proposed_link(target).is_none(), "{target}");
    }
    assert!(
        policy(ContentSpec::LocalDocument { key: "file".into() })
            .proposed_link("mailto:owner@example.test")
            .is_some()
    );
}

#[test]
fn letter_links_are_only_external_http_offers() {
    let p = policy(mail());
    for target in [
        "https://example.test/report?day=7#summary",
        "http://example.test:8080/report",
    ] {
        assert_eq!(p.proposed_link(target).as_deref(), Some(target));
        assert!(!p.matches_document(target));
        assert!(!p.accepts_request("GET", target));
    }
    for target in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,x",
        "mailto:owner@example.test",
        "genmubot://open",
        "https://user:password@example.test/",
        "https://127.0.0.1/api/bootstrap",
        "https://[::1]/api/bootstrap",
        "https://[::ffff:127.0.0.1]/api/bootstrap",
        "https://[::]/",
        "http://0.0.0.0/",
        "http://localhost/",
        "http://localhost./",
        "http://other.localhost/",
        "http://genmubot-content.localhost/other",
        "genmubot-content://localhost/other",
        p.document_url(),
    ] {
        assert!(p.proposed_link(target).is_none(), "{target}");
    }
    assert!(p.proposed_link("https://example.test/\nprivate").is_none());
    assert!(
        p.proposed_link(&format!("https://example.test/{}", "x".repeat(8192)))
            .is_none()
    );
}

#[test]
fn native_geometry_rejects_infinity_negative_origin_and_empty_slots() {
    assert!(Rect::from_layout([10.0, 20.0, 300.0, 200.0]).visible());
    for rect in [
        [f32::NAN, 0.0, 100.0, 100.0],
        [0.0, 0.0, 0.0, 100.0],
        [-1.0, 0.0, 100.0, 100.0],
        [0.0, 0.0, f32::INFINITY, 100.0],
    ] {
        assert!(!Rect::from_layout(rect).visible());
    }
}

/// A clear web view is only clear over Rune on macOS: on Windows WebView2 doesn't blend into
/// Rune's surface, so every clear pixel shows the window behind Genmubot instead (a letter,
/// then the file viewer). Whatever embeds a page says so on the call's own line.
#[test]
fn a_web_view_is_clear_on_macos_alone() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root];
    let mut calls = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path.to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                if line.contains(".with_transparent(") {
                    calls += 1;
                    assert!(
                        line.contains("cfg!(target_os = \"macos\")"),
                        "{name}: {}",
                        line.trim()
                    );
                }
            }
        }
    }
    // The mail letter here; commercial builds add their own pages in their own repository.
    assert!(calls >= 1, "found the web views");
}
