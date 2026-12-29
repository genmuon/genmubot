use crate::settings;
use axum::{
    extract::Request,
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
};

pub fn oauth_callback(request: &Request) -> bool {
    request.method() == Method::GET && request.uri().path() == "/api/oauth/callback"
}

pub fn oauth_receipt(language: &str, success: bool) -> Response {
    let message = settings::translated(
        language,
        "ui",
        if success {
            "连接已完成"
        } else {
            "连接未完成，请在客户端重试"
        },
    );
    let back = settings::translated(language, "ui", "返回 Genmubot");
    let body = format!(
        "<!doctype html><html lang=\"{language}\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>Genmubot</title><body><h1>Genmubot</h1><p>{message}</p><p><a href=\"genmubot://open\">{back}</a></p></body></html>"
    );
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response.headers_mut().insert(name, value.parse().unwrap());
    }
    response
}
