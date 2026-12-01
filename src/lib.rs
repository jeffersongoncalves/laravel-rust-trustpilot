//! Trustpilot REST API client for Laravel for Rust.
//!
//! Public endpoints are signed with the `apikey` header; private ones with an OAuth
//! client-credentials bearer token minted from the key + secret and cached until shortly
//! before it expires.

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::client::{self, PendingRequest};
use serde_json::{Map, Value, json};

/// Package config, read from `TRUSTPILOT_*` env vars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustpilotConfig {
    /// `TRUSTPILOT_API_KEY` — authenticates every public endpoint.
    pub api_key: Option<String>,
    /// `TRUSTPILOT_API_SECRET` — only the private endpoints need it.
    pub api_secret: Option<String>,
    /// `TRUSTPILOT_BUSINESS_UNIT_ID` — default for methods called without an id.
    pub business_unit_id: Option<String>,
    /// `TRUSTPILOT_BASE_URL`, default `https://api.trustpilot.com/v1`.
    pub base_url: String,
}

impl Default for TrustpilotConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            api_secret: None,
            business_unit_id: None,
            base_url: "https://api.trustpilot.com/v1".into(),
        }
    }
}

/// A failed call: missing config, a non-2xx answer, or a transport failure.
#[derive(Debug)]
pub enum TrustpilotError {
    Config(&'static str),
    Api { status: u16, message: String },
    Http(client::Error),
}

impl fmt::Display for TrustpilotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) => f.write_str(message),
            Self::Api { status, message } => {
                write!(f, "Trustpilot API error ({status}): {message}")
            }
            Self::Http(error) => write!(f, "Trustpilot request failed: {error}"),
        }
    }
}

impl std::error::Error for TrustpilotError {}

pub type Result<T> = std::result::Result<T, TrustpilotError>;

/// Which credentials a call uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    ApiKey,
    Bearer,
}

/// Thin client for the Trustpilot REST API.
#[derive(Debug, Default)]
pub struct Trustpilot {
    config: TrustpilotConfig,
    // ponytail: per-process token cache; move to laravel cache if several processes share a token budget.
    token: Mutex<Option<(String, Instant)>>,
}

impl Trustpilot {
    #[must_use]
    pub fn new(config: TrustpilotConfig) -> Self {
        Self {
            config,
            token: Mutex::default(),
        }
    }

    fn base_url(&self) -> &str {
        self.config.base_url.trim_end_matches('/')
    }

    /// The explicit id, else the configured default.
    ///
    /// # Errors
    ///
    /// When neither is set.
    pub fn business_unit_id(&self, id: Option<&str>) -> Result<String> {
        id.or(self.config.business_unit_id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or(TrustpilotError::Config(
                "No business unit id given and trustpilot business_unit_id is not configured.",
            ))
    }

    /// The OAuth access token for private endpoints, minted once and cached.
    ///
    /// # Errors
    ///
    /// When the secret is missing or Trustpilot rejects the credentials.
    ///
    /// # Panics
    ///
    /// When the token lock is poisoned.
    pub async fn access_token(&self) -> Result<String> {
        if let Some((token, expires)) = self.token.lock().expect("token lock").clone()
            && Instant::now() < expires
        {
            return Ok(token);
        }
        let secret = self
            .config
            .api_secret
            .as_deref()
            .filter(|secret| !secret.is_empty())
            .ok_or(TrustpilotError::Config(
                "trustpilot api_secret is required for the private Trustpilot endpoints.",
            ))?;
        let request = PendingRequest::new()
            .accept_json()
            .basic_auth(self.config.api_key.as_deref().unwrap_or_default(), secret)
            .post(format!(
                "{}/oauth/oauth-business-users-for-applications/accesstoken",
                self.base_url()
            ))
            .form([("grant_type", "client_credentials")]);
        let data = send(request).await?;
        let token = data["access_token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| TrustpilotError::Api {
                status: 200,
                message: error_message(&data, "Trustpilot returned no access token."),
            })?
            .to_owned();
        // `expires_in` comes as a string of seconds; keep a 60s safety margin.
        let lifetime = data["expires_in"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| data["expires_in"].as_u64())
            .unwrap_or(3600);
        let ttl = Duration::from_secs(lifetime.saturating_sub(60).max(60));
        *self.token.lock().expect("token lock") = Some((token.clone(), Instant::now() + ttl));
        Ok(token)
    }

