// Reuse production modules, never copied implementations.
#[path = "../src-tauri/src/providers/base.rs"]
pub mod base;
#[path = "../src-tauri/src/providers/capabilities.rs"]
pub mod capabilities;
#[path = "../src-tauri/src/providers/compatibility/mod.rs"]
pub mod compatibility;
#[path = "../src-tauri/src/providers/chat_completions.rs"]
pub mod chat_completions;
#[path = "../src-tauri/src/providers/declarative.rs"]
pub mod declarative;
#[path = "../src-tauri/src/providers/doubao.rs"]
pub mod doubao;
#[path = "../src-tauri/src/providers/gemini.rs"]
pub mod gemini;
#[path = "../src-tauri/src/providers/message_format.rs"]
pub mod message_format;
#[path = "../src-tauri/src/providers/openai_compat.rs"]
pub mod openai_compat;
#[path = "../src-tauri/src/providers/openai_responses.rs"]
pub mod openai_responses;
#[path = "../src-tauri/src/providers/responses_wire.rs"]
mod responses_wire;
#[path = "../src-tauri/src/providers/reasoning.rs"]
pub mod reasoning;
#[path = "../src-tauri/src/providers/reasoning_profiles.rs"]
pub mod reasoning_profiles;
#[path = "../src-tauri/src/providers/request_body.rs"]
pub mod request_body;
#[path = "../src-tauri/src/providers/routing.rs"]
pub mod routing;
#[path = "../src-tauri/src/providers/spark.rs"]
pub mod spark;
#[path = "../src-tauri/src/providers/spec.rs"]
pub mod spec;
// The desktop response schema generator depends on the complete brain.
pub mod schema {
    pub fn emit_response_tool_definition() -> serde_json::Value {
        serde_json::json!({"name":"emit_response","input_schema":{"type":"object"}})
    }
    pub fn is_emit_response_call(name: &str) -> bool { name == "emit_response" }
}
#[path = "../src-tauri/src/providers/preset_adapter.rs"]
pub mod preset_adapter;
#[path = "../src-tauri/src/providers/native_protocol.rs"]
pub mod native_protocol;
#[path = "../src-tauri/src/providers/protocol_program.rs"]
pub mod protocol_program;
#[path = "../src-tauri/src/providers/anthropic.rs"]
pub mod anthropic;
#[path = "../src-tauri/src/providers/gemini_interactions.rs"]
pub mod gemini_interactions;
#[path = "../src-tauri/src/providers/spec_path.rs"]
pub mod spec_path;
#[path = "../src-tauri/src/providers/sse.rs"]
pub mod sse;
#[path = "../src-tauri/src/providers/thinking_stripper.rs"]
pub mod thinking_stripper;
#[path = "../src-tauri/src/providers/transport.rs"]
pub mod transport;
#[path = "../src-tauri/src/providers/usage_store.rs"]
pub mod usage_store;
#[path = "../src-tauri/src/providers/user_identity.rs"]
pub mod user_identity;
#[path = "../src-tauri/src/providers/web_citations.rs"]
pub mod web_citations;
#[path = "../src-tauri/src/providers/wenxin.rs"]
pub mod wenxin;
#[path = "../src-tauri/src/providers/zhipu.rs"]
pub mod zhipu;
