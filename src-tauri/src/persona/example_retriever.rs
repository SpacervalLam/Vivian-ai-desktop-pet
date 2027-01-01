//! Bounded, character-specific few-shot retrieval. Example facts never become memory.
//! Sourced fragments are voice references: relevance ranks a small selection,
//! rather than deciding whether a quote could answer the user. Paired examples
//! retain their scene gates. Selection never mutates conversation state.
//! Without a remote embedding, turns that miss every literal cue fall back to
//! bounded surface overlap — capped at one example per turn.
use std::{collections::BTreeSet, sync::Arc};
use super::embedding_snapshot::EmbeddingSnapshot;
use super::example_library::{self, VoiceExample as Example, ExampleOverride};
use parking_lot::RwLock;
use crate::memory::{embedding::MemoryEmbeddingProvider, vector_search::cosine_similarity};
use crate::types::response::ChatMessage;

/// Optional perception hints from `FastPerceptionResult` used strictly as a
/// bounded soft tie-breaker after admission gates have already passed.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetrievalHints<'a> {
    pub emotion: Option<(&'a str, f64)>,
    pub intent: Option<(&'a str, f64)>,
}

fn perception_alignment(scope: &str, hints: RetrievalHints<'_>) -> f64 {
    let mut delta = 0.0_f64;
    if let Some((emotion, conf)) = hints.emotion {
        if conf >= 0.55 {
            delta += match emotion {
                "sad" | "anxious" | "tired" | "disappointed" => match scope {
                    "comfort" | "care_pace" => 0.03,
                    "venting" => 0.02,
                    "teasing" | "praise" | "greeting" => -0.025,
                    _ => 0.0,
                },
                "frustrated" | "angry" => match scope {
                    "venting" => 0.03,
                    "comfort" | "problem_solving" => 0.015,
                    "teasing" | "praise" => -0.025,
                    _ => 0.0,
                },
                "grateful" => match scope {
                    "praise" => 0.03,
                    "venting" | "disagreement" | "reaction_doubt" => -0.02,
                    _ => 0.0,
                },
                "surprised" => match scope {
                    "reaction_surprise" => 0.03,
                    _ => 0.0,
                },
                "curious" | "confused" => match scope {
                    "curiosity" | "clarification" => 0.025,
                    _ => 0.0,
                },
                "bored" => match scope {
                    "small_talk" | "curiosity" => 0.025,
                    _ => 0.0,
                },
                _ => 0.0,
            };
        }
    }
    if let Some((intent, conf)) = hints.intent {
        if conf >= 0.60 {
            delta += match intent {
                "complaint" => match scope {
                    "venting" | "comfort" => 0.02,
                    "teasing" | "praise" => -0.015,
                    _ => 0.0,
                },
                "question" => match scope {
                    "clarification" | "curiosity" | "honesty_mistake" => 0.015,
                    _ => 0.0,
                },
                "sharing" => match scope {
                    "reaction_surprise" | "reaction_agree" | "curiosity" | "opinion_taste" => 0.015,
                    _ => 0.0,
                },
                "goodbye" => match scope {
                    "continuity_closure" | "closure" => 0.025,
                    _ => 0.0,
                },
                _ => 0.0,
            };
        }
    }
    delta.clamp(-0.03, 0.035)
}

const MAX_EXAMPLES: usize = 3;
const MAX_FRAGMENTS: usize = 6;
const MAX_TOTAL_INJECTED: usize = 6;
const MAX_FRAGMENTS_PER_SCOPE: usize = 2;
const FRAGMENT_SEMANTIC_THRESHOLD: f64 = 0.52;
const FRAGMENT_CONTINUATION_CONTEXT_THRESHOLD: f64 = 0.55;
const NON_LITERAL_PAIR_THRESHOLD: f64 = 0.55;
const FALLBACK_SCORE_FLOOR: f64 = 0.65;
const TOP_SCORE_MARGIN: f64 = 0.14;
const MAX_CHARS: usize = 2400;

fn embedding_text(e: &Example) -> String {
    let recall = e.recall_desc.trim();
    if !recall.is_empty() {
        // Match incoming user/dialogue context against the explicit recall
        // description rather than the character's reply wording, avoiding
        // query-vs-reply semantic mismatch.
        let mut parts = vec![recall.to_owned()];
        let sit = e.situation.trim();
        if !sit.is_empty() && sit != recall {
            parts.push(sit.to_owned());
        }
        if !e.cues.is_empty() {
            parts.push(e.cues.join(" "));
        }
        if !e.context_cues.is_empty() {
            parts.push(format!("上文语境: {}", e.context_cues.join(" ")));
        }
        if !e.user.trim().is_empty() {
            parts.push(e.user.trim().to_owned());
        }
        return parts.join("\n");
    }
    if e.is_fragment() {
        // Legacy fallback for fixtures without recall_desc.
        let wording = if let Some(text) = e.response["text"].as_str() {
            text.to_owned()
        } else {
            ["zh", "ja", "en"].iter().filter_map(|lang| e.text_for(lang))
                .collect::<Vec<_>>().join("\n")
        };
        format!("{wording}\n{}", e.situation)
    } else {
        format!("{}\n{}\n{}", e.cues.join(" "), e.situation, e.user)
    }
}

struct RevisedCorpus {
    key: String,
    entries: Vec<Example>,
    vectors: EmbeddingSnapshot,
    revised_ids: BTreeSet<String>,
}

pub struct ExampleRetriever {
    entries: Vec<Example>,
    vectors: EmbeddingSnapshot,
    embedding: Arc<dyn MemoryEmbeddingProvider>,
    char_id: String,
    revised: RwLock<Option<Arc<RevisedCorpus>>>,
    factory_key: String,
    hot: RwLock<Option<(String, Arc<ExampleRetriever>)>>,
}

impl ExampleRetriever {
    pub fn new(char_id: &str, embedding: Arc<dyn MemoryEmbeddingProvider>) -> Self {
        let entries = example_library::base_examples(char_id);
        let texts = entries.iter().map(embedding_text).collect();
        let vectors = EmbeddingSnapshot::new(embedding.clone(), format!("examples_{char_id}"), texts);
        Self {
            entries, vectors, embedding, char_id: char_id.into(), revised: RwLock::new(None),
            factory_key: example_library::fingerprint(&crate::character_packages::text(char_id, "voice_fragments.json").as_ref()),
            hot: RwLock::new(None),
        }
    }

    fn hot_corpus(&self) -> Option<Arc<Self>> {
        let key = example_library::fingerprint(&crate::character_packages::text(&self.char_id, "voice_fragments.json").as_ref());
        if key == self.factory_key { return None; }
        if let Some((cached_key, snapshot)) = &*self.hot.read() {
            if *cached_key == key { return Some(snapshot.clone()); }
        }
        let snapshot = Arc::new(Self::new(&self.char_id, self.embedding.clone()));
        *self.hot.write() = Some((key, snapshot.clone()));
        Some(snapshot)
    }
    pub(crate) fn request_preload(&self) { self.vectors.request(); }
    pub(crate) fn has_entries(&self) -> bool {
        if let Some(fresh) = self.hot_corpus() { return fresh.has_entries(); }
        !self.entries.is_empty()
    }
    #[cfg(test)]
    pub fn preload(&self) { self.vectors.preload(); }

    /// Select universal `voice-*` fragments for proactive/event turns without
    /// embedding synthetic template prompts. Uses scope priority, recent-reply
    /// repetition penalty, and deterministic tie breaking from `seed`.
    pub fn retrieve_for_scopes(&self, scopes: &[&str], messages: &[ChatMessage], seed: &str, lang: &str, max_items: usize) -> Option<String> {
        if let Some(fresh) = self.hot_corpus() { return fresh.retrieve_for_scopes(scopes, messages, seed, lang, max_items); }
        if scopes.is_empty() || max_items == 0 { return None; }
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
        let history = recent_context("", messages);
        let recent_replies: Vec<_> = messages.iter().rev()
            .filter(|m| m.role == "assistant" && !m.content.trim().is_empty())
            .take(4).map(|m| response_terms(&m.content)).collect();
        let mut candidates = Vec::new();
        for (index, e) in self.entries.iter().enumerate() {
            if !e.is_fragment() || !e.is_approved_utterance() { continue; }
            let Some(scope_rank) = scopes.iter().position(|scope| *scope == e.scope) else { continue; };
            if e.response["text"].is_string() {
                let e_lang = entry_lang(e);
                if e_lang != "any" && e_lang != lang_norm { continue; }
            }
            let Some(wording) = e.text_for(lang_norm) else { continue; };
            if wording.trim().is_empty() { continue; }
            let terms = response_terms(wording);
            let repeated = recent_replies.iter().enumerate().map(|(age, reply)|
                term_similarity(&terms, reply) / (age + 1) as f64).fold(0.0_f64, f64::max);
            let score = 1.0 - 0.08 * scope_rank as f64 - 0.25 * repeated;
            candidates.push((index, score, terms, wording));
        }
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(||
            tie_key(seed, &history, &self.entries[a.0].id).cmp(&tie_key(seed, &history, &self.entries[b.0].id))));
        let limit = max_items.min(MAX_FRAGMENTS);
        let mut out = crate::pipeline::prompt_templates::text(lang_norm, "voice_header").to_string();
        let mut selected_terms: Vec<BTreeSet<String>> = Vec::new();
        let mut scope_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut ids = Vec::new();
        for (index, score, terms, wording) in candidates {
            let e = &self.entries[index];
            if scope_counts.get(&e.scope).copied().unwrap_or(0) >= MAX_FRAGMENTS_PER_SCOPE { continue; }
            if selected_terms.iter().any(|chosen| term_similarity(&terms, chosen) >= 0.85) { continue; }
            let quoted_wording = serde_json::to_string(wording).expect("serializable wording");
            let mut block = format!("\n{}", crate::pipeline::prompt_templates::render(
                lang_norm, "voice_fragment", &[("id", &e.id), ("text", &quoted_wording)],
            ));
            let hint = e.recall_desc.trim();
            if !hint.is_empty() {
                block.push_str(&crate::pipeline::prompt_templates::render(
                    lang_norm, "voice_fragment_recall_hint", &[("hint", hint)],
                ));
            }
            if out.chars().count() + block.chars().count() + 40 > MAX_CHARS { continue; }
            out.push_str(&block);
            selected_terms.push(terms);
            *scope_counts.entry(e.scope.clone()).or_insert(0) += 1;
            ids.push(format!("{}:{score:.2}", e.id));
            if ids.len() == limit { break; }
        }
        if ids.is_empty() { return None; }
        out.push_str("[END VOICE SAMPLES]");
        tracing::info!(char_id = %self.char_id, mode = "proactive_scopes", scopes = %scopes.join(","), examples = %ids.join(","), chars = out.chars().count(), "Persona example retrieval");
        Some(out)
    }

    pub fn retrieve(&self, user: &str, messages: &[ChatMessage], query: Option<&[f32]>, learned: &[String], lang: &str) -> Option<String> {
        if let Some(fresh) = self.hot_corpus() { return fresh.retrieve(user, messages, query, learned, lang); }
        self.retrieve_from(user, messages, query, learned, &self.entries, &self.vectors, &BTreeSet::new(), lang, RetrievalHints::default())
    }

    pub fn retrieve_growing(&self, user: &str, messages: &[ChatMessage], query: Option<&[f32]>,
        learned: &[(String, String)], overrides: &[ExampleOverride], lang: &str) -> Option<String> {
        self.retrieve_growing_with_hints(user, messages, query, learned, overrides, lang, RetrievalHints::default())
    }

    pub fn retrieve_growing_with_hints(&self, user: &str, messages: &[ChatMessage], query: Option<&[f32]>,
        learned: &[(String, String)], overrides: &[ExampleOverride], lang: &str, hints: RetrievalHints<'_>) -> Option<String> {
        if let Some(fresh) = self.hot_corpus() {
            return fresh.retrieve_growing_with_hints(user, messages, query, learned, overrides, lang, hints);
        }
        let scopes: Vec<_> = learned.iter().map(|(scope, _)| scope.clone()).collect();
        let active: Vec<_> = overrides.iter().filter(|update| update.applies(learned)).cloned().collect();
        if active.is_empty() {
            return self.retrieve_from(user, messages, query, &scopes, &self.entries, &self.vectors, &BTreeSet::new(), lang, hints);
        }
        let key = example_library::fingerprint(&active);
        let cached = self.revised.read().as_ref().filter(|snapshot| snapshot.key == key).cloned();
        let snapshot = cached.unwrap_or_else(|| {
            let entries: Vec<_> = example_library::materialize(&self.entries, &active, learned)
                .into_iter().filter(Example::is_approved_utterance).collect();
            let texts = entries.iter().map(embedding_text).collect();
            let vectors = EmbeddingSnapshot::new(self.embedding.clone(), format!("examples_{}_growing", self.char_id), texts);
            let snapshot = Arc::new(RevisedCorpus { key, entries, vectors,
                revised_ids: active.iter().filter(|update| update.edit.example.is_some()).map(|update| update.edit.id.clone()).collect() });
            *self.revised.write() = Some(snapshot.clone());
            snapshot
        });
        self.retrieve_from(user, messages, query, &scopes, &snapshot.entries, &snapshot.vectors, &snapshot.revised_ids, lang, hints)
    }

    fn retrieve_from(&self, user: &str, messages: &[ChatMessage], query: Option<&[f32]>, learned: &[String],
        entries: &[Example], snapshot: &EmbeddingSnapshot, revised_ids: &BTreeSet<String>, lang: &str, hints: RetrievalHints<'_>) -> Option<String> {
        if user.trim().is_empty() || source_transformation(user) { return None; }
        snapshot.request();
        let history = recent_context(user, messages);
        let normalized_user = user.trim().to_lowercase();
        let normalized_history = history.to_lowercase();
        // Derive recency from this conversation, not a shared mutable counter:
        // previews, retries and other sessions must not consume one another's examples.
        let recent_replies: Vec<_> = messages.iter().rev()
            .filter(|m| m.role == "assistant" && !m.content.trim().is_empty())
            .take(4).map(|m| response_terms(&m.content)).collect();
        let continuation = is_continuation(user);
        let valid = |v: &[f32]| v.len() == self.embedding.dimension() && v.iter().all(|x| x.is_finite()) && v.iter().any(|x| *x != 0.0);
        let vectors = snapshot.get();
        let has_vectors = vectors.as_ref().is_some_and(|v| !v.is_empty());
        let current = if self.embedding.is_remote() && has_vectors {
            query.filter(|v| valid(v)).map(|v| v.to_vec()).or_else(|| self.embedding.embed(user).ok().filter(|v| valid(v)))
        } else { None };
        let semantic_history = recent_context_window(user, messages, 4);
        let contextual = if current.is_some() && !semantic_history.is_empty() {
            self.embedding.embed(&format!("Recent dialogue:\n{semantic_history}\nCurrent user: {user}")).ok().filter(|v| valid(v))
        } else { None };
        let mut scored = Vec::new();
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
        for (index, e) in entries.iter().enumerate() {
            if !e.is_approved_utterance() { continue; }
            if !e.is_fragment() && learned.contains(&e.scope) && !revised_ids.contains(&e.id) { continue; }
            // Every trilingual record participates in the same semantic index.
            // Only its requested wording reaches the prompt. Legacy scalar
            // records retain their language gate while local arrays migrate.
            if e.response["text"].is_string() {
                let e_lang = entry_lang(e);
                if e_lang != "any" && e_lang != lang_norm { continue; }
            }
            let Some(wording) = e.text_for(lang_norm) else { continue; };
            if wording.trim().is_empty() { continue; }
            // Generic confirmations/duration answers require the right ongoing scene.
            if !e.is_fragment() && !e.context_cues.is_empty() && !e.context_cues.iter().any(|cue| cue_matches(&normalized_history, &cue.trim().to_lowercase())) { continue; }
            let literal_score = if e.is_fragment() { None } else { e.cues.iter().filter_map(|cue| {
                let cue = cue.trim().to_lowercase();
                // Single-char or ambiguous acknowledgments require exact full-utterance match
                // for closure pairs; unambiguous multi-char farewell phrases may appear inside
                // a natural closing sentence (e.g. "好啦我先睡了").
                let exact_only_closure = e.scope == "closure"
                    && (cue.chars().count() < 2 || matches!(cue.as_str(),
                        "嗯" | "嗯嗯" | "好" | "好的" | "行" | "行吧" | "对" | "哦"
                        | "ok" | "okay" | "yes" | "yep" | "no" | "nope" | "sure"
                        | "うん" | "はい" | "いいえ" | "そう"));
                if !cue_matches(&normalized_user, &cue) || (exact_only_closure && normalized_user != cue) { return None; }
                // Prefer a specific phrase over a generic substring. Mere cue count
                // would reward entries that happen to have more aliases.
                let coverage = cue.chars().count() as f64 / normalized_user.chars().count().max(1) as f64;
                Some(0.80 + 0.16 * coverage.min(1.0))
            }).max_by(f64::total_cmp) };
            let literal = literal_score.is_some();
            // Closing a conversation is a decision, not a style similarity match.
            if !e.is_fragment() && e.scope == "closure" && !literal { continue; }
            let vector = vectors.as_ref().and_then(|v| v.get(index)).filter(|v| valid(v));
            let semantic = current.as_ref().zip(vector).map(|(q,v)| cosine_similarity(q,v));
            // Tags describe a fragment's subject, not a fabricated user trigger.
            // Use real semantic vectors to rank voice references, never hash
            // vectors or a topic label posing as an exact user trigger.
            if e.is_fragment() && semantic.is_none() { continue; }
            let has_recall_desc = !e.recall_desc.trim().is_empty();
            let mut from_fallback = false;
            let score = match semantic {
                Some(now) => {
                    let context = contextual.as_ref().zip(vector).map(|(q,v)| cosine_similarity(q,v)).unwrap_or(now);
                    if e.is_fragment() {
                        let blended = if contextual.is_some() {
                            if continuation { 0.35 * now + 0.65 * context } else { 0.85 * now + 0.15 * context }
                        } else {
                            now
                        };
                        if has_recall_desc {
                            if blended < FRAGMENT_SEMANTIC_THRESHOLD
                                || (continuation && contextual.is_some() && context < FRAGMENT_CONTINUATION_CONTEXT_THRESHOLD)
                            {
                                continue;
                            }
                        }
                        blended
                    } else {
                        if !literal && ((!continuation && now < NON_LITERAL_PAIR_THRESHOLD) || (continuation && (now < 0.45 || context < 0.65))) { continue; }
                        let mixed = if continuation { 0.35 * now + 0.65 * context } else { 0.85 * now + 0.15 * context };
                        if let Some(lexical) = literal_score { mixed.max(lexical) } else { mixed }
                    }
                }
                None if literal => literal_score.unwrap(),
                // Offline with no literal cue hit: bounded surface overlap stands in
                // for the missing semantic channel. Hash vectors are deliberately
                // never treated as similarity evidence; see lexical_fallback_score.
                None => match lexical_fallback_score(&normalized_user, e, continuation) {
                    Some(fuzzy) => { from_fallback = true; fuzzy }
                    None => continue,
                },
            };
            let passes_gate = if e.is_fragment() {
                !has_recall_desc || score >= FRAGMENT_SEMANTIC_THRESHOLD
            } else if literal {
                true
            } else if from_fallback {
                score >= FALLBACK_SCORE_FLOOR
            } else {
                // Keep semantic non-literal pairs aligned with the gate above instead
                // of silently dropping valid [0.55, 0.65) matches.
                score >= NON_LITERAL_PAIR_THRESHOLD
            };
            if passes_gate {
                let terms = response_terms(wording);
                let repeated = recent_replies.iter().enumerate().map(|(age, reply)|
                    term_similarity(&terms, reply) / (age + 1) as f64).fold(0.0_f64, f64::max);
                // Small bounded nudges break near ties without admitting irrelevant examples.
                let align = perception_alignment(&e.scope, hints);
                scored.push((index, score + align - 0.06 * repeated, terms, from_fallback, literal, wording));
            }
        }
        scored.sort_by(|a,b| b.1.total_cmp(&a.1).then_with(||
            tie_key(user, &history, &entries[a.0].id).cmp(&tie_key(user, &history, &entries[b.0].id))));
        // Compare margins within matching channels so a broad literal cue on a pair
        // (0.80..=0.96) cannot wipe out semantically matched fragments (0.52..=0.75).
        let top_score = scored.first().map(|item| item.1).unwrap_or(0.0);
        let top_literal = scored.iter().filter(|item| item.4).map(|item| item.1).reduce(f64::max);
        let top_semantic = scored.iter().filter(|item| !item.4 && !item.3).map(|item| item.1).reduce(f64::max);
        let qualifying_fragment_count = scored.iter().filter(|item| {
            let e = &entries[item.0];
            e.is_fragment() && !item.3 && top_semantic.is_some_and(|top| (top - item.1) <= TOP_SCORE_MARGIN)
        }).count();
        let reserved_fragments = qualifying_fragment_count.min(2);
        let pair_cap = MAX_EXAMPLES.min(MAX_TOTAL_INJECTED.saturating_sub(reserved_fragments));
        let mut out = crate::pipeline::prompt_templates::text(lang_norm,"voice_header").to_string();
        let mut scopes = Vec::new();
        let mut fragment_scope_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut ids = Vec::new();
        let mut selected_terms = Vec::new();
        let mut fallback_used = false;
        let mut fragment_count = 0;
        let mut example_count = 0;
        for (index, score, terms, from_fallback, is_literal, wording) in scored {
            let e = &entries[index];
            let has_recall_desc = !e.recall_desc.trim().is_empty();
            // Once a strong match is found in the same channel, drop low-relevance trailing candidates.
            if !ids.is_empty() && has_recall_desc {
                let channel_top = if is_literal {
                    top_literal.unwrap_or(top_score)
                } else if !from_fallback {
                    top_semantic.unwrap_or(top_score)
                } else {
                    top_score
                };
                if (channel_top - score) > TOP_SCORE_MARGIN { continue; }
            }
            if e.is_fragment() && fragment_count == MAX_FRAGMENTS { continue; }
            if !e.is_fragment() && example_count == pair_cap { continue; }
            if !e.is_fragment() && scopes.contains(&e.scope) { continue; }
            if e.is_fragment() && has_recall_desc
                && fragment_scope_counts.get(&e.scope).copied().unwrap_or(0) >= MAX_FRAGMENTS_PER_SCOPE
            {
                continue;
            }
            // Different scopes can still contain essentially the same line.
            if selected_terms.iter().any(|chosen| term_similarity(&terms, chosen) >= 0.85) { continue; }
            // A fuzzy match justifies one voice anchor, not a trio. Uncapped, it
            // fills slots 2-3 and same-scope precision@3 drops ~26 points.
            if from_fallback && fallback_used { continue; }
            if from_fallback { fallback_used = true; }
            // Paired records contribute context to retrieval; their spoken line alone
            // is a voice reference. Authored dialogue examples take a separate path.
            let quoted_wording = serde_json::to_string(wording).expect("serializable wording");
            let mut block = format!("\n{}", crate::pipeline::prompt_templates::render(
                lang_norm, "voice_fragment", &[("id", &e.id), ("text", &quoted_wording)],
            ));
            if has_recall_desc {
                block.push_str(&crate::pipeline::prompt_templates::render(
                    lang_norm, "voice_fragment_recall_hint", &[("hint", e.recall_desc.trim())],
                ));
            }
            if out.chars().count() + block.chars().count() + 40 > MAX_CHARS { continue; }
            out.push_str(&block);
            if e.is_fragment() {
                fragment_count += 1;
                *fragment_scope_counts.entry(e.scope.clone()).or_insert(0) += 1;
            } else {
                example_count += 1;
            }
            selected_terms.push(terms);
            scopes.push(e.scope.clone()); ids.push(format!("{}:{score:.2}", e.id));
            if ids.len() == MAX_TOTAL_INJECTED { break; }
        }
        if ids.is_empty() { return None; }
        out.push_str("[END VOICE SAMPLES]");
        tracing::info!(char_id = %self.char_id, mode = "turn", examples = %ids.join(","), chars = out.chars().count(), continuation, "Persona example retrieval");
        Some(out)
    }
}

