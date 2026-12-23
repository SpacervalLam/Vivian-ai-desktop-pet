//! A before-image only lives until settlement. The session stores a bounded patch,
//! never a copy of the workspace or a diff against a potentially unrelated HEAD.
use crate::tools::types::FileEdit;
use sha2::{Digest, Sha256};
use similar::{DiffTag, TextDiff};
use std::{collections::HashMap, time::Duration};
const MAX_TURN: usize = 12 * 1024 * 1024;
const PATCH_BUDGET: usize = 512 * 1024;

#[derive(Default, Clone)]
struct Entry {
    edit: Option<FileEdit>,
    added: u64,
    removed: u64,
}

#[derive(Default, Clone)]
pub(crate) struct TurnEdits {
    entries: HashMap<String, Entry>,
    bytes: usize,
    patches: usize,
}

impl std::fmt::Debug for TurnEdits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnEdits")
            .field("count", &self.entries.len())
            .finish()
    }
}

impl TurnEdits {
    pub fn record(&mut self, path: &str, edit: Option<&FileEdit>, added: u64, removed: u64) {
        let first = !self.entries.contains_key(path);
        let entry = self.entries.entry(path.into()).or_default();
        entry.added += added;
        entry.removed += removed;
        let previous = entry.edit.take();
        if let Some(old) = &previous {
            self.bytes -= old.bytes();
        }
        let Some(mut next) = edit.cloned() else {
            return;
        };
        if !first {
            // Another writer intervened, or a receipt was unavailable. Do not
            // attribute its changes to the agent by comparing just the endpoints.
            let Some(old) = previous else { return };
            if next.before.as_deref() != Some(old.after.as_ref()) {
                return;
            }
            next.before = old.before;
        }
        if next.bytes() <= FileEdit::MAX_BYTES && self.bytes + next.bytes() <= MAX_TURN {
            self.bytes += next.bytes();
            entry.edit = Some(next);
        }
    }

    pub fn finish(
        &mut self,
        path: &str,
        display_path: String,
    ) -> Option<super::CodingFileChangeView> {
        let entry = self.entries.remove(path).unwrap_or_default();
        let mut view = super::CodingFileChangeView {
            path: display_path,
            added: entry.added,
            removed: entry.removed,
            line: None,
            patch: None,
            revision: None,
            truncated: false,
        };
        let Some(edit) = entry.edit else {
            return Some(view);
        };
        if edit.before.as_deref() == Some(edit.after.as_ref()) {
            return None;
        }
        // The tool's compact readout is lossy. Compute this review directly from
        // the two in-memory versions, including distant hunks and final newlines.
        let old = edit.before.as_deref().unwrap_or_default();
        let new = edit.after.as_ref();
        if old.lines().count() + new.lines().count() > 150_000 {
            view.truncated = true;
            return Some(view);
        }
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(150))
            .diff_lines(old, new);
        view.added = 0;
        view.removed = 0;
        for op in diff.ops() {
            let (tag, before, after) = op.as_tag_tuple();
            if tag == DiffTag::Equal {
                continue;
            }
            view.line
                .get_or_insert((after.start + 1).min(diff.new_slices().len().max(1)) as u64);
            view.added += after.len() as u64;
            view.removed += before.len() as u64;
        }
        let name = view.path.replace(['\n', '\r'], " ");
        let original = if edit.before.is_some() {
            name.as_str()
        } else {
            "/dev/null"
        };
        let mut patch = diff
            .unified_diff()
            .context_radius(3)
            .header(original, &name)
            .to_string();
        if patch.is_empty() && edit.before.is_none() {
            patch = format!("--- /dev/null\n+++ {name}\n");
        }
        // The revision and counts cover every hunk, even if only the first
        // complete lines fit in the persisted preview.
        let revision = format!("{:x}", Sha256::digest(patch.as_bytes()));
        let available = (PATCH_BUDGET - self.patches).min(256 * 1024);
        let mut end = 0;
        for line in patch.split_inclusive('\n').take(4000) {
            if end + line.len() > available {
                break;
            }
            end += line.len();
        }
        view.truncated = end < patch.len();
        patch.truncate(end);
        if !patch.is_empty() && (!view.truncated || patch.lines().count() > 3) {
            self.patches += patch.len();
            view.revision = Some(revision);
            view.patch = Some(patch);
        }
        Some(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_changes_are_separate_hunks_with_real_target_lines() {
        let before = (1..=9000)
            .map(|i| format!("line {i}\n"))
            .collect::<String>();
        let after = before
            .replace("line 8\n", "first\n")
            .replace("line 8500\n", "last\n");
        let mut t = TurnEdits::default();
        t.record(
            "src/report",
            FileEdit::capture("src/report", Some(&before), &after).as_ref(),
            0,
            0,
        );
        let view = t.finish("src/report", "report".into()).unwrap();
        let patch = view.patch.unwrap();
        assert_eq!(patch.matches("\n@@ ").count(), 2);
        assert_eq!((view.added, view.removed, view.line), (2, 2, Some(8)));
        assert!(patch.contains("+first\n") && patch.contains("+last\n"));
        assert!(!view.truncated && !patch.contains("line 5000\n"));
    }

    #[test]
    fn displayed_patch_limit_does_not_truncate_totals_or_revision() {
        let mut t = TurnEdits::default();
        let mut previous = None;
        for last in ["one", "two"] {
            let text = "long text\n".repeat(5010) + last;
            t.record(
                "long",
                FileEdit::capture("long", None, &text).as_ref(),
                0,
                0,
            );
            let view = t.finish("long", "long".into()).unwrap();
            assert!(view.truncated && view.patch.unwrap().lines().count() <= 4000);
            assert_eq!((view.added, view.removed), (5011, 0));
            assert_ne!(view.revision, previous);
            previous = view.revision;
        }
    }

    #[test]
    fn multiple_calls_capture_only_this_turn_and_detect_other_writers() {
        let mut t = TurnEdits::default();
        for (old, new) in [("already dirty", "intermediate"), ("intermediate", "final")] {
            t.record(
                "foo",
                FileEdit::capture("foo", Some(old), new).as_ref(),
                1,
                1,
            );
        }
        let view = t.finish("foo", "foo".into()).unwrap();
        assert_eq!((view.added, view.removed), (1, 1));
        let patch = view.patch.unwrap();
        assert!(
            patch.contains("-already dirty")
                && patch.contains("+final")
                && !patch.contains("intermediate")
        );
        for (old, new) in [("one", "two"), ("foreign", "three")] {
            t.record(
                "bar",
                FileEdit::capture("bar", Some(old), new).as_ref(),
                1,
                1,
            );
        }
        assert!(t.finish("bar", "bar".into()).unwrap().patch.is_none());
        t.record(
            "undo",
            FileEdit::capture("undo", Some("a"), "b").as_ref(),
            1,
            1,
        );
        t.record(
            "undo",
            FileEdit::capture("undo", Some("b"), "a").as_ref(),
            1,
            1,
        );
        assert!(t.finish("undo", "undo".into()).is_none());
        assert!(FileEdit::capture("large", None, &"x".repeat(FileEdit::MAX_BYTES + 1)).is_none());
    }
}
