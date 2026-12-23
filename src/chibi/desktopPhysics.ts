import defaultSize from './defaultSize.json';

export interface TerrainRect {
  id: string; x: number; y: number; width: number; height: number; landable?: boolean;
  /** 其它桌宠窗口的角色 label；外部应用窗口没有该字段。 */
  pet?: string;
}
export interface TerrainWorld { windows: TerrainRect[]; floors: TerrainRect[] }
const right = (r: TerrainRect) => r.x + r.width;
const bottom = (r: TerrainRect) => r.y + r.height;
const overlapsX = (a: TerrainRect, b: TerrainRect) => a.x < right(b) && right(a) > b.x;
const contains = (box: TerrainRect, body: TerrainRect, inset = 0) =>
  body.x >= box.x + inset && right(body) <= right(box) - inset &&
  body.y >= box.y + inset && bottom(body) <= bottom(box) - inset;

type Span = { left: number; right: number };
const subtractSpan = (spans: Span[], left: number, edge: number): Span[] => spans.flatMap(span => {
  if (left >= span.right || edge <= span.left) return [span];
  const open = [];
  if (left > span.left) open.push({ left: span.left, right: left });
  if (edge < span.right) open.push({ left: edge, right: span.right });
  return open;
});
const GRAVITY = 1700;

interface DesktopJump {
  roofId: string;
  targetX: number;
  vx: number;
  vy: number;
  duration: number;
}

export interface HopOptions {
  direction?: 'left' | 'right';
  inPlace?: boolean;
  /** Re-validation target in physical body-x coordinates. */
  targetX?: number;
  /** Peak arc height as a fraction of windowHeight. */
  heightRatio?: number;
  /** Horizontal hop distance as a fraction of windowHeight when planning. */
  distanceRatio?: number;
}

type Vector = [number, number];
export interface PetContactResult {
  position: Vector;
  velocity: Vector;
  impact: number;
  horizontal: boolean;
  bottomImpact: boolean;
  supportedByPeer: boolean;
  /** 这一帧最大冲量来自哪个同伴窗口（没有接触时缺省）。 */
  peer?: string | null;
}

/** Upward normal impact in physical px/s, normalized for display scaling. */
export function ceilingDizzyMs(impact: number, scale: number): number | null {
  const speed = impact / scale;
  if (!Number.isFinite(speed) || !Number.isFinite(scale) || scale <= 0 || speed < 600) return null;
  return 1400 + Math.min(1000, Math.floor((speed - 600) * 1.2));
}

/** One physical body; coordinates are physical pixels, velocities are pixels/second. */
export class DesktopPhysics {
  body: TerrainRect;
  vx = 0;
  vy = 0;
  support: string | null = null;
  enclosure: string | null = null;
  world: TerrainWorld = { windows: [], floors: [] };
  private wallVelocity = { left: 0, right: 0, top: 0, bottom: 0 };
  private supportedByPeer = false;
  private incomingVelocity: Vector = [0, 0];
  private jump: { roofId: string; remaining: number } | null = null;

  constructor(body: TerrainRect, readonly scale: number, readonly windowTopOffset = 0) { this.body = { ...body }; }

  private get screenFloor(): TerrainRect | undefined {
    const x = this.body.x + this.body.width / 2, y = this.body.y + this.body.height / 2;
    const distance = (r: TerrainRect) => Math.max(r.x - x, 0, x - right(r)) ** 2 + Math.max(r.y - y, 0, y - bottom(r)) ** 2;
    return [...this.world.floors].sort((a, b) => distance(a) - distance(b))[0];
  }

  /** Windows arrive in front-to-back Z order. Subtract every covered roof interval. */
  private roofSpans(roof: TerrainRect, world = this.world): Span[] {
    if (roof.pet || roof.landable === false) return [];
    const index = world.windows.findIndex(r => r.id === roof.id);
    if (index < 0) return [];
    let spans = [{ left: roof.x, right: right(roof) }];
    for (const front of world.windows.slice(0, index)) {
      if (front.pet || front.y > roof.y || bottom(front) <= roof.y) continue;
      spans = subtractSpan(spans, front.x, right(front));
    }
    return spans;
  }

