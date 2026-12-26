use crate::auth::{AuthConfig, GoogleAuthError};
use crate::db::{self, DbPool};
use crate::models::{
    AddWhitelistPayload, AuthResponse, CreateGiftPayload, GoogleAuthPayload, InterestCategory,
    PublicUserInfo, ScrapePayload, UpdateGiftPayload, UpdateInterestsPayload, UpdateProfilePayload,
    User, UserPublicResponse,
};
use crate::scraper::scrape_product_url;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct PublicQuery {
    pub token: Option<String>,
}

fn authenticate_user_from_headers(
    headers: &HeaderMap,
    pool: &DbPool,
    auth: &AuthConfig,
) -> Result<User, StatusCode> {
    let auth_header = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");

    let token = if let Some(stripped) = auth_header.strip_prefix("Bearer ") {
        stripped.trim()
    } else {
        auth_header.trim()
    };

    let id = auth.verify_session(token).ok_or(StatusCode::UNAUTHORIZED)?;

    let conn = pool.lock().unwrap();
    match db::find_user_by_id(&conn, id) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(StatusCode::UNAUTHORIZED),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

fn authenticate_super_admin(
    headers: &HeaderMap,
    pool: &DbPool,
    auth: &AuthConfig,
) -> Result<User, StatusCode> {
    let user = authenticate_user_from_headers(headers, pool, auth)?;
    if user.role == "SUPER_ADMIN" {
        Ok(user)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

// Robots.txt
pub async fn robots_txt() -> Response {
    (
        StatusCode::OK,
        [("Content-Type", "text/plain; charset=utf-8")],
        "User-agent: *\nDisallow: /\n",
    )
        .into_response()
}

// Public: Get List by User Slug (/api/public/u/:slug?token=...)
pub async fn get_public_user_wishlist(
    State(pool): State<DbPool>,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Result<Json<UserPublicResponse>, (StatusCode, Json<serde_json::Value>)> {
    let conn = pool.lock().unwrap();

    let user = db::find_user_by_slug(&conn, &slug)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "Lista de presentes não encontrada." }))))?;

    if user.status != "APPROVED" {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Esta lista ainda não está ativa ou pública." })),
        ));
    }

    // Validate share token
    let client_token = query.token.unwrap_or_default();
    if client_token != user.share_token {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Token de acesso inválido ou ausente para esta lista." })),
        ));
    }

    let gifts = db::list_user_gifts(&conn, user.id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    let interests = db::get_user_interests(&conn, user.id)
        .unwrap_or_else(|_| db::default_interests());

    Ok(Json(UserPublicResponse {
        user: PublicUserInfo {
            name: user.name,
            slug: user.slug,
            avatar_url: user.avatar_url,
            title: user.title,
            subtitle: user.subtitle,
            theme: user.theme,
        },
        gifts,
        interests,
    }))
}

// Public: Backwards compatible endpoint (/api/public/gifts?token=...)
pub async fn get_public_default_gifts(
    State(pool): State<DbPool>,
    Query(query): Query<PublicQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let conn = pool.lock().unwrap();
    let user = db::get_default_user(&conn)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "Nenhuma lista encontrada." }))))?;

    let client_token = query.token.unwrap_or_default();
    if client_token != user.share_token {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Token de acesso inválido ou ausente." })),
        ));
    }

    let gifts = db::list_user_gifts(&conn, user.id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    let interests = db::get_user_interests(&conn, user.id)
        .unwrap_or_else(|_| db::default_interests());

    Ok(Json(json!({
        "title": user.title,
        "subtitle": user.subtitle,
        "owner_name": user.name,
        "slug": user.slug,
        "theme": user.theme,
        "gifts": gifts,
        "interests": interests,
    })))
}

// Auth: Google Login
pub async fn google_auth(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Json(payload): Json<GoogleAuthPayload>,
) -> Result<Json<AuthResponse>, (StatusCode, Json<serde_json::Value>)> {
    let credential = payload.credential.unwrap_or_default();
    if credential.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Faça login com sua conta Google." })),
        ));
    }

    let identity = auth.verify_google_token(credential.trim()).await.map_err(|e| match e {
        GoogleAuthError::Unavailable => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "Falha na comunicação com os servidores do Google." })),
        ),
        GoogleAuthError::Invalid => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Token do Google inválido ou expirado." })),
        ),
    })?;

    let admin_email_env = std::env::var("ADMIN_EMAIL").ok();

    let conn = pool.lock().unwrap();
    let user = db::handle_google_login(
        &conn,
        &identity.email,
        &identity.name,
        &identity.picture,
        &identity.sub,
        admin_email_env.as_deref(),
    )
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    let token = auth.issue_session(user.id);
    let is_first_user = user.role == "SUPER_ADMIN";

    Ok(Json(AuthResponse {
        user,
        token,
        is_first_user,
    }))
}

// Auth: Get Current Profile
pub async fn get_current_user(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    let interests = db::get_user_interests(&conn, user.id).unwrap_or_else(|_| db::default_interests());

    Ok(Json(json!({
        "user": user,
        "interests": interests,
    })))
}

// User: Update Profile (Slug, Title, Subtitle, Token, Name)
pub async fn update_user_profile(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
    Json(payload): Json<UpdateProfilePayload>,
) -> Result<Json<User>, StatusCode> {
    let current_user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();

    let updated = db::update_user_profile(&conn, current_user.id, &payload)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(updated))
}

