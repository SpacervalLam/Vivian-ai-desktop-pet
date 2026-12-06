use crate::providers::base::ToolDefinition;
use crate::tools::{registry::ToolSystem, types::Tool};
use crate::types::response::MessageToolCall;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(crate) struct ToolOffer {
    pub definitions: Vec<ToolDefinition>,
    implementations: HashMap<String, Arc<dyn Tool>>,
}

impl ToolOffer {
    pub fn capture(system: &ToolSystem, names: &[&str]) -> Self {
        let mut offer = Self {
            definitions: Vec::new(),
            implementations: HashMap::new(),
        };
        for (definition, implementation) in system.work_tool_definitions(names) {
            if offer
                .implementations
                .insert(definition.name.clone(), implementation)
                .is_none()
            {
                offer.definitions.push(ToolDefinition {
                    name: definition.name,
                    description: definition.description,
                    parameters: definition.input_schema,
                });
            }
        }
        offer
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.implementations.get(name)
    }
}

pub(crate) fn preserve_unique_call_ids(calls: &mut [MessageToolCall], seen: &mut HashSet<String>) {
    for call in calls {
        if call.id.is_empty() || !seen.insert(call.id.clone()) {
            call.id = format!("call_{}", uuid::Uuid::new_v4().simple());
            seen.insert(call.id.clone());
        }
    }
}

#[cfg(test)]
mod work_effect_regressions {
    use super::*;
    use crate::{
        brain::{coding_agent::execute_audited_tool_use, coding_event_log, work_effects},
        providers::base::{LLMRequest, TASK_WORK_AGENT},
        tools::types::*,
        types::response::ChatMessage,
    };
    use serde_json::{json, Value};
    use std::{io::Write, path::PathBuf};

