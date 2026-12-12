//! 两种协议公用的端点处理、参数降级与调试日志。
use super::compat;
use crate::{error::Error, Result};
use serde_json::Value;

pub(super) fn url(base: &str, default: &str, suffix: &str) -> Result<reqwest::Url> {
    let base = base.trim();
    let mut url = reqwest::Url::parse(if base.is_empty() { default } else { base })
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or_else(|| Error::Other("请填写有效的 HTTP(S) Base URL".into()))?;
    url.set_path(&compat::endpoint(url.path(), suffix));
    url.set_fragment(None);
    Ok(url)
}

const PARAMS: [&str; 5] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "thinking",
    "reasoning_effort",
];

/// 从服务端返回的错误中只提取白名单字段和类别，禁止输出原文、URL 或请求头。
fn rejected(text: &str) -> (Option<&'static str>, bool) {
    let data = serde_json::from_str::<Value>(text).unwrap_or_default();
    let error = data.get("error").unwrap_or(&data);
    let msg = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(text)
        .to_ascii_lowercase();
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let param = match error.get("param").and_then(Value::as_str) {
        Some(name) => PARAMS.into_iter().find(|p| name == *p),
        None => msg
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .find_map(|word| PARAMS.into_iter().find(|p| *p == word)),
    };
    let unsupported = matches!(code, "unsupported_parameter" | "unsupported_value")
        || [
            "not supported",
            "unsupported",
            "not allowed",
            "unrecognized",
            "unknown parameter",
            "only the default",
            "extra inputs are not permitted",
            "不支持",
            "未知参数",
        ]
        .iter()
        .any(|hint| msg.contains(hint));
    (param, unsupported)
}

pub(super) fn adapt(body: &mut Value, text: &str, openai: bool) -> bool {
    let (Some(field), true) = rejected(text) else {
        return false;
    };
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    match field {
        "max_tokens" if openai && !obj.contains_key("max_completion_tokens") => {
            let Some(n) = obj.remove(field).filter(|v| v.is_u64()) else {
                return false;
            };
            obj.insert("max_completion_tokens".into(), n);
            true
        }
        "temperature" | "thinking" | "reasoning_effort" => obj.remove(field).is_some(),
        _ => false,
    }
}

fn log_params(body: &Value) -> Value {
    let params: serde_json::Map<String, Value> = PARAMS
        .into_iter()
        .filter_map(|k| body.get(k).map(|v| (k.to_owned(), v.clone())))
        .collect();
    Value::Object(params)
}

pub(super) fn log_request(protocol: &str, body: &Value) {
    if cfg!(debug_assertions) {
        eprintln!("[AI] {protocol} stream=true params={}", log_params(body));
    }
}

pub(super) async fn error_text(protocol: &str, resp: reqwest::Response, key: &str) -> String {
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if cfg!(debug_assertions) {
        let (field, unsupported) = rejected(&text);
        eprintln!("[AI] {protocol} HTTP {status} param={field:?} unsupported={unsupported}");
    }
    if key.is_empty() {
        text
    } else {
        text.replace(key, "[已隐藏]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 日志只包含允许的参数和错误分类() {
        let body = json!({"model":"private", "api_key":"private", "messages":["private"], "temperature":0});
        assert_eq!(log_params(&body), json!({"temperature":0}));
        assert_eq!(
            rejected(r#"{"error":{"param":"private","message":"private"}}"#),
            (None, false)
        );
    }

    #[test]
    fn 重试删除旧字段且不反复切换() {
        let mut body = json!({"max_tokens": 32, "temperature": 0.2});
        let err = r#"{"error":{"param":"max_tokens","code":"unsupported_parameter","message":"Use max_completion_tokens"}}"#;
        assert!(adapt(&mut body, err, true));
        assert_eq!(body, json!({"max_completion_tokens": 32, "temperature": 0.2}));
        assert!(!adapt(&mut body, err, true));
        assert!(adapt(&mut body, "temperature is not supported", true));
        assert_eq!(body, json!({"max_completion_tokens": 32}));
        assert!(!adapt(&mut body, "max_completion_tokens unsupported", true));
    }

    #[test]
    fn 非兼容性错误不重试() {
        let mut body = json!({"max_tokens": 10, "thinking": {"type": "disabled"}});
        assert!(!adapt(&mut body, "max_tokens exceeds context length", true));
        assert!(!adapt(&mut body, "unsupported max_tokens", false));
        assert!(adapt(&mut body, "不支持 thinking 参数", false));
        assert_eq!(body, json!({"max_tokens": 10}));
        assert!(!adapt(&mut json!({}), "unsupported max_tokens", true));
        let mut effort = json!({"reasoning_effort":"none"});
        assert!(adapt(&mut effort, "unsupported reasoning_effort", true));
        assert_eq!(effort, json!({}));
    }
}
