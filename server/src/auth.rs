//! Verificação do login Google e tokens de sessão assinados.

use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::Value;
use sha2::Sha256;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

/// Client ID público do app. Deve ser o mesmo valor padrão usado em client/src/components/AuthModal.tsx.
const DEFAULT_GOOGLE_CLIENT_ID: &str =
    "505681709545-koqgstp53tb9c4oviddsqg34m8auhhtg.apps.googleusercontent.com";
const GOOGLE_TOKENINFO_URL: &str = "https://oauth2.googleapis.com/tokeninfo";
const SESSION_PREFIX: &str = "gift_v1";
const SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const MIN_SECRET_LEN: usize = 32;

pub struct AuthConfig {
    google_client_ids: Vec<String>,
    tokeninfo_url: String,
    session_secret: Vec<u8>,
    http: reqwest::Client,
}

#[derive(Debug, PartialEq)]
pub struct GoogleIdentity {
    pub email: String,
    pub name: String,
    pub picture: String,
    pub sub: String,
}

#[derive(Debug, PartialEq)]
pub enum GoogleAuthError {
    /// O Google não respondeu ou respondeu com erro interno.
    Unavailable,
    /// O token não é válido para este app.
    Invalid,
}

#[derive(Debug, Default, Deserialize)]
struct GoogleClaims {
    #[serde(default)]
    aud: String,
    #[serde(default)]
    iss: String,
    #[serde(default)]
    sub: String,
    #[serde(default)]
    email: String,
    // O tokeninfo devolve estes dois campos como texto; o JWT original usa bool e número.
    #[serde(default)]
    email_verified: Value,
    #[serde(default)]
    exp: Value,
    name: Option<String>,
    picture: Option<String>,
}

impl AuthConfig {
    pub fn from_env(data_dir: &str) -> Result<Self, Box<dyn std::error::Error>> {
        // O Client ID padrão é o que a imagem publicada usa no frontend; por isso continua
        // aceito mesmo quando GOOGLE_CLIENT_ID aponta para outro app.
        let mut google_client_ids = vec![DEFAULT_GOOGLE_CLIENT_ID.to_string()];
        google_client_ids.extend(
            non_empty_env("GOOGLE_CLIENT_ID").filter(|id| id != DEFAULT_GOOGLE_CLIENT_ID),
        );

        let session_secret = match non_empty_env("SESSION_SECRET") {
            Some(secret) if secret.len() < MIN_SECRET_LEN => {
                return Err(format!(
                    "SESSION_SECRET precisa ter pelo menos {} caracteres",
                    MIN_SECRET_LEN
                )
                .into());
            }
            Some(secret) => secret.into_bytes(),
            None => load_or_create_secret(&Path::new(data_dir).join("session_secret"))?,
        };

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;

        Ok(Self {
            google_client_ids,
            tokeninfo_url: GOOGLE_TOKENINFO_URL.to_string(),
            session_secret,
            http,
        })
    }

    /// Pede ao Google que valide a assinatura do ID token e confere se ele foi emitido para este app.
    pub async fn verify_google_token(&self, credential: &str) -> Result<GoogleIdentity, GoogleAuthError> {
        let resp = self
            .http
            .get(&self.tokeninfo_url)
            .query(&[("id_token", credential)])
            .send()
            .await
            .map_err(|e| {
                // without_url: a URL contém o token do usuário.
                tracing::error!("Erro ao validar token Google: {}", e.without_url());
                GoogleAuthError::Unavailable
            })?;

        if resp.status().is_server_error() {
            return Err(GoogleAuthError::Unavailable);
        }
        if !resp.status().is_success() {
            return Err(GoogleAuthError::Invalid);
        }

        let claims: GoogleClaims = resp.json().await.map_err(|e| {
            tracing::error!("Erro ao decodificar tokeninfo do Google: {}", e.without_url());
            GoogleAuthError::Invalid
        })?;

        validate_claims(claims, &self.google_client_ids, now_secs())
    }

    pub fn issue_session(&self, user_id: i64) -> String {
        self.sign_session(user_id, now_secs().saturating_add(SESSION_TTL_SECS))
    }

    /// Devolve o id do usuário somente se a assinatura conferir e o token não tiver expirado.
    pub fn verify_session(&self, token: &str) -> Option<i64> {
        let (payload, signature) = token.rsplit_once('.')?;
        let signature = hex::decode(signature).ok()?;
        self.mac(payload).verify_slice(&signature).ok()?;

        let mut parts = payload.split('.');
        let (prefix, id, exp) = (parts.next()?, parts.next()?, parts.next()?);
        if prefix != SESSION_PREFIX || parts.next().is_some() {
            return None;
        }
        if exp.parse::<u64>().ok()? <= now_secs() {
            return None;
        }
        id.parse().ok()
    }

    fn sign_session(&self, user_id: i64, exp: u64) -> String {
        let payload = format!("{}.{}.{}", SESSION_PREFIX, user_id, exp);
        let signature = hex::encode(self.mac(&payload).finalize().into_bytes());
        format!("{}.{}", payload, signature)
    }

    fn mac(&self, payload: &str) -> HmacSha256 {
        let mut mac = HmacSha256::new_from_slice(&self.session_secret)
            .expect("HMAC aceita chaves de qualquer tamanho");
        mac.update(payload.as_bytes());
        mac
    }
}