/// Quoted source material and code are not the user's emotional self-report.
pub(crate) fn source_transformation(input: &str) -> bool {
    let input = input.to_lowercase();
    if ["把", "请把", "帮我把", "能把", "可以把"].iter().any(|cue| input.starts_with(cue))
        && ["翻译成", "翻译为", "译成", "翻译一下", "润色一下", "改写成"].iter().any(|cue| input.contains(cue)) { return true; }
    input.split(['，', ',', '。', ';', '；', '\n']).any(|clause| {
        let clause = clause.trim();
        // Talking about a rewrite is different from requesting one.
        if ["润色后", "润色完", "改写后", "翻译后", "翻訳後"].iter().any(|cue| clause.starts_with(cue)) { return false; }
        let directive = ["翻译", "译成", "改写", "润色", "把", "请", "帮我", "麻烦", "能把", "可以把", "这句", "怎么",
            "translate ", "rewrite ", "please ", "can you ", "could you ", "how to "]
            .iter().any(|cue| clause.starts_with(cue));
        let transform = ["翻译", "译成", "translate ", "改写", "润色", "rewrite "]
            .iter().any(|cue| clause.contains(cue));
        let japanese_request = ["翻訳して", "訳して", "翻訳してください", "訳してください"].iter().any(|cue| clause.contains(cue));
        let code = ["代码", "code", "コード"].iter().any(|cue| clause.contains(cue));
        let analysis = ["分析", "解释", "检查", "修复", "debug", "review", "analyze", "analyse", "explain"];
        let analysis_request = directive || analysis.iter().any(|cue| clause.starts_with(cue));
        (directive && transform) || japanese_request || (code && analysis_request && analysis.iter().any(|cue| clause.contains(cue)))
    })
}