    async fn http(&self, auth: Auth) -> Result<PendingRequest> {
        let request = PendingRequest::new()
            .base_url(self.base_url())
            .accept_json();
        Ok(match auth {
            Auth::Bearer => request.token(self.access_token().await?),
            Auth::ApiKey => {
                request.header("apikey", self.config.api_key.as_deref().unwrap_or_default())
            }
        })
    }

    /// # Errors
    ///
    /// See [`TrustpilotError`].
    pub async fn get(&self, uri: &str, query: Value, auth: Auth) -> Result<Value> {
        let request = self.http(auth).await?.get(uri);
        send(with_query(request, query)).await
    }

    /// # Errors
    ///
    /// See [`TrustpilotError`].
    pub async fn post(&self, uri: &str, body: Value, auth: Auth) -> Result<Value> {
        send(self.http(auth).await?.post(uri).json(body)).await
    }

    /// # Errors
    ///
    /// See [`TrustpilotError`].
    pub async fn put(&self, uri: &str, body: Value, auth: Auth) -> Result<Value> {
        send(self.http(auth).await?.put(uri).json(body)).await
    }

    /// `DELETE` with its parameters in the query string, as Trustpilot expects.
    ///
    /// # Errors
    ///
    /// See [`TrustpilotError`].
    pub async fn delete(&self, uri: &str, query: Value, auth: Auth) -> Result<Value> {
        let request = self.http(auth).await?.delete(uri);
        send(with_query(request, query)).await
    }

    #[must_use]
    pub fn business_units(&self) -> BusinessUnits<'_> {
        BusinessUnits(self)
    }

    #[must_use]
    pub fn reviews(&self) -> Reviews<'_> {
        Reviews(self)
    }

    #[must_use]
    pub fn invitations(&self) -> Invitations<'_> {
        Invitations(self)
    }

    #[must_use]
    pub fn tags(&self) -> Tags<'_> {
        Tags(self)
    }
}

fn with_query(request: PendingRequest, query: Value) -> PendingRequest {
    match query {
        Value::Object(map) if !map.is_empty() => request.query(map),
        _ => request,
    }
}

async fn send(request: PendingRequest) -> Result<Value> {
    let response = request.send().await.map_err(TrustpilotError::Http)?;
    let body: Value = response.json().unwrap_or(Value::Null);
    if response.failed() {
        let fallback = response.text();
        return Err(TrustpilotError::Api {
            status: response.status().as_u16(),
            message: error_message(&body, &fallback),
        });
    }
    Ok(if body.is_null() { json!({}) } else { body })
}

fn error_message(body: &Value, fallback: &str) -> String {
    ["message", "error_description", "error"]
        .iter()
        .find_map(|key| body[key].as_str())
        .map_or_else(|| fallback.to_owned(), str::to_owned)
}

/// Drop `null` values (PHP's `array_filter(..., !== null)`).
fn compact(value: Value) -> Value {
    let map: Map<String, Value> = value
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(map)
}

/// Business unit lookups.
pub struct BusinessUnits<'a>(&'a Trustpilot);

#[allow(clippy::missing_errors_doc)]
impl BusinessUnits<'_> {
    pub async fn search(&self, query: &str, limit: u32) -> Result<Value> {
        self.0
            .get(
                "/business-units/search",
                json!({ "query": query, "limit": limit }),
                Auth::ApiKey,
            )
            .await
    }
    pub async fn get(&self, id: Option<&str>) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        self.0
            .get(&format!("/business-units/{id}"), Value::Null, Auth::ApiKey)
            .await
    }
    pub async fn profile(&self, id: Option<&str>) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        self.0
            .get(
                &format!("/business-units/{id}/profileinfo"),
                Value::Null,
                Auth::ApiKey,
            )
            .await
    }
    pub async fn categories(&self, id: Option<&str>) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        self.0
            .get(
                &format!("/business-units/{id}/categories"),
                Value::Null,
                Auth::ApiKey,
            )
            .await
    }
    pub async fn web_links(&self, locale: &str, id: Option<&str>) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        self.0
            .get(
                &format!("/business-units/{id}/web-links"),
                json!({ "locale": locale }),
                Auth::ApiKey,
            )
            .await
    }
}

/// Public and private reviews, and replies.
pub struct Reviews<'a>(&'a Trustpilot);

