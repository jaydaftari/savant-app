#![allow(clippy::unwrap_used)]

//! Sign in with ChatGPT against a fake OpenAI (wiremock): registration on first sign-in, the
//! signed ID token, refresh (one at a time), sign-out that revokes, switching accounts, and
//! allowing plan use after declining it. Nothing here talks to OpenAI.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use savant_sync::chatgpt::{self, ChatGpt, Endpoints};
use savant_sync::secrets::{MemoryStore, SecretStore};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// A test-only RSA key (1024 bits, made for these tests) standing in for OpenAI's signing key.
const N: &str = "d38ea2d43f8b8cee2c4215ea3ab0d333cbec96461b73b1dd8af5b4736e858a5ec339dff410ac3ebd18362221a02042d4f37303fae4060e362d91ca8445dcc9ae1924515c959cedbc5c484ce07f035b1cf39a42a423f4305bb1705e7a85231f8189b20bbe2b832430287def026a9ff43ef4a25e87ae516aa4e7225c397dd3724b";
const D: &str = "a633f5ea67addbdf35b8097d85f46b48d319a0899d818c27efc6cea8ad188eb79a0a7ace44d6fd4713a15bb92d128b4ebfa0096d6efceee7536fa939b7a5186f968d2ab782b10a0d86f9352817c94b83dc81001b11621aeed63c34ae6771c5163b0483f3f4f8b9236d3bb8bd882bb8c6343cf186cda3edeb76e0801b1afb9769";
const P: &str = "fc1c82557740aba36fcddd2b862ff41a6d936d718066b7013b9726b36fa1658f477c237e45c54576913e4daa36b243bba10cdda66e82e5f200756d65c86d517f";
const Q: &str = "d6d1fe77ef25b48c482f7eeb8e690d511ce818d7e153541151ca58beacee9bbd9a6ff270ab5ed796d6b8d60210edab7dd3c798057c3bfca78a700f29a6c1ed35";

fn big(hex: &str) -> rsa::BigUint {
    rsa::BigUint::parse_bytes(hex.as_bytes(), 16).unwrap()
}

fn key() -> rsa::RsaPrivateKey {
    rsa::RsaPrivateKey::from_components(big(N), rsa::BigUint::from(65_537u32), big(D), vec![big(P), big(Q)]).unwrap()
}

/// A signed (RS256) JWT, or with `alg: none` and no real signature when `forged`.
fn jwt(claims: &Value, forged: bool) -> String {
    let header = if forged { json!({ "alg": "none" }) } else { json!({ "alg": "RS256", "kid": "test-key" }) };
    let input =
        format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
    if forged {
        return format!("{input}.forged");
    }
    let prefix: Box<[u8]> = vec![
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04,
        0x20,
    ]
    .into();
    let signature =
        key().sign(rsa::Pkcs1v15Sign { hash_len: Some(32), prefix }, &Sha256::digest(input.as_bytes())).unwrap();
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// OpenAI's discovery document and signing keys.
async fn mock_discovery(server: &MockServer) {
    let uri = server.uri();
    Mock::given(method("GET"))
        .and(path("/.well-known/openid-configuration"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issuer": "https://auth.openai.com", "jwks_uri": format!("{uri}/jwks"), "revocation_endpoint": format!("{uri}/revoke") })))
        .mount(server)
        .await;
    let n = URL_SAFE_NO_PAD.encode(big(N).to_bytes_be());
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "keys": [
            { "kty": "RSA", "kid": "test-key", "alg": "RS256", "use": "sig", "n": n, "e": "AQAB" } ] })))
        .mount(server)
        .await;
}

/// The token endpoint: answers with a signed ID token for `subject`, carrying the nonce the browser
/// was given.
struct TokenEndpoint {
    nonce: Arc<Mutex<String>>,
    subject: &'static str,
    expires_in: i64,
    plan: bool,
    forged: bool,
}

impl Respond for TokenEndpoint {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        let claims = json!({
            "iss": "https://auth.openai.com", "aud": "oaiapp_123", "sub": self.subject, "email": format!("{}@example.com", self.subject),
            "exp": chrono::Utc::now().timestamp() + 3600, "nonce": *self.nonce.lock().unwrap(),
        });
        let scope = if self.plan {
            "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke"
        } else {
            "email offline_access openid profile resource.invoke"
        };
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access-1", "token_type": "Bearer", "expires_in": self.expires_in, "refresh_token": "refresh-1",
            "id_token": jwt(&claims, self.forged), "scope": scope,
        }))
    }
}

