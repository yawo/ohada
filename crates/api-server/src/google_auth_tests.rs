// Tests #163 : OIDC simulé localement (découverte, JWKS, échange de
// code signés avec une clé RSA fictive), session, CSRF, scopes,
// exclusivité Bearer/cookie. Aucun appel Google réel, aucune donnée
// réelle.

use super::*;
use crate::router;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use openidconnect::core::{
    CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey,
};
use openidconnect::{
    Audience, EmptyAdditionalClaims, EndUserEmail, IssuerUrl, JsonWebKeyId, StandardClaims,
    SubjectIdentifier,
};
use serde_json::Value;
use sqlx::any::AnyPoolOptions;
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const TEST_RSA_PEM: &str = include_str!("../tests/fixtures/google-test-rsa.pem");
const TEST_RSA_N: &str = "tMDphkHLDLzDcn7MxgYwBzLRd-ymDVQ6u3FhCcFWuJBM25iOk9I2XL0voO_1NJZXIRKxSTAShIrygSSX5osAcGdmDsS4XwfBC44XCbobkwXrGzvLE7OdRV--mbPoLaf9sNamRZT1qt79q5AM07kITAj-fvXHgZ2uwOqcqcy0kBBKeNXdD3s5eXHrQr4dy6Hw5SSs5n3XCJj53X3Dq-v_X3ev8iUc0Kf1bNt5xAMmyrmZDleRyD7B6lVky1m47ETva-2op3q18PKUk5RUy3SGq9baiF1hTxQLOKpbVsRphi5HWytBE5-E1kbd_1cBEK1V7ooCExBibYNsCrXqTma21w";
const ORIGIN: &str = "https://preprod.example.test";

#[derive(Clone)]
struct MockClaims {
    subject: String,
    email: Option<String>,
    email_verified: Option<bool>,
    audience: String,
    issuer_override: Option<String>,
    expires_in: i64,
    nonce_override: Option<String>,
    tamper_signature: bool,
}

impl Default for MockClaims {
    fn default() -> Self {
        Self {
            subject: "sub-fictif-1".to_owned(),
            email: Some("personne@example.test".to_owned()),
            email_verified: Some(true),
            audience: "test-client-id".to_owned(),
            issuer_override: None,
            expires_in: 3600,
            nonce_override: None,
            tamper_signature: false,
        }
    }
}

struct MockOidc {
    issuer: String,
    claims: Arc<Mutex<MockClaims>>,
    token_requests: Arc<Mutex<Vec<HashMap<String, String>>>>,
    form_post: Arc<Mutex<bool>>,
}

fn sign_id_token(issuer: &str, nonce: &str, claims: &MockClaims) -> String {
    let now = unix_timestamp().expect("clock");
    let standard = StandardClaims::new(SubjectIdentifier::new(claims.subject.clone()))
        .set_email(claims.email.clone().map(EndUserEmail::new))
        .set_email_verified(claims.email_verified);
    let id_claims = CoreIdTokenClaims::new(
        IssuerUrl::new(
            claims
                .issuer_override
                .clone()
                .unwrap_or_else(|| issuer.to_owned()),
        )
        .expect("issuer"),
        vec![Audience::new(claims.audience.clone())],
        chrono::DateTime::from_timestamp(now + claims.expires_in, 0).expect("exp"),
        chrono::DateTime::from_timestamp(now, 0).expect("iat"),
        standard,
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(
        claims
            .nonce_override
            .clone()
            .unwrap_or_else(|| nonce.to_owned()),
    )));
    let key = CoreRsaPrivateSigningKey::from_pem(
        TEST_RSA_PEM,
        Some(JsonWebKeyId::new("test-key".to_owned())),
    )
    .expect("test key");
    let token = CoreIdToken::new(
        id_claims,
        &key,
        CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        None,
        None,
    )
    .expect("sign");
    let mut serialized = token.to_string();
    if claims.tamper_signature {
        // Altère le dernier caractère de la signature.
        let last = serialized.pop().expect("token");
        serialized.push(if last == 'A' { 'B' } else { 'A' });
    }
    serialized
}

