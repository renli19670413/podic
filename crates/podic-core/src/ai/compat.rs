//! 协议名 openai 也用于第三方。只对识别出的模型启用特定参数。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub limit: &'static str,
    pub temperature: bool,
    pub disable_thinking: bool,
    pub effort: Option<&'static str>,
}

fn family(model: &str, prefix: &str) -> bool {
    model
        .strip_prefix(prefix)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with(['-', '.']))
}

pub(super) fn options(host: &str, model: &str, off: bool) -> Options {
    let lower = model.trim().to_ascii_lowercase();
    let id = lower.strip_prefix("openai/").unwrap_or(&lower);
    let deepseek = host == "api.deepseek.com";
    let glm = matches!(host, "open.bigmodel.cn" | "api.z.ai");
    let o_series = ["o1", "o3", "o4"].iter().any(|p| family(id, p));
    let reasoning = !deepseek && !glm && (o_series || family(id, "gpt-5") || family(id, "gpt-6"));
    // 不向未知型号猜发 reasoning_effort，也不把第三方 thinking 发给 OpenAI。
    let can_disable = ["gpt-5.1", "gpt-5.2", "gpt-5.4"].iter().any(|p| family(id, p))
        && !id.contains("-pro")
        && !id.contains("-codex")
        && !id.contains("-chat");
    let deepseek_reasoner = deepseek && id == "deepseek-reasoner";
    Options {
        limit: if reasoning {
            "max_completion_tokens"
        } else {
            "max_tokens"
        },
        temperature: !(reasoning || deepseek_reasoner),
        disable_thinking: off
            && ((glm && id.starts_with("glm-"))
                || (deepseek && (family(id, "deepseek-v4") || id == "deepseek-flash"))),
        effort: (reasoning && off && can_disable).then_some("none"),
    }
}

/// 只处理路径部分，查询串交给 URL 对象保留。兼容带版本的网关及完整端点。
pub(super) fn endpoint(path: &str, suffix: &str) -> String {
    let path = path.trim_end_matches('/');
    let complete = path.ends_with(suffix);
    let mut base = path.strip_suffix(suffix).unwrap_or(path).trim_end_matches('/');
    while base.ends_with("/v1/v1") {
        base = base.strip_suffix("/v1").unwrap();
    }
    let versioned = base.split('/').any(|s| {
        s.strip_prefix('v')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    });
    if complete || versioned {
        format!("{base}{suffix}")
    } else {
        format!("{base}/v1{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 新模型和兼容服务分开处理() {
        for m in [
            "gpt-6",
            "gpt-6.1-sol",
            "gpt-6-sol",
            "gpt-5-mini",
            "o1",
            "o3-mini",
            "o4-mini",
        ] {
            for off in [true, false] {
                let p = options("api.openai.com", m, off);
                assert_eq!(p.limit, "max_completion_tokens");
                assert!(!p.temperature && !p.disable_thinking && p.effort.is_none());
            }
        }
        assert_eq!(
            options("openrouter.ai", "openai/gpt-6-sol", true).limit,
            "max_completion_tokens"
        );
        assert_eq!(options("api.openai.com", "gpt-5.2", true).effort, Some("none"));
        assert_eq!(options("api.openai.com", "gpt-5.2-pro", true).effort, None);
        for host in ["open.bigmodel.cn", "api.z.ai", "api.deepseek.com"] {
            assert_eq!(options(host, "gpt-6", false).limit, "max_tokens");
        }
        for (host, m) in [
            ("open.bigmodel.cn", "glm-5.3-flash"),
            ("api.z.ai", "glm-4.6"),
            ("api.deepseek.com", "deepseek-v4-flash"),
        ] {
            assert!(options(host, m, true).disable_thinking);
            assert!(!options(host, m, false).disable_thinking);
        }
        for m in ["gpt-4o", "gpt-60", "o1foo", "custom", "qwen3", "deepseek-chat"] {
            let p = options("gateway.example", m, true);
            assert!(p.temperature && !p.disable_thinking && p.effort.is_none());
            assert_eq!(p.limit, "max_tokens");
        }
        assert!(!options("api.deepseek.com", "deepseek-reasoner", false).temperature);
    }

    #[test]
    fn 版本段和完整端点不重复() {
        for base in [
            "",
            "/",
            "/v1",
            "/v1/",
            "/v1/v1",
            "/v1/chat/completions/",
            "/v1/v1/chat/completions",
        ] {
            assert_eq!(endpoint(base, "/chat/completions"), "/v1/chat/completions");
        }
        for path in ["/api/paas/v4", "/api/v3", "/v1beta/openai", "/compatible-mode/v1"] {
            assert_eq!(
                endpoint(path, "/chat/completions"),
                format!("{path}/chat/completions")
            );
        }
        assert_eq!(
            endpoint("/chat/completions", "/chat/completions"),
            "/chat/completions"
        );
        assert_eq!(
            endpoint("/anthropic/v1/messages/", "/messages"),
            "/anthropic/v1/messages"
        );
    }
}
