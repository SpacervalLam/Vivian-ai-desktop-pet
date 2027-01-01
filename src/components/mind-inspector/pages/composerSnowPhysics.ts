type Point = { x: number; y: number };
export type Snowball = Point & { id: number; r: number; head: number; headId?: number; angle?: number };
type Drag = Point & { ball: Snowball; pointer: number; dx: number; dy: number; time: number; vx: number; vy: number };

// Distances are CSS pixels. The lip of the card is y = 0, with positive y upwards.
const clamp = (n: number, min: number, max: number) => Math.max(min, Math.min(max, n));
const segments = 144;
const bank = Array.from({ length: segments + 1 }, (_, i) => {
  const x = i / segments;
  const mound = (center: number, width: number) => Math.exp(-Math.pow((x - center) / width, 2));
  return 4 + Math.sin(19 * x) + 0.55 * Math.sin(61 * x) + 0.4 * Math.cos(113 * x)
    + 9 * mound(0.21, 0.048) + 5 * mound(0.9, 0.065);
});

export class SnowShelf {
  width = 0;
  private maxRadius = 16;
  snow = [...bank];
  balls: Snowball[] = [];
  drag?: Drag;
  private nextId = 0;
  private flights = new Map<Snowball, Point>();

  left = 0;
  bottom = 0;
  right = 0;
  top = 0;
  fragments: (Point & { vx: number; vy: number; life: number })[] = [];

  viewport(x: number, y: number, w: number, h: number) {
    const dx = -x - this.left, dy = y - this.top;
    this.left = -x;
    this.right = w - x;
    this.top = y;
    this.bottom = y - h;
    for (const b of this.balls) {
      if (this.moving(b)) {
        b.x = clamp(b.x + dx, this.left + b.r, this.right - b.r);
        b.y += dy;
      }
    }
  }

  moving(b: Snowball) { return this.drag?.ball === b || this.flights.has(b); }
  get inFlight() { return this.flights.size > 0 || this.fragments.length > 0; }
  get needsSnow() { return this.snow.some((height, i) => height < bank[i]); }

  resize(width: number, maxRadius: number) {
    if (width <= 16) return;
    for (const ball of this.balls) {
      if (this.moving(ball)) continue;
      ball.x = clamp(ball.x * width / this.width, ball.r, width - ball.r);
    }
    if (!this.right) this.right = width;
    this.width = width;
    this.maxRadius = maxRadius;
  }

  get path() {
    const step = (this.width - 16) / segments;
    let d = `M0 5 Q2 ${-this.snow[0]} 8 ${-this.snow[0]}`;
    for (let i = 0; i < segments; i++) {
      const x = 8 + i * step;
      const y = -this.snow[i];
      d += ` Q${x} ${y} ${x + step / 2} ${(y - this.snow[i + 1]) / 2}`;
    }
    return d + ` Q${this.width - 2} ${-this.snow[segments]} ${this.width} 5 Q${this.width - 6} 1 ${this.width - 15} 2 L15 2 Q6 1 0 5Z`;
  }

  replenish() {
    let changed = false;
    for (let i = 0; i < bank.length; i++) {
      if (this.snow[i] >= bank[i]) continue;
      this.snow[i] = Math.min(bank[i], this.snow[i] + 0.18);
      changed = true;
    }
    return changed;
  }

  grab(pointer: number, x: number, y: number, time: number, id?: number) {
    if (this.drag || !this.width) return;
    let ball = this.balls.find(b => b.id === id);
    if (!ball) {
      if (this.balls.length >= 16) this.remove(this.balls[0]);
      ball = { id: ++this.nextId, x, y: 4, r: 4, head: 0 };
      this.balls.push(ball);
    } else if (ball.head && y > ball.y + ball.r * 0.65) {
      // The head can be lifted off and used as a fresh snowball.
      const r = ball.head;
      ball.head = 0;
      ball = { id: ball.headId ?? ++this.nextId, x: ball.x, y: ball.y + ball.r * 0.86 + r, r, head: 0 };
      this.balls.push(ball);
    }
    this.flights.delete(ball);
    this.drag = { pointer, ball, x, y, dx: ball.x - x, dy: ball.y - y, time, vx: 0, vy: 0 };
  }

