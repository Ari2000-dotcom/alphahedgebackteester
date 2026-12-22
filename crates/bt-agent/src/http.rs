use anyhow::{ensure, Result};
use serde_json::Value;
use std::time::Duration;

pub struct Http {
    client: ureq::Agent,
    server: String,
    key: String,
}

pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn problem(&self) -> String {
        let text = serde_json::from_slice::<Value>(&self.body).ok().and_then(|v| v["error"].as_str().map(String::from));
        text.unwrap_or_else(|| format!("the server answered with error {}", self.status))
    }
}

impl Http {
    pub fn new(server: &str, key: &str) -> Result<Self> {
        let server = server.trim_end_matches('/').to_string();
        let own = ["http://127.0.0.1:", "http://localhost:"].iter().any(|s| server.starts_with(s));
        ensure!(own || server.starts_with("https://"), "the server address must start with https://");
        ensure!(!key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric()), "this is not an access key");
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // The key must not follow a redirect to another address.
            .max_redirects(0)
            .max_idle_connections_per_host(64)
            .max_idle_connections(64)
            .timeout_connect(Some(Duration::from_secs(10)))
            .build();
        Ok(Self { client: config.new_agent(), server, key: format!("Bearer {key}") })
    }

    pub fn get(&self, path: &str, limit: Duration) -> Result<Answer> {
        let r = self.client.get(self.server.clone() + path).header("Authorization", &self.key).config().timeout_global(Some(limit)).build().call()?;
        Self::answer(r)
    }

    pub fn post(&self, path: &str, body: &impl serde::Serialize, limit: Duration) -> Result<Answer> {
        let r = self.client.post(self.server.clone() + path).header("Authorization", &self.key).config().timeout_global(Some(limit)).build().send_json(body)?;
        Self::answer(r)
    }

    fn answer(mut r: ureq::http::Response<ureq::Body>) -> Result<Answer> {
        let status = r.status().as_u16();
        Ok(Answer { status, body: r.body_mut().with_config().limit(200 << 20).read_to_vec()? })
    }
}