async fn spawn_mock_oidc() -> MockOidc {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let issuer = format!("http://{addr}");
    let claims = Arc::new(Mutex::new(MockClaims::default()));
    let token_requests = Arc::new(Mutex::new(Vec::new()));
    let form_post = Arc::new(Mutex::new(true));
    let claims_loop = claims.clone();
    let requests_loop = token_requests.clone();
    let form_post_loop = form_post.clone();
    let issuer_loop = issuer.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let claims = claims_loop.clone();
            let requests = requests_loop.clone();
            let form_post = form_post_loop.clone();
            let issuer = issuer_loop.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                // Lit les en-têtes puis le corps selon Content-Length.
                let header_end = loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(pos) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
                let content_length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while buffer.len() < header_end + content_length {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                }
                let body = String::from_utf8_lossy(&buffer[header_end..]).into_owned();
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let (status, payload) = if path.ends_with("/.well-known/openid-configuration") {
                    (
                        200,
                        json!({
                            "issuer": issuer,
                            "authorization_endpoint": format!("{issuer}/authorize"),
                            "token_endpoint": format!("{issuer}/token"),
                            "jwks_uri": format!("{issuer}/jwks"),
                            "response_types_supported": ["code"],
                            "response_modes_supported": if *form_post.lock().expect("lock") {
                                vec!["query", "form_post"]
                            } else {
                                vec!["query"]
                            },
                            "subject_types_supported": ["public"],
                            "id_token_signing_alg_values_supported": ["RS256"],
                            "scopes_supported": ["openid", "email"],
                            "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
                            "claims_supported": ["sub", "email", "email_verified", "nonce"]
                        })
                        .to_string(),
                    )
                } else if path == "/jwks" {
                    (
                        200,
                        json!({"keys": [{
                            "kty": "RSA", "kid": "test-key", "use": "sig",
                            "alg": "RS256", "n": TEST_RSA_N, "e": "AQAB"
                        }]})
                        .to_string(),
                    )
                } else if path == "/token" {
                    let params: HashMap<String, String> = serde_urlencoded_parse(&body);
                    requests.lock().expect("lock").push(params.clone());
                    // Le nonce attendu est dérivé comme côté serveur :
                    // le test le fournit via le code "code:<nonce>".
                    let code = params.get("code").cloned().unwrap_or_default();
                    if code == "bad-pkce" {
                        (400, json!({"error": "invalid_grant"}).to_string())
                    } else {
                        let nonce = code.strip_prefix("code:").unwrap_or_default().to_owned();
                        let claims = claims.lock().expect("lock").clone();
                        let id_token = sign_id_token(&issuer, &nonce, &claims);
                        (
                            200,
                            json!({
                                "access_token": "google-access-token-fictif",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "scope": "openid email",
                                "id_token": id_token
                            })
                            .to_string(),
                        )
                    }
                } else {
                    (404, json!({"error": "not_found"}).to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    MockOidc {
        issuer,
        claims,
        token_requests,
        form_post,
    }
}

fn serde_urlencoded_parse(body: &str) -> HashMap<String, String> {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (urldecode(key), urldecode(value)))
        .collect()
}

fn urldecode(value: &str) -> String {
    let bytes = value.replace('+', " ").into_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let hex = if bytes[index] == b'%' && index + 2 < bytes.len() {
            u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or_default(),
                16,
            )
            .ok()
        } else {
            None
        };
        if let Some(byte) = hex {
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Fixture {
    app: axum::Router,
    pool: AnyPool,
    state: AppState,
    mock: MockOidc,
    hash_key: Vec<u8>,
}

async fn fixture() -> Fixture {
    sqlx::any::install_default_drivers();
    let pool = AnyPoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("pool");
    sqlx::raw_sql(
        "CREATE TABLE tenants (id TEXT PRIMARY KEY, name TEXT NOT NULL,
            country_code TEXT NOT NULL, created_at TEXT NOT NULL);
         INSERT INTO tenants VALUES ('tenant-a', 'Cabinet A', 'CI', 'now'),
                                    ('tenant-b', 'Cabinet B', 'TG', 'now');
         CREATE TABLE api_tokens (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
            actor TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
            scopes TEXT NOT NULL, created_at TEXT NOT NULL, revoked_at TEXT);
         CREATE TABLE api_auth_state (token_hash TEXT PRIMARY KEY,
            failures INTEGER NOT NULL, failure_window_start INTEGER NOT NULL,
            locked_until INTEGER, rate_window_start INTEGER NOT NULL,
            request_count INTEGER NOT NULL, updated_at INTEGER NOT NULL);
         CREATE TABLE audit_log (id TEXT PRIMARY KEY, tenant_id TEXT,
            actor TEXT NOT NULL, action TEXT NOT NULL, entity TEXT NOT NULL,
            entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL);",
    )
    .execute(&pool)
    .await
    .expect("schema");
    sqlx::raw_sql(include_str!("../../../migrations/0022_google_auth.sql"))
        .execute(&pool)
        .await
        .expect("migration 0022");
    let mock = spawn_mock_oidc().await;
    let hash_key = b"test-hash-key-at-least-32-bytes-long!!".to_vec();
    let google = GoogleAuth::new(test_config(&mock.issuer, ORIGIN)).expect("google");
    let state = AppState::new(pool.clone(), hash_key.clone())
        .expect("state")
        .with_google_auth(google);
    // Jeton Bearer admin tenant-a pour prouver l'exclusivité.
    let bearer_hash = hash_token(&hash_key, "ohada_bearer-test").expect("hash");
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ('tok-1', 'tenant-a', 'bearer-actor', $1, 'read,hitl,admin', 'now')",
    )
    .bind(&bearer_hash)
    .execute(&pool)
    .await
    .expect("token");
    Fixture {
        app: router(state.clone()),
        pool,
        state,
        mock,
        hash_key,
    }
}