  private roofLane(roof: TerrainRect, world = this.world, bodyX = this.body.x): { minX: number; maxX: number } | null {
    const span = this.roofSpans(roof, world).find(span => bodyX >= span.left && bodyX + this.body.width <= span.right);
    return span ? { minX: span.left, maxX: span.right - this.body.width } : null;
  }

  hasVisibleSupport(world = this.world, bodyX = this.body.x): boolean {
    if (!this.support) return false;
    if (this.enclosure) return world.windows.some(r => r.id === this.support);
    if (world.floors.some(r => r.id === this.support)) return true;
    const roof = world.windows.find(r => r.id === this.support);
    return !!roof && !!this.roofLane(roof, world, bodyX);
  }

  release(vx: number, vy: number): void {
    this.jump = null;
    this.vx = Number.isFinite(vx) ? vx : 0;
    this.vy = Number.isFinite(vy) ? vy : 0;
    this.support = null;
    this.supportedByPeer = false;
    this.enclosure = this.world.windows.find(box => box.landable !== false && contains(box, this.body, 4 * this.scale))?.id ?? null;
  }

  planJump(windowHeight: number, peers: readonly TerrainRect[], roofId?: string): DesktopJump | null {
    const floor = this.screenFloor;
    if (!floor || this.airborne || this.enclosure || !this.hasVisibleSupport() || !Number.isFinite(windowHeight) || windowHeight <= 0) return null;
    const g = GRAVITY * this.scale;
    const feet = bottom(this.body);
    const headroom = this.body.y - this.windowTopOffset - floor.y;
    const padding = windowHeight * .05;
    let best: DesktopJump | null = null;
    let bestCost = Infinity;
    for (const roof of this.world.windows) {
      const rise = feet - roof.y;
      if ((roofId && roof.id !== roofId) || rise < windowHeight * .12 || rise > windowHeight * .55) continue;
      const clearance = Math.min(windowHeight * .07, headroom - rise - 2 * this.scale);
      if (clearance < windowHeight * .025) continue;
      const launchSpeed = Math.sqrt(2 * g * (rise + clearance));
      const descendingAt = (height: number) => (launchSpeed + Math.sqrt(2 * g * (rise + clearance - height))) / g;
      const duration = descendingAt(rise);
      let spans = this.roofSpans(roof);
      for (const peer of peers) {
        if (peer.y >= roof.y || bottom(peer) <= roof.y - this.body.height) continue;
        spans = subtractSpan(spans, peer.x, right(peer));
      }
      for (const span of spans) {
        const minX = Math.max(span.left, floor.x) + padding;
        const maxX = Math.min(span.right, right(floor)) - this.body.width - padding;
        if (maxX < minX) continue;
        const targetX = Math.max(minX, Math.min(maxX, this.body.x));
        const dx = targetX - this.body.x;
        const vx = dx / duration;
        const cost = Math.abs(dx) + rise * .5;
        if (cost >= bestCost || Math.abs(dx) > windowHeight * 1.15 || Math.abs(vx) > 650 * this.scale) continue;
        const intercepted = this.world.windows.some(other => {
          const height = feet - other.y;
          return height > rise && height <= rise + clearance &&
            !!this.roofLane(other, this.world, this.body.x + vx * descendingAt(height));
        });
        if (intercepted) continue;
        best = { roofId: roof.id, targetX, vx, vy: -launchSpeed, duration };
        bestCost = cost;
      }
    }
    return best;
  }

  startJump(plan: DesktopJump): void {
    this.vx = plan.vx;
    this.vy = plan.vy;
    this.support = null;
    this.jump = { roofId: plan.roofId, remaining: plan.duration };
  }

