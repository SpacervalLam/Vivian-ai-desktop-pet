use rand::seq::SliceRandom;
use serde::Deserialize;

use super::*;
use crate::{
    dialogue::DialogueManager,
    memory::relationship_narrative::{self, NarrativeEntry, NarrativeKind},
    pipeline::steps::{generation::ResponseParsingRunnable, memory::MemoryRetrievalStep},
    providers::{base::TASK_DIALOGUE, ModelRouter},
};

const CHARACTERS: [&str; 5] = ["vivian", "nana", "chatgpt", "claude", "deepseek"];
const PRIVATE_DETAIL: &str = "盐罐里那张配方纸";

#[derive(Deserialize)]
struct Scenario {
    id: String,
    criteria: String,
    turns: Vec<Turn>,
}

#[derive(Deserialize)]
struct Turn {
    input: String,
    channel: Option<String>,
    #[serde(default)]
    expect_relationship_note: bool,
}

pub(super) fn install_character_packs(directory: &std::path::Path, characters: &[&str]) {
    use crate::character_packages::{activate, import_character_package, text};
    let catalog: Vec<Value> = serde_json::from_slice(
        &std::fs::read(directory.join("catalog.json")).unwrap(),
    ).unwrap();
    for character in characters {
        let entry = catalog.iter().find(|entry| entry["id"].as_str() == Some(*character))
            .unwrap_or_else(|| panic!("Missing evaluation package {character}"));
        let archive = directory.join(entry["filename"].as_str().unwrap());
        import_character_package(archive.to_string_lossy().into_owned()).unwrap();
        activate(character).unwrap();
        assert!(!text(character, "personality.md").trim().is_empty());
    }
}

fn evaluation_router() -> Option<ModelRouter> {
    if std::env::var("VIVIAN_MULTI_TURN_LIVE").as_deref() != Ok("1") {
        return None;
    }
    let mut config = crate::config::AppConfig::default();
    config.enable_routing_matrix = false;
    config.ai.provider = "chat_completions".into();
    config.ai.endpoint = Some(std::env::var("VIVIAN_EVAL_ENDPOINT").unwrap());
    config.ai.api_key = Some(std::env::var("VIVIAN_EVAL_API_KEY").unwrap());
    config.ai.model = std::env::var("VIVIAN_EVAL_MODEL").unwrap();
    config.network.proxy_mode = "direct".into();
    let router = ModelRouter::new(&config).unwrap();
    router.set_emit_enabled(false);
    Some(router)
}

fn seed_relationship_note(character: &str, dialogue: &DialogueManager) {
    let source = "fixture-lemon-cake";
    let detail = format!("昨晚一起烤柠檬蛋糕，约好把{PRIVATE_DETAIL}收好。");
    let yesterday = chrono::Local::now() - chrono::Duration::days(1);
    let mut message = ChatMessage::user(&detail);
    message.timestamp = Some(yesterday);
    dialogue.add_message_with_metadata(message, json!({
        "utterance_id": source, "speaker": "user", "listener": character, "knowledge_source": "direct"
    }));
    relationship_narrative::append(character, vec![NarrativeEntry {
        id: format!("rn:{source}:shared_experience"),
        kind: NarrativeKind::SharedExperience,
        text: detail.clone(),
        evidence_message_id: source.into(),
        evidence_quote: detail,
        created_at: yesterday.timestamp(),
        private_exchange_verified: true,
        recall_aliases: vec!["那次酸甜烘焙".into()],
        last_mentioned_at: None,
    }]).unwrap();
}