async fn enroll(fixture: &Fixture, subject: &str, tenant: &str, scopes: &str) {
    let now = unix_timestamp().expect("clock");
    sqlx::query(
        "INSERT INTO google_identity_associations \
         (issuer, subject, tenant_id, actor, scopes, email_hint, enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, 'acteur-test', $4, NULL, 1, $5, $5)",
    )
    .bind(&fixture.mock.issuer)
    .bind(subject)
    .bind(tenant)
    .bind(scopes)
    .bind(now)
    .execute(&fixture.pool)
    .await
    .expect("enroll");
}

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1_000_000)
        .await
        .expect("body");
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn cookie_from(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            cookie
                .strip_prefix(&format!("{name}="))
                .map(|rest| rest.split(';').next().unwrap_or_default().to_owned())
        })
}

/// Démarre une transaction et renvoie (cookie tx, state, nonce, url).
async fn start_login(fixture: &Fixture) -> (String, String, String, String) {
    let (status, headers, _) = send(
        &fixture.app,
        Request::builder()
            .uri("/auth/google/start")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    let tx = cookie_from(&headers, TX_COOKIE).expect("tx cookie");
    let state_value = derive(&fixture.hash_key, "oidc-state", &tx).expect("state");
    let nonce = derive(&fixture.hash_key, "oidc-nonce", &tx).expect("nonce");
    (tx, state_value, nonce, location)
}

async fn callback(
    fixture: &Fixture,
    tx: Option<&str>,
    form: &str,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/auth/google/callback")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(tx) = tx {
        builder = builder.header(header::COOKIE, format!("{TX_COOKIE}={tx}"));
    }
    send(
        &fixture.app,
        builder.body(Body::from(form.to_owned())).expect("request"),
    )
    .await
}

async fn login(fixture: &Fixture) -> String {
    let (tx, state_value, nonce, _) = start_login(fixture).await;
    let form = format!("code=code:{nonce}&state={state_value}");
    let (status, headers, _) = callback(fixture, Some(&tx), &form).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/")
    );
    cookie_from(&headers, SESSION_COOKIE).expect("session cookie")
}

async fn me(fixture: &Fixture, cookie: Option<&str>, bearer: Option<&str>) -> (StatusCode, String) {
    let mut builder = Request::builder().uri("/me");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
    }
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let (status, _, body) = send(&fixture.app, builder.body(Body::empty()).expect("request")).await;
    (status, body)
}

