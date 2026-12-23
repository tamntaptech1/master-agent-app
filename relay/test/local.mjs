// The worker on 127.0.0.1 with no network: for the hub's test. Stdout: the port, then one line per push that left for Apple or Google.
import { createServer } from 'node:http';
import worker from '../src/worker.js';
import { env } from './fakes.mjs';

const e = env();
globalThis.fetch = async (url, init) => {
  process.stdout.write(JSON.stringify({ url: String(url), body: String(init.body) }) + '\n');
  return new Response(null, { status: 200 });
};

createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const r = await worker.fetch(new Request('http://relay' + req.url, { method: req.method, headers: req.headers, body: chunks.length ? Buffer.concat(chunks) : undefined }), e);
  res.writeHead(r.status, { 'content-type': 'application/json' }).end(await r.text());
}).listen(0, '127.0.0.1', function () {
  process.stdout.write(this.address().port + '\n');
});
// ends with the test that started it
process.stdin.on('end', () => process.exit(0)).resume();
