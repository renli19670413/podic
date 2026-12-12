//! OpenAI 兼容协议：POST {base}/chat/completions，Bearer 鉴权，SSE data 行流式。
//! 请求和重试共用兼容规则，额度留空时不发送相关字段。

use super::sse::SseParser;
use super::{compat, wire};
use super::{ChatRequest, StreamOutcome, Usage};
use crate::error::Error;
use crate::settings::ProviderConfig;
use crate::Result;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct OpenAiClient {
    http: reqwest::Client,
    url: reqwest::Url,
    api_key: String,
    disable_thinking: bool,
}

fn body(host: &str, off: bool, req: &ChatRequest) -> Value {
    let opts = compat::options(host, &req.model, off);
    let mut messages = vec![];
    if let Some(sys) = &req.system {
        messages.push(json!({"role": "system", "content": sys}));
    }
    for m in &req.messages {
        messages.push(json!({"role": m.role, "content": m.content}));
    }
    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(limit) = req.max_tokens.filter(|n| *n > 0) {
        body[opts.limit] = json!(limit);
    }
    if opts.temperature {
        body["temperature"] = json!(req.temperature);
    }
    if opts.disable_thinking {
        body["thinking"] = json!({"type": "disabled"});
    }
    if let Some(effort) = opts.effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

impl OpenAiClient {
    pub fn new(cfg: &ProviderConfig) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::new(),
            url: wire::url(&cfg.base_url, "https://api.openai.com", "/chat/completions")?,
            api_key: cfg.api_key.clone(),
            disable_thinking: cfg.thinking == "off",
        })
    }

    async fn post(&self, body: &Value) -> Result<reqwest::Response> {
        wire::log_request("OpenAI", body);
        let resp = self
            .http
            .post(self.url.clone())
            .bearer_auth(&self.api_key)
            .json(body)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        Ok(resp)
    }

    pub async fn stream(
        &self,
        req: &ChatRequest,
        stop: Arc<AtomicBool>,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<StreamOutcome> {
        let mut body = body(
            self.url.host_str().unwrap_or_default(),
            self.disable_thinking,
            req,
        );
        // 每次重试必须移除一个实际存在的字段，不反向改名，避免重复请求。
        let resp = loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Other("已取消".into()));
            }
            let resp = self.post(&body).await?;
            if resp.status().is_success() {
                break resp;
            }
            let status = resp.status();
            let text = wire::error_text("OpenAI", resp, &self.api_key).await;
            if status != reqwest::StatusCode::BAD_REQUEST || !wire::adapt(&mut body, &text, true) {
                return Err(Error::Other(format!("OpenAI API [{status}]: {text}")));
            }
        };

        let mut outcome = StreamOutcome::default();
        let mut parser = SseParser::default();
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await? {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Other("已取消".into()));
            }
            for ev in parser.feed(&chunk) {
                if ev.data.trim() == "[DONE]" {
                    return Ok(outcome);
                }
                if let Ok(v) = serde_json::from_str::<Value>(&ev.data) {
                    if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                        if !delta.is_empty() {
                            outcome.text.push_str(delta);
                            on_delta(delta);
                        }
                    }
                    if let Some(u) = v.get("usage") {
                        outcome.usage = Usage {
                            input: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                            output: u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                        };
                    }
                }
            }
        }
        for ev in parser.finish() {
            if let Ok(v) = serde_json::from_str::<Value>(&ev.data) {
                if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                    outcome.text.push_str(delta);
                    on_delta(delta);
                }
            }
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 首次请求按模型选择额度且留空不发() {
        let mut req = ChatRequest {
            model: "gpt-6.1-sol".into(),
            system: None,
            messages: vec![],
            max_tokens: Some(256),
            temperature: 0.0,
        };
        for (host, model, field) in [
            ("api.openai.com", "gpt-6.1-sol", "max_completion_tokens"),
            ("gateway.example", "openai/gpt-6-sol", "max_completion_tokens"),
            ("api.deepseek.com", "deepseek-v4-flash", "max_tokens"),
            ("open.bigmodel.cn", "glm-5.3-flash", "max_tokens"),
            ("gateway.example", "custom", "max_tokens"),
        ] {
            req.model = model.into();
            for n in [None, Some(0), Some(256)] {
                req.max_tokens = n;
                let value = body(host, true, &req);
                let mut expected = json!({"messages": [], "model": model, "stream": true});
                if n == Some(256) {
                    expected[field] = json!(256);
                }
                if field == "max_tokens" {
                    expected["temperature"] = json!(0.0);
                    if host != "gateway.example" {
                        expected["thinking"] = json!({"type": "disabled"});
                    }
                }
                assert_eq!(value, expected);
            }
        }
    }
}