  /**
   * Plan a playful same-surface hop (horizontal arc along the current floor/roof/enclosure,
   * or an in-place little jump). Returns null when headroom is tight or the path is blocked.
   */
  planHop(windowHeight: number, peers: readonly TerrainRect[], options: HopOptions = {}): DesktopJump | null {
    const floor = this.screenFloor;
    const supportId = this.support;
    const lane = this.lane;
    if (!floor || !supportId || !lane || this.airborne || !this.hasVisibleSupport() ||
        !Number.isFinite(windowHeight) || windowHeight <= 0) return null;
    const s = this.scale;
    const g = GRAVITY * s;
    const box = this.enclosure ? this.world.windows.find(r => r.landable !== false && r.id === this.enclosure) : undefined;
    const ceilingY = box
      ? Math.max(box.y + 4 * s, floor.y + this.windowTopOffset)
      : floor.y + this.windowTopOffset;
    const headroom = this.body.y - ceilingY;
    const ratio = options.heightRatio !== undefined && Number.isFinite(options.heightRatio)
      ? Math.max(0.10, Math.min(0.28, options.heightRatio))
      : 0.18;
    const clearance = Math.min(windowHeight * ratio, headroom - 2 * s);
    if (clearance < windowHeight * 0.08) return null;

    const launchSpeed = Math.sqrt(2 * g * clearance);
    const duration = (2 * launchSpeed) / g;
    const feet = bottom(this.body);

    const findSpan = (gap: number): Span | undefined => {
      let spans: Span[] = [{ left: lane.minX, right: lane.maxX + this.body.width }];
      for (const peer of peers) {
        if (peer.y >= feet || bottom(peer) <= this.body.y - clearance) continue;
        spans = subtractSpan(spans, peer.x - gap, right(peer) + gap);
      }
      return spans.find(span => this.body.x >= span.left - 0.5 && this.body.x + this.body.width <= span.right + 0.5);
    };
    const span = findSpan(8 * s) ?? findSpan(0);
    if (!span) return null;
    const minX = span.left;
    const maxX = Math.max(minX, span.right - this.body.width);

    const intercepted = (vx: number) => !this.enclosure && this.world.windows.some(other => {
      if (other.pet || other.landable === false || other.id === supportId) return false;
      const height = feet - other.y;
      if (height <= 2 * s || height > clearance) return false;
      const descendingAt = (launchSpeed + Math.sqrt(Math.max(0, 2 * g * (clearance - height)))) / g;
      return !!this.roofLane(other, this.world, this.body.x + vx * descendingAt);
    });

    const build = (targetX: number): DesktopJump | null => {
      if (targetX < minX - 0.5 || targetX > maxX + 0.5) return null;
      const clampedX = Math.max(minX, Math.min(maxX, targetX));
      const dx = clampedX - this.body.x;
      const vx = dx / duration;
      if (Math.abs(dx) > windowHeight * 1.35 || Math.abs(vx) > 650 * s || intercepted(vx)) return null;
      return { roofId: supportId, targetX: clampedX, vx, vy: -launchSpeed, duration };
    };

    if (options.targetX !== undefined) {
      if (!Number.isFinite(options.targetX)) return null;
      return options.inPlace ? build(this.body.x) : build(options.targetX);
    }
    if (options.inPlace) return build(this.body.x);

    const preferred: 'left' | 'right' = options.direction ?? 'right';
    const order: Array<'left' | 'right'> = preferred === 'left' ? ['left', 'right'] : ['right', 'left'];
    const minDist = windowHeight * 0.35;
    const rawDist = options.distanceRatio !== undefined && Number.isFinite(options.distanceRatio)
      ? windowHeight * Math.max(0.35, Math.min(1.25, options.distanceRatio))
      : windowHeight * 0.72;
    for (const dir of order) {
      const available = dir === 'right' ? maxX - this.body.x : this.body.x - minX;
      if (available < minDist) continue;
      const dist = Math.min(rawDist, available);
      const candidate = build(this.body.x + (dir === 'right' ? dist : -dist));
      if (candidate) return candidate;
    }
    // No horizontal room or path is intercepted by a low window: fall back to an in-place hop.
    return build(this.body.x);
  }

  get jumping(): boolean { return this.jump !== null; }

