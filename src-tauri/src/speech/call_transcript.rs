//! Per-call transcript state. Providers can emit two final frames for one
//! segment (final ASR result and ASR end). Identical words in a later turn
//! must still be recorded. Only the three most recent exchanges feed a recap.
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Transcript {
    user: Option<String>,
    assistant: Option<String>,
    recent: VecDeque<String>,
    completed: usize,
}

impl Transcript {
    pub(super) fn user_started(&mut self) {
        self.user = None;
    }

    pub(super) fn assistant_started(&mut self) {
        self.assistant = None;
    }

    pub(super) fn accept_user(&mut self, text: &str) -> bool {
        if text.is_empty() || self.user.as_deref() == Some(text) {
            return false;
        }
        self.user = Some(text.to_owned());
        self.assistant = None;
        true
    }

    pub(super) fn accept_assistant(&mut self, text: &str) -> bool {
        if text.is_empty() || self.assistant.as_deref() == Some(text) {
            return false;
        }
        self.assistant = Some(text.to_owned());
        let answer: String = text.chars().take(40).collect();
        let preview = match self.user.take() {
            Some(user) => format!(
                "用户:{} / 回复:{answer}",
                user.chars().take(40).collect::<String>()
            ),
            None => answer,
        };
        if self.recent.len() == 3 {
            self.recent.pop_front();
        }
        self.recent.push_back(preview);
        self.completed += 1;
        true
    }

    pub(super) fn take_summary(&mut self) -> Option<String> {
        let done = std::mem::take(self);
        if done.completed == 0 {
            return None;
        }
        let preview = done.recent.into_iter().collect::<Vec<_>>().join("；");
        Some(format!(
            "与用户进行了实时语音通话（共 {} 轮）：{}",
            done.completed, preview
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::Transcript;

    #[test]
    fn retries_are_local_to_one_turn() {
        let mut transcript = Transcript::default();
        assert!(!transcript.accept_user(""));
        assert!(transcript.accept_user("你好"));
        assert!(!transcript.accept_user("你好"));
        assert!(transcript.accept_assistant("嗯"));
        assert!(!transcript.accept_assistant("嗯"));
        assert!(transcript.accept_user("你好"));
        assert!(transcript.accept_assistant("嗯"));
        transcript.assistant_started();
        assert!(transcript.accept_assistant("嗯"));
        let summary = transcript.take_summary().unwrap();
        assert!(summary.contains("共 3 轮"));
        assert_eq!(summary.matches("用户:你好").count(), 2);
        assert!(transcript.take_summary().is_none());
    }

    #[test]
    fn repeated_speech_after_a_new_segment_is_valid_and_recap_is_bounded() {
        let mut transcript = Transcript::default();
        assert!(transcript.accept_user("好"));
        transcript.user_started();
        assert!(transcript.accept_user("好"));
        for i in 0..55 {
            transcript.assistant_started();
            assert!(transcript.accept_assistant(&format!("回答[{i}]")));
        }
        let summary = transcript.take_summary().unwrap();
        assert!(summary.contains("共 55 轮"));
        assert!(summary.ends_with("回答[52]；回答[53]；回答[54]"));
        assert!(!summary.contains("回答[51]"));
    }
}