fn token_endpoint(nonce: &Arc<Mutex<String>>, subject: &'static str) -> TokenEndpoint {
    TokenEndpoint { nonce: nonce.clone(), subject, expires_in: 3600, plan: true, forged: false }
}

/// Plays the browser, on its own thread (like a real browser, it runs alongside Savant): opens the
/// one-time start address, follows it to OpenAI's sign-in page, and answers on the loopback
/// callback with `answer` ("code=…" or "error=…"). Hands back the sign-in page's parameters.
fn browser(
    start: String,
    nonce: Arc<Mutex<String>>,
    answer: &'static str,
    issue_client: bool,
) -> std::sync::mpsc::Receiver<HashMap<String, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = url::Url::parse(&start).unwrap();
        assert_eq!(start.path(), "/start");
        let addr = start.socket_addrs(|| None).unwrap()[0];
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        write!(stream, "GET /start?{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", start.query().unwrap()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let location = response.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().trim().to_owned();
        let params: HashMap<String, String> =
            url::Url::parse(&location).unwrap().query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        *nonce.lock().unwrap() = params["nonce"].clone();
        let mut target = format!("/callback?{answer}&state={}", params["state"]);
        if issue_client {
            target.push_str("&client_id=oaiapp_123");
        }
        let _ = tx.send(params);
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
    });
    rx
}

async fn sign_in(
    chatgpt: &ChatGpt<'_>,
    nonce: &Arc<Mutex<String>>,
    issue_client: bool,
    allow_plan: bool,
) -> (chatgpt::Result<chatgpt::Status>, HashMap<String, String>, String) {
    let seen = Mutex::new(None);
    let result = chatgpt
        .sign_in("Savant", allow_plan, |start| {
            *seen.lock().unwrap() =
                Some((browser(start.to_owned(), nonce.clone(), "code=the-code", issue_client), start.to_owned()));
            Ok(())
        })
        .await;
    let (rx, start) = seen.into_inner().unwrap().unwrap();
    (result, rx.recv().unwrap(), start)
}

#[tokio::test]
async fn the_first_sign_in_registers_this_computer_and_checks_the_signature() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("client_id=oaiapp_123"))
        .and(body_string_contains("code_verifier="))
        .and(body_string_contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"))
        .respond_with(token_endpoint(&nonce, "alex"))
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));

    let (status, first, start) = sign_in(&chatgpt, &nonce, true, false).await;
    let status = status.unwrap();
    assert!(status.signed_in && status.plan);
    assert_eq!(status.email.as_deref(), Some("alex@example.com"));
    assert!(!start.contains("token") && !start.contains("client_id"), "the opened link carries nothing: {start}");
    assert_eq!(first["client_id"], "dynamic_agent_client");
    assert_eq!(first["agent_name_hint"], "Savant");
    assert_eq!(first["code_challenge_method"], "S256");
    assert!(first["scope"].contains("chatgpt.tokens.use.direct") && first["resource"] == "https://api.openai.com/v1");
    assert!(first["redirect_uri"].starts_with("http://127.0.0.1:") && first["redirect_uri"].ends_with("/callback"));
    assert!(first["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert_eq!(chatgpt.access_token().await.unwrap(), "access-1");
}

#[tokio::test]
async fn an_id_token_not_signed_by_openai_is_refused() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .respond_with(TokenEndpoint { forged: true, ..token_endpoint(&nonce, "alex") })
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));
    let (result, _, _) = sign_in(&chatgpt, &nonce, true, false).await;
    assert!(result.unwrap_err().to_string().contains("couldn't be verified"));
    assert!(!chatgpt::status(&secrets).unwrap().signed_in);
}

