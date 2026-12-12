"""验证实际序列化的建包请求，不连接外部服务。"""
import io
import json
import unittest
import urllib.error
from unittest.mock import patch

import common
import generate_entries_llm as generate


class RequestTests(unittest.TestCase):
    def capture(self, base, model, limit):
        response = io.BytesIO(b'{"choices":[{"message":{"content":"ok"}}]}')
        with patch("urllib.request.urlopen", return_value=response) as send:
            self.assertEqual(generate.api_call("openai", model, "sys", "word", limit, base, "dummy"), "ok")
        request = send.call_args.args[0]
        return request.full_url, json.loads(request.data)

    def test_gpt(self):
        for model in ("gpt-6-sol", "gpt-6.1-sol", "openai/gpt-6", "gpt-5-mini", "o3-mini"):
            url, body = self.capture("https://api.openai.com/v1/v1/", model, 128)
            self.assertEqual(url, "https://api.openai.com/v1/chat/completions")
            self.assertEqual(body["max_completion_tokens"], 128)
            self.assertFalse({"max_tokens", "thinking", "temperature", "reasoning_effort"} & body.keys())

    def test_compatible(self):
        for base, model in [("https://api.deepseek.com", "deepseek-chat"),
                            ("https://open.bigmodel.cn/api/paas/v4", "glm-5.3-flash"),
                            ("https://custom.example/v1", "custom")]:
            _, body = self.capture(base, model, 256)
            self.assertEqual(body["max_tokens"], 256)
            self.assertEqual(body["temperature"], 0)
            self.assertNotIn("max_completion_tokens", body)

    def test_empty(self):
        for model in ("gpt-6-sol", "custom"):
            for limit in (None, 0):
                _, body = self.capture("https://gateway.example/v1", model, limit)
                self.assertFalse({"max_tokens", "max_completion_tokens"} & body.keys())

    def test_url(self):
        for path in ("/api/paas/v4", "/api/v3", "/v1beta/openai", "/v1"):
            base = "https://gateway.example" + path
            full = base + "/chat/completions"
            for value in (base, base + "/", full, full + "/"):
                self.assertEqual(common.llm_url(value + "?a=b", "/chat/completions"), full + "?a=b")
        self.assertEqual(common.llm_url("https://gateway.example/anthropic/v1/", "/messages"),
                         "https://gateway.example/anthropic/v1/messages")

    def test_error(self):
        error = urllib.error.HTTPError("https://gateway.example", 400, "", {}, io.BytesIO(b"bad dummy"))
        with patch("urllib.request.urlopen", side_effect=error), self.assertRaises(generate.ApiReject) as err:
            generate.api_call("openai", "gpt-6", "sys", "word", 128, api_key="dummy")
        self.assertNotIn("dummy", str(err.exception))


if __name__ == "__main__":
    unittest.main()
