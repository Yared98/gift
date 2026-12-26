//! Testes HTTP do login e das rotas protegidas, com um tokeninfo falso no lugar do Google.

use crate::auth::AuthConfig;
use crate::{build_router, db, AppState};
use axum::{
    body::{to_bytes, Body},
    extract::Query,
    http::{Request, StatusCode},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tower::ServiceExt;

const CLIENT: &str = "app.apps.googleusercontent.com";

async fn fake_tokeninfo(Query(q): Query<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
    let aud = match q.get("id_token").map(String::as_str) {
        Some("bom") => CLIENT,
        Some("outro-app") => "outro.apps.googleusercontent.com",
        Some("fora-do-ar") => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
        _ => return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_token" }))),
    };
    (
        StatusCode::OK,
        Json(json!({
            "aud": aud, "iss": "https://accounts.google.com", "sub": "123", "name": "Ana",
            "email": "ana@gmail.com", "email_verified": "true", "exp": "99999999999"
        })),
    )
}

async fn setup() -> (Router, Arc<AuthConfig>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/tokeninfo", listener.local_addr().unwrap());
    let google = Router::new().route("/tokeninfo", get(fake_tokeninfo));
    tokio::spawn(async move { axum::serve(listener, google).await.unwrap() });

    let auth = Arc::new(AuthConfig::for_tests(CLIENT, &url, "segredo-de-teste"));
    let state = AppState {
        pool: db::init_db(":memory:").unwrap(),
        auth: auth.clone(),
    };
    (build_router(state, Path::new("dist-inexistente")), auth)
}

async fn login(app: &Router, body: Value) -> (StatusCode, Value) {
    let req = Request::post("/api/auth/google")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn status_with(app: &Router, path: &str, token: &str) -> StatusCode {
    let req = Request::get(path)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn login_requires_a_google_token_for_this_app() {
    let (app, _) = setup().await;
    for (body, expected) in [
        (json!({ "email": "admin@local" }), StatusCode::BAD_REQUEST),
        (json!({ "email": "admin@local", "google_id": "mock-admin" }), StatusCode::BAD_REQUEST),
        (json!({ "credential": "" }), StatusCode::BAD_REQUEST),
        (json!({ "credential": "invalido", "email": "admin@local" }), StatusCode::UNAUTHORIZED),
        (json!({ "credential": "outro-app" }), StatusCode::UNAUTHORIZED),
        (json!({ "credential": "fora-do-ar" }), StatusCode::BAD_GATEWAY),
    ] {
        let (status, resp) = login(&app, body.clone()).await;
        assert_eq!(status, expected, "{body}");
        assert!(resp.get("token").is_none(), "{body}");
    }
}

#[tokio::test]
async fn valid_login_opens_only_its_own_session() {
    let (app, _) = setup().await;
    // O e-mail enviado junto é ignorado: vale o que o Google confirmou.
    let (status, resp) = login(&app, json!({ "credential": "bom", "email": "admin@local" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["user"]["email"], "ana@gmail.com");

    let token = resp["token"].as_str().unwrap();
    assert_eq!(status_with(&app, "/api/auth/me", token).await, StatusCode::OK);
    assert_eq!(status_with(&app, "/api/admin/users", token).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn forged_sessions_are_rejected() {
    let (app, auth) = setup().await;
    // O usuário 1 é o super-admin criado na inicialização.
    assert_eq!(status_with(&app, "/api/admin/users", &auth.issue_session(1)).await, StatusCode::OK);

    let other = AuthConfig::for_tests(CLIENT, "", "outro-segredo");
    for token in [
        "wishlist_sess_1_admin@local".to_string(),
        "wishlist_sess_1_".to_string(),
        "gift_v1.1.99999999999.00".to_string(),
        other.issue_session(1),
        auth.expired_session(1),
        String::new(),
    ] {
        for path in ["/api/auth/me", "/api/user/gifts", "/api/admin/users"] {
            assert_eq!(status_with(&app, path, &token).await, StatusCode::UNAUTHORIZED, "{path} {token}");
        }
    }
}