/// Legacy scalar 示例的语种：先看显式 id 前缀，否则按文本判定。
/// （假名→ja，汉字→zh，纯 ASCII→en）。
///
/// 三语对象的原始 id 仅作为稳定标识，不再限制它能参与哪种语言的召回。
fn entry_lang(entry: &Example) -> &'static str {
    // 语种前缀是权威标记；不能从单句的辅助主题标签推断原文语种。
    if entry.id.starts_with("style-en-") || entry.id.starts_with("voice-en-") { return "en"; }
    if entry.id.starts_with("style-ja-") || entry.id.starts_with("voice-ja-") { return "ja"; }
    let text = format!("{}{}{}", entry.user, entry.situation,
        entry.response["text"].as_str().unwrap_or_default());
    if text.chars().any(|c| matches!(c, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}')) { return "ja"; }
    if text.chars().any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}')) { return "zh"; }
    // 纯 ASCII 没有任何文字证据：判为「中立」，不参与语种门。
    // 生产库里的英文条目前缀已覆盖；这条只放过语言无关的测试夹具。
    "any"
}

/// 离线模式下的表面重叠回退打分（无远程 embedding 且字面 cue 未命中时）。
///
/// 与 `response_terms` 的分工：那里要原始表面（重复惩罚），这里要内容词重叠
/// （场景匹配），因此过滤功能字二元组——「了我你」不构成场景证据。
///
/// 约束（阈值经 `tmp/human_feel_probe.mjs` 全库实测标定）：
/// - 准入线与语义通道对齐（0.55，continuation 0.62）：模糊证据不得比语义证据
///   更易通关——早期 0.42 档把「好，我想聊新话题」误塞进 pause-conversation；
/// - 分数区间 [0.60, 0.78]，恒低于字面命中下限 0.80，真实 cue 永远优先；
/// - `retrieve` 另限制回退候选每轮最多贡献 1 个范例。
fn lexical_fallback_score(user: &str, entry: &Example, continuation: bool) -> Option<f64> {
    const OVERLAP_THRESHOLD: f64 = 0.55;
    const CONTINUATION_OVERLAP_THRESHOLD: f64 = 0.62;
    const BASE: f64 = 0.60;
    const SPAN: f64 = 0.18;
    let user_terms = content_terms(user);
    if user_terms.len() < 3 { return None; }
    let mut surface = String::new();
    for cue in &entry.cues { surface.push_str(cue); surface.push('\n'); }
    surface.push_str(entry.effective_recall_desc());
    surface.push('\n');
    surface.push_str(&entry.situation);
    surface.push('\n');
    surface.push_str(&entry.user);
    let entry_terms = content_terms(&surface);
    if entry_terms.is_empty() { return None; }
    let inter = user_terms.intersection(&entry_terms).count();
    if inter < 2 { return None; }
    let overlap = inter as f64 / user_terms.len().min(entry_terms.len()) as f64;
    let threshold = if continuation { CONTINUATION_OVERLAP_THRESHOLD } else { OVERLAP_THRESHOLD };
    if overlap < threshold { return None; }
    Some(BASE + SPAN * overlap)
}

