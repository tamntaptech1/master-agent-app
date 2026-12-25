// The room costs cents only while it hibernates between messages. These are the things that stop it (Cloudflare, "Durable Object
// lifecycle"): a timer, an alarm, a socket accepted the plain way, a request out, storage.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('the room does nothing that would keep it awake or bill it', () => {
  const code = readFileSync(new URL('../src/room.js', import.meta.url), 'utf8').replace(/\/\/.*|\/\*[\s\S]*?\*\//g, '');
  for (const [what, pattern] of Object.entries({
    timer: /set(Timeout|Interval|Immediate)|scheduler\./, alarm: /alarm/i, 'plain accept': /\.accept\(/, 'a request out': /(?<!async )\bfetch\(|connect\(|new WebSocket\(/,
    storage: /\.storage\b/, 'work after the event': /waitUntil/,
  })) assert.ok(!pattern.test(code), what);
  assert.match(code, /acceptWebSocket\(/);
  const config = readFileSync(new URL('../wrangler.jsonc', import.meta.url), 'utf8');
  assert.match(config, /"new_sqlite_classes": \["Room"\]/);
});