  updateWorld(world: TerrainWorld, seconds: number): void {
    const prior = this.world.windows;
    const dt = Math.max(.016, Math.min(.5, seconds));
    const s = this.scale;
    for (const box of world.windows) {
      if (box.pet || box.landable === false) continue;
      const old = prior.find(rect => rect.id === box.id);
      if (!old) continue; // A newly appearing window is not evidence of a sweep.
      if (this.support === box.id && !this.enclosure) {
        this.body.x += box.x - old.x;
        this.body.y += box.y - old.y;
      }
      if (this.enclosure === box.id) {
        const limit = (n: number) => Math.max(-1200 * s, Math.min(1200 * s, n / dt));
        this.wallVelocity = { left: limit(box.x - old.x), right: limit(right(box) - right(old)),
          top: limit(box.y - old.y), bottom: limit(bottom(box) - bottom(old)) };
        continue;
      }
      if (this.enclosure || this.support === box.id || bottom(this.body) <= Math.min(box.y, old.y) + 3 * s) continue;
      if (Math.min(bottom(box), bottom(this.body)) - Math.max(box.y, this.body.y) <= 4 * s) continue;
      const hitRight = right(box) > right(old) && right(old) <= this.body.x + 2 * s && right(box) >= this.body.x;
      const hitLeft = box.x < old.x && old.x >= right(this.body) - 2 * s && box.x <= right(this.body);
      if (hitRight || hitLeft) {
        const speed = Math.min(1500 * s, Math.abs((hitRight ? right(box) - right(old) : box.x - old.x) / dt));
        if (speed < 25 * s) continue;
        this.body.x = hitRight ? right(box) + 2 * s : box.x - this.body.width - 2 * s;
        this.vx = (hitRight ? 1 : -1) * Math.max(240 * s, speed * .9);
        this.vy = -Math.min(400 * s, speed * .25);
        this.jump = null;
        this.support = null;
        break;
      }
    }
    if (this.support && ![...world.windows, ...world.floors].some(rect => rect.id === this.support)) this.support = null;
    if (this.enclosure && !world.windows.some(rect => rect.landable !== false && rect.id === this.enclosure && rect.width > this.body.width + 8 * s && rect.height > this.body.height + 8 * s)) {
      this.enclosure = null;
      this.support = null;
    }
    this.world = world;
    if (this.support && !this.hasVisibleSupport()) this.support = null;
  }