#[tokio::test]
async fn google_login_happy_path_session_me_and_cookie_attrs() {
    let fixture = fixture().await;
    enroll(&fixture, "sub-fictif-1", "tenant-a", "read,hitl").await;
    let (tx, state_value, nonce, location) = start_login(&fixture).await;
    // URL d'autorisation : form_post, PKCE S256, scope openid email.
    assert!(location.contains("response_mode=form_post"), "{location}");
    assert!(
        location.contains("code_challenge_method=S256"),
        "{location}"
    );
    assert!(location.contains("scope=openid+email"), "{location}");
    assert!(location.contains(&format!("state={state_value}")));
    assert!(location.contains(&format!("nonce={nonce}")));

    let form = format!("code=code:{nonce}&state={state_value}");
    let (status, headers, body) = callback(&fixture, Some(&tx), &form).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        !body.contains("google-access-token"),
        "aucun jeton Google renvoyé"
    );
    let session = cookie_from(&headers, SESSION_COOKIE).expect("session");
    let set_cookie = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|cookie| cookie.starts_with(SESSION_COOKIE))
        .expect("set-cookie")
        .to_owned();
    assert!(set_cookie.contains("Path=/"), "{set_cookie}");
    assert!(set_cookie.contains("Secure"), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Lax"), "{set_cookie}");
    assert!(!set_cookie.contains("Domain="), "{set_cookie}");
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // Échange : PKCE verifier présent, aucun refresh demandé.
    {
        let requests = fixture.mock.token_requests.lock().expect("lock");
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains_key("code_verifier"));
        assert_eq!(
            requests[0].get("grant_type").map(String::as_str),
            Some("authorization_code")
        );
    }

    let (status, body) = me(&fixture, Some(&session), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let me_json: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(me_json["tenant_id"], "tenant-a");
    assert_eq!(me_json["auth_mode"], "google_session");
    assert_eq!(me_json["email"], "personne@example.test");
    assert!(me_json["csrf_token"]
        .as_str()
        .is_some_and(|t| t.len() == 64));
    assert!(!body.contains("google-access-token"));

    // Session stockée hachée uniquement.
    let stored: String = sqlx::query_scalar("SELECT id_hash FROM browser_sessions")
        .fetch_one(&fixture.pool)
        .await
        .expect("session row");
    assert_ne!(stored, session);

    // Journal : aucun courriel, sub en clair, code ni jeton Google.
    let audits: Vec<String> = sqlx::query_scalar(
        "SELECT action || ' ' || entity_id || ' ' || COALESCE(detail_json, '') FROM audit_log",
    )
    .fetch_all(&fixture.pool)
    .await
    .expect("audit");
    let joined = audits.join("\n");
    assert!(joined.contains("GOOGLE_LOGIN_SUCCESS"), "{joined}");
    assert!(!joined.contains("personne@example.test"), "{joined}");
    assert!(!joined.contains("sub-fictif-1"), "{joined}");
    assert!(!joined.contains("google-access-token"), "{joined}");
}

#[tokio::test]
async fn google_start_refuses_without_form_post() {
    let fixture = fixture().await;
    *fixture.mock.form_post.lock().expect("lock") = false;
    let (_, headers, _) = send(
        &fixture.app,
        Request::builder()
            .uri("/auth/google/start")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=connexion")
    );
}

