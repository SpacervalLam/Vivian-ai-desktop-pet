import { getMotion, type ChibiAnimationSpec } from './motionRegistry';

// The original ChatGPT sheet contains the 0..120 take and four branches.
const REST = 76;
const CLOSED = 61;
const LAST = 120;
const LOOK = 121;
const PUZZLED = 129;
const SPARK = 137;
const TAIL = 149;
const END = 155;

export function thinkingStages(character: string) {
  const spec = getMotion('thinking-stages', character);
  if (spec?.kind !== 'animation' || !spec.sheet) return null;
  // ChatGPT 1.8 shipped before track identifiers. Unknown sheets fall back
  // to the normal native clip instead of playing an unrelated layout.
  if (spec.thoughtTrack === 'whale-v1') return spec.frames === 100 ? spec : null;
  return !spec.thoughtTrack && spec.frames === END + 1 ? spec : null;
}

export function createThoughtPlayback(sheet: ChibiAnimationSpec, random = Math.random) {
  return sheet.thoughtTrack === 'whale-v1'
    ? new WhaleThoughtPlayback(sheet.durations, random)
    : new ThoughtPlayback(sheet.durations, random);
}

type Accent = 'glance' | 'puzzle' | 'blink' | 'ponder';
export type ThoughtSignal = 'wait' | 'reply' | 'cancel';
interface Step { frame: number; ms: number }

// All excursions return to the same open-eyed contact pose. The wrist never
// has to jump from one independently drawn reaction to another.
abstract class ThoughtTrack {
  protected frame = 0;
  private queue: Step[] = [];
  private leaving = false;

  constructor(private readonly durations: readonly number[], protected readonly random = Math.random) {}

  protected range(from: number, to: number, ms?: number, stride = 1) {
    const direction = Math.sign(to - from);
    for (let i = from; i !== to; i += direction * Math.min(stride, Math.abs(to - i))) {
      this.queue.push({ frame: i, ms: ms ?? this.durations[i] });
    }
    this.queue.push({ frame: to, ms: ms ?? this.durations[to] });
  }

  protected pause(ms: number) {
    this.queue[this.queue.length - 1].ms += Math.round(ms);
  }

  protected abstract hold(elapsed: number): void;
  protected abstract leave(reply: boolean): void;
  protected abstract resume(): void;

  next(elapsed: number, signal: ThoughtSignal): Step | undefined {
    const exit = signal !== 'wait';
    if (exit !== this.leaving) {
      this.leaving = exit;
      this.queue = [];
      if (exit) this.leave(signal === 'reply');
      else this.resume();
    }
    if (!this.leaving && !this.queue.length) this.hold(elapsed);
    const step = this.queue.shift();
    if (step) this.frame = step.frame;
    return step;
  }
}

export class ThoughtPlayback extends ThoughtTrack {
  private lastAccent?: Accent;
  private lastGaze?: 'glance' | 'puzzle';
  private nextAccent = 5000;
  private nextBlink = 0;
  private lastLean = 0;
  private deepSeen = false;

  constructor(durations: readonly number[], random = Math.random) {
    super(durations, random);
    this.range(0, REST);
    this.nextBlink = 6600 + random() * 1700;
  }

  protected hold(elapsed: number) {
    let accent: Accent | undefined;
    const deep = elapsed >= 12000 && this.lastAccent !== 'ponder';
    if (deep && !this.deepSeen) {
      accent = 'ponder';
    } else if (elapsed >= this.nextBlink) {
      accent = deep && this.random() < .35 ? 'ponder' : 'blink';
    } else if (elapsed >= this.nextAccent) {
      // A blink between glances shouldn't reset the gaze direction.
      accent = this.lastGaze === 'glance' ? 'puzzle'
        : this.lastGaze === 'puzzle' ? 'glance'
        : this.random() < .5 ? 'glance' : 'puzzle';
      if (deep && elapsed >= 25000 && this.random() < .28) accent = 'ponder';
    }
    if (!accent) {
      // Vary the length and speed of the original wing and head movement.
      this.lastLean = this.lastLean > 0 ? -1 : 1;
      const d = this.lastLean;
      const end = REST + d * (4 + Math.floor(this.random() * 5));
      const ms = 65 + Math.floor(this.random() * 33);
      this.range(REST + d, end, ms);
      this.range(end - d, REST, ms);
      return;
    }
    this.lastAccent = accent;
    if (accent === 'glance' || accent === 'puzzle') {
      this.lastGaze = accent;
      const start = accent === 'glance' ? LOOK : PUZZLED;
      this.range(start, start + 7);
      this.pause(240 + this.random() * 380);
      this.range(start + 6, start);
      this.nextAccent = elapsed + 3500 + this.random() * 2600;
    } else {
      this.range(REST - 1, CLOSED, 33);
      if (accent === 'ponder') {
        this.deepSeen = true;
        this.range(TAIL, END);
        this.pause(120 + this.random() * 250);
        this.range(END - 1, TAIL);
        this.range(CLOSED, REST - 1, 43);
      } else {
        this.range(CLOSED + 1, REST - 1, 32);
      }
      this.nextBlink = elapsed + 4300 + this.random() * 2200;
    }
    this.range(REST, REST);
  }

