use super::*;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn package(text: &str) -> String {
    package::encode(&Package {
        format: package::FORMAT,
        name: "Helper".into(),
        emoji: "🤖".into(),
        shape: "shape_05".into(),
        requests: package::Requests {
            provider: "claude".into(),
            ..Default::default()
        },
        files: [(package::INSTRUCTIONS.to_owned(), text.to_owned())].into(),
        routines: vec![],
        islands: vec![],
    })
}
struct World {
    m: Market,
    _dir: tempfile::TempDir,
}
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let m = open(dir.path(), "", Accounts::Test, vec!["test:admin".into()]).unwrap();
    World { m, _dir: dir }
}
impl World {
    async fn send(&self, req: Request<Body>) -> (StatusCode, String, HeaderMap) {
        let res = router(self.m.clone()).oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into(), headers)
    }
    async fn sign_in(&self, name: &str) -> String {
        let (_, _, headers) = self
            .send(
                Request::post("/signin")
                    .header("sec-fetch-site", "same-origin")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("name={name}")))
                    .unwrap(),
            )
            .await;
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
    async fn form(&self, cookie: &str, path: &str, body: &str) -> (StatusCode, String) {
        let (status, text, _) = self
            .send(
                Request::post(path)
                    .header("sec-fetch-site", "same-origin")
                    .header("cookie", cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await;
        (status, text)
    }
    async fn token(&self, name: &str) -> String {
        let (_, text, _) = self
            .send(
                Request::post("/v1/signin")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"name":name}).to_string()))
                    .unwrap(),
            )
            .await;
        serde_json::from_str::<Value>(&text).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    async fn device(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let (status, text, _) = self
            .send(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await;
        (status, serde_json::from_str(&text).unwrap_or_default())
    }
    async fn act(&self, token: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.device(token, "POST", path, body).await
    }
    async fn publish(&self, token: &str, source: &str, text: &str) -> StatusCode {
        self.act(
            token,
            "/v1/publish",
            json!({"source":source,"package":package(text),"summary":"Good"}),
        )
        .await
        .0
    }
    /// Through to live, returning the listing's id.
    async fn listed(&self, token: &str, text: &str) -> String {
        assert_eq!(self.publish(token, "bot-1", text).await, 200);
        let admin = self.sign_in("admin").await;
        let version: String = self
            .m
            .db()
            .query_row("SELECT id FROM versions WHERE status='pending'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let (status, _) = self
            .form(&admin, &format!("/admin/versions/{version}/approve"), "")
            .await;
        assert_eq!(status, 303);
        let (_, me) = self.device(token, "GET", "/v1/me", json!({})).await;
        me["listings"][0]["id"].as_str().unwrap().to_owned()
    }
}
#[test]
fn a_damaged_signing_key_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("market.key");
    std::fs::write(&path, b"damaged").unwrap();
    assert!(signing_key(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"damaged");
}
#[tokio::test]
async fn a_bot_goes_from_author_to_user_for_free_and_is_idempotent() {
    let w = world();
    let token = w.token("seller").await;
    let listing = w.listed(&token, "# Helper").await;

    let (_, found, _) = w
        .send(
            Request::get("/v1/listings?q=Help")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let found: Value = serde_json::from_str(&found).unwrap();
    assert_eq!(found["listings"][0]["id"], json!(listing));
    assert!(found["listings"][0].get("package").is_none());
    assert!(found["listings"][0].get("price_jpy").is_none());
    assert!(found["listings"][0].get("plan").is_none());

    let device = w.token("buyer").await;
    let (status, bought) = w
        .act(&device, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    let license = bought["license"].as_str().unwrap().to_owned();
    // Acquiring again is idempotent and keeps the same license.
    let (status, again) = w
        .act(&device, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(again["license"], json!(license));

    let (status, got) = w
        .device(
            &device,
            "GET",
            &format!("/v1/licenses/{license}/package"),
            json!({}),
        )
        .await;
    assert_eq!(status, 200);
    let text = got["package"].as_str().unwrap();
    assert_eq!(got["hash"], json!(package::hash(text)));
    assert!(got.get("expires_at").is_none());

    let (_, me) = w.device(&token, "GET", "/v1/me", json!({})).await;
    assert!(me.get("orders").is_none());
    assert!(me.get("earnings").is_none());
    assert_eq!(me["listings"][0]["holders"], 1);
}
#[tokio::test]
async fn the_built_in_market_needs_no_review_and_no_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let w = World {
        m: open(dir.path(), "", Accounts::Owner, vec![]).unwrap(),
        _dir: dir,
    };
    let token = w.m.owner_token().unwrap();
    assert_eq!(w.publish(&token, "bot-1", "# Helper").await, 200);
    let (_, found, _) = w
        .send(Request::get("/v1/listings").body(Body::empty()).unwrap())
        .await;
    assert!(found.contains("Helper"));
    let (status, _) = w.act(&token, "/v1/signin", json!({"name":"x"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, found) = w.device(&token, "GET", "/v1/listings", json!({})).await;
    let listing = found["listings"][0]["id"].as_str().unwrap().to_owned();
    let (_, got) = w
        .act(&token, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    let package = format!("/v1/licenses/{}/package", got["license"].as_str().unwrap());
    w.device(&token, "GET", &package, json!({})).await;
    let path = format!("/v1/listings/{listing}/review");
    assert_eq!(w.act(&token, &path, json!({"good":true})).await.0, 200);
}
#[tokio::test]
async fn shared_genmu_market_allows_free_acquisition_without_payment() {
    let dir = tempfile::tempdir().unwrap();
    let w = World {
        m: open(dir.path(), "", Accounts::Genmu, vec![]).unwrap(),
        _dir: dir,
    };
    let (author_tok, user_tok) = ("author-tok", "user-tok");
    {
        let c = w.m.db();
        c.execute(
            "INSERT INTO accounts(id,name) VALUES('genmu:author','Author'),('genmu:user','User')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tokens(hash,account) VALUES(?1,'genmu:author'),(?2,'genmu:user')",
            params![sha(author_tok), sha(user_tok)],
        )
        .unwrap();
    }
    assert_eq!(w.publish(author_tok, "bot-1", "# Shared").await, 200);
    {
        let c = w.m.db();
        let version: String = c
            .query_row("SELECT id FROM versions WHERE status='pending'", [], |r| {
                r.get(0)
            })
            .unwrap();
        go_live(&c, &version, "Helper").unwrap();
    }
    let (_, found) = w.device(user_tok, "GET", "/v1/listings", json!({})).await;
    let listing = found["listings"][0]["id"].as_str().unwrap().to_owned();
    let (status, got) = w
        .act(user_tok, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(got["license"].as_str().is_some());
}
#[tokio::test]
async fn only_the_author_changes_a_listing_and_only_with_a_token() {
    let w = world();
    let token = w.token("seller").await;
    let listing = w.listed(&token, "# Helper").await;
    let status_path = format!("/v1/listings/{listing}/status");
    let stranger = w.token("stranger").await;
    let (status, _) = w
        .act(&stranger, &status_path, json!({"to":"unlisted"}))
        .await;
    assert_eq!(status, 404);
    let (status, _) = w
        .act("nothing", &status_path, json!({"to":"unlisted"}))
        .await;
    assert_eq!(status, 401);
    let (status, _) = w.act(&token, &status_path, json!({"to":"bogus"})).await;
    assert_eq!(status, 400);
    let (status, _) = w.act(&token, &status_path, json!({"to":"unlisted"})).await;
    assert_eq!(status, 200);
}
#[tokio::test]
async fn a_token_is_not_an_operator_and_no_form_comes_from_elsewhere() {
    let w = world();
    let token = w.token("admin").await;
    let (status, _) = w.act(&token, "/admin/reports/x/close", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let admin = w.sign_in("admin").await;
    let (status, _, _) = w
        .send(
            Request::post("/admin/reports/x/close")
                .header("sec-fetch-site", "cross-site")
                .header("cookie", &admin)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
#[tokio::test]
async fn a_takedown_stops_downloads_and_a_copy_cannot_be_relisted() {
    let w = world();
    let token = w.token("seller").await;
    let listing = w.listed(&token, "# Helper").await;
    let device = w.token("buyer").await;
    let (status, bought) = w
        .act(&device, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);

    // The user puts the same instructions up as their own.
    assert_eq!(
        w.publish(&device, "mine", "# Helper").await,
        StatusCode::FORBIDDEN
    );

    let admin = w.sign_in("admin").await;
    assert_eq!(
        w.form(&admin, &format!("/admin/listings/{listing}/block"), "")
            .await
            .0,
        303
    );
    let (_, text, _) = w
        .send(Request::get("/v1/blocked").body(Body::empty()).unwrap())
        .await;
    assert!(text.contains(&listing));
    let license = bought["license"].as_str().unwrap();
    let (status, _) = w
        .device(
            &device,
            "GET",
            &format!("/v1/licenses/{license}/package"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = w
        .act(
            &token,
            &format!("/v1/listings/{listing}/status"),
            json!({"to":"live"}),
        )
        .await;
    assert_eq!(status, 200);
    let (_, text, _) = w
        .send(Request::get("/v1/blocked").body(Body::empty()).unwrap())
        .await;
    assert!(text.contains(&listing));
}
#[tokio::test]
async fn a_seller_name_cannot_write_into_a_page() {
    let w = world();
    let seller = w.token("<script>alert(1)</script>").await;
    assert_eq!(w.publish(&seller, "bot-1", "# Helper").await, 200);
    let admin = w.sign_in("admin").await;
    let (_, text, _) = w
        .send(
            Request::get("/admin")
                .header("cookie", &admin)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert!(!text.contains("<script>"));
    assert!(text.contains("&lt;script&gt;"));
}
#[tokio::test]
async fn an_operator_gets_a_page_for_a_failure_and_a_genmubot_gets_json() {
    let w = world();
    let buyer = w.sign_in("buyer").await;
    let (status, text, headers) = w
        .send(
            Request::get("/admin")
                .header("cookie", &buyer)
                .header("accept-language", "fr-FR")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, 403);
    assert!(headers["content-type"].to_str().unwrap().contains("html"));
    assert!(text.contains("lang=\"fr\""));
    assert!(text.contains(settings::translated("fr", "server", "只有平台管理员能查看")));
    let (status, text, _) = w
        .send(
            Request::get("/v1/listings/nothing")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        "没有找到"
    );
}
#[tokio::test]
async fn only_someone_who_installed_it_can_review() {
    let w = world();
    let token = w.token("seller").await;
    let listing = w.listed(&token, "# Helper").await;
    let path = format!("/v1/listings/{listing}/review");
    let device = w.token("buyer").await;
    let said = json!({"good":true,"text":" Works "});
    assert_eq!(w.act(&device, &path, said.clone()).await.0, 403);

    let (_, bought) = w
        .act(&device, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(w.act(&device, &path, said.clone()).await.0, 403);
    let package = format!(
        "/v1/licenses/{}/package",
        bought["license"].as_str().unwrap()
    );
    w.device(&device, "GET", &package, json!({})).await;
    assert_eq!(w.act(&device, &path, said).await.0, 200);
    // Changing your mind replaces the review.
    w.act(&device, &path, json!({"good":false,"text":"Broke"}))
        .await;
    assert_eq!(w.act(&token, &path, json!({"good":true})).await.0, 403);
    let long = json!({"good":true,"text":"字".repeat(REVIEW_LIMIT + 1)});
    assert_eq!(w.act(&device, &path, long).await.0, 400);

    let (_, seen) = w
        .device(
            &device,
            "GET",
            &format!("/v1/listings/{listing}"),
            json!({}),
        )
        .await;
    assert_eq!(
        (seen["good"].as_i64(), seen["bad"].as_i64()),
        (Some(0), Some(1))
    );
    assert_eq!(seen["reviews"][0]["text"], "Broke");
    assert_eq!(seen["reviews"][0]["name"], "buyer");
    assert_eq!(seen["yours"]["can_review"], true);
    assert_eq!(seen["yours"]["review"]["good"], false);
    assert_eq!(seen["stats"]["versions"], 1);
    assert!(seen["stats"].get("sales").is_none());
    assert!(seen["stats"].get("refunds").is_none());
}
#[tokio::test]
async fn an_author_shows_their_face_and_real_links_and_nothing_else() {
    let w = world();
    let token = w.token("seller").await;
    let listing = w.listed(&token, "# Helper").await;
    let set =
        |avatar: &str, network: &str, url: &str| json!({"avatar":avatar,"links":{network:url}});
    let refused = [
        set("", "github", "https://github.com.evil.example/me"),
        set("", "github", "http://github.com/me"),
        set("", "github", "javascript:alert(1)"),
        set("", "github", "https://me@github.com/me"),
        set("", "x", "https://notx.com/me"),
        set("", "myspace", "https://myspace.com/me"),
        set("data:image/svg+xml;base64,PHN2Zz4=", "x", ""),
        set("data:text/html;base64,PHA+", "x", ""),
        set("https://example.com/me.png", "x", ""),
    ];
    for body in refused {
        assert_eq!(w.act(&token, "/v1/profile", body).await.0, 400);
    }
    let body = json!({"avatar":"data:image/png;base64,iVBORw==","links":{
        "github":"github.com/me","linkedin":"https://jp.linkedin.com/in/me",
        "facebook":"https://www.facebook.com/me","x":"https://x.com/me"
    }});
    assert_eq!(w.act(&token, "/v1/profile", body).await.0, 200);
    let (_, seen, _) = w
        .send(
            Request::get(format!("/v1/listings/{listing}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let seen: Value = serde_json::from_str(&seen).unwrap();
    let author = &seen["author"];
    assert_eq!(author["name"], "seller");
    assert_eq!(author["avatar"], "data:image/png;base64,iVBORw==");
    assert_eq!(author["links"]["github"], "https://github.com/me");
    assert_eq!(author["links"]["linkedin"], "https://jp.linkedin.com/in/me");
    assert_eq!(author["listings"], 1);
    // Search results stay small: the picture only comes with a listing.
    let (_, found, _) = w
        .send(Request::get("/v1/listings").body(Body::empty()).unwrap())
        .await;
    assert!(!found.contains("iVBORw"));
}
#[tokio::test]
async fn a_report_needs_a_real_listing() {
    let w = world();
    let token = w.token("buyer").await;
    let path = "/v1/listings/nothing/report";
    assert_eq!(w.act(&token, path, json!({"text":"x"})).await.0, 404);
}
#[tokio::test]
async fn an_old_session_is_cleared_away() {
    let w = world();
    w.sign_in("seller").await;
    w.m.db()
        .execute("UPDATE sessions SET expires_at=0", [])
        .unwrap();
    w.sign_in("other").await;
    let count: i64 =
        w.m.db()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn legacy_priced_listing_expired_rental_and_refunded_license_stay_compatible() {
    let w = world();
    let seller = w.token("seller").await;
    let listing = w.listed(&seller, "# Helper v1").await;

    // 1. Simulate a legacy paid monthly listing row in production SQLite.
    {
        let c = w.m.db();
        c.execute(
            "UPDATE listings SET price_jpy = 500, plan = 'monthly' WHERE id = ?1",
            [&listing],
        )
        .unwrap();
    }

    // Old clients submitting paid or monthly publish payloads must be rejected with 400 (never silently downgraded).
    let (status, body) = w
        .act(
            &seller,
            "/v1/publish",
            json!({
                "source": "bot-1",
                "package": package("# Helper paid"),
                "summary": "Paid",
                "price_jpy": 1000,
                "plan": "buyout",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "助手市场仅支持免费分享，请升级应用后再上架");

    let (status, body) = w
        .act(
            &seller,
            "/v1/publish",
            json!({
                "source": "bot-1",
                "package": package("# Helper monthly"),
                "summary": "Monthly",
                "price_jpy": 0,
                "plan": "monthly",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "助手市场仅支持免费分享，请升级应用后再上架");

    // Legacy listing can be browsed & acquired for free.
    let buyer1 = w.token("buyer1").await;
    let (status, found) = w.device(&buyer1, "GET", "/v1/listings", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(found["listings"][0]["id"], json!(listing));
    assert!(found["listings"][0].get("price_jpy").is_none());
    assert!(found["listings"][0].get("plan").is_none());

    let (status, acquired) = w
        .act(&buyer1, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    let lic1 = acquired["license"].as_str().unwrap().to_owned();

    // Updating the legacy listing via POST /v1/publish normalizes price_jpy=0, plan='buyout'
    // and queues a pending version while keeping the old live version downloadable.
    assert_eq!(w.publish(&seller, "bot-1", "# Helper v2").await, 200);
    {
        let c = w.m.db();
        let (price, plan, live_ver, pending_count): (i64, String, String, i64) = c
            .query_row(
                "SELECT price_jpy, plan, version, \
                 (SELECT count(*) FROM versions WHERE listing=listings.id AND status='pending') \
                 FROM listings WHERE id=?1",
                [&listing],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(price, 0);
        assert_eq!(plan, "buyout");
        assert!(!live_ver.is_empty());
        assert_eq!(pending_count, 1);
    }

    // 2. Legacy expired rental license (expires_at <= now(), revoked=0) remains visible in /v1/me,
    //    counted in holders, and downloadable.
    {
        let c = w.m.db();
        c.execute(
            "UPDATE licenses SET expires_at = 1, revoked = 0 WHERE id = ?1",
            [&lic1],
        )
        .unwrap();
    }
    let (status, buyer1_me) = w.device(&buyer1, "GET", "/v1/me", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(buyer1_me["licenses"].as_array().unwrap().len(), 1);
    assert_eq!(buyer1_me["licenses"][0]["id"], json!(lic1));

    let (status, seller_me) = w.device(&seller, "GET", "/v1/me", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(seller_me["listings"][0]["holders"], 1);

    let (status, pkg) = w
        .device(
            &buyer1,
            "GET",
            &format!("/v1/licenses/{lic1}/package"),
            json!({}),
        )
        .await;
    assert_eq!(status, 200);
    assert!(pkg["package"].as_str().is_some());

    // 3. Legacy refunded license (revoked=1) can be re-acquired via /buy (revoked=0, expires_at=NULL).
    let buyer2 = w.token("buyer2").await;
    let (status, b2) = w
        .act(&buyer2, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    let lic2 = b2["license"].as_str().unwrap().to_owned();
    {
        let c = w.m.db();
        c.execute(
            "UPDATE licenses SET revoked = 1, expires_at = 1 WHERE id = ?1",
            [&lic2],
        )
        .unwrap();
    }
    let (status, reacquired) = w
        .act(&buyer2, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(reacquired["license"], json!(lic2));
    {
        let c = w.m.db();
        let (revoked, expires_at): (i64, Option<i64>) = c
            .query_row(
                "SELECT revoked, expires_at FROM licenses WHERE id = ?1",
                [&lic2],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(revoked, 0);
        assert_eq!(expires_at, None);
    }
    let (status, pkg2) = w
        .device(
            &buyer2,
            "GET",
            &format!("/v1/licenses/{lic2}/package"),
            json!({}),
        )
        .await;
    assert_eq!(status, 200);
    assert!(pkg2["package"].as_str().is_some());
}

#[tokio::test]
async fn unlisted_listing_blocks_new_acquisitions_keeps_holders_and_removed_routes_return_404() {
    let w = world();
    let seller = w.token("seller").await;
    let listing = w.listed(&seller, "# Helper").await;
    let holder = w.token("holder").await;
    let newcomer = w.token("newcomer").await;

    let (status, got) = w
        .act(&holder, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, 200);
    let license = got["license"].as_str().unwrap().to_owned();

    // Unlist the listing: new acquisitions get 404, existing holders still download 200.
    let (status, _) = w
        .act(
            &seller,
            &format!("/v1/listings/{listing}/status"),
            json!({"to": "unlisted"}),
        )
        .await;
    assert_eq!(status, 200);

    let (status, _) = w
        .act(&newcomer, &format!("/v1/listings/{listing}/buy"), json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, pkg) = w
        .device(
            &holder,
            "GET",
            &format!("/v1/licenses/{license}/package"),
            json!({}),
        )
        .await;
    assert_eq!(status, 200);
    assert!(pkg["package"].as_str().is_some());

    // All 5 removed commerce routes must return 404.
    let admin = w.sign_in("admin").await;
    for path in [
        format!("/v1/listings/{listing}/price"),
        format!("/v1/listings/{listing}/gift"),
        "/v1/gifts/TESTCODE".to_owned(),
        "/v1/orders/ord-1/refund".to_owned(),
    ] {
        let (status, _) = w.act(&seller, &path, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "expected 404 for {path}");
    }
    let (status, _) = w.form(&admin, "/admin/orders/ord-1/refund", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
