import { aiRun, saveUserDict } from "../api.ts";
import type { Entry, Sense } from "../types";

type Target = "en" | "fr";

// 只有英、法词典把汉字查询作为中文反查，日语汉字仍是普通词头。
export const translationFor = (lang: string, text: string): Target | undefined =>
  (lang === "en" || lang === "fr") && /\p{Script=Han}/u.test(text) ? lang : undefined;

const hasTranslation = (s: Sense, target: Target) =>
  typeof s[target] === "string" && /\p{Script=Latin}/u.test(s[target]);

export function missingTranslation(entry: Entry): Target | undefined {
  const target = translationFor(entry.lang, entry.headword);
  if (entry.matched_by !== "user" || entry.extra?.source !== "ai" || !target) return;
  if (!entry.senses?.length || entry.senses.some(s => !hasTranslation(s, target))) return target;
}

/** complete 任务输出（严格校验后才入库） */
export interface CompleteOut {
  headword: string;
  reading?: string;
  pos?: string[];
  senses: Sense[];
}

export function parseComplete(text: string, target?: Target): CompleteOut | null {
  let t = text.trim();
  if (t.startsWith("```")) {
    const m = t.match(/```(?:json)?\s*([\s\S]*?)```/);
    t = (m ? m[1] : t.replace(/```/g, "")).trim();
  }
  try {
    const d = JSON.parse(t) as Record<string, unknown>;
    if (typeof d.headword !== "string" || !d.headword.trim()) return null;
    const senses = d.senses;
    if (!Array.isArray(senses) || senses.length === 0 || senses.length > 3) return null;
    const ok = senses.every(
      (s) => s && typeof s === "object" && typeof (s as Sense).zh === "string" && (s as Sense).zh!.trim(),
    );
    if (!ok || (target && !senses.every(s => hasTranslation(s, target)))) return null;
    return {
      headword: d.headword.trim(),
      reading: typeof d.reading === "string" && d.reading.trim() ? d.reading.trim() : undefined,
      pos: Array.isArray(d.pos) ? d.pos.filter((p): p is string => typeof p === "string") : undefined,
      senses: (senses as Sense[]).map((s) => ({
        pos: Array.isArray(s.pos) ? s.pos.filter(p => typeof p === "string") : undefined,
        zh: s.zh!.trim(),
        ...(typeof s.en === "string" && s.en.trim() ? { en: s.en.trim() } : {}),
        ...(typeof s.fr === "string" && s.fr.trim() ? { fr: s.fr.trim() } : {}),
      })),
    };
  } catch {
    return null;
  }
}

/** 解析失败词的会话级集合：防同一个坏输出反复触发 AI（重试手动触发且 fresh）。
 * 键做轻量归一化（去变音 + 小写）：阅读器传 token norm、主查词框传原文，两端要能互相抑制 */
const failedWords = new Set<string>();
const failKey = (lang: string, word: string) =>
  `${lang}:${word
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .trim()
    .toLowerCase()}`;
export const isFailedWord = (lang: string, word: string) => failedWords.has(failKey(lang, word));

/** 补全资格：按语种的词形判定（Unicode 字母，容忍撇号/连字符与空格短语）。
 * \p{L}+\p{M} 覆盖汉字、拉丁扩展与组合标记。 */
const WORDISH_LATIN = /^[\p{L}\p{M}]+(['’-][\p{L}\p{M}]+)*( [\p{L}\p{M}]+(['’-][\p{L}\p{M}]+)*)*$/u;
const WORDISH_JA = /^[\p{L}\p{M}ー・]+$/u;
export const wordish = (q: string, lang: string) =>
  (lang === "ja" ? WORDISH_JA : WORDISH_LATIN).test(q);

export interface CompleteAndSaveOpts {
  lang: string;
  /** 查询原文（送 AI 的 text） */
  text: string;
  /** alt_norm：屈折镜像键，服务端会先做 norm 归一化（阅读器传 token norm，主查词框传查询原文） */
  altNorm: string;
  /** complete 的 context（阅读器带所在句；主查词框传 {lang, sentence:""}，缓存键需确定性最小） */
  context: { lang: string; sentence: string };
  providerId: string;
  model?: string;
  /** false 吃服务端缓存；true 绕开坏缓存重生成 */
  fresh: boolean;
}

/** run complete → 校验 → 入库用户词典；返回 null = 解析失败（已记入失败集合）；网络/服务错误向上抛 */
export function completeAndSave(
  o: CompleteAndSaveOpts,
): Promise<{ out: CompleteOut; cacheKey: string | null } | null> {
  let full = "";
  const target = translationFor(o.lang, o.text);
  return aiRun(
    {
      task: "complete",
      text: o.text,
      // 反查方向也参与缓存键，隔离旧版纯中文结果。保留阅读器的前后文。
      context: target ? { ...o.context, translation: target } : o.context,
      provider_id: o.providerId,
      model: o.model,
      fresh: o.fresh,
    },
    (delta) => {
      full += delta;
    },
  ).done.then(async (cacheKey) => {
    const out = parseComplete(full, target);
    if (!out) {
      failedWords.add(failKey(o.lang, o.altNorm));
      if (target) {
        throw new Error("未收到完整的中文释义和" + (target === "en" ? "英文" : "法文") + "译名。未保存，请重试或还原词条补全提示词。");
      }
      return null;
    }
    // 即使模型把译名放在词头，仍按中文原词更新，避免旧词条残留或覆盖同名外语词。
    if (target) out.headword = o.text.trim();
    await saveUserDict({
      lang: o.lang,
      headword: out.headword,
      reading: out.reading,
      pos: out.pos,
      senses: out.senses,
      source: "ai",
      model: o.model,
      alt_norm: o.altNorm,
      cache_key: cacheKey ?? undefined,
    });
    failedWords.delete(failKey(o.lang, o.altNorm)); // 成功即解除抑制（删词条后重查应能重新补录）
    return { out, cacheKey };
  });
}
