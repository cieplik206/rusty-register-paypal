//! PayPal over HTTP: the Orders v2 REST API the Smart Button pays through, and the IPN postback
//! that confirms PayPal sent a notification. Every call goes through `laravel::http::client`, so a
//! test fakes PayPal with `client::fake()`. Never called inside a database transaction.

use laravel::cache;
use laravel::http::client::{self, PendingRequest, Response};
use laravel::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{Settings, ipn_verify_url};

const USER_AGENT: &str = concat!("rusty-register-paypal/", env!("CARGO_PKG_VERSION"));

/// Why a call to PayPal gave no usable answer.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("the PayPal REST app is not configured")]
    NotConfigured,
    /// The request may or may not have reached PayPal.
    #[error("PayPal could not be reached: {0}")]
    Transport(String),
    /// PayPal answered with an error.
    #[error("PayPal refused the call ({status} {name}{issue})", issue = issue.as_deref().map(|issue| format!(": {issue}")).unwrap_or_default())]
    Refused {
        status: u16,
        name: String,
        issue: Option<String>,
        debug_id: Option<String>,
    },
    /// PayPal answered with something that is not JSON.
    #[error("PayPal's answer could not be read (status {0})")]
    Unreadable(u16),
}

impl ApiError {
    /// PayPal's first issue, such as `INSTRUMENT_DECLINED` or `ORDER_ALREADY_CAPTURED`.
    pub fn issue(&self) -> Option<&str> {
        match self {
            Self::Refused { issue, .. } => issue.as_deref(),
            _ => None,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// The Smart Button's REST client.
pub struct Rest {
    base: String,
    client_id: String,
    client_secret: String,
    partner_attribution_id: Option<String>,
    timeout: std::time::Duration,
}

impl Rest {
    pub fn new(settings: &Settings) -> Result<Self, ApiError> {
        Ok(Self {
            base: settings.api_base(),
            client_id: settings.client_id.clone().ok_or(ApiError::NotConfigured)?,
            client_secret: settings.client_secret.clone().ok_or(ApiError::NotConfigured)?,
            partner_attribution_id: settings.partner_attribution_id.clone(),
            timeout: settings.timeout.into(),
        })
    }

    /// `POST /v2/checkout/orders`. `request_id` is PayPal's idempotency key: the same key gives
    /// back the order created first.
    pub async fn create_order(&self, body: &Value, request_id: &str) -> Result<Value, ApiError> {
        let request = client::post(format!("{}/v2/checkout/orders", self.base))
            .header("PayPal-Request-Id", request_id)
            .header("Prefer", "return=representation")
            .json(body);

        self.send(request).await
    }

    /// `GET /v2/checkout/orders/{id}`.
    pub async fn order(&self, id: &str) -> Result<Value, ApiError> {
        let request = client::get(format!("{}/v2/checkout/orders/{{id}}", self.base)).url_parameters([("id", id)]);

        self.send(request).await
    }

    /// `POST /v2/checkout/orders/{id}/capture`, idempotent under `request_id`.
    pub async fn capture(&self, id: &str, request_id: &str) -> Result<Value, ApiError> {
        let request = client::post(format!("{}/v2/checkout/orders/{{id}}/capture", self.base))
            .url_parameters([("id", id)])
            .header("PayPal-Request-Id", request_id)
            .header("Prefer", "return=representation")
            .body("{}", "application/json");

        self.send(request).await
    }

    async fn send(&self, request: PendingRequest) -> Result<Value, ApiError> {
        let token = self.token().await?;
        let mut request = request
            .token(token)
            .accept_json()
            .header("User-Agent", USER_AGENT)
            .timeout(self.timeout);

        if let Some(partner) = &self.partner_attribution_id {
            request = request.header("PayPal-Partner-Attribution-Id", partner);
        }

        read(request.await.map_err(|error| ApiError::Transport(error.to_string()))?)
    }

    /// An access token of the client credentials flow, cached until shortly before it expires.
    async fn token(&self) -> Result<String, ApiError> {
        let key = format!(
            "paypal:token:{}",
            &hex::encode(Sha256::digest(
                format!("{}\n{}\n{}", self.base, self.client_id, self.client_secret).as_bytes()
            ))[..32]
        );

        if let Ok(Some(token)) = cache::get::<String>(&key).await {
            return Ok(token);
        }

        let response = client::post(format!("{}/v1/oauth2/token", self.base))
            .basic_auth(&self.client_id, &self.client_secret)
            .body("grant_type=client_credentials", "application/x-www-form-urlencoded")
            .accept_json()
            .header("User-Agent", USER_AGENT)
            .timeout(self.timeout)
            .await
            .map_err(|error| ApiError::Transport(error.to_string()))?;

        let body = read(response)?;
        let token = body["access_token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or(ApiError::Unreadable(200))?
            .to_owned();
        let lifetime = body["expires_in"].as_i64().unwrap_or(0) - 300;

        if lifetime >= 60 {
            let _ = cache::put(&key, token.as_str(), lifetime.seconds()).await;
        }

        Ok(token)
    }
}

/// PayPal's answer: the decoded body, or why it is refused.
fn read(response: Response) -> Result<Value, ApiError> {
    let status = response.status().as_u16();
    let body = serde_json::from_slice::<Value>(response.bytes());

    if !response.successful() {
        let body = body.unwrap_or(Value::Null);
        let name = body["name"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("ERROR")
            .to_owned();

        return Err(ApiError::Refused {
            status,
            name,
            issue: body["details"][0]["issue"].as_str().map(str::to_owned),
            debug_id: body["debug_id"].as_str().map(str::to_owned),
        });
    }

    body.map_err(|_| ApiError::Unreadable(status))
}

/// What PayPal said of an IPN posted back to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Postback {
    Verified,
    Invalid,
}

/// Posts the IPN back to PayPal exactly as it came, after `cmd=_notify-validate`, in the
/// environment the payment was made in.
pub async fn verify_ipn(sandbox: bool, raw: &[u8], timeout: std::time::Duration) -> Result<Postback, ApiError> {
    let mut body = b"cmd=_notify-validate&".to_vec();
    body.extend_from_slice(raw);

    let response = client::post(ipn_verify_url(sandbox))
        .body(body, "application/x-www-form-urlencoded")
        .header("User-Agent", USER_AGENT)
        .timeout(timeout)
        .await
        .map_err(|error| ApiError::Transport(error.to_string()))?;

    if !response.successful() {
        return Err(ApiError::Refused {
            status: response.status().as_u16(),
            name: "IPN_POSTBACK".to_owned(),
            issue: None,
            debug_id: None,
        });
    }

    Ok(match response.text().trim() {
        "VERIFIED" => Postback::Verified,
        _ => Postback::Invalid,
    })
}