  step(seconds: number): { impact: number; bottomImpact: number; ceilingImpact: number; airborne: boolean } {
    if (!Number.isFinite(seconds) || seconds <= 0) return { impact: 0, bottomImpact: 0, ceilingImpact: 0, airborne: this.airborne };
    // Bound integration after sleep or a suspended WebView; no huge catch-up impulse.
    const dt = Math.min(.05, seconds);
    const s = this.scale;
    const before = { ...this.body };
    const jump = this.jump;
    const previousVy = this.vy;
    if (!jump) this.vx *= Math.exp(-(this.support || this.supportedByPeer ? 7 : .35) * dt);
    this.supportedByPeer = false;
    this.vy = Math.min(1500 * s, this.vy + GRAVITY * s * dt);
    this.incomingVelocity = [this.vx, this.vy];
    this.body.x += this.vx * (jump ? Math.min(dt, jump.remaining) : dt);
    this.body.y += (jump ? (previousVy + this.vy) / 2 : this.vy) * dt;
    if (jump) {
      jump.remaining = Math.max(0, jump.remaining - dt);
      // If the roof moved, finish falling at this x rather than sliding past the target.
      if (jump.remaining === 0) this.vx = 0;
    }
    this.support = null;
    let impact = 0;
    let ceilingImpact = 0;
    let bottomImpact = 0;
    const floor = this.screenFloor;
    // Let the transparent margin below the soles extend past the screen edge.
    const floorY = floor ? bottom(floor) : Infinity;
    let box = this.world.windows.find(rect => rect.landable !== false && rect.id === this.enclosure);
    if (box && floor && (Math.min(bottom(box) - 4 * s, floorY) -
        Math.max(box.y + 4 * s, floor.y + this.windowTopOffset) < this.body.height ||
        Math.min(right(box) - 4 * s, right(floor)) - Math.max(box.x + 4 * s, floor.x) < this.body.width)) {
      this.enclosure = null; box = undefined;
    }
    if (box) {
      const top = Math.max(box.y + 4 * s, floor ? floor.y + this.windowTopOffset : -Infinity);
      const base = Math.min(bottom(box) - 4 * s, floorY);
      const left = Math.max(box.x + 4 * s, floor?.x ?? -Infinity);
      const rightEdge = Math.min(right(box) - 4 * s, floor ? right(floor) : Infinity);
      const bounds = { ...box, x: left, y: top, width: rightEdge - left, height: base - top };
      const collide = (velocity: number, wall: number, direction: number) => {
        const relative = velocity - wall;
        impact = Math.max(impact, Math.abs(relative));
        return relative * direction > 0 ? wall - relative * .42 : velocity;
      };
      if (this.body.x < bounds.x) { this.body.x = bounds.x; this.vx = collide(this.vx, this.wallVelocity.left, -1); }
      if (right(this.body) > right(bounds)) { this.body.x = right(bounds) - this.body.width; this.vx = collide(this.vx, this.wallVelocity.right, 1); }
      if (this.body.y < bounds.y) {
        if (before.y > bounds.y && this.vy < 0) ceilingImpact = Math.max(0, this.wallVelocity.top - this.vy);
        this.body.y = bounds.y; this.vy = collide(this.vy, this.wallVelocity.top, -1);
      }
      if (bottom(this.body) >= bottom(bounds)) {
        this.body.y = bottom(bounds) - this.body.height;
        bottomImpact = Math.max(0, this.vy - this.wallVelocity.bottom);
        const plannedLanding = this.jump && this.jump.roofId === box.id;
        if (plannedLanding) {
          this.vx = 0;
          this.vy = 0;
          this.jump = null;
          this.support = box.id;
        } else {
          this.vy = collide(this.vy, this.wallVelocity.bottom, 1);
          if (Math.abs(this.vy - this.wallVelocity.bottom) < 100 * s) { this.vy = 0; this.support = box.id; }
        }
      }
    } else {
      if (floor) {
        if (this.body.x < floor.x) { this.jump = null; this.body.x = floor.x; impact = Math.max(impact, Math.abs(this.vx)); this.vx = Math.abs(this.vx) * .4; }
        if (right(this.body) > right(floor)) { this.jump = null; this.body.x = right(floor) - this.body.width; impact = Math.max(impact, Math.abs(this.vx)); this.vx = -Math.abs(this.vx) * .4; }
        // Keep the complete pet window above its body footprint inside the work area.
        const ceilingY = floor.y + this.windowTopOffset;
        if (this.body.y < ceilingY) {
          this.jump = null;
          if (before.y > ceilingY && this.vy < 0) ceilingImpact = -this.vy;
          impact = Math.max(impact, ceilingImpact);
          this.body.y = ceilingY; this.vy = Math.abs(this.vy) * .35;
        }
      }
      const roof = this.world.windows.filter(r =>
        overlapsX(this.body, r) && !!this.roofLane(r) && r.y <= floorY && (!floor || r.y - this.body.height - this.windowTopOffset >= floor.y) &&
        bottom(before) <= r.y + 2 * s && bottom(this.body) >= r.y && this.vy >= 0)
        .sort((a, b) => a.y - b.y)[0];
      const groundY = roof?.y ?? floorY;
      if (bottom(this.body) >= groundY && this.vy >= 0) {
        this.body.y = groundY - this.body.height;
        bottomImpact = this.vy;
        const landingId = roof?.id ?? floor?.id ?? null;
        const plannedLanding = this.jump && landingId !== null && landingId === this.jump.roofId;
        if (plannedLanding) this.vx = 0;
        else impact = Math.max(impact, this.vy);
        this.jump = null;
        this.vy = !plannedLanding && this.vy > 180 * s ? -this.vy * .3 : 0;
        if (this.vy === 0) this.support = landingId;
      }
    }
    return { impact, bottomImpact, ceilingImpact, airborne: this.airborne };
  }

