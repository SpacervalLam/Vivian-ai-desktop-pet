import assert from 'node:assert/strict';
import { buildSync } from 'esbuild';
const src=buildSync({entryPoints:['src/components/mind-inspector/pages/composerSnowPhysics.ts'],write:false,format:'esm'}).outputFiles[0].text;
const {SnowShelf}=await import('data:text/javascript;base64,'+Buffer.from(src).toString('base64'));

function drop(base, top, height = 100) {
  const shelf = new SnowShelf();
  shelf.resize(700, 16);
  shelf.viewport(150, 300, 1000, 800);
  shelf.balls = [
    { id: 1, x: 200, y: base, r: base, head: 0 },
    { id: 2, x: 200, y: height, r: top, head: 0 },
  ];
  shelf.grab(1, 200, height, 0, 2);
  shelf.release(1, 100, true);
  let burst = false;
  for (let i = 0; i < 240 && shelf.inFlight; i++) {
    shelf.step(1 / 60);
    burst ||= shelf.fragments.length > 0;
  }
  assert.ok(!shelf.inFlight, 'motion must settle');
  return { shelf, burst };
}

for (const [base, top] of [[16, 5], [12, 12], [15, 14]]) {
  const { shelf } = drop(base, top);
  shelf.resize(480, 8);
  assert.deepEqual(shelf.balls.map(b => [b.r, b.head]), [[base, top]]);
  const body = shelf.balls[0];
  shelf.grab(1, body.x, body.y + base + top, 0, body.id);
  assert.deepEqual(shelf.balls.map(b => b.r), [base, top]);
}
for (const [base, top, height] of [[12, 13, 100], [9, 16, 70], [4, 16, 16]]) {
  const { shelf, burst } = drop(base, top, height);
  assert.equal(burst, false);
  const [a, b] = shelf.balls;
  assert.ok(Math.hypot(a.x - b.x, a.y - b.y) >= base + top);
}

const { shelf, burst } = drop(8, 16);
assert.ok(burst);
assert.deepEqual(shelf.balls.map(b => b.id), [2]);
const ball = shelf.balls[0];
shelf.grab(1, ball.x, ball.y, 0, ball.id);
shelf.move(1, -90, 180, 100);
shelf.release(1, 300, true);
for (let i = 0; i < 120; i++) shelf.step(1 / 60);
assert.ok(ball.y + ball.r < shelf.bottom);
assert.equal(shelf.balls.length, 0);
assert.equal(shelf.inFlight, false);
assert.equal(ball.x, -90);
console.log('Snowball size, separation, breakage and window exit checks passed.');