/// 内容词表面集合：ASCII 词（长 ≥2）+ 过滤功能字后的 CJK 二元组。
fn content_terms(text: &str) -> BTreeSet<String> {
    const FUNCTION_CHARS: &str = "的了是在我你他她它们吗呢吧啊嗯哦呀和跟也就都还又被把给对而且或因所以于不没别太很";
    let lower: String = text.chars().take(350).collect::<String>().to_lowercase();
    let mut terms: BTreeSet<_> = lower.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.len() > 1).map(str::to_owned).collect();
    let chars: Vec<_> = lower.chars().collect();
    for pair in chars.windows(2) {
        if pair.iter().all(|c| !c.is_ascii() && c.is_alphanumeric())
            && !pair.iter().any(|c| FUNCTION_CHARS.contains(*c))
        {
            terms.insert(pair.iter().collect());
        }
    }
    terms
}

/// ASCII words/numbers require ASCII token boundaries ("hi" != "this").
/// Chinese/Japanese phrases can occur within a sentence; a single non-ASCII
/// character is too ambiguous unless it is the entire utterance.
fn cue_matches(text: &str, cue: &str) -> bool {
    if cue.is_empty() { return false; }
    if text.trim() == cue { return true; }
    if cue.chars().count() == 1 && !cue.is_ascii() { return false; }
    let token = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(cue).any(|(start, _)| {
        let end = start + cue.len();
        let left = !cue.chars().next().is_some_and(token)
            || !text[..start].chars().next_back().is_some_and(token);
        let right = !cue.chars().next_back().is_some_and(token)
            || !text[end..].chars().next().is_some_and(token);
        left && right
    })
}

/// Bounded surface overlap for repetition, never used as semantic evidence.
fn response_terms(text: &str) -> BTreeSet<String> {
    let lower: String = text.chars().take(350).collect::<String>().to_lowercase();
    let mut terms: BTreeSet<_> = lower.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty()).map(str::to_owned).collect();
    let chars: Vec<_> = lower.chars().collect();
    for pair in chars.windows(2) {
        if pair.iter().all(|c| !c.is_ascii() && c.is_alphanumeric()) {
            terms.insert(pair.iter().collect());
        }
    }
    terms
}

fn term_similarity(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 { 0.0 } else { a.intersection(b).count() as f64 / union as f64 }
}

fn tie_key(user: &str, history: &str, id: &str) -> u64 {
    // Stable FNV-1a: reproducible within a turn, varied with the conversation.
    [user, history, id].into_iter().fold(0xcbf29ce484222325_u64, |hash, part|
        part.bytes().chain(std::iter::once(0)).fold(hash, |h, byte|
            (h ^ byte as u64).wrapping_mul(0x100000001b3)))
}

fn recent_context(user: &str, messages: &[ChatMessage]) -> String {
    recent_context_window(user, messages, 2)
}

fn recent_context_window(user: &str, messages: &[ChatMessage], limit: usize) -> String {
    let mut items: Vec<_> = messages.iter().rev().filter(|m| (m.role == "user" || m.role == "assistant") && !m.content.trim().is_empty()).collect();
    if items.first().is_some_and(|m| m.role == "user" && m.content.trim() == user.trim()) { items.remove(0); }
    items.into_iter().take(limit).rev().map(|m| format!("{}: {}", m.role, m.content.chars().take(350).collect::<String>())).collect::<Vec<_>>().join("\n")
}

fn is_continuation(user: &str) -> bool {
    crate::pipeline::message_context::is_short_followup(user)
}

