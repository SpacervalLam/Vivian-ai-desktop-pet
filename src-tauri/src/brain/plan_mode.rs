//! A plan is pending only while its one-shot tool confirmation is live.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize)]
pub struct PlanDraft {
    pub objective: String,
    pub steps: Vec<PlanStep>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlanStep {
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_hint: Option<String>,
}

impl PlanDraft {
    pub fn parse(input: &Value) -> Result<Self, &'static str> {
        let mut draft: Self = serde_json::from_value(input.clone())
            .map_err(|_| "Expected objective and steps with string descriptions and optional tool_hint")?;
        draft.objective = draft.objective.trim().to_owned();
        if draft.objective.is_empty() || draft.steps.is_empty() {
            return Err("Provide a non-empty objective and at least one step");
        }
        for step in &mut draft.steps {
            step.description = step.description.trim().to_owned();
            if step.description.is_empty() {
                return Err("Every plan step needs a non-empty description");
            }
            step.tool_hint = step.tool_hint.take().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        }
        Ok(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_draft_checks_every_step_and_normalizes_hints() {
        for steps in [json!([]), json!([{}]), json!([{"description":"ok"},{"description":" "}]),
            json!([{"description":"ok","tool_hint":42}])] {
            assert!(PlanDraft::parse(&json!({"objective":"go","steps":steps})).is_err());
        }
        let mut args = json!({"objective":" ", "steps":[{"description":" first ","tool_hint":" "},{"description":"second","tool_hint":" read_file "}]});
        assert!(PlanDraft::parse(&args).is_err());
        args["objective"] = json!(" go ");
        let draft = PlanDraft::parse(&args).unwrap();
        assert_eq!(draft.objective, "go");
        assert_eq!(draft.steps[0].description, "first");
        assert_eq!(draft.steps[0].tool_hint, None);
        assert_eq!(draft.steps[1].tool_hint.as_deref(), Some("read_file"));
    }
}