#[tokio::test]
async fn google_login_refusals() {
    let fixture = fixture().await;
    enroll(&fixture, "sub-fictif-1", "tenant-a", "read").await;

    // Annulation.
    let (tx, state_value, _, _) = start_login(&fixture).await;
    let (_, headers, _) = callback(
        &fixture,
        Some(&tx),
        &format!("error=access_denied&state={state_value}"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=annule")
    );

    // Mauvais navigateur : pas de cookie de transaction.
    let (_, state_value, nonce, _) = start_login(&fixture).await;
    let (_, headers, _) = callback(
        &fixture,
        None,
        &format!("code=code:{nonce}&state={state_value}"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=connexion")
    );

    // State invalide.
    let (tx, _, nonce, _) = start_login(&fixture).await;
    let (_, headers, _) = callback(
        &fixture,
        Some(&tx),
        &format!("code=code:{nonce}&state=0000"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=connexion")
    );

    // Rejeu : même transaction deux fois.
    let (tx, state_value, nonce, _) = start_login(&fixture).await;
    let form = format!("code=code:{nonce}&state={state_value}");
    let (_, headers, _) = callback(&fixture, Some(&tx), &form).await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let (_, headers, _) = callback(&fixture, Some(&tx), &form).await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=connexion")
    );

    // PKCE refusé par le fournisseur.
    let (tx, state_value, _, _) = start_login(&fixture).await;
    let (_, headers, _) = callback(
        &fixture,
        Some(&tx),
        &format!("code=bad-pkce&state={state_value}"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=connexion")
    );
}

#[tokio::test]
async fn google_claims_refusals_and_identity_rules() {
    let fixture = fixture().await;
    enroll(&fixture, "sub-fictif-1", "tenant-a", "read").await;

    type ClaimCase = (Box<dyn Fn(&mut MockClaims)>, &'static str);
    let cases: Vec<ClaimCase> = vec![
        (Box::new(|c| c.tamper_signature = true), "connexion"),
        (
            Box::new(|c| c.issuer_override = Some("https://evil.example".into())),
            "connexion",
        ),
        (
            Box::new(|c| c.audience = "autre-client".into()),
            "connexion",
        ),
        (Box::new(|c| c.expires_in = -3600), "connexion"),
        (
            Box::new(|c| c.nonce_override = Some("mauvais-nonce".into())),
            "connexion",
        ),
        (
            Box::new(|c| c.subject = "sub-inconnu".into()),
            "non-autorise",
        ),
        // Même courriel, autre sub : jamais autorisé par le courriel.
        (Box::new(|c| c.subject = "sub-autre".into()), "non-autorise"),
        (Box::new(|c| c.email_verified = Some(false)), "non-autorise"),
    ];
    for (mutate, expected) in cases {
        {
            let mut claims = fixture.mock.claims.lock().expect("lock");
            *claims = MockClaims::default();
            mutate(&mut claims);
        }
        let (tx, state_value, nonce, _) = start_login(&fixture).await;
        let (_, headers, _) = callback(
            &fixture,
            Some(&tx),
            &format!("code=code:{nonce}&state={state_value}"),
        )
        .await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some(format!("/connexion?erreur={expected}").as_str())
        );
        assert!(cookie_from(&headers, SESSION_COOKIE).is_none_or(|v| v.is_empty()));
    }

    // Courriel modifié, même sub : toujours le même tenant.
    {
        let mut claims = fixture.mock.claims.lock().expect("lock");
        *claims = MockClaims::default();
        claims.email = Some("nouvelle-adresse@example.test".into());
    }
    let session = login(&fixture).await;
    let (status, body) = me(&fixture, Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("nouvelle-adresse@example.test"), "{body}");
    assert!(body.contains("tenant-a"), "{body}");

    // Identité désactivée : connexion refusée, session existante tuée.
    sqlx::query("UPDATE google_identity_associations SET enabled = 0")
        .execute(&fixture.pool)
        .await
        .expect("disable");
    let (status, _) = me(&fixture, Some(&session), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (tx, state_value, nonce, _) = start_login(&fixture).await;
    let (_, headers, _) = callback(
        &fixture,
        Some(&tx),
        &format!("code=code:{nonce}&state={state_value}"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=non-autorise")
    );
}

#[tokio::test]
async fn session_scopes_csrf_admin_ban_and_bearer_exclusivity() {
    let fixture = fixture().await;
    enroll(&fixture, "sub-fictif-1", "tenant-a", "read").await;
    let session = login(&fixture).await;
    let (_, body) = me(&fixture, Some(&session), None).await;
    let csrf = serde_json::from_str::<Value>(&body).expect("json")["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();

    // Écriture sous cookie sans Origin/CSRF : 403 avant handler.
    let (status, _, _) = send(
        &fixture.app,
        Request::builder()
            .method("POST")
            .uri("/auth/logout")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Mauvais Origin.
    let (status, _, _) = send(
        &fixture.app,
        Request::builder()
            .method("POST")
            .uri("/auth/logout")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .header(header::ORIGIN, "https://evil.example")
            .header(CSRF_HEADER, &csrf)
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Mauvais jeton CSRF.
    let (status, _, _) = send(
        &fixture.app,
        Request::builder()
            .method("POST")
            .uri("/auth/logout")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .header(header::ORIGIN, ORIGIN)
            .header(CSRF_HEADER, "0".repeat(64))
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Session read seule : route hitl refusée, admin refusé partout.
    for (method, uri) in [
        ("POST", "/tenants"),
        ("POST", "/auth/rotate"),
        ("PATCH", "/tenants/tenant-a/settings"),
    ] {
        let (status, _, _) = send(
            &fixture.app,
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
                .header(header::ORIGIN, ORIGIN)
                .header(CSRF_HEADER, &csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .expect("request"),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }

    // Bearer + cookie : le Bearer décide, aucun repli cookie.
    let (status, body) = me(&fixture, Some(&session), Some("ohada_bearer-test")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("bearer-actor"), "{body}");
    assert!(body.contains("\"auth_mode\":\"bearer\""), "{body}");
    // Bearer invalide + cookie valide : 401, pas de repli.
    let (status, _) = me(&fixture, Some(&session), Some("ohada_invalide")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Bearer seul inchangé.
    let (status, body) = me(&fixture, None, Some("ohada_bearer-test")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("tenant-a"), "{body}");

    // Déconnexion valide, puis session morte sur une 2e instance.
    let second_app = router(fixture.state.clone());
    let (status, headers, _) = send(
        &fixture.app,
        Request::builder()
            .method("POST")
            .uri("/auth/logout")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .header(header::ORIGIN, ORIGIN)
            .header(CSRF_HEADER, &csrf)
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(cookie_from(&headers, SESSION_COOKIE).is_some_and(|v| v.is_empty()));
    let (status, _, _) = send(
        &second_app,
        Request::builder()
            .uri("/me")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn session_expiry_and_disabled_flag() {
    let fixture = fixture().await;
    enroll(&fixture, "sub-fictif-1", "tenant-a", "read,hitl").await;
    let session = login(&fixture).await;
    sqlx::query("UPDATE browser_sessions SET expires_at = 1")
        .execute(&fixture.pool)
        .await
        .expect("expire");
    let (status, body) = me(&fixture, Some(&session), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("session expired"), "{body}");

    // Google désactivé : config publique, start redirige, cookie ignoré.
    let disabled_state =
        AppState::new(fixture.pool.clone(), fixture.hash_key.clone()).expect("state");
    let disabled_app = router(disabled_state);
    let (status, _, body) = send(
        &disabled_app,
        Request::builder()
            .uri("/auth/config")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"google_enabled\":false"), "{body}");
    let (_, headers, _) = send(
        &disabled_app,
        Request::builder()
            .uri("/auth/google/start")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/connexion?erreur=desactivee")
    );
    let (status, _, _) = send(
        &disabled_app,
        Request::builder()
            .uri("/me")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"))
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Bearer inchangé flag fermé.
    let (status, _, _) = send(
        &disabled_app,
        Request::builder()
            .uri("/me")
            .header(header::AUTHORIZATION, "Bearer ohada_bearer-test")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[test]
fn config_validation_is_strict() {
    assert!(GoogleAuthConfig::new(
        "id".into(),
        "secret".into(),
        "https://preprod.example.test",
        None,
        None
    )
    .is_ok());
    // Origine http non locale, chemin, redirect divergent, TTL hors bornes.
    for (origin, redirect, ttl) in [
        ("http://preprod.example.test", None, None),
        ("https://preprod.example.test/app", None, None),
        (
            "https://preprod.example.test",
            Some("https://autre.example.test/auth/google/callback"),
            None,
        ),
        ("https://preprod.example.test", None, Some(60)),
    ] {
        assert!(
            GoogleAuthConfig::new("id".into(), "secret".into(), origin, redirect, ttl).is_err(),
            "{origin}"
        );
    }
    assert!(!parse_google_enabled(None).expect("flag"));
    assert!(parse_google_enabled(Some("oui")).is_err());
}