#[cfg(test)]
pub(crate) fn presentation_fixture() -> ExampleRetriever {
    tests::presentation_fixture()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::embedding::default_embedding;
    fn message(role: &str, content: &str) -> ChatMessage { serde_json::from_value(serde_json::json!({"role":role,"content":content})).unwrap() }
    fn fixture(entries: serde_json::Value) -> ExampleRetriever {
        let mut r = ExampleRetriever::new("test", default_embedding());
        let mut entries = entries;
        for entry in entries.as_array_mut().unwrap() {
            if entry.get("source").is_none() {
                entry["source"] = example_library::fixture_source(entry["response"]["text"].as_str().unwrap());
            }
        }
        r.entries = serde_json::from_value(entries).unwrap();
        r
    }
    fn example(id: &str, scope: &str, cue: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"id":id,"scope":scope,"cues":[cue],"situation":"Fictional scene",
            "user":cue,"response":{"text":text,"intent":"reply"},"source":example_library::fixture_source(text)})
    }
    #[test]
    fn diary_samples_refresh_in_place_and_follow_their_persona_version() {
        use super::example_library::{ExampleEdit, ExampleOverride};
        let r = fixture(serde_json::json!([example("old", "comfort", "难过", "原来的回应")]));
        let mut changed: Example = serde_json::from_value(example("old", "comfort", "难过", "现在先听你说")).unwrap();
        let mut update = ExampleOverride { scope:"comfort".into(), understanding:Some("先倾听".into()), updated_at:1.0,
            edit:ExampleEdit {id:"old".into(), reference:None, reason:"修订表达".into(), example:Some(changed.clone())} };
        let learned = vec![("comfort".into(), "先倾听".into())];
        let first = r.retrieve_growing("难过", &[], None, &learned, &[update.clone()], "zh").unwrap();
        assert!(first.contains("现在先听你说")); assert!(!first.contains("原来的回应"));
        changed.response["text"] = "想说的时候我都在".into();
        changed.source = Some(example_library::fixture_source("想说的时候我都在"));
        update.edit.example = Some(changed);
        let second = r.retrieve_growing("难过", &[], None, &learned, &[update.clone()], "zh").unwrap();
        assert!(second.contains("想说的时候我都在")); assert!(!second.contains("现在先听你说"));
        assert!(r.retrieve_growing("难过", &[], None, &[("comfort".into(), "新的理解".into())], &[update.clone()], "zh").is_none());
        // Withdrawing the interpretation withdraws its samples and restores the seed.
        assert!(r.retrieve_growing("难过", &[], None, &[], &[update.clone()], "zh").unwrap().contains("原来的回应"));
        update.understanding = None; update.edit.example = None;
        assert!(r.retrieve_growing("难过", &[], None, &[], &[update], "zh").is_none());
    }
    #[test]
    fn restored_corpus_basis_and_evolved_samples_are_used_after_restart() {
        use super::example_library::{ExampleEdit, ExampleOverride};
        let char_id = format!("restored-{}", uuid::Uuid::new_v4());
        let path = crate::utils::path::get_character_data_dir(&char_id).join("persona").join(example_library::BASE_FILE);
        let original:Example = serde_json::from_value(example("portable-base", "comfort", "难过", "归档中的原始语气")).unwrap();
        example_library::save_base_at(&path, &[original]).unwrap();
        let restored = ExampleRetriever::new(&char_id, default_embedding());
        assert!(restored.retrieve("难过", &[], None, &[], "zh").unwrap().contains("归档中的原始语气"));
        let sample:Example = serde_json::from_value(example("grown-portable", "comfort", "难过", "进化之后先陪你歇会儿")).unwrap();
        let updates = vec![ExampleOverride {scope:"comfort".into(),understanding:Some("尊重沉默".into()),updated_at:2.0,
            edit:ExampleEdit {id:sample.id.clone(),reference:None,reason:"随备份继承的成长".into(),example:Some(sample)}}];
        let roundtrip:Vec<ExampleOverride> = serde_json::from_str(&serde_json::to_string(&updates).unwrap()).unwrap();
        let output = restored.retrieve_growing("难过", &[], None, &[("comfort".into(),"尊重沉默".into())], &roundtrip, "zh").unwrap();
        assert!(output.contains("进化之后先陪你歇会儿"));
        assert!(!output.contains("归档中的原始语气"));
    }
    #[test]
    fn cues_respect_word_boundaries_and_single_character_ambiguity() {
        let r = fixture(serde_json::json!([
            example("hi", "hello", "hi", "Hello there"),
            example("ok", "confirm", "ok", "All right"),
            example("six", "slang", "6", "Nice work"),
            example("grass", "slang", "草", "What a surprise")
        ]));
        for input in ["this is a book", "token lookup", "16分钟", "草率决定"] {
            assert!(r.retrieve(input, &[], None, &[], "zh").is_none(), "false cue in {input}");
        }
        for (input, id) in [("HI!", "hi"), ("OK，可以", "ok"), ("6!", "six"), ("草", "grass")] {
            assert!(r.retrieve(input, &[], None, &[], "zh").unwrap().contains(&format!("Expression fragment {id}\n")));
        }
        assert!(!cue_matches("anything", ""));
        assert!(cue_matches("晚上下雨还得出门呢", "下雨还得出门"));
    }
    #[test]
    fn specific_cue_beats_generic_cue_even_after_repetition() {
        let r = fixture(serde_json::json!([
            example("generic", "care", "出门", "Take care out there"),
            example("rain", "care", "下雨还得出门", "Bring your umbrella")
        ]));
        let history = vec![message("assistant", "Bring your umbrella")];
        let out = r.retrieve("下雨还得出门", &history, None, &[], "zh").unwrap();
        assert!(out.contains("Expression fragment rain\n"));
        assert!(!out.contains("Expression fragment generic\n"));
        assert!(out.contains("\"Bring your umbrella\""));
        for marker in ["Fictional user:", "Fictional scene", "Example response:", "\"intent\""] {
            assert!(!out.contains(marker), "{out}");
        }
    }
    #[test]
    fn recent_reply_promotes_equally_relevant_alternative_without_shared_state() {
        let entries = serde_json::json!([
            example("a", "play", "猜猜", "Maybe a new game"),
            example("b", "play", "猜猜", "I bet it is a drawing")
        ]);
        let r = fixture(entries.clone());
        let first = r.retrieve("猜猜", &[], None, &[], "zh").unwrap();
        assert_eq!(first, r.retrieve("猜猜", &[], None, &[], "zh").unwrap(), "retries stay stable");
        let (used, alternative) = if first.contains("Expression fragment a\n") {
            ("Maybe a new game", "b")
        } else { ("I bet it is a drawing", "a") };
        let history = vec![message("assistant", used)];
        let next = r.retrieve("猜猜", &history, None, &[], "zh").unwrap();
        assert!(next.contains(&format!("Expression fragment {alternative}\n")));
        assert_eq!(first, r.retrieve("猜猜", &[], None, &[], "zh").unwrap(), "another session is independent");
        assert_eq!(next, fixture(entries).retrieve("猜猜", &history, None, &[], "zh").unwrap(), "restart is reproducible");
    }
    #[test]
    fn repetition_never_removes_the_only_relevant_example_or_relaxes_gates() {
        let r = fixture(serde_json::json!([example("only", "care", "下雨", "Take an umbrella")]));
        let history = vec![message("assistant", "Take an umbrella")];
        assert!(r.retrieve("下雨", &history, None, &[], "zh").unwrap().contains("Expression fragment only\n"));
        assert!(r.retrieve("新话题", &history, None, &[], "zh").is_none());
        assert!(r.retrieve("下雨", &history, None, &["care".into()], "zh").is_none());
    }

    fn scenario(id: &str, scope: &str, cue: &str, situation: &str, user: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"id":id,"scope":scope,"cues":[cue],"situation":situation,
            "user":user,"response":{"text":text,"intent":"reply"}})
    }

    #[test]
    fn offline_surface_overlap_recovers_paraphrase_and_yields_to_literal_cues() {
        let r = fixture(serde_json::json!([
            scenario("interview", "comfort", "怯场", "用户周三要面试，很紧张", "周三要面试了好紧张", "别慌，你准备得比你以为的充分。"),
            scenario("rain", "care", "带伞", "用户下班时下雨，没带伞", "外面下雨了我没带伞", "那先找个地方躲一躲。")
        ]));
        // 与 situation 同措辞的 paraphrase：字面 cue 全部未命中，表面重叠接住
        let out = r.retrieve("周三要面试，特别紧张", &[], None, &[], "zh").unwrap();
        assert!(out.contains("Expression fragment interview\n"), "{out}");
        assert!(!out.contains("Expression fragment rain\n"), "{out}");
        // 字面 cue 命中时优先，且回退分恒低于字面分
        let out = r.retrieve("周三要面试，特别紧张，也没带伞", &[], None, &[], "zh").unwrap();
        assert!(out.find("Expression fragment rain\n") < out.find("Expression fragment interview\n"), "literal must outrank fallback: {out}");
        // 纯字面场景不受影响
        let out = r.retrieve("今天没带伞", &[], None, &[], "zh").unwrap();
        assert!(out.contains("Expression fragment rain\n") && !out.contains("Expression fragment interview\n"), "{out}");
    }

    #[test]
    fn offline_surface_overlap_never_fills_two_slots_or_matches_thin_input() {
        // 三条同表面、不同 scope：都能过回退线，但只允许入选一个
        let r = fixture(serde_json::json!([
            scenario("a", "comfort", "甲", "用户面试前紧张", "面试前紧张", "a"),
            scenario("b", "care", "乙", "用户面试前紧张", "面试前紧张", "b"),
            scenario("c", "daily", "丙", "用户面试前紧张", "面试前紧张", "c")
        ]));
        let out = r.retrieve("面试前紧张", &[], None, &[], "zh").unwrap();
        assert_eq!(out.lines().filter(|l| l.starts_with("Expression fragment ")).count(), 1, "{out}");
        assert!(out.contains("Expression fragment a\n"), "{out}");
        // 内容词不足或无重叠的输入不触发
        assert!(r.retrieve("嗯", &[], None, &[], "zh").is_none());
        assert!(r.retrieve("去吃饭", &[], None, &[], "zh").is_none());
    }

    #[test]
    fn lexical_fallback_score_stays_below_literal_floor_and_respects_continuation() {
        let entry: Example = serde_json::from_value(serde_json::json!({
            "id":"y","scope":"comfort","cues":[],"situation":"aa bb cc dd ee ff gg","user":"aa bb cc dd ee ff gg",
            "response":{"text":"ok","intent":"reply"}
        })).unwrap();
        // overlap = 4/7 ≈ 0.571：越过常规阈值、低于 continuation 阈值
        let plain = lexical_fallback_score("aa bb cc dd hh ii jj kk", &entry, false).unwrap();
        assert!((0.65..0.80).contains(&plain), "fallback must clear the 0.65 gate yet stay under the 0.80 literal floor: {plain}");
        assert!(lexical_fallback_score("aa bb cc dd hh ii jj kk", &entry, true).is_none(),
            "continuation inputs face the stricter threshold");
        assert!(lexical_fallback_score("嗯", &entry, false).is_none(), "thin inputs never match");
    }
    #[test]
    fn duplicate_lines_across_scopes_do_not_fill_all_slots() {
        let r = fixture(serde_json::json!([
            example("a", "first", "猜猜", "Maybe a new game"),
            example("b", "second", "猜猜", "Maybe a new game!"),
            example("c", "third", "猜猜", "I bet it is a drawing")
        ]));
        let out = r.retrieve("猜猜", &[], None, &[], "zh").unwrap();
        assert_eq!(out.lines().filter(|l| l.starts_with("Expression fragment ")).count(), 2);
        assert!(out.contains("Expression fragment c\n"));
        assert!(out.chars().count() <= MAX_CHARS);
    }
    #[test]
    fn context_cues_also_respect_ascii_boundaries() {
        let mut e = example("duration", "task", "8分钟", "Eight minutes works");
        e["context_cues"] = serde_json::json!(["talk"]);
        let r = fixture(serde_json::json!([e]));
        assert!(r.retrieve("8分钟", &[message("assistant", "A stalk of celery")], None, &[], "zh").is_none());
        assert!(r.retrieve("8分钟", &[message("assistant", "How long is the talk?")], None, &[], "zh").is_some());
    }

    #[test]
    fn sourced_paired_fixtures_obey_learned_scopes() {
        let r = fixture(serde_json::json!([example("quoted-pair", "care", "等一下", "夹具原句")]));
        assert!(r.retrieve("等一下", &[], None, &[], "zh").unwrap().contains("quoted-pair"));
        assert!(r.retrieve("等一下", &[], None, &["care".into()], "zh").is_none());
    }
    #[test]
    fn duration_requires_current_presentation_context() {
        let mut e = example("duration", "task", "8分钟左右", "夹具原句");
        e["context_cues"] = serde_json::json!(["演讲"]);
        let r = fixture(serde_json::json!([e]));
        assert!(r.retrieve("8分钟左右", &[], None, &[], "zh").is_none());
        let history = vec![message("assistant", "英语演讲要讲多久？"), message("user", "8分钟左右")];
        assert!(r.retrieve("8分钟左右", &history, None, &[], "zh").unwrap().contains("duration"));
    }
    #[test]
    fn confirmation_does_not_end_an_active_task() {
        let mut e = example("closed-confirmation", "closure", "嗯", "那就晚安啦");
        e["context_cues"] = serde_json::json!(["晚安"]);
        let mut silence = example("silent-confirmation", "closure", "嗯", "");
        silence["response"]["intent"] = "no_reply".into();
        silence["context_cues"] = e["context_cues"].clone();
        let r = fixture(serde_json::json!([e, silence]));
        assert!(r.retrieve("嗯", &[message("assistant", "要用蓝色吗？")], None, &[], "zh").is_none());
        let closed = r.retrieve("嗯", &[message("assistant", "晚安")], None, &[], "zh").unwrap();
        assert!(closed.contains("closed-confirmation"));
        assert!(!closed.contains("silent-confirmation"));
        assert!(r.retrieve("好，我想聊新话题", &[message("assistant", "晚安")], None, &[], "zh").is_none());
    }
    #[test]
    fn old_emotion_does_not_match_new_topic_and_learned_scope_wins() {
        let r = ExampleRetriever::new("nana", default_embedding());
        let history = vec![message("user", "委屈"), message("assistant", "发生什么了？")];
        assert!(r.retrieve("怎么安装软件", &history, None, &[], "zh").is_none());
        assert!(r.retrieve("方案明明是我写的", &[], None, &["comfort".into()], "zh").is_none());
    }
    #[test]
    fn libraries_have_unique_ids_and_valid_output() {
        for name in ["fixture-a", "fixture-b"] {
            let r = ExampleRetriever::new(name, default_embedding());
            let mut ids = std::collections::HashSet::new();
            assert!(r.entries.len() >= 24);
            for e in r.entries {
                assert!(ids.insert(e.id.clone()));
                assert!(!e.cues.is_empty());
                for lang in ["zh", "ja", "en"] { assert!(e.text_for(lang).is_some()); }
                assert!(e.response["intent"].is_string());
            }
        }
    }
    #[test]
    fn sourced_corpus_has_no_invented_user_turns_or_unbounded_quotes() {
        for name in ["fixture-a", "fixture-b"] {
            let r = ExampleRetriever::new(name, default_embedding());
            let fragments: Vec<_> = r.entries.iter().filter(|e| e.is_fragment()).collect();
            assert!(!fragments.is_empty());
            assert!(!r.entries.iter().any(|e| e.id.starts_with("net-")), "retired generated internet speech returned");
            for e in fragments {
                assert!(e.user.is_empty());
                assert!(e.cues.iter().all(|c| !c.trim().is_empty()));
                for lang in ["zh", "ja", "en"] {
                    assert!(e.text_for(lang).unwrap().chars().count() <= 180);
                }
            }
        }
    }
    #[test]
    fn example_responses_stay_short_enough_for_the_char_budget() {
        for name in ["fixture-a", "fixture-b"] {
            for e in ExampleRetriever::new(name, default_embedding()).entries {
                for lang in ["zh", "ja", "en"] {
                    let n = e.text_for(lang).unwrap().chars().count();
                    assert!(
                        n <= 180,
                        "{name}/{} 回复 {n} 字，过长会挤掉同轮其他示例（预算 {}）",
                        e.id,
                        MAX_CHARS
                    );
                }
            }
        }
    }

    #[test]
    fn sourced_fragments_reach_companion_prompt_without_fabricated_turns() {
        // Production prompt assembly must preserve the fragment marker and must
        // not reinterpret an isolated quote as a synthetic user/assistant pair.
        let r = semantic_fixture(serde_json::json!([fragment("voice-integration", "daily", "离别时停半拍。") ]));
        r.preload();
        let examples = r.retrieve("明天分别", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        for channel in ["", "desktop", "private", "group"] {
            let parts = crate::pipeline::prompt_modules::PromptParts {
                char_id:"vivian".into(), channel:channel.into(),
                examples_block:Some(examples.clone()), ..Default::default()
            };
            let prompt = crate::pipeline::companion_prompt::CompanionPrompt::build(&parts, &[]);
            let messages = prompt.messages(&[], "明天分别", false, None);
            assert!(messages.iter().any(|m|m.role == "system" && m.content.contains("Expression fragment voice-integration")));
        }
    }
    #[test]
    fn missing_dataset_provenance_never_reaches_retrieval() {
        let mut e = example("unverified", "daily", "精确匹配", "旧的自写台词");
        e["source"] = serde_json::Value::Null;
        let r = fixture(serde_json::json!([e]));
        assert!(r.retrieve("精确匹配", &[], None, &[], "zh").is_none());
    }
    #[test]
    fn edited_text_cannot_borrow_an_old_dataset_citation() {
        let mut e = example("edited", "daily", "精确匹配", "夹具原文");
        e["response"]["text"] = "自行润色的新文字".into();
        let r = fixture(serde_json::json!([e]));
        assert!(r.retrieve("精确匹配", &[], None, &[], "zh").is_none());
    }
    struct SemanticFixture(std::sync::atomic::AtomicUsize);
    impl MemoryEmbeddingProvider for SemanticFixture {
        fn dimension(&self) -> usize { 2 }
        fn is_remote(&self) -> bool { true }
        fn embed(&self, text: &str) -> crate::error::VivianResult<Vec<f32>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(if text.contains("离别") || text.contains("标题") { vec![1.0, 0.0] } else { vec![0.0, 1.0] })
        }
    }
    fn fragment(id: &str, scope: &str, text: &str) -> serde_json::Value {
        let mut value = example(id, scope, "对话停顿", text);
        value["user"] = "".into();
        value
    }
    pub(super) fn presentation_fixture() -> ExampleRetriever {
        semantic_fixture(serde_json::json!([fragment("voice-presentation", "daily", "演讲前先试一次。")]))
    }
    fn semantic_fixture(entries: serde_json::Value) -> ExampleRetriever {
        let mut r = fixture(entries);
        r.embedding = Arc::new(SemanticFixture(std::sync::atomic::AtomicUsize::new(0)));
        r.vectors = EmbeddingSnapshot::new(r.embedding.clone(), format!("voice_test_{}", uuid::Uuid::new_v4()), r.entries.iter().map(embedding_text).collect());
        r
    }
    #[test]
    fn fragments_embed_the_utterance_and_render_without_a_fake_dialogue() {
        let r = semantic_fixture(serde_json::json!([
            fragment("voice-one", "daily", "离别时停半拍。"),
            fragment("voice-two", "daily", "离别之后再见。"),
            fragment("voice-three", "daily", "留点时间慢慢聊。"),
            fragment("voice-four", "daily", "这可真是稀奇事。"),
            fragment("voice-five", "daily", "有点意思啊。"),
            fragment("voice-six", "daily", "先放一放也行。"),
            fragment("voice-seven", "daily", "看起来很热闹。"),
            fragment("voice-duplicate", "daily", "离别时停半拍。")
        ]));
        r.preload();
        let out = r.retrieve("明天就要分别", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        assert_eq!(out.lines().filter(|l|l.starts_with("Expression fragment ")).count(), MAX_FRAGMENTS);
        assert_eq!(out.matches("离别时停半拍。").count(), 1, "duplicate wording must not fill both slots");
        assert!(!out.contains("Fictional user:") && !out.contains("Example response:"));
        assert!(out.contains("你平时会这么说："));
        assert!(out.chars().count() <= MAX_CHARS);
        assert!(r.retrieve("不相关的话题", &[], Some(&[0.0, 1.0]), &[], "zh").is_some(), "topic similarity ranks voice references without a hard cutoff");
        assert!(r.retrieve("明天就要分别", &[], Some(&[1.0, 0.0]), &[], "en").is_none());
        let learned = ["daily".into(), "humor".into()];
        assert_eq!(r.retrieve("明天就要分别", &[], Some(&[1.0, 0.0]), &learned, "zh"), Some(out), "learned behavior must not hide a whole voice category");
        assert!(r.retrieve("请把这句翻译成英文", &[], Some(&[1.0, 0.0]), &[], "zh").is_none());
    }
    #[test]
    fn fragment_tags_never_substitute_for_unavailable_semantics() {
        let r = fixture(serde_json::json!([fragment("voice-offline", "daily", "原句。") ]));
        assert!(r.retrieve("对话停顿", &[], None, &[], "zh").is_none());
    }
    #[test]
    fn fragment_followups_use_history_for_ranking_and_new_topics_use_current_input() {
        let r = semantic_fixture(serde_json::json!([
            fragment("voice-context", "daily", "离别时停半拍。"),
            fragment("voice-current", "daily", "留点时间慢慢聊。")
        ]));
        r.preload();
        let history = vec![message("user", "谈谈离别"), message("assistant", "我们从告别的方式说起"),
            message("user", "展开讲讲"), message("assistant", "也可以等对方说完")];
        // Context puts the first quote ahead on an actual short follow-up;
        // a self-contained new topic ranks by its current input instead.
        let out = r.retrieve("然后呢？", &history, Some(&[0.6, 0.8]), &[], "zh").unwrap();
        assert!(out.find("Expression fragment voice-context") < out.find("Expression fragment voice-current"));
        let fresh = r.retrieve("手机软件怎么安装", &history, Some(&[0.6, 0.8]), &[], "zh").unwrap();
        assert!(fresh.find("Expression fragment voice-current") < fresh.find("Expression fragment voice-context"));
        let without_history = r.retrieve("然后呢？", &[], Some(&[0.6, 0.8]), &[], "zh").unwrap();
        assert!(without_history.find("Expression fragment voice-current") < without_history.find("Expression fragment voice-context"));
        assert!(r.retrieve("这个呢？", &history, Some(&[0.0, 1.0]), &[], "zh").is_some());
    }
    #[test]
    fn fragments_keep_their_source_language_even_with_translated_topic_tags() {
        let en: Example = serde_json::from_value(fragment("voice-en-test", "daily", "That makes sense.")).unwrap();
        let ja: Example = serde_json::from_value(fragment("voice-ja-test", "daily", "そうなんですね。")).unwrap();
        assert_eq!(entry_lang(&en), "en");
        assert_eq!(entry_lang(&ja), "ja");
    }
    #[test]
    fn semantic_paraphrase_reuses_query_and_indexes_only_once() {
        let provider = Arc::new(SemanticFixture(std::sync::atomic::AtomicUsize::new(0)));
        let mut r = fixture(serde_json::json!([example("creative-choice", "daily", "标题", "test"), example("other", "care", "下雨", "other")]));
        r.embedding = provider.clone();
        r.vectors = EmbeddingSnapshot::new(provider.clone(), "pair_semantic_fixture".into(), r.entries.iter().map(embedding_text).collect());
        r.preload();
        provider.0.store(0, std::sync::atomic::Ordering::Relaxed);
        let result = r.retrieve("名字太明显，会不会泄露故事", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        assert!(result.contains("creative-choice"));
        r.preload();
        assert_eq!(provider.0.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(result.lines().filter(|line| line.starts_with("Expression fragment ")).count() <= MAX_EXAMPLES);
        // A wrong-dimension shared query must be replaced, never silently compared.
        r.retrieve("标题", &[], Some(&[1.0]), &[], "zh");
        assert_eq!(provider.0.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
    #[test]
    fn revised_cues_rebuild_vectors_without_mixing_old_and_new_indices() {
        use super::example_library::{ExampleEdit, ExampleOverride};
        let provider = Arc::new(SemanticFixture(std::sync::atomic::AtomicUsize::new(0)));
        let r = ExampleRetriever::new("test", provider);
        let sample:Example = serde_json::from_value(example("grown-semantic", "daily", "离别", "第一种表达")).unwrap();
        let mut update = ExampleOverride {scope:"daily".into(),understanding:None,updated_at:1.0,
            edit:ExampleEdit{id:sample.id.clone(),reference:None,reason:"更新场景".into(),example:Some(sample)}};
        // An empty preview builds the immutable corpus but starts no embedding I/O.
        assert!(r.retrieve_growing("", &[], None, &[], &[update.clone()], "zh").is_none());
        let first = r.revised.read().as_ref().unwrap().clone();
        first.vectors.preload();
        assert_eq!(first.vectors.get().unwrap()[0], vec![1.0, 0.0]);
        let sample = update.edit.example.as_mut().unwrap();
        sample.cues = vec!["面试".into()]; sample.user = "面试".into();
        sample.response["text"] = "第二种表达".into();
        sample.source = Some(example_library::fixture_source("第二种表达"));
        r.retrieve_growing("", &[], None, &[], &[update.clone()], "zh");
        let second = r.revised.read().as_ref().unwrap().clone();
        assert_ne!(first.key, second.key);
        second.vectors.preload();
        assert_eq!(second.vectors.get().unwrap()[0], vec![0.0, 1.0]);
        assert_eq!(first.vectors.get().unwrap()[0], vec![1.0, 0.0]);
        let output = r.retrieve_growing("准备迎接新的挑战", &[], Some(&[0.0, 1.0]), &[], &[update], "zh").unwrap();
        assert!(output.contains("第二种表达")); assert!(!output.contains("第一种表达"));
    }

    #[test]
    fn retrieval_selects_examples_by_interface_language() {
        // 三语示例混在同一个 voice_fragments.json 里：检索必须按界面语言选档，
        // 否则中文对话会召回 style-en/ja 示例，英文对话会一直吃中文示例
        // （模型直接跟着示例的语言说话）。
        let r = semantic_fixture(serde_json::json!([
            fragment("voice-en-fixture", "daily", "That makes sense."),
            fragment("voice-ja-fixture", "daily", "そうなんですね。"),
            fragment("voice-zh-fixture", "daily", "离别时停半拍。")
        ]));
        r.preload();
        for (lang,id,query) in [("en","voice-en-fixture",vec![0.0,1.0]),("ja","voice-ja-fixture",vec![0.0,1.0]),("zh","voice-zh-fixture",vec![1.0,0.0])] {
            let out = r.retrieve("semantic fixture", &[], Some(&query), &[], lang).unwrap();
            assert!(out.contains(id));
            let other = if lang=="en" {"ja"} else {"en"};
            assert!(!r.retrieve("semantic fixture", &[], Some(&query), &[], other).unwrap_or_default().contains(id));
        }
    }

    #[test]
    fn source_tasks_do_not_borrow_venting_or_emotion_repair_scripts() {
        let retriever = fixture(serde_json::json!([
            example("vent-fixture", "comfort", "别给我建议", "夹具中的原句甲"),
            example("tired-fixture", "care", "不想讲经过", "夹具中的原句乙")
        ]));
        assert!(retriever.retrieve("把“别给我建议”翻译成英文。", &[], None, &[], "zh").is_none());
        assert!(source_transformation("把“今天累死了，不想解释”翻译成英文。"));
        assert!(retriever.retrieve("别分析我，帮我分析这段代码。", &[], None, &[], "zh").is_none());
        assert!(retriever.retrieve("我只想吐槽，别给我建议。", &[], None, &[], "zh").is_some());
        assert!(retriever.retrieve("今天累死了，不想讲经过。", &[], None, &[], "zh").is_some());
        assert!(!source_transformation("润色后不像自己"));
    }

    #[test]
    fn recall_desc_drives_semantic_matching_and_filters_irrelevant_turns() {
        let mut tired = fragment("voice-tired", "comfort", "行吧行吧，先瘫一会儿。");
        tired["recall_desc"] = "当用户表达加班后非常疲惫、提不起劲想休息，适合轻松纵容对方歇一会儿时召回。".into();
        let mut surprise = fragment("voice-surprise", "daily", "哈？真的假的。");
        surprise["recall_desc"] = "当用户提到离别或意外重逢的惊喜时刻时召回。".into();

        // SemanticFixture maps texts containing "离别" -> [1.0, 0.0], others -> [0.0, 1.0].
        // Notice the reply wording "哈？真的假的。" does NOT contain "离别", ONLY recall_desc does!
        let r = semantic_fixture(serde_json::json!([tired, surprise]));
        r.preload();

        // Query [1.0, 0.0] matches voice-surprise via recall_desc, and filters out voice-tired (score 0.0 < threshold).
        let out = r.retrieve("明天就要离别了", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        assert!(out.contains("Expression fragment voice-surprise\n"), "{out}");
        assert!(!out.contains("Expression fragment voice-tired\n"), "{out}");
        assert!(out.contains("适用语境：当用户提到离别或意外重逢的惊喜时刻时召回。"), "{out}");

        // Orthogonal query against a corpus whose recall_desc does not match returns None instead of spamming.
        let single = semantic_fixture(serde_json::json!([{
            "id": "voice-only-parting",
            "scope": "daily",
            "cues": ["离别"],
            "situation": "告别",
            "recall_desc": "当用户谈到离别、告别或分别的不舍情绪时召回。",
            "user": "",
            "response": {"text": "慢走，下次见。", "intent": "reply"},
            "source": example_library::fixture_source("慢走，下次见。")
        }]));
        single.preload();
        assert!(single.retrieve("完全无关的查询", &[], Some(&[0.0, 1.0]), &[], "zh").is_none());
    }

    #[test]
    fn recall_desc_prunes_weak_trailing_candidates_by_top_margin() {
        struct GradedProvider;
        impl MemoryEmbeddingProvider for GradedProvider {
            fn dimension(&self) -> usize { 2 }
            fn is_remote(&self) -> bool { true }
            fn embed(&self, _: &str) -> crate::error::VivianResult<Vec<f32>> { Ok(vec![1.0, 0.0]) }
            fn embed_batch(&self, texts: &[String]) -> crate::error::VivianResult<Vec<Vec<f32>>> {
                Ok(texts.iter().map(|t| {
                    if t.contains("高度匹配") { vec![1.0, 0.0] }       // cosine = 1.00
                    else if t.contains("次优匹配") { vec![0.92, 0.39] } // cosine ≈ 0.92 (diff 0.08 <= 0.14)
                    else { vec![0.60, 0.80] }                           // cosine = 0.60 (diff 0.40 > 0.14, pruned)
                }).collect())
            }
        }
        let mut a = fragment("voice-top", "comfort", "第一句。");
        a["recall_desc"] = "高度匹配当前疲惫安抚场景时召回。".into();
        let mut b = fragment("voice-second", "daily", "第二句。");
        b["recall_desc"] = "次优匹配当前日常陪伴场景时召回。".into();
        let mut c = fragment("voice-weak", "humor", "第三句。");
        c["recall_desc"] = "弱相关搞笑场景时召回。".into();

        let mut r = fixture(serde_json::json!([a, b, c]));
        r.embedding = Arc::new(GradedProvider);
        r.vectors = EmbeddingSnapshot::new(
            r.embedding.clone(),
            format!("margin_test_{}", uuid::Uuid::new_v4()),
            r.entries.iter().map(embedding_text).collect(),
        );
        r.preload();
        let out = r.retrieve("今天很累", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        assert!(out.contains("Expression fragment voice-top\n"), "{out}");
        assert!(out.contains("Expression fragment voice-second\n"), "{out}");
        assert!(!out.contains("Expression fragment voice-weak\n"), "weak trailing candidate should be pruned: {out}");
    }

    #[test]
    fn non_literal_semantic_pairs_between_055_and_065_are_not_silently_dropped() {
        struct MidPairProvider;
        impl MemoryEmbeddingProvider for MidPairProvider {
            fn dimension(&self) -> usize { 2 }
            fn is_remote(&self) -> bool { true }
            fn embed(&self, _: &str) -> crate::error::VivianResult<Vec<f32>> { Ok(vec![1.0, 0.0]) }
            fn embed_batch(&self, texts: &[String]) -> crate::error::VivianResult<Vec<Vec<f32>>> {
                // cosine = 0.60, strictly inside [0.55, 0.65)
                Ok(texts.iter().map(|_| vec![0.60, 0.80]).collect())
            }
        }
        let mut p = example("mid-pair", "comfort", "特定触发词", "先坐下喘口气");
        p["recall_desc"] = "用户表达疲惫想休息时使用。".into();
        let mut r = fixture(serde_json::json!([p]));
        r.embedding = Arc::new(MidPairProvider);
        r.vectors = EmbeddingSnapshot::new(
            r.embedding.clone(),
            format!("mid_pair_test_{}", uuid::Uuid::new_v4()),
            r.entries.iter().map(embedding_text).collect(),
        );
        r.preload();
        let out = r.retrieve("今天快撑不住了", &[], Some(&[1.0, 0.0]), &[], "zh")
            .expect("semantic non-literal pair at 0.60 should survive");
        assert!(out.contains("Expression fragment mid-pair\n"), "{out}");
    }

    #[test]
    fn literal_pair_hit_does_not_prune_strong_semantic_fragment_across_scales() {
        struct FragmentProvider;
        impl MemoryEmbeddingProvider for FragmentProvider {
            fn dimension(&self) -> usize { 2 }
            fn is_remote(&self) -> bool { true }
            fn embed(&self, _: &str) -> crate::error::VivianResult<Vec<f32>> { Ok(vec![1.0, 0.0]) }
            fn embed_batch(&self, texts: &[String]) -> crate::error::VivianResult<Vec<Vec<f32>>> {
                Ok(texts.iter().map(|t| {
                    if t.contains("语义片段") { vec![0.62, 0.784_601_8] } // cosine ≈ 0.62
                    else { vec![0.0, 1.0] }
                }).collect())
            }
        }
        let mut p = example("lit-pair", "small_talk", "舒服", "听着挺自在");
        p["recall_desc"] = "一般闲聊场景。".into();
        let mut f = fragment("voice-sem", "comfort", "嗯，不问");
        f["recall_desc"] = "语义片段命中疲惫或安静需求。".into();
        let mut r = fixture(serde_json::json!([p, f]));
        r.embedding = Arc::new(FragmentProvider);
        r.vectors = EmbeddingSnapshot::new(
            r.embedding.clone(),
            format!("scale_margin_test_{}", uuid::Uuid::new_v4()),
            r.entries.iter().map(embedding_text).collect(),
        );
        r.preload();
        let out = r.retrieve("今天这样挺舒服的", &[], Some(&[1.0, 0.0]), &[], "zh").unwrap();
        assert!(out.contains("Expression fragment lit-pair\n"), "{out}");
        assert!(out.contains("Expression fragment voice-sem\n"), "semantic fragment must not be pruned by literal pair score: {out}");
    }

    #[test]
    fn retrieve_for_scopes_picks_matching_fragments_without_remote_embeddings_and_penalizes_repeats() {
        let mut g1 = fragment("voice-greet-1", "greeting", "早啊，睡得还行吗");
        g1["recall_desc"] = "早上打招呼。".into();
        let mut g2 = fragment("voice-greet-2", "greeting", "嗨，来啦");
        g2["recall_desc"] = "轻松打招呼。".into();
        let mut other = fragment("voice-other-1", "awkward", "尴尬");
        other["recall_desc"] = "社死现场。".into();
        let mut pair_same_scope = example("pair-greet", "greeting", "你好", "你好呀");
        pair_same_scope["recall_desc"] = "问候。".into();
        let r = fixture(serde_json::json!([g1, g2, other, pair_same_scope]));
        let out = r.retrieve_for_scopes(&["greeting"], &[], "wake-event", "zh", 2).unwrap();
        assert!(out.contains("Expression fragment voice-greet-1\n"), "{out}");
        assert!(out.contains("Expression fragment voice-greet-2\n"), "{out}");
        assert!(!out.contains("Expression fragment voice-other-1\n"), "{out}");
        assert!(!out.contains("Expression fragment pair-greet\n"), "{out}");
        let repeated_history = vec![message("assistant", "早啊，睡得还行吗")];
        let one = r.retrieve_for_scopes(&["greeting"], &repeated_history, "wake-event", "zh", 1).unwrap();
        assert!(one.contains("Expression fragment voice-greet-2\n"), "should rotate away from recent reply: {one}");
    }

    #[test]
    fn closure_pairs_match_natural_farewells_but_block_semantic_leakage() {
        let mut bye = example("bye-pair", "closure", "晚安", "晚安，早点歇着");
        bye["recall_desc"] = "用户准备睡觉告别结束对话。".into();
        let r = semantic_fixture(serde_json::json!([bye]));
        r.preload();
        // Multi-char unambiguous farewell inside a longer natural closing sentence matches.
        assert!(r.retrieve("好啦我先睡了，晚安", &[], Some(&[1.0, 0.0]), &[], "zh").is_some());
        // Even with cosine 1.0 (if query mapped there), non-literal input must never trigger a closure pair.
        assert!(r.retrieve("明天打算怎么安排离别", &[], Some(&[1.0, 0.0]), &[], "zh").is_none());
    }

    #[test]
    fn perception_alignment_breaks_near_ties_without_bypassing_thresholds() {
        struct TieProvider;
        impl MemoryEmbeddingProvider for TieProvider {
            fn dimension(&self) -> usize { 2 }
            fn is_remote(&self) -> bool { true }
            fn embed(&self, _: &str) -> crate::error::VivianResult<Vec<f32>> { Ok(vec![1.0, 0.0]) }
            fn embed_batch(&self, texts: &[String]) -> crate::error::VivianResult<Vec<Vec<f32>>> {
                Ok(texts.iter().map(|t| {
                    if t.contains("低相关") { vec![0.40, 0.916_5] } // below 0.52 floor
                    else { vec![0.70, 0.714_1] } // equal tie above threshold
                }).collect())
            }
        }
        let mut tease = fragment("voice-tease", "teasing", "你自己信？");
        tease["recall_desc"] = "平手候选调侃。".into();
        let mut vent = fragment("voice-vent", "venting", "最烦这种，白弄");
        vent["recall_desc"] = "平手候选吐槽。".into();
        let mut low_vent = fragment("voice-low-vent", "venting", "低相关吐槽");
        low_vent["recall_desc"] = "低相关吐槽内容。".into();
        let mut r = fixture(serde_json::json!([tease, vent, low_vent]));
        r.embedding = Arc::new(TieProvider);
        r.vectors = EmbeddingSnapshot::new(
            r.embedding.clone(),
            format!("align_test_{}", uuid::Uuid::new_v4()),
            r.entries.iter().map(embedding_text).collect(),
        );
        r.preload();
        let hints = RetrievalHints {
            emotion: Some(("frustrated", 0.80)),
            intent: Some(("complaint", 0.75)),
        };
        let out = r.retrieve_growing_with_hints("又被推翻重来", &[], Some(&[1.0, 0.0]), &[], &[], "zh", hints).unwrap();
        assert!(out.find("Expression fragment voice-vent\n").unwrap() < out.find("Expression fragment voice-tease\n").unwrap(), "{out}");
        assert!(!out.contains("Expression fragment voice-low-vent\n"), "hints must never admit below-threshold entry: {out}");
    }
}