  move(pointer: number, x: number, y: number, time: number) {
    const d = this.drag;
    if (!d || pointer !== d.pointer) return;
    const b = d.ball;
    const nextX = x + d.dx;
    // Sweep the full interval between events so fast strokes collect the same snow.
    const onShelf = nextX >= 0 && nextX <= this.width && y + d.dy >= -10;
    if (onShelf && y + d.dy <= b.r + 8 && Math.abs(b.y - b.r) <= 8 && !b.head) {
      const step = (this.width - 16) / segments;
      const from = Math.max(0, Math.floor((Math.min(b.x, nextX) - b.r - 8) / step));
      const to = Math.min(segments, Math.ceil((Math.max(b.x, nextX) + b.r - 8) / step));
      let area = 0;
      for (let i = from; i <= to; i++) {
        area += (this.snow[i] - 0.4) * step;
        this.snow[i] = 0.4;
      }
      b.angle = (b.angle ?? 0) + (nextX - b.x) / b.r * 57.3;
      b.r = Math.max(b.r, Math.min(this.maxRadius, Math.sqrt(b.r * b.r + area * 0.15)));
    }
    b.x = clamp(nextX, this.left + b.r, this.right - b.r);
    b.y = Math.max((onShelf ? 0 : this.bottom) + b.r, y + d.dy);
    const dt = Math.max(8, time - d.time) / 1000;
    d.vx = (x - d.x) / dt;
    d.vy = (y - d.y) / dt;
    d.x = x;
    d.y = y;
    d.time = time;
  }

  release(pointer: number, time: number, animate: boolean) {
    const d = this.drag;
    if (!d || pointer !== d.pointer) return;
    this.drag = undefined;
    const b = d.ball;
    const flick = time - d.time < 85 && Math.hypot(d.vx, d.vy) > 430;
    const v = { x: flick ? clamp(d.vx, -1250, 1250) : 0, y: flick ? clamp(d.vy, -900, 850) : 0 };
    if (!animate) {
      v.x = v.y = 0;
      if (!this.contact(b, v, true)) this.land(b);
      this.fragments = [];
      return;
    }
    if (this.contact(b, v, false)) return;
    if (b.y <= this.ground(b) + b.r) this.land(b);
    else this.flights.set(b, v);
  }

  private ground(b: Snowball) {
    return b.x >= 0 && b.x <= this.width && b.y >= b.r - .01 ? 0 : -Infinity;
  }

  private breakApart(b: Snowball) {
    this.remove(b);
    for (let i = 0; i < 16; i++) {
      this.fragments.push({ x: b.x, y: b.y, vx: (Math.random() - .5) * 280,
        vy: 50 + Math.random() * 160, life: .24 + Math.random() * .22 });
    }
  }

