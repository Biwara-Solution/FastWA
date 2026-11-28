use std::io::Read;
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;
use ureq::AsSendBody;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("FastWA could not be reached")]
    Unreachable,
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub retry_after: Option<u64>,
}

pub struct Stream {
    pub content_type: String,
    pub length: u64,
    pub reader: Box<dyn Read + Send>,
}

pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub stream: Option<Stream>,
    pub idempotency_key: Option<String>,
}

pub struct FastWa {
    agent: ureq::Agent,
    base_url: String,
    api_key: String,
}

impl FastWa {
    #[must_use]
    pub fn new(base_url: &str, api_key: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            base_url: base_url.to_owned(),
            api_key: api_key.to_owned(),
        }
    }

    pub fn call(&self, request: Request) -> Result<Reply, ApiError> {
        let mut builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(format!("{}{}", self.base_url, request.path))
            .header("X-Api-Key", &self.api_key)
            .header("Accept", "application/json");
        if let Some(key) = &request.idempotency_key {
            builder = builder.header("Idempotency-Key", key);
        }
        if let Some(stream) = request.stream {
            let built = builder
                .header("Content-Type", stream.content_type)
                .header("Content-Length", stream.length)
                .body(ureq::SendBody::from_owned_reader(stream.reader))
                .map_err(|_| ApiError::Unreachable)?;
            return self.run(built);
        }
        let body = match &request.body {
            Some(body) => {
                builder = builder.header("Content-Type", "application/json");
                body.to_string()
            }
            None => String::new(),
        };
        let built = builder.body(body).map_err(|_| ApiError::Unreachable)?;
        self.run(built)
    }

    fn run(&self, request: ureq::http::Request<impl AsSendBody>) -> Result<Reply, ApiError> {
        let mut response = self.agent.run(request).map_err(|_| ApiError::Unreachable)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok());
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|_| ApiError::Unreachable)?;
        Ok(Reply {
            status,
            body: serde_json::from_str(&text).unwrap_or(Value::Null),
            retry_after,
        })
    }
}
