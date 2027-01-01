// Exercise the production bystander interjection scorer, permit lifecycle,
// social-battery modulation, multi-roommate winner selection and room eligibility policy.
import { mkdir, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import path from 'node:path';

const root = process.cwd();
const dir = path.join(root, 'tmp', 'bystander-interjection-tests');
const interjectionPath = path
  .join(root, 'src-tauri', 'src', 'proactive', 'interjection.rs')
  .replaceAll('\\', '/');
const policyPath = path
  .join(root, 'src-tauri', 'src', 'commands', 'chat_stream_policy.rs')
  .replaceAll('\\', '/');

await mkdir(path.join(dir, 'src'), { recursive: true });
await writeFile(
  path.join(dir, 'Cargo.toml'),
  `[package]
name="vivian-bystander-interjection-tests"
version="0.1.0"
edition="2021"
[dependencies]
parking_lot="0.12"
serde_json="1"
`,
);
await writeFile(
  path.join(dir, 'src', 'lib.rs'),
  `#![allow(dead_code)]
#[path="${interjectionPath}"] pub mod interjection;
#[path="${policyPath}"] pub mod chat_stream_policy;

#[cfg(test)]
mod integration {
    use super::chat_stream_policy;
    use super::interjection::{
        select_winner, Opportunity, OpportunityPermit, OpportunityState, PendingInterjection,
    };
    use parking_lot::Mutex;
    use std::sync::Arc;

    #[test]
    fn broadcast_room_interjection_coexists_with_direct_only_bystander_memory() {
        assert!(!chat_stream_policy::bystander_enabled(false, "broadcast"));
        assert!(chat_stream_policy::room_interjection_eligible(1, 1, false, false));
        assert!(chat_stream_policy::room_interjection_eligible(1, 2, false, false));
        assert!(!chat_stream_policy::room_interjection_eligible(2, 1, false, false));
        assert!(!chat_stream_policy::room_interjection_eligible(1, 0, false, false));
        assert!(!chat_stream_policy::room_interjection_eligible(1, 1, true, false));
        assert!(!chat_stream_policy::room_interjection_eligible(1, 1, false, true));
    }

    #[test]
    fn select_winner_handles_three_roommates_ties_and_nan_scores() {
        let state_a = Arc::new(Mutex::new(OpportunityState::default()));
        let state_b = Arc::new(Mutex::new(OpportunityState::default()));
        let state_c = Arc::new(Mutex::new(OpportunityState::default()));

        let permit_a = OpportunityPermit::reserve(&state_a, "room-turn".into(), 200.0).unwrap();
        let permit_b = OpportunityPermit::reserve(&state_b, "room-turn".into(), 200.0).unwrap();
        let permit_c = OpportunityPermit::reserve(&state_c, "room-turn".into(), 200.0).unwrap();

        let pending_a = PendingInterjection::new("dir-a".into(), permit_a).with_score(0.82);
        let pending_b = PendingInterjection::new("dir-b".into(), permit_b).with_score(0.82);
        let pending_c = PendingInterjection::new("dir-c".into(), permit_c).with_score(f64::NAN);

        let (winner_id, score, mut winner) = select_winner(vec![
            ("pet_b".into(), pending_b.score, pending_b),
            ("pet_a".into(), pending_a.score, pending_a),
            ("pet_c".into(), pending_c.score, pending_c),
        ])
        .unwrap();

        // Deterministic tie-break picks lexicographically earlier ID and drops all losers
        // so losing pets are immediately free for new exchanges while the winner stays reserved.
        assert_eq!(winner_id, "pet_a");
        assert!((score - 0.82).abs() < 1e-9);
        assert!(OpportunityPermit::reserve(&state_b, "next-turn".into(), 201.0).is_some());
        assert!(OpportunityPermit::reserve(&state_c, "next-turn".into(), 201.0).is_some());
        assert!(OpportunityPermit::reserve(&state_a, "next-turn".into(), 201.0).is_none());

        winner.mark_spoken(205.0, "我也觉得超好看！");
        assert_eq!(state_a.lock().last_spoken, Some(205.0));
        assert!(state_b.lock().last_spoken.is_none());
        assert!(state_c.lock().last_spoken.is_none());
        drop(winner);
        assert!(OpportunityPermit::reserve(&state_a, "next-turn".into(), 206.0).is_some());
    }

    #[test]
    fn opportunity_parser_handles_wrapped_json_and_boundaries() {
        let parsed = Opportunity::parse(
            r#"Here is the evaluation:
{"relevance": 0.88, "novelty": 0.72, "timing": 0.90}"#,
        )
        .unwrap();
        let decision = parsed.evaluate_with_social_context(1000.0, None, 0.80);
        assert!(decision.accepted);
        assert!(decision.score > 0.80);

        // Out-of-range values are rejected cleanly.
        assert!(Opportunity::parse(r#"{"relevance": -0.1, "novelty": 0.8, "timing": 0.8}"#).is_none());
        assert!(Opportunity::parse(r#"{"relevance": 0.8, "novelty": 1.2, "timing": 0.8}"#).is_none());
    }
}
`,
);

const result = spawnSync(
  'cargo',
  [
    'test',
    ...(process.env.VIVIAN_TEST_OFFLINE === '0' ? [] : ['--offline']),
    '--manifest-path',
    path.join(dir, 'Cargo.toml'),
    '-j',
    '2',
  ],
  {
    stdio: 'inherit',
    env: { ...process.env, CARGO_INCREMENTAL: '0', CARGO_BUILD_JOBS: '2' },
  },
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