  private contact(b: Snowball, v: Point, instant: boolean) {
    for (const base of this.balls) {
      if (b === base || this.moving(base)) continue;
      const dx = b.x - base.x;
      const dy = b.y - base.y - (base.head ? base.r * .86 + base.head : 0);
      const distance = Math.hypot(dx, dy);
      const reach = b.r + (base.head || base.r);
      const above = dy > 0 && b.y > this.ground(b) + b.r + 1
        && Math.abs(dx) < base.r + 3 && v.y <= 0;
      if (distance > reach + 1 && !(instant && above && this.ground(b) === this.ground(base))) continue;
      if (above && !b.head && !base.head && b.r <= base.r) {
        base.head = b.r;
        base.headId = b.id;
        this.remove(b);
        return true;
      }
      if (above && b.r >= base.r * 1.85) {
        this.breakApart(base);
        return false;
      }
      // Impulse along the contact normal, mass proportional to packed snow volume.
      const sign = base.x + reach + b.r > this.right ? -1
        : base.x - reach - b.r < this.left ? 1 : dx < 0 ? -1 : 1;
      const nx = sign * Math.max(.32, Math.abs(dx) / (distance || 1));
      const ny = Math.sign(dy) * Math.sqrt(1 - nx * nx);
      const speed = Math.max(115, -(v.x * nx + v.y * ny));
      const share = b.r ** 3 / (b.r ** 3 + base.r ** 3);
      // A pointer can release deep inside a target. Separate the surfaces
      // before applying momentum so a gentle drop cannot leave them fused.
      const overlap = Math.max(0, Math.sqrt(Math.max(0, reach ** 2 - dy ** 2)) - Math.abs(dx));
      base.x -= sign * overlap * share;
      b.x += sign * overlap * (1 - share);
      if (instant) {
        b.x = base.x + sign * reach;
        this.land(b);
      } else {
        this.flights.set(base, { x: -nx * speed * 1.35 * share, y: 0 });
        this.flights.set(b, { x: v.x + nx * speed * 1.35 * (1 - share),
          y: above ? Math.max(55, v.y + ny * speed * 1.35 * (1 - share)) : 0 });
      }
      return true;
    }
    return false;
  }

  private remove(b: Snowball) {
    this.flights.delete(b);
    this.balls = this.balls.filter(other => other !== b);
  }

  private land(b: Snowball) {
    this.flights.delete(b);
    if (this.ground(b) !== 0) {
      this.remove(b);
      return;
    }
    b.x = clamp(b.x, this.left + b.r, this.right - b.r);
    b.y = b.r;
    for (const other of this.balls) {
      if (other === b || this.moving(other)) continue;
      const gap = 2 * Math.sqrt(b.r * other.r);
      if (Math.abs(b.x - other.x) >= gap) continue;
      const side = b.x < other.x ? -1 : 1;
      const target = other.x + side * (gap + .25);
      b.x = target < this.left + b.r || target > this.right - b.r
        ? other.x - side * (gap + .25) : target;
    }
  }

  step(seconds: number) {
    // Short substeps keep fast throws from passing through small targets.
    const count = Math.max(1, Math.ceil(seconds * 240));
    for (let i = 0; i < count; i++) this.advance(seconds / count);
    return this.inFlight;
  }

  private advance(dt: number) {
    for (const p of this.fragments) {
      p.x += p.vx * dt;
      p.vy -= 900 * dt;
      p.y += p.vy * dt;
      p.life -= dt;
    }
    this.fragments = this.fragments.filter(p => p.life > 0);
    for (const [b, v] of this.flights) {
      const ground = this.ground(b);
      const rolling = b.y <= ground + b.r && v.y <= 0;
      b.x += v.x * dt;
      if (b.x < this.left + b.r || b.x > this.right - b.r) {
        b.x = clamp(b.x, this.left + b.r, this.right - b.r);
        v.x *= -.45;
      }
      if (rolling) {
        v.x *= Math.exp(-6 * dt);
        if (!b.head) b.angle = (b.angle ?? 0) + v.x * dt / b.r * 57.3;
      }
      v.y -= 1800 * dt;
      b.y += v.y * dt;
      if (b.y > this.top - b.r && this.top > 0) {
        b.y = this.top - b.r;
        v.y = -Math.abs(v.y) * .4;
      }
      if (!rolling && v.y <= 0 && this.contact(b, v, false)) continue;
      // Keep drawing until even the top of a snowman's head has left the window.
      if (b.y + b.r + 2 * b.head < this.bottom - 2) {
        this.remove(b);
        continue;
      }
      if (b.x >= 0 && b.x <= this.width && b.y - v.y * dt >= b.r - .01 && b.y <= b.r) {
        b.y = b.r;
        v.y = 0;
        if (!rolling) v.x *= .26;
        if (Math.abs(v.x) < 5) this.land(b);
      }
    }
  }
}