// User: List Gifts
pub async fn get_user_gifts(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    let gifts = db::list_user_gifts(&conn, user.id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "gifts": gifts })))
}

fn normalize_category(cat: &str) -> String {
    let trimmed = cat.trim();
    if trimmed.is_empty() {
        return "Outros".to_string();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        None => "Outros".to_string(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn normalize_kind(kind: &str) -> &'static str {
    if kind == "store" {
        "store"
    } else {
        "item"
    }
}

// User: Create Gift
pub async fn create_user_gift(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
    Json(payload): Json<CreateGiftPayload>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();

    let category = normalize_category(&payload.category);

    let id = db::create_user_gift(
        &conn,
        user.id,
        normalize_kind(payload.kind.as_deref().unwrap_or_default()),
        &payload.title,
        &payload.url,
        &payload.image_url,
        payload.price,
        &payload.currency,
        payload.priority,
        &category,
        &payload.notes,
    )
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "id": id, "success": true })))
}

// User: Update Gift
pub async fn update_user_gift(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Path(gift_id): Path<i64>,
    headers: HeaderMap,
    Json(payload): Json<UpdateGiftPayload>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();

    let category = normalize_category(&payload.category);

    db::update_user_gift(
        &conn,
        gift_id,
        user.id,
        payload.kind.as_deref().map(normalize_kind),
        &payload.title,
        &payload.url,
        &payload.image_url,
        payload.price,
        &payload.currency,
        payload.priority,
        &category,
        &payload.notes,
    )
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// User: Delete Gift
pub async fn delete_user_gift(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Path(gift_id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();

    db::delete_user_gift(&conn, gift_id, user.id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// User: Get Interests
pub async fn get_user_interests(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
) -> Result<Json<Vec<InterestCategory>>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    let interests = db::get_user_interests(&conn, user.id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(interests))
}

// User: Update Interests
pub async fn update_user_interests(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
    Json(payload): Json<UpdateInterestsPayload>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let user = authenticate_user_from_headers(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();

    db::update_user_interests(&conn, user.id, &payload.interests)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// Scrape Link (signed-in users only: it makes the server fetch a URL)
pub async fn scrape_link(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
    Json(payload): Json<ScrapePayload>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    authenticate_user_from_headers(&headers, &pool, &auth).map_err(|status| {
        (
            status,
            Json(json!({ "error": "Entre na sua conta para buscar dados do link." })),
        )
    })?;

    match scrape_product_url(&payload.url).await {
        Ok(data) => Ok(Json(json!(data))),
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e })),
        )),
    }
}

// ==========================================
// SUPER-ADMIN ENDPOINTS
// ==========================================

// Super Admin: List All Users (Pending + Approved)
pub async fn admin_list_users(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    let users = db::list_all_users(&conn).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "users": users })))
}

// Super Admin: Approve User Request
pub async fn admin_approve_user(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Path(user_id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    db::set_user_status(&conn, user_id, "APPROVED").map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// Super Admin: Reject User Request
pub async fn admin_reject_user(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Path(user_id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    db::set_user_status(&conn, user_id, "REJECTED").map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// Super Admin: List Whitelist
pub async fn admin_list_whitelist(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    let list = db::list_whitelist(&conn).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "whitelist": list })))
}

// Super Admin: Add to Whitelist
pub async fn admin_add_whitelist(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    headers: HeaderMap,
    Json(payload): Json<AddWhitelistPayload>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    db::add_to_whitelist(&conn, &payload.email).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

// Super Admin: Remove from Whitelist
pub async fn admin_remove_whitelist(
    State(pool): State<DbPool>,
    State(auth): State<Arc<AuthConfig>>,
    Path(email): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = authenticate_super_admin(&headers, &pool, &auth)?;
    let conn = pool.lock().unwrap();
    db::remove_from_whitelist(&conn, &email).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(json!({ "success": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn scrape_status(token: Option<&str>, pool: &DbPool, auth: &Arc<AuthConfig>) -> StatusCode {
        let mut headers = HeaderMap::new();
        if let Some(token) = token {
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        let payload = ScrapePayload {
            url: "http://127.0.0.1/".to_string(),
        };
        scrape_link(State(pool.clone()), State(auth.clone()), headers, Json(payload))
            .await
            .unwrap_err()
            .0
    }

    #[tokio::test]
    async fn scrape_requires_signed_in_user() {
        let pool = db::init_db(":memory:").unwrap();
        let auth = Arc::new(AuthConfig::for_tests("app", "", "segredo-de-teste"));
        let user = {
            let conn = pool.lock().unwrap();
            db::handle_google_login(&conn, "ana@example.com", "Ana", "", "g1", None).unwrap()
        };

        assert_eq!(scrape_status(None, &pool, &auth).await, StatusCode::UNAUTHORIZED);
        assert_eq!(
            scrape_status(Some("invalido"), &pool, &auth).await,
            StatusCode::UNAUTHORIZED
        );
        // Signed in: gets past authentication and is refused for the address
        let token = auth.issue_session(user.id);
        assert_eq!(
            scrape_status(Some(&token), &pool, &auth).await,
            StatusCode::BAD_REQUEST
        );
    }
}