#[tokio::test]
#[ignore = "requires isolated scenario data and explicitly prepared character packages"]
async fn evaluate_five_character_transcripts() {
    assert!(std::env::var_os("VIVIAN_TEST_DATA_DIR").is_some());
    let output = std::path::PathBuf::from(std::env::var_os("VIVIAN_MULTI_TURN_OUTPUT").unwrap());
    let packs = std::path::PathBuf::from(std::env::var_os("VIVIAN_MULTI_TURN_PACKS").unwrap());
    install_character_packs(&packs, &CHARACTERS);
    let router = evaluation_router();
    let scenarios: Vec<Scenario> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/companion-multi-turn.json"
    )).unwrap();
    let names = regex::Regex::new("(?i)vivian|nana|chatgpt|claude|deepseek").unwrap();
    let mut answer_key = serde_json::Map::new();
    let mut review = Vec::new();
    let mut model_calls = 0usize;
    for scenario in scenarios {
        assert!((4..=6).contains(&scenario.turns.len()), "{}", scenario.id);
        let mut transcripts = Vec::new();
        for character in CHARACTERS {
            let persona = Arc::new(PersonaEngine::new(character).unwrap());
            persona.set_language("zh");
            let mut builder = PromptBuildingStep::new()
                .with_char_id(character).with_language("zh").with_native_fc(true);
            let name = persona.get_name();
            assert_eq!(name.to_lowercase(), character);
            let parser = ResponseParsingRunnable::new().with_persona(persona.clone());
            builder.persona = Some(persona);
            builder.example_retriever = Some(Arc::new(crate::persona::example_retriever::ExampleRetriever::new(
                character,
                crate::memory::embedding::default_embedding(),
            )));

            // Only the fixture record persists. Generated replies feed the next turn
            // in the same audience without leaking private history into a new audience.
            let dialogue = DialogueManager::new(16, character);
            if scenario.turns.iter().any(|turn| turn.expect_relationship_note) {
                seed_relationship_note(character, &dialogue);
            }
            let mut channel = "wechat";
            let mut history = Vec::<ChatMessage>::new();
            let mut turns = Vec::new();
            for (index, turn) in scenario.turns.iter().enumerate() {
                if let Some(next) = turn.channel.as_deref().filter(|next| *next != channel) {
                    history.clear();
                    channel = next;
                }
                let group = crate::sns_store::is_group(channel);
                let mut state = PipelineState {
                    current_channel: channel.into(), messages: history.clone(),
                    user_input: turn.input.clone(), should_respond: true, ..Default::default()
                };
                state.metadata["communication_context"] = json!({
                    "speaker": "user", "listener": if group { "all" } else { character },
                    "knowledge_source": if group { "broadcast" } else { "direct" },
                    "current_character": character,
                });
                state.memory_text = MemoryRetrievalStep::relationship_context(
                    &state, character, &turn.input, &dialogue).map(|(_, text)| text).unwrap_or_default();
                assert_eq!(!state.memory_text.is_empty(), turn.expect_relationship_note,
                    "{}/{character}/{}", scenario.id, index + 1);
                let built = PipelineState::from_json(builder.ainvoke(state.to_json(), None).await.unwrap());
                let messages = AIResponseGenerationRunnable::dialogue_messages(&built).unwrap();
                assert_eq!(messages.iter().any(|message| message.content.contains("[RELATIONSHIP_NARRATIVE]")),
                    turn.expect_relationship_note, "{}/{character}/{}", scenario.id, index + 1);
                if group {
                    assert!(messages.iter().all(|message| !message.content.contains(PRIVATE_DETAIL)),
                        "Private event leaked into {}/{character}/{}", scenario.id, index + 1);
                }
                if let Some(previous) = history.last().filter(|message| message.role == "assistant") {
                    assert!(messages.iter().any(|message| message.role == "assistant"
                        && message.content.contains(&previous.content)));
                }

                let reply = if let Some(router) = &router {
                    let request = AIResponseGenerationRunnable::build_native_chat_request(
                        TASK_DIALOGUE, messages, built.tool_definitions)
                        .with_reasoning(false).with_temperature(0.7).with_max_tokens(1000);
                    model_calls += 1;
                    let result = tokio::time::timeout(
                        std::time::Duration::from_secs(60), router.generate_with_tools(request),
                    ).await.unwrap_or_else(|_| panic!("Model timeout for {}/{character}/{}", scenario.id, index + 1))
                        .unwrap_or_else(|error| panic!("{} / {character} / {}: {error}", scenario.id, index + 1));
                    assert!(result.tool_calls.is_empty(), "Dialogue fixture must not require tools");
                    let response = PipelineState {
                        should_respond: true,
                        current_channel: channel.into(),
                        response_text: result.content,
                        ..Default::default()
                    };
                    let parsed = PipelineState::from_json(parser.ainvoke(response.to_json(), None).await.unwrap());
                    crate::pipeline::spoken_reply::text(&parsed.text)
                } else {
                    format!("离线占位回应 {}", index + 1)
                };
                history.push(ChatMessage::user(&turn.input));
                if !reply.trim().is_empty() {
                    history.push(ChatMessage::assistant(&reply));
                }
                turns.push(json!({"input":turn.input,"channel": channel,
                    "reply": names.replace_all(&reply, "[角色名]")}));
            }
            transcripts.push((character, turns));
        }
        transcripts.shuffle(&mut rand::rng());
        let entries: Vec<_> = transcripts.into_iter().enumerate().map(|(index, (character, turns))| {
            let label = format!("{}-{}", scenario.id, (b'A' + index as u8) as char);
            answer_key.insert(label.clone(), json!(character));
            json!({"label":label,"turns":turns})
        }).collect();
        review.push(json!({"scenario":scenario.id,"criteria":scenario.criteria,"transcripts":entries}));
    }
    let report = json!({
        "mode": if router.is_some() { "live" } else { "offline_wiring_check" },
        "model_calls": model_calls,
        "scenarios": review,
    });
    for (file, value) in [("review.json", report), ("answer-key.json", json!(answer_key))] {
        crate::utils::fs::write_atomic(&output.join(file), &serde_json::to_string_pretty(&value).unwrap()).unwrap();
    }
}