#[tokio::test]
async fn two_refreshes_at_once_use_the_token_once_and_both_succeed() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .respond_with(TokenEndpoint { expires_in: 60, ..token_endpoint(&nonce, "alex") })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access-2", "expires_in": 3600, "refresh_token": "refresh-2",
            "scope": "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke" })))
        .expect(1)
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));
    sign_in(&chatgpt, &nonce, true, false).await.0.unwrap();
    let (a, b) = tokio::join!(chatgpt.access_token(), chatgpt.access_token());
    assert_eq!((a.unwrap(), b.unwrap()), ("access-2".to_owned(), "access-2".to_owned()));
    assert!(chatgpt::status(&secrets).unwrap().signed_in);
}

#[tokio::test]
async fn signing_out_revokes_the_sign_in_and_another_account_can_sign_in_next() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .respond_with(token_endpoint(&nonce, "alex"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .and(body_string_contains("token=refresh-1"))
        .and(body_string_contains("token_type_hint=refresh_token"))
        .and(body_string_contains("client_id=oaiapp_123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));
    let (_, first, _) = sign_in(&chatgpt, &nonce, true, false).await;

    assert!(chatgpt.sign_out().await.unwrap(), "OpenAI confirmed");
    assert!(!chatgpt::status(&secrets).unwrap().signed_in);

    // Sam signs in on the same computer: a fresh registration, the same host, a different account.
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .respond_with(token_endpoint(&nonce, "sam"))
        .mount(&server)
        .await;
    let (status, second, _) = sign_in(&chatgpt, &nonce, true, false).await;
    assert_eq!(status.unwrap().email.as_deref(), Some("sam@example.com"));
    assert_eq!(second["client_id"], "dynamic_agent_client");
    assert!(!second.contains_key("id_token_hint"));
    assert_eq!(second["ext_agent_host_id"], first["ext_agent_host_id"]);
}

#[tokio::test]
async fn plan_use_declined_once_can_be_allowed_later() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .respond_with(TokenEndpoint { plan: false, ..token_endpoint(&nonce, "alex") })
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));
    let status = sign_in(&chatgpt, &nonce, true, false).await.0.unwrap();
    assert!(status.signed_in && !status.plan);
    assert!(chatgpt.access_token().await.is_err());

    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .respond_with(token_endpoint(&nonce, "alex"))
        .mount(&server)
        .await;
    let (status, params, start) = sign_in(&chatgpt, &nonce, false, true).await;
    assert!(status.unwrap().plan);
    assert_eq!(params["prompt"], "consent");
    assert_eq!(params["client_id"], "oaiapp_123");
    assert!(params.contains_key("id_token_hint") && !start.contains("id_token"), "the hint goes only to OpenAI");
}

#[tokio::test]
async fn a_revoked_sign_in_signs_out_but_keeps_the_registration() {
    let server = MockServer::start().await;
    mock_discovery(&server).await;
    let nonce = Arc::new(Mutex::new(String::new()));
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .respond_with(TokenEndpoint { expires_in: 60, ..token_endpoint(&nonce, "alex") })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "models": [
            { "slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list" },
            { "slug": "internal", "display_name": "Hidden", "visibility": "hide" } ] })))
        .mount(&server)
        .await;
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at(&server.uri()));
    sign_in(&chatgpt, &nonce, true, false).await.0.unwrap();
    assert!(matches!(chatgpt.access_token().await, Err(chatgpt::Error::Expired)));
    let after = chatgpt::load(&secrets).unwrap().unwrap();
    assert!(!after.signed_in() && after.client_id == "oaiapp_123" && !after.host_id.is_empty());
    // It stays out until signed in again (nothing silently refreshes it back).
    assert!(matches!(chatgpt.models().await, Err(chatgpt::Error::NotSignedIn)));
    let _ = secrets.get("chatgpt:credentials");
}

#[tokio::test]
async fn declining_or_cancelling_stops_the_sign_in() {
    let secrets = MemoryStore::default();
    let chatgpt = ChatGpt::with_endpoints(&secrets, Endpoints::all_at("http://127.0.0.1:9"));
    let nonce = Arc::new(Mutex::new(String::new()));
    let err = chatgpt
        .sign_in("Savant", false, |start| {
            browser(start.to_owned(), nonce.clone(), "error=access_denied", false);
            Ok(())
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cancelled") && err.to_string().contains("Plus or Pro"), "{err}");
    assert!(!chatgpt::status(&secrets).unwrap().signed_in);
}