  contactFrame(previous: Vector, seconds: number) {
    const floor = this.screenFloor;
    const box = this.world.windows.find(rect => rect.id === this.enclosure);
    const inset = 4 * this.scale;
    const min: Vector = [
      Math.max(floor?.x ?? Number.MIN_SAFE_INTEGER, box ? box.x + inset : Number.MIN_SAFE_INTEGER),
      Math.max(floor ? floor.y + this.windowTopOffset : Number.MIN_SAFE_INTEGER,
        box ? box.y + inset : Number.MIN_SAFE_INTEGER),
    ];
    const max: Vector = [
      Math.min(floor ? right(floor) : Number.MAX_SAFE_INTEGER,
        box ? right(box) - inset : Number.MAX_SAFE_INTEGER) - this.body.width,
      this.support ? this.body.y : Math.min(floor ? bottom(floor) : Number.MAX_SAFE_INTEGER,
        box ? bottom(box) - inset : Number.MAX_SAFE_INTEGER) - this.body.height,
    ];
    return { previous, position: [this.body.x, this.body.y] as Vector, size: [this.body.width, this.body.height] as Vector,
      velocity: [this.vx, this.vy] as Vector, incomingVelocity: this.incomingVelocity,
      min, max, scale: this.scale, seconds: Math.max(0, Math.min(.05, seconds)) };
  }

  applyContact(contact: PetContactResult): void {
    if (contact.position[0] !== this.body.x || contact.position[1] !== this.body.y ||
        contact.velocity[0] !== this.vx || contact.velocity[1] !== this.vy) this.jump = null;
    if (contact.position[1] !== this.body.y || contact.velocity[1] !== 0) this.support = null;
    [this.body.x, this.body.y] = contact.position;
    [this.vx, this.vy] = contact.velocity;
    this.supportedByPeer = contact.supportedByPeer;
    if (this.support && !this.hasVisibleSupport()) this.support = null;
  }

  get airborne(): boolean {
    return !(this.support || this.supportedByPeer) || Math.abs(this.vx) > 20 * this.scale;
  }

  get lane(): { minX: number; maxX: number; groundY: number } | null {
    if (!this.support || Math.abs(this.vx) > 20 * this.scale) return null;
    const r = [...this.world.windows, ...this.world.floors].find(rect => rect.id === this.support);
    if (!r) return null;
    const floor = this.screenFloor;
    const lane = !this.enclosure && this.world.windows.includes(r) ? this.roofLane(r) : null;
    if (!this.enclosure && this.world.windows.includes(r) && !lane) return null;
    return { minX: lane?.minX ?? r.x + (this.enclosure ? 4 * this.scale : 0), maxX: lane?.maxX ?? right(r) - this.body.width - (this.enclosure ? 4 * this.scale : 0),
      groundY: this.enclosure ? Math.min(bottom(r) - 4 * this.scale, floor ? bottom(floor) : Infinity) : this.world.windows.includes(r) ? r.y : bottom(r) };
  }
}

/**
 * 站立身体的外接矩形。桌宠互碰取内接椭圆，地形以脚底和身体外缘对齐。
 *
 * 舞台是 `min(96vw, 94vh)` 的正方形、底部对齐窗口，512 格素材铺满舞台；
 * `defaultSize` 提供待机素材共用的头顶与脚底基线，碰撞宽度取可见轮廓的代表值。
 */
const SPRITE_CELLS = 512;
const BODY_WIDTH_CELL = 331;

export function petFootprint(width: number, height: number) {
  const stage = Math.min(width * .96, height * .94);
  const perCell = stage / SPRITE_CELLS;
  const bodyWidth = BODY_WIDTH_CELL * perCell;
  return {
    left: (width - bodyWidth) / 2,
    top: height - stage + defaultSize.target.top * perCell,
    width: bodyWidth,
    height: (defaultSize.target.foot - defaultSize.target.top) * perCell,
  };
}

/**
 * 把另一只桌宠的整窗矩形换算成它的身体矩形（同样的窗口尺寸基准）。
 * 直接拿整窗做碰撞会把透明留白也算进去，两只桌宠会隔着一大段空气停下。
 */
export function petBody(rect: TerrainRect): TerrainRect {
  const footprint = petFootprint(rect.width, rect.height);
  return { ...rect, x: rect.x + footprint.left, y: rect.y + footprint.top,
    width: footprint.width, height: footprint.height, landable: false };
}
