import type { AttentionCue } from './attentionCue';
import type { FocusCue, PetFocus } from '../types';

const STALE_MS = 45_000;
const SETTLE_MS = 1_500;
const cues: Record<PetFocus, readonly string[]> = {
  idle: ['look', 'lean'], away: ['lean', 'think'], rest: [], busy: [], listening: [],
  reading: ['look', 'think'], reflecting: ['think'], considering: ['look', 'listen'],
  returning: ['look'], curious: ['look', 'happy'], uncertain: ['think'],
  settled: ['lean'], tired: ['tired'],
};

/** Hysteresis belongs to the body, so rapid mental changes cannot interrupt a gesture. */
export class FocusExpression {
  private focus: PetFocus = 'idle';
  private received = -Infinity;
  private entered = -Infinity;
  private version: Pick<FocusCue, 'since' | 'revision'> | undefined;
  private lastBusy = -Infinity;
  private lastPlayed = -Infinity;
  private pending = false;
  private lastMotion = '';

  private attention?: AttentionCue['posture'];
  private attentionAt = -Infinity;
  private reaction?: { motion: string; at: number };

  constructor(private readonly owner: string) {}

  observeAttention(cue: Pick<AttentionCue, 'posture' | 'meeting'> | null, now: number) {
    const previous = now - this.attentionAt <= STALE_MS ? this.attention : undefined;
    const next = cue?.meeting ? 'deep_focus' : cue?.posture;
    this.attentionAt = now;
    this.attention = next;
    if (previous === next && next) return;
    this.reaction = undefined;
    if (!previous || !next || next === 'deep_focus') return;
    const motion = previous === 'away' ? 'happy' : next === 'away' ? 'tired'
      : next === 'working' ? 'lean' : 'look';
    this.reaction = { motion, at: now };
  }

  private quiet(now: number) {
    return now - this.attentionAt <= STALE_MS && this.attention === 'deep_focus';
  }

  observe(cue: FocusCue, now: number) {
    if (!cue || cue.character_id !== this.owner || !Object.prototype.hasOwnProperty.call(cues, cue.focus)) return;
    if (!Number.isSafeInteger(cue.since) || !Number.isSafeInteger(cue.revision)) return;
    const stale = now - this.received > STALE_MS;
    const prev = this.version;
    if (!stale && prev && (cue.since < prev.since ||
      (cue.since === prev.since && cue.revision < prev.revision))) return;
    this.version = { since: cue.since, revision: cue.revision };
    if (cue.focus !== this.focus || stale) {
      this.focus = cue.focus;
      this.entered = now;
      this.pending = this.focus !== 'idle' && this.focus !== 'away';
    }
    this.received = now;
  }

  permitsRoam(now: number): boolean {
    if (this.quiet(now)) return false;
    return now - this.received > STALE_MS ||
      this.focus === 'idle' || this.focus === 'away' || this.focus === 'settled' || this.focus === 'curious';
  }

  next(now: number, free: boolean, periodic: boolean, random = Math.random): string | undefined {
    if (now - this.received > STALE_MS) {
      this.focus = 'idle';
      this.pending = false;
    }
    if (!free) {
      this.lastBusy = now;
      return;
    }
    if (now - Math.max(this.entered, this.lastBusy) < SETTLE_MS || now - this.lastPlayed < 12_000) return;
    if (this.quiet(now)) {
      this.pending = false;
      return;
    }
    const reaction = this.reaction;
    if (reaction && now - reaction.at > 8000) this.reaction = undefined;
    else if (reaction && (this.focus === 'idle' || this.focus === 'away' || this.focus === 'returning')) {
      this.reaction = undefined;
      this.pending = false;
      this.lastPlayed = now;
      this.lastMotion = reaction.motion;
      return reaction.motion;
    }
    if (!periodic && !this.pending) return;
    const choices = cues[this.focus];
    if (!choices.length) return;
    if (!this.pending && (this.focus === 'away' || this.focus === 'reading' || this.focus === 'reflecting')
      && now - this.lastPlayed < 55_000) return;
    const distinct = this.focus === 'idle' ? choices : choices.filter(m => m !== this.lastMotion);
    const pool = distinct.length ? distinct : choices;
    this.lastMotion = pool[Math.floor(random() * pool.length)];
    this.lastPlayed = now;
    this.pending = false;
    return this.lastMotion;
  }
}