fn validate_claims(
    claims: GoogleClaims,
    client_ids: &[String],
    now: u64,
) -> Result<GoogleIdentity, GoogleAuthError> {
    if claims.aud.is_empty() || !client_ids.contains(&claims.aud) {
        tracing::warn!("Login recusado: token emitido para outro app (aud={:?})", claims.aud);
        return Err(GoogleAuthError::Invalid);
    }
    if !matches!(claims.iss.as_str(), "accounts.google.com" | "https://accounts.google.com") {
        return Err(GoogleAuthError::Invalid);
    }

    let exp = claims
        .exp
        .as_u64()
        .or_else(|| claims.exp.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    if exp <= now {
        return Err(GoogleAuthError::Invalid);
    }

    let email_verified =
        claims.email_verified.as_bool() == Some(true) || claims.email_verified.as_str() == Some("true");
    let email = claims.email.trim().to_lowercase();
    if !email_verified || !email.contains('@') || claims.sub.is_empty() {
        return Err(GoogleAuthError::Invalid);
    }

    let name = claims
        .name
        .unwrap_or_else(|| email.split('@').next().unwrap_or("Amigo").to_string());

    Ok(GoogleIdentity {
        name,
        picture: claims.picture.unwrap_or_default(),
        sub: claims.sub,
        email,
    })
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX) // relógio inválido: trata tudo como expirado
}

/// Lê o segredo salvo na pasta de dados ou gera um novo na primeira execução.
fn load_or_create_secret(path: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if path.exists() {
        let secret = std::fs::read_to_string(path)?.trim().to_string();
        if secret.len() < MIN_SECRET_LEN {
            return Err(format!("Segredo de sessão inválido em {}", path.display()).into());
        }
        return Ok(secret.into_bytes());
    }

    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("Falha ao gerar segredo de sessão: {}", e))?;
    let secret = hex::encode(bytes);

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(secret.as_bytes())?;
    tracing::info!("Segredo de sessão gerado em {}", path.display());

    Ok(secret.into_bytes())
}

#[cfg(test)]
impl AuthConfig {
    pub fn for_tests(client_id: &str, tokeninfo_url: &str, secret: &str) -> Self {
        Self {
            google_client_ids: vec![client_id.to_string()],
            tokeninfo_url: tokeninfo_url.to_string(),
            session_secret: secret.as_bytes().to_vec(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }

    pub fn expired_session(&self, user_id: i64) -> String {
        self.sign_session(user_id, now_secs() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CLIENT: &str = "app.apps.googleusercontent.com";
    const OTHER_CLIENT: &str = "configurado.apps.googleusercontent.com";

    fn check(overrides: Value) -> Result<GoogleIdentity, GoogleAuthError> {
        let mut claims = json!({
            "aud": CLIENT, "iss": "https://accounts.google.com", "sub": "123",
            "email": "Ana@Gmail.com", "email_verified": "true", "exp": "2000", "name": "Ana"
        });
        for (k, v) in overrides.as_object().unwrap() {
            claims[k] = v.clone();
        }
        validate_claims(serde_json::from_value(claims).unwrap(), &[OTHER_CLIENT.to_string(), CLIENT.to_string()], 1000)
    }

    #[test]
    fn accepts_valid_claims() {
        let id = check(json!({})).unwrap();
        assert_eq!((id.email.as_str(), id.sub.as_str()), ("ana@gmail.com", "123"));
        assert!(check(json!({ "email_verified": true, "exp": 2000 })).is_ok());
        assert!(check(json!({ "aud": OTHER_CLIENT })).is_ok());
    }

    #[test]
    fn rejects_invalid_claims() {
        for bad in [
            json!({ "aud": "outro-app.apps.googleusercontent.com" }),
            json!({ "aud": "" }),
            json!({ "iss": "https://evil.example" }),
            json!({ "exp": "1000" }),
            json!({ "exp": null }),
            json!({ "email_verified": "false" }),
            json!({ "email_verified": null }),
            json!({ "email": "" }),
            json!({ "sub": "" }),
        ] {
            assert_eq!(check(bad.clone()), Err(GoogleAuthError::Invalid), "{bad}");
        }
    }

    #[test]
    fn session_rejects_tampering() {
        let auth = AuthConfig::for_tests(CLIENT, "", "segredo-a");
        let token = auth.issue_session(7);
        assert_eq!(auth.verify_session(&token), Some(7));

        let other = AuthConfig::for_tests(CLIENT, "", "segredo-b");
        assert_eq!(other.verify_session(&token), None);
        assert_eq!(auth.verify_session(&token.replacen(".7.", ".1.", 1)), None);
        assert_eq!(auth.verify_session(&auth.expired_session(7)), None);
        assert_eq!(auth.verify_session(token.rsplit_once('.').unwrap().0), None);
        for junk in ["", ".", "wishlist_sess_1_admin@local", "gift_v1.1.99999999999."] {
            assert_eq!(auth.verify_session(junk), None, "{junk}");
        }
    }

    #[test]
    fn secret_is_generated_once_and_reused() {
        let dir = std::env::temp_dir().join(format!("gift-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session_secret");
        let first = load_or_create_secret(&path).unwrap();
        let second = load_or_create_secret(&path).unwrap();
        std::fs::write(&path, "curto").unwrap();
        let short = load_or_create_secret(&path).is_err();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(first.len(), 64);
        assert_eq!(first, second);
        assert!(short);
    }
}
