//! HTTP transport for the Web API: bearer auth, 401 refresh-and-retry-once, 429 `Retry-After`,
//! 5xx backoff, and error classification. Endpoint code in `api/mod.rs` sits on top of this.

use super::error::{classify, is_quota_exceeded, parse_error_body, ApiError};
use crate::auth::Session;
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const API_BASE: &str = "https://api.spotify.com/v1";

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Retries for 429 and (idempotent requests only) 5xx and connection failures.
    pub max_retries: u32,
    /// First backoff step for 5xx; doubles each retry.
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// Longest `Retry-After` we are willing to sit through; longer waits become an error.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
            max_retry_after: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    /// Exponential backoff for retry number `attempt` (0-based), jittered into [d/2, d].
    pub fn backoff(&self, attempt: u32) -> Duration {
        let exp = self
            .base_delay
            .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX));
        let d = exp.min(self.max_delay);
        let mut b = [0u8; 2];
        let _ = getrandom::fill(&mut b);
        let frac = u16::from_le_bytes(b) as f64 / u16::MAX as f64; // 0..=1
        d.mul_f64(0.5 + 0.5 * frac)
    }
}

pub struct Request {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}

impl Request {
    pub fn new(method: Method, path: impl Into<String>) -> Request {
        Request {
            method,
            path: path.into(),
            query: Vec::new(),
            body: None,
        }
    }
    pub fn q(mut self, k: &str, v: impl ToString) -> Request {
        self.query.push((k.to_string(), v.to_string()));
        self
    }
    pub fn q_opt(self, k: &str, v: Option<impl ToString>) -> Request {
        match v {
            Some(v) => self.q(k, v),
            None => self,
        }
    }
    pub fn json(mut self, v: Value) -> Request {
        self.body = Some(v);
        self
    }
}

/// A successful response.
pub struct Response {
    pub status: StatusCode,
    pub body: String,
}

impl Response {
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, ApiError> {
        serde_json::from_str(&self.body).map_err(|e| ApiError::Decode(e.to_string()))
    }
}

pub struct Transport {
    http: reqwest::Client,
    base: String,
    session: Arc<Session>,
    policy: RetryPolicy,
}

fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

impl Transport {
    pub fn new(session: Arc<Session>, base: &str, policy: RetryPolicy) -> Transport {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("ViceTunes/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("reqwest client");
        Transport {
            http,
            base: base.trim_end_matches('/').to_string(),
            session,
            policy,
        }
    }

    pub async fn send(&self, req: &Request) -> Result<Response, ApiError> {
        let url = format!("{}{}", self.base, req.path);
        // POSTs (next, previous, queue add) are not idempotent: never replay them after a 5xx or a
        // dropped connection, where the server may already have acted.
        let idempotent = req.method != Method::POST;
        let mut retries = 0u32;
        let mut refreshed = false;
        loop {
            let token = self.session.access_token().await?;
            let mut rb = self
                .http
                .request(req.method.clone(), &url)
                .bearer_auth(&token)
                .query(&req.query);
            if let Some(b) = &req.body {
                rb = rb.json(b);
            } else if req.method == Method::PUT || req.method == Method::POST {
                // Spotify answers 411 to a PUT/POST without Content-Length; an explicit zero length makes
                // sure it is on the wire.
                rb = rb.header(reqwest::header::CONTENT_LENGTH, "0");
            }
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) => {
                    let retryable = e.is_connect() || e.is_timeout() || e.is_request();
                    if idempotent && retryable && retries < self.policy.max_retries {
                        log::debug!("network error ({e}); retry {}", retries + 1);
                        tokio::time::sleep(self.policy.backoff(retries)).await;
                        retries += 1;
                        continue;
                    }
                    return Err(ApiError::Network(e.without_url().to_string()));
                }
            };
            let status = resp.status();
            if status.is_success() {
                let body = resp
                    .text()
                    .await
                    .map_err(|e| ApiError::Network(e.without_url().to_string()))?;
                return Ok(Response { status, body });
            }
            let wait = retry_after(&resp);
            let body = parse_error_body(&resp.text().await.unwrap_or_default());
            match status.as_u16() {
                401 => {
                    if refreshed {
                        return Err(ApiError::Unauthorized);
                    }
                    refreshed = true;
                    self.session.force_refresh(&token).await?;
                }
                429 => {
                    if is_quota_exceeded(&body) {
                        return Err(ApiError::QuotaExceeded { retry_after: wait });
                    }
                    let w = wait.unwrap_or(Duration::from_secs(1));
                    if retries >= self.policy.max_retries || w > self.policy.max_retry_after {
                        return Err(ApiError::RateLimited { retry_after: wait });
                    }
                    log::debug!("rate limited; waiting {w:?}");
                    tokio::time::sleep(w).await;
                    retries += 1;
                }
                500..=599 if idempotent && retries < self.policy.max_retries => {
                    log::debug!("server error {status}; retry {}", retries + 1);
                    tokio::time::sleep(self.policy.backoff(retries)).await;
                    retries += 1;
                }
                s => return Err(classify(s, body)),
            }
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::{api_with, logged_in_store};
