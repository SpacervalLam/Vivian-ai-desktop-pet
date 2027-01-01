import type { AttentionCue } from './attentionCue';
import type { FocusCue, PetFocus } from '../types';

const STALE_MS = 45_000;
const SETTLE_MS = 1_500;
const SCENE_SETTLED_MS = 60_000;
const REACTION_TTL_MS = 8_000;
const HOVER_DWELL_MS = 1_400;
const HOVER_COOLDOWN_MS = 60_000;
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
  private attentionSince = -Infinity;
  private reaction?: { motion: string; at: number; follow?: string };
  private follow?: { motion: string; at: number };
  private hoverSince?: number;
  private lastHover = -Infinity;
  private lastWelcome = '';

  constructor(private readonly owner: string, private readonly glance: 'look' | 'listen' = 'look') {}

  observeAttention(cue: Pick<AttentionCue, 'posture' | 'meeting'> | null, now: number) {
    const previous = now - this.attentionAt <= STALE_MS ? this.attention : undefined;
    const next = cue?.meeting ? 'deep_focus' : cue?.posture;
    this.attentionAt = now;
    this.attention = next;
    if (previous === next && next) return;
    const sustained = previous && now - this.attentionSince >= SCENE_SETTLED_MS;
    this.attentionSince = now;
    this.interrupt();
    if (!previous || !next || next === 'deep_focus') return;
    if (sustained && next === 'casual') {
      if (previous === 'away') {
        // Give the person a moment to settle before the smile. Only actual
        // departures get the second gesture, never a startup heartbeat.
        this.reaction = { motion: this.glance, at: now, follow: this.lastWelcome === 'happy' ? 'smug' : 'happy' };
        return;
      }
      if (previous === 'working' || previous === 'deep_focus') {
        // A focus change can happen anywhere on the desktop, away from a wall.
        this.reaction = { motion: this.lastMotion === this.glance ? 'happy' : this.glance, at: now };
        return;
      }
    }
    const motion = previous === 'away' ? 'happy' : next === 'away' ? 'tired'
      : next === 'working' ? 'lean' : this.glance;
    this.reaction = { motion, at: now };
  }

  /** Drop a half-played reaction when a direct interaction takes the stage. */
  interrupt() {
    this.reaction = undefined;
    this.follow = undefined;
    this.hoverSince = undefined;
  }

  hover(inside: boolean, now: number) {
    this.hoverSince = inside && !this.quiet(now) && now - this.lastHover >= HOVER_COOLDOWN_MS
      ? now : undefined;
  }

  quiet(now: number) {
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
      if (cue.focus !== 'idle' && cue.focus !== 'returning' && cue.focus !== 'away') this.interrupt();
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
    if (this.quiet(now)) {
      this.interrupt();
      this.pending = false;
      return;
    }
    if (now - Math.max(this.entered, this.lastBusy) < SETTLE_MS) return;
    if (this.follow) {
      const follow = this.follow;
      if (now < follow.at) return;
      this.follow = undefined;
      if (now - follow.at <= 3000) {
        this.lastPlayed = now;
        this.lastWelcome = this.lastMotion = follow.motion;
        return follow.motion;
      }
    }
    if (now - this.lastPlayed < 12_000) return;
    const reaction = this.reaction;
    if (reaction && now - reaction.at > REACTION_TTL_MS) this.reaction = undefined;
    else if (reaction && (this.focus === 'idle' || this.focus === 'away' || this.focus === 'returning')) {
      this.reaction = undefined;
      this.pending = false;
      this.lastPlayed = now;
      this.lastMotion = reaction.motion;
      if (reaction.follow) this.follow = { motion: reaction.follow, at: now + 3600 };
      return reaction.motion;
    }
    if (this.hoverSince !== undefined && now - this.hoverSince >= HOVER_DWELL_MS) {
      const waited = now - this.hoverSince;
      this.hoverSince = undefined;
      const available = now - this.attentionAt > STALE_MS || !this.attention || this.attention === 'casual';
      if (waited <= 4000 && this.focus === 'idle' && available) {
        this.lastHover = this.lastPlayed = now;
        this.lastMotion = this.lastMotion === 'listen' ? (this.glance === 'look' ? 'look' : 'smug') : 'listen';
        return this.lastMotion;
      }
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