#[allow(clippy::missing_errors_doc)]
impl Reviews<'_> {
    pub async fn list(
        &self,
        id: Option<&str>,
        per_page: u32,
        order_by: &str,
        stars: Option<u8>,
        language: Option<&str>,
    ) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        let query = compact(
            json!({ "perPage": per_page, "orderBy": order_by, "stars": stars, "language": language }),
        );
        self.0
            .get(
                &format!("/business-units/{id}/reviews"),
                query,
                Auth::ApiKey,
            )
            .await
    }
    pub async fn get(&self, review_id: &str) -> Result<Value> {
        self.0
            .get(&format!("/reviews/{review_id}"), Value::Null, Auth::ApiKey)
            .await
    }
    pub async fn latest(&self, count: u32) -> Result<Value> {
        self.0
            .get("/reviews/latest", json!({ "count": count }), Auth::ApiKey)
            .await
    }
    pub async fn private(
        &self,
        id: Option<&str>,
        per_page: u32,
        stars: Option<u8>,
    ) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        let query = compact(json!({ "perPage": per_page, "stars": stars }));
        self.0
            .get(
                &format!("/private/business-units/{id}/reviews"),
                query,
                Auth::Bearer,
            )
            .await
    }
    pub async fn reply(&self, review_id: &str, message: &str) -> Result<Value> {
        self.0
            .post(
                &format!("/private/reviews/{review_id}/reply"),
                json!({ "message": message }),
                Auth::Bearer,
            )
            .await
    }
    pub async fn delete_reply(&self, review_id: &str) -> Result<Value> {
        self.0
            .delete(
                &format!("/private/reviews/{review_id}/reply"),
                Value::Null,
                Auth::Bearer,
            )
            .await
    }
}

/// Service review invitations.
pub struct Invitations<'a>(&'a Trustpilot);

#[allow(clippy::missing_errors_doc)]
impl Invitations<'_> {
    /// Email invitation. `attributes` (an object) is merged into the body.
    pub async fn create(
        &self,
        email: &str,
        name: &str,
        reference: &str,
        redirect_uri: &str,
        attributes: Value,
        id: Option<&str>,
    ) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        let mut body = json!({
            "consumerEmail": email, "consumerName": name,
            "referenceNumber": reference, "redirectUri": redirect_uri,
        });
        if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), attributes) {
            target.extend(extra);
        }
        self.0
            .post(
                &format!("/private/business-units/{id}/email-invitations"),
                body,
                Auth::Bearer,
            )
            .await
    }
    pub async fn link(
        &self,
        email: &str,
        name: &str,
        reference: &str,
        redirect_uri: &str,
        id: Option<&str>,
    ) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        let body = json!({ "email": email, "name": name, "referenceId": reference, "redirectUri": redirect_uri });
        self.0
            .post(
                &format!("/private/business-units/{id}/invitation-links"),
                body,
                Auth::Bearer,
            )
            .await
    }
    pub async fn templates(&self, id: Option<&str>) -> Result<Value> {
        let id = self.0.business_unit_id(id)?;
        self.0
            .get(
                &format!("/private/business-units/{id}/templates"),
                Value::Null,
                Auth::Bearer,
            )
            .await
    }
}

/// Review tags (private).
pub struct Tags<'a>(&'a Trustpilot);

#[allow(clippy::missing_errors_doc)]
impl Tags<'_> {
    pub async fn get(&self, review_id: &str) -> Result<Value> {
        self.0
            .get(
                &format!("/private/reviews/{review_id}/tags"),
                Value::Null,
                Auth::Bearer,
            )
            .await
    }
    pub async fn add(&self, review_id: &str, group: &str, value: &str) -> Result<Value> {
        let body = json!({ "tags": [{ "group": group, "value": value }] });
        self.0
            .put(
                &format!("/private/reviews/{review_id}/tags"),
                body,
                Auth::Bearer,
            )
            .await
    }
    pub async fn remove(&self, review_id: &str, group: &str, value: &str) -> Result<Value> {
        let query = json!({ "group": group, "value": value });
        self.0
            .delete(
                &format!("/private/reviews/{review_id}/tags"),
                query,
                Auth::Bearer,
            )
            .await
    }
}

/// Reads `TRUSTPILOT_*` env vars and registers a shared [`Trustpilot`] client.
pub struct TrustpilotServiceProvider;

impl ServiceProvider for TrustpilotServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.set(TrustpilotConfig {
            api_key: env.get("TRUSTPILOT_API_KEY"),
            api_secret: env.get("TRUSTPILOT_API_SECRET"),
            business_unit_id: env.get("TRUSTPILOT_BUSINESS_UNIT_ID"),
            base_url: env
                .get("TRUSTPILOT_BASE_URL")
                .unwrap_or_else(|| TrustpilotConfig::default().base_url),
        });
    }

    fn register(&self, app: &mut Registrar) {
        let config = app.config().section::<TrustpilotConfig>().clone();
        app.instance(Trustpilot::new(config));
    }
}
