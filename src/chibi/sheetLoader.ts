/** Keep only two recently used sheets alive; the browser manages the HTTP cache. */
export class SheetLoader {
  private images = new Map<string, HTMLImageElement>();
  private failed = new Set<string>();
  private pending = new Map<string, { promise: Promise<boolean>; cancel: () => void }>();
  private capacity = 2;
  private pinned = new Set<string>();

  private evict(): void {
    const disposable = [...this.images.keys()].filter(source => !this.pinned.has(source));
    while (disposable.length > this.capacity) {
      const key = disposable.shift()!;
      const img = this.images.get(key);
      if (img) img.src = '';
      this.images.delete(key);
    }
  }

  pin(source: string): Promise<boolean> {
    this.pinned.add(source);
    return this.load(source);
  }

  setCapacity(capacity: number): void {
    this.capacity = Math.max(1, Math.floor(capacity));
    this.evict();
  }

  isReady(source: string): boolean {
    return this.images.has(source);
  }

  image(source: string): HTMLImageElement | undefined {
    return this.images.get(source);
  }

  load(source: string, readable = false): Promise<boolean> {
    if (!source) return Promise.resolve(false);
    if (this.failed.has(source)) return Promise.resolve(false);
    const cached = this.images.get(source);
    if (cached) {
      this.images.delete(source);
      this.images.set(source, cached);
      return Promise.resolve(true);
    }
    const pending = this.pending.get(source);
    if (pending) return pending.promise;
    const image = new Image();
    if (readable) image.crossOrigin = 'anonymous';
    let settle!: (ready: boolean) => void;
    const promise = new Promise<boolean>((resolve) => { settle = resolve; });
    let settled = false;
    const finish = (ready: boolean, cancelled = false) => {
      if (settled) return;
      settled = true;
      image.onload = null;
      image.onerror = null;
      this.pending.delete(source);
      if (ready) {
        this.images.set(source, image);
        this.evict();
      } else if (!cancelled) {
        this.failed.add(source);
      }
      settle(ready);
    };
    this.pending.set(source, { promise, cancel: () => { finish(false, true); image.src = ''; } });
    // Loading bytes is not enough: a cold full-size sheet may otherwise decode
    // on its first visible walking frame and stall the shared movement clock.
    image.onload = () => {
      if (typeof image.decode === 'function') void image.decode().then(() => finish(true), () => finish(false));
      else finish(true);
    };
    image.onerror = () => finish(false);
    image.src = source;
    return promise;
  }

  clear(keepPinned = false): void {
    for (const [source, { cancel }] of [...this.pending]) {
      if (!keepPinned || !this.pinned.has(source)) cancel();
    }
    for (const source of [...this.images.keys()]) {
      if (!keepPinned || !this.pinned.has(source)) {
        const img = this.images.get(source);
        if (img) img.src = '';
        this.images.delete(source);
      }
    }
    if (!keepPinned) { this.failed.clear(); this.pinned.clear(); }
  }
}
