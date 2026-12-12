//! Anthropic 协议：POST {base}/v1/messages，x-api-key + anthropic-version，SSE 事件流。
//! 文本增量只取 content_block_delta 的 text_delta；message_stop 结束（无 [DONE]）。

use super::sse::SseParser;
use super::wire;
use super::{ChatRequest, StreamOutcome, Usage};
use crate::error::Error;
use crate::settings::ProviderConfig;
use crate::Result;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct AnthropicClient {
    http: reqwest::Client,
    url: reqwest::Url,
    api_key: String,
    disable_thinking: bool,
}

impl AnthropicClient {
    pub fn new(cfg: &ProviderConfig) -> Result<Self> {
        let url = wire::url(&cfg.base_url, "https://api.anthropic.com", "/messages")?;
        Ok(Self {
            http: reqwest::Client::new(),
            url,
            api_key: cfg.api_key.clone(),
            disable_thinking: cfg.thinking == "off",
        })
    }

    async fn post(&self, body: &Value, use_bearer: bool) -> Result<reqwest::Response> {
        wire::log_request("Anthropic", body);
        let mut req = self
            .http
            .post(self.url.clone())
            .header("anthropic-version", "2023-06-01")
            .json(body);
        req = if use_bearer {
            req.header("Authorization", format!("Bearer {}", self.api_key))
        } else {
            req.header("x-api-key", &self.api_key)
        };
        Ok(req.send().await.map_err(reqwest::Error::without_url)?)
    }

    pub async fn stream(
        &self,
        req: &ChatRequest,
        stop: Arc<AtomicBool>,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<StreamOutcome> {
        let mut messages = vec![];
        for m in &req.messages {
            messages.push(json!({"role": m.role, "content": m.content}));
        }
        let limit = req
            .max_tokens
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::Other("Anthropic Messages 需要正数输出额度".into()))?;
        let mut body = json!({
            "model": req.model,
            "max_tokens": limit,
            "stream": true,
            "messages": messages,
        });
        if let Some(sys) = &req.system {
            body["system"] = json!(sys);
        }
        if req.temperature != 1.0 {
            body["temperature"] = json!(req.temperature);
        }
        if self.disable_thinking {
            body["thinking"] = json!({"type": "disabled"});
        }

        let mut use_bearer = false;
        let resp = loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Other("已取消".into()));
            }
            let resp = self.post(&body, use_bearer).await?;
            let status = resp.status();
            if status.is_success() {
                break resp;
            }
            let text = wire::error_text("Anthropic", resp, &self.api_key).await;
            // 部分兼容网关只支持 Bearer，每个请求最多切换一次。
            if matches!(
                status,
                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
            ) && !use_bearer
            {
                use_bearer = true;
                continue;
            }
            if status != reqwest::StatusCode::BAD_REQUEST || !wire::adapt(&mut body, &text, false) {
                return Err(Error::Other(format!("Anthropic API [{status}]: {text}")));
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
                if self.handle_event(&ev, &mut outcome, on_delta) {
                    return Ok(outcome);
                }
            }
        }
        for ev in parser.finish() {
            if self.handle_event(&ev, &mut outcome, on_delta) {
                break;
            }
        }
        Ok(outcome)
    }

    /// 返回 true = 流已结束（收到 message_stop）
    fn handle_event(
        &self,
        ev: &super::sse::SseEvent,
        outcome: &mut StreamOutcome,
        on_delta: &mut impl FnMut(&str),
    ) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
            return false;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("content_block_delta") => {
                if v.pointer("/delta/type").and_then(|t| t.as_str()) == Some("text_delta") {
                    if let Some(text) = v.pointer("/delta/text").and_then(|t| t.as_str()) {
                        outcome.text.push_str(text);
                        on_delta(text);
                    }
                }
            }
            Some("message_start") => {
                if let Some(input) = v.pointer("/message/usage/input_tokens").and_then(|x| x.as_u64()) {
                    outcome.usage.input = input;
                }
            }
            Some("message_delta") => {
                if let Some(output) = v.pointer("/usage/output_tokens").and_then(|x| x.as_u64()) {
                    outcome.usage.output = output;
                }
            }
            Some("message_stop") => return true,
            _ => {}
        }
        false
    }
}
