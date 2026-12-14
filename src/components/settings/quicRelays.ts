export function invalidRelayLine(input: string): number | undefined {
  const ids = new Set<string>();
  for (const [i, row] of input.split(/\r?\n/).entries()) {
    const raw = row.trim();
    if (!raw) continue;
    try {
      const url = new URL(raw);
      const id = url.pathname.slice(1);
      if (!['tunnel+tls:', 'tunnel+udp:'].includes(url.protocol)
        || !url.hostname || url.hostname.includes('%') || !Number(url.port)
        || url.username || url.password || /[?#@\s]/.test(raw)
        || !/^[a-zA-Z0-9_-]{1,80}$/.test(id) || ids.has(id)
        || raw.length > 4096 || !raw.endsWith('/' + id)) return i + 1;
      ids.add(id);
    } catch {
      return i + 1;
    }
  }
}
