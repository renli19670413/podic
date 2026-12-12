// 运行 node --test scripts/test-ai-complete.mjs（Node 22.18+）。只模拟网络，走实际流解析和入库请求。
import assert from "node:assert/strict";
import test from "node:test";
import { completeAndSave, missingTranslation, parseComplete, translationFor } from "../src/lib/aiComplete.ts";

const zh = "北京的清代皇家园林";
const en = "Old Summer Palace";
const output = senses => JSON.stringify({ headword: "圆明园", pos: ["n."], senses });

test("反查要求每个义项都有译名，其他语言和普通外语词仍能补录", () => {
  for (const bad of [null, "", " ", {}, "只有中文"]) {
    assert.equal(parseComplete(output([{ zh, en }, { zh, en: bad }]), "en"), null);
  }
  assert.equal(parseComplete(output([{ zh: "", en }]), "en"), null);
  assert.equal(parseComplete(output([{ zh, en }]), "fr"), null);
  assert.equal(parseComplete(output([{ zh, fr: "Ancien Palais d’Été" }]), "fr").senses[0].fr, "Ancien Palais d’Été");
  for (const [lang, text] of [["ja", "東京"], ["en", "running"], ["fr", "parler"]]) {
    assert.equal(translationFor(lang, text), undefined);
    assert.equal(parseComplete(JSON.stringify({ headword: text, senses: [{ zh: "释义" }] })).headword, text);
  }
});

test("旧的 AI 词条缺译名时允许修复，内置词和完整词条不提示", () => {
  const old = { lang: "en", headword: "圆明园", matched_by: "user", extra: { source: "ai" }, senses: [{ zh }] };
  assert.equal(missingTranslation(old), "en");
  assert.equal(missingTranslation({ ...old, matched_by: "exact" }), undefined);
  assert.equal(missingTranslation({ ...old, senses: [{ zh, en }] }), undefined);
});

test("缺译名时不写库，重试带上阅读上下文并按中文词头保存译名", async t => {
  const calls = [];
  let reply = output([{ zh }]);
  t.mock.method(globalThis, "fetch", async (url, init) => {
    calls.push([url, JSON.parse(init.body)]);
    if (url === "/api/user-dict") return Response.json({ id: 1, created: false });
    assert.equal(url, "/api/ai/run");
    const events = [reply.slice(0, 10), reply.slice(10)].map(text => ({ type: "delta", text }));
    events.push({ type: "done", cache_key: "new" });
    return new Response(events.map(e => "data: " + JSON.stringify(e) + "\n\n").join(""));
  });
  const context = { lang: "en", sentence: "我们参观了圆明园。", before: "", after: "" };
  const opts = { text: "圆明园", lang: "en", context, altNorm: "圆明园", providerId: "test", fresh: false };
  await assert.rejects(completeAndSave(opts), /英文译名/);
  assert.equal(calls.length, 1);
  reply = output([{ zh, en }]).replace("圆明园", en);
  await completeAndSave({ ...opts, fresh: true });
  assert.deepEqual(calls[1][1].context, { ...context, translation: "en" });
  assert.equal(calls[1][1].fresh, true);
  assert.equal(calls[2][0], "/api/user-dict");
  assert.equal(calls[2][1].headword, "圆明园");
  assert.deepEqual(calls[2][1].senses, [{ zh, en }]);
  assert.equal(calls[2][1].cache_key, "new");
});