  protected leave(reply: boolean) {
    const f = this.frame;
    // Before contact, unwind the actual lift. For an early reply during the
    // first tilt, follow it back to contact before lowering the arm.
    if (f < 55) {
      if (f > 27) this.range(f - 1, 27, 22, 3);
      if (f > 0) this.range(Math.min(f - 1, 26), 0, 23);
      return;
    }
    if (f >= SPARK && f < TAIL) {
      // Re-interrupted during the sparkle: finish the glint just once.
      this.range(f, TAIL - 1, 22);
    } else if (f >= LOOK || f < 89) {
      this.returnToContact(f);
      if (reply) this.range(SPARK, TAIL - 1, 22);
      else this.range(REST + 1, 88, 21, 2);
    }
    if (f < 89 || f >= LOOK) this.range(89, 92, 21, 2);
    // Keep every drawing during wrist rotation; the nearly static last
    // eight frames can be sampled on twos.
    const from = f >= 89 && f < LOOK ? f + 1 : 93;
    if (from <= 112) this.range(from, 112, 22);
    if (from <= LAST) this.range(Math.max(113, from), LAST, 20, 2);
  }

  private returnToContact(f: number) {
    if (f >= TAIL) {
      if (f > TAIL) this.range(f - 1, TAIL, 23, 2);
      this.range(CLOSED, REST, 21, 2);
    } else if (f >= LOOK) {
      const start = f < PUZZLED ? LOOK : PUZZLED;
      if (f > start) this.range(f - 1, start, 21, 2);
      this.range(REST, REST, 21);
    } else if (f !== REST) {
      this.range(f + Math.sign(REST - f), REST, 21, 2);
    }
  }

  protected resume() {
    // A newer request can arrive while the previous one is lowering its hand.
    // Retrace that part of the same take, without showing a single idle frame.
    const f = this.frame;
    if (f >= TAIL) {
      this.range(f, TAIL);
      this.range(CLOSED, REST);
    } else if (f >= SPARK) {
      this.range(f, TAIL - 1);
      this.range(88, REST);
    } else if (f >= LOOK) {
      this.range(f, f < PUZZLED ? LOOK : PUZZLED);
      this.range(REST, REST);
    } else {
      this.range(f, REST);
    }
  }
}

// DeepSeek's take has a single contact drawing, two breathing arcs, a
// blink, two opposing glances, a closed-eye tail sweep and a satisfied nod.
const CHIN = 19;
const BLINK = 36;
const SHUT = 40;
const SCAN = 41;
const DOUBT = 53;
const BUBBLES = 65;
const NOD = 87;
const NOD_END = 99;

class WhaleThoughtPlayback extends ThoughtTrack {
  private nextLook: number;
  private nextBlink: number;
  private nextPonder: number;
  private skeptical: boolean;
  private inhale = true;

  constructor(durations: readonly number[], random: () => number) {
    super(durations, random);
    this.range(0, CHIN);
    this.nextLook = 3800 + random() * 1100;
    this.nextBlink = 1800 + random() * 950;
    this.nextPonder = 12000 + random() * 1200;
    this.skeptical = random() < .35;
  }

  protected hold(elapsed: number) {
    if (elapsed >= this.nextPonder) {
      this.range(BLINK, SHUT);
      this.range(BUBBLES, NOD - 1, 60 + Math.round(this.random() * 22));
      this.range(SHUT, BLINK, 44);
      this.nextPonder = elapsed + 11500 + this.random() * 9500;
      this.nextBlink = elapsed + 4500 + this.random() * 1700;
    } else if (elapsed >= this.nextLook) {
      // She checks one side, then looks the other way to reconsider.
      const start = this.skeptical ? DOUBT : SCAN;
      this.skeptical = !this.skeptical;
      const end = start + 8 + Math.floor(this.random() * 4);
      this.range(start, end);
      this.pause(200 + this.random() * 360);
      this.range(end - 1, start, 43);
      this.nextLook = elapsed + 3650 + this.random() * 2750;
    } else if (elapsed >= this.nextBlink) {
      this.range(BLINK, SHUT);
      this.pause(30 + this.random() * 160);
      this.range(SHUT - 1, BLINK, 38);
      this.nextBlink = elapsed + 3400 + this.random() * 2900;
    } else {
      const start = this.inhale ? 20 : 28;
      this.inhale = !this.inhale;
      const end = start + 4 + Math.floor(this.random() * 4);
      const ms = 68 + Math.floor(this.random() * 32);
      this.range(start, end, ms);
      this.range(end - 1, start, ms);
    }
    this.range(CHIN, CHIN);
  }

  private settle() {
    const f = this.frame;
    if (f >= NOD) {
      if (f < NOD_END) this.range(f + 1, NOD_END, 24);
    } else if (f >= BUBBLES) {
      // Water rises even when interrupted. Finish the arc before reopening.
      if (f < NOD - 1) this.range(f + 1, NOD - 1, 23, 3);
      this.range(SHUT, BLINK, 24);
    } else if (f > CHIN) {
      const start = f >= DOUBT ? DOUBT : f >= SCAN ? SCAN : f >= BLINK ? BLINK : f >= 28 ? 28 : 20;
      if (f > start) this.range(f - 1, start, 24, f >= BLINK && f <= SHUT ? 1 : 2);
    }
    this.range(CHIN, CHIN, 24);
  }

  protected leave(reply: boolean) {
    if (this.frame < CHIN) {
      if (this.frame > 0) this.range(this.frame - 1, 0, 30);
      return;
    }
    this.settle();
    if (reply && this.frame < NOD) this.range(NOD, NOD_END, 26);
    // The hand is still touching the chin through cell 14. Sample that
    // settling motion on twos, then keep every drawing of the wrist.
    this.range(CHIN - 1, 14, 24, 2);
    this.range(13, 0, 27);
  }

  protected resume() {
    if (this.frame <= CHIN) this.range(this.frame, CHIN);
    else this.settle();
  }
}