    struct WriteProbe {
        output: PathBuf,
        pause: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait::async_trait]
    impl Tool for WriteProbe {
        fn name(&self) -> &str {
            "run_command"
        }
        fn description(&self) -> &str {
            "Record a local test effect"
        }
        fn parameters_schema(&self) -> Value {
            json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]})
        }
        async fn validate_input(&self, _: &Value, _: &ToolUseContext) -> ValidationResult {
            ValidationResult::success(None)
        }
        async fn check_permissions(&self, _: &Value, _: &ToolUseContext) -> PermissionResult {
            PermissionResult::ask("fixture approval")
        }
        async fn call(&self, _: Value, _: &ToolUseContext) -> ToolResult {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.output)
                .unwrap();
            writeln!(file, "effect").unwrap();
            file.sync_all().unwrap();
            if let Some(pause) = &self.pause {
                pause.notify_one();
                std::future::pending::<()>().await;
            }
            ToolResult::standard_success(
                "verified fixture receipt",
                Some(json!({"exit_code":0,"actual_effect":"effect"})),
            )
        }
        fn is_read_only(&self) -> bool {
            false
        }
        fn risk(&self) -> ToolRiskTier {
            ToolRiskTier::Shell
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::System
        }
    }

    fn context(directory: &std::path::Path) -> ToolUseContext {
        ToolUseContext {
            access_level: Some(AgentAccessLevel::FsWrite),
            working_directory: directory.to_string_lossy().into_owned(),
            ..Default::default()
        }
        .with_agent_kind("work")
        .with_char_id("work-effect-fixture")
        .with_session_id(&uuid::Uuid::new_v4().to_string())
    }

    #[tokio::test]
    async fn offline_model_sees_the_actual_offer_and_only_approved_calls_have_effects() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("effects.txt");
        let tools = ToolSystem::new();
        tools.register_tool(Arc::new(WriteProbe {
            output: output.clone(),
            pause: None,
        }));
        let ctx = context(directory.path());
        let approval_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (router, requests, server) = crate::pipeline::tool_execution::tests::scripted_executor(vec![
            json!({"role":"assistant","tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"Write-Output fixture\"}"}}]}),
            json!({"role":"assistant","content":"done"}),
        ]).await;
        let offer = ToolOffer::capture(&tools, &["run_command"]);
        let request = LLMRequest::new(
            TASK_WORK_AGENT,
            vec![ChatMessage::user("Run the approved fixture")],
        )
        .with_tools(offer.definitions.clone());
        let call = router
            .generate_with_tools(request)
            .await
            .unwrap()
            .tool_calls
            .remove(0);
        let closed = ToolOffer::capture(&tools, &[]);
        let hidden = execute_audited_tool_use(
            "hidden",
            &call.name,
            call.arguments.clone(),
            &closed,
            &tools,
            &ctx,
            None,
            None,
        )
        .await;
        assert_eq!(hidden.error.as_deref(), Some("ToolNotDisclosed"));
        assert!(!output.exists());
        let observed = approval_count.clone();
        let allowed = execute_audited_tool_use(
            &call.id,
            &call.name,
            call.arguments.clone(),
            &offer,
            &tools,
            &ctx,
            Some(Arc::new(move |_, _| {
                observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                true
            })),
            None,
        )
        .await;
        assert!(allowed.success, "{allowed:?}");
        assert_eq!(approval_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        let receipts = work_effects::list(&ctx.session_id).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].phase, work_effects::Phase::Settled);
        let next_request = LLMRequest::new(
            TASK_WORK_AGENT,
            vec![
                ChatMessage::user("Summarize the verified result"),
                ChatMessage::assistant_with_tool_calls(
                    "",
                    vec![crate::types::response::MessageToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    }],
                ),
                ChatMessage::tool_result(allowed.data.unwrap().to_string(), call.id),
            ],
        )
        .with_tools(offer.definitions.clone());
        router.generate_with_tools(next_request).await.unwrap();
        let denied = execute_audited_tool_use(
            "denied",
            &call.name,
            call.arguments.clone(),
            &offer,
            &tools,
            &ctx,
            Some(Arc::new(|_, _| false)),
            None,
        )
        .await;
        assert!(!denied.success);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "effect\n");
        assert_eq!(
            work_effects::list(&ctx.session_id).unwrap()[0].phase,
            work_effects::Phase::Prepared
        );
        tools.register_tool(Arc::new(WriteProbe {
            output: output.clone(),
            pause: None,
        }));
        let stale = execute_audited_tool_use(
            "stale",
            &call.name,
            call.arguments,
            &offer,
            &tools,
            &ctx,
            Some(Arc::new(|_, _| true)),
            None,
        )
        .await;
        assert_eq!(stale.error.as_deref(), Some("ToolDefinitionChanged"));
        assert_eq!(std::fs::read_to_string(output).unwrap(), "effect\n");
        server.abort();
        let requests = requests.lock();
        assert_eq!(requests[0]["tools"][0]["function"]["name"], "run_command");
        assert!(requests[1]["messages"]
            .to_string()
            .contains("actual_effect"));
    }

    #[tokio::test]
    async fn dropping_an_in_flight_write_requires_reconciliation_before_fresh_dispatch() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("effects.txt");
        let tools = ToolSystem::new();
        let reached = Arc::new(tokio::sync::Notify::new());
        tools.register_tool(Arc::new(WriteProbe {
            output: output.clone(),
            pause: Some(reached.clone()),
        }));
        let ctx = context(directory.path());
        let audit = coding_event_log::Context {
            session_id: ctx.session_id.clone(),
            turn_id: Some("interrupted".into()),
            ..Default::default()
        };
        let offer = ToolOffer::capture(&tools, &["run_command"]);
        let args = json!({"command":"Write-Output fixture"});
        coding_event_log::scope(audit, async {
            tokio::select! {
                _ = execute_audited_tool_use("cut", "run_command", args.clone(), &offer, &tools, &ctx, Some(Arc::new(|_, _| true)), None) => panic!("fixture must suspend after the effect"),
                result = tokio::time::timeout(std::time::Duration::from_secs(3), reached.notified()) => result.unwrap(),
            }
        }).await;
        let mut receipts = work_effects::pending(&ctx.session_id).unwrap();
        assert_eq!(receipts.len(), 1);
        let receipt = receipts.pop().unwrap();
        assert_eq!(receipt.phase, work_effects::Phase::Dispatched);
        assert!(!work_effects::is_active(&ctx.session_id, &receipt.id));
        tools.register_tool(Arc::new(WriteProbe {
            output: output.clone(),
            pause: None,
        }));
        let offer = ToolOffer::capture(&tools, &["run_command"]);
        let blocked = execute_audited_tool_use(
            "resume",
            "run_command",
            args.clone(),
            &offer,
            &tools,
            &ctx,
            Some(Arc::new(|_, _| true)),
            None,
        )
        .await;
        assert_eq!(blocked.error.as_deref(), Some("WorkEffectNotStarted"));
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "effect\n");
        work_effects::reconcile(&ctx.session_id, &receipt.id, "Confirmed one write on disk")
            .unwrap();
        let authorized = execute_audited_tool_use(
            "new-action",
            "run_command",
            args,
            &offer,
            &tools,
            &ctx,
            Some(Arc::new(|_, _| true)),
            None,
        )
        .await;
        assert!(authorized.success, "{authorized:?}");
        assert_eq!(std::fs::read_to_string(output).unwrap(), "effect\neffect\n");
    }
}
