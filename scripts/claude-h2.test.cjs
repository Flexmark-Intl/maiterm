// Isolated transport benchmark. Count accepted TCP sockets at the forward,
// never the extra loopback sockets between the client and its own relay.
const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const http2 = require('node:http2');
const { once } = require('node:events');
const { setTimeout: pause } = require('node:timers/promises');
const relay = require('../src-tauri/resources/claude-h2.cjs');
const agents = 20;
const proxies = Array.from({ length: 11 }, (_, i) => '/mcp/x/tool_' + i);
const auth = 'x-claude-code-ide-authorization';

function request(client, path, method = 'GET', extra = {}) {
  const { port, tab } = client;
  const req = http.request({
    host: '127.0.0.1', port, path, method, agent: false,
    headers: { [auth]: 'fixture', 'x-maiterm-tab': tab, ...extra },
  });
  const response = once(req, 'response').then(([res]) => res);
  req.end(method === 'POST' ? JSON.stringify({ tab, path }) : undefined);
  return response;
}

async function read(response) {
  let text = '';
  for await (const chunk of response) text += chunk;
  return text;
}

async function fixture(t, multiplex, handler) {
  const server = multiplex ? http2.createServer() : http.createServer();
  const sockets = new Set();
  let peak = 0;
  server.on('connection', socket => {
    sockets.add(socket);
    peak = Math.max(peak, sockets.size);
    socket.on('close', () => sockets.delete(socket));
  });
  server.on('request', handler);
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => {
    server.close();
    for (const socket of sockets) socket.destroy();
  });
  return {
    count: () => sockets.size,
    peak: () => peak,
    async client(tab) {
      const port = server.address().port;
      if (!multiplex) return { port, tab };
      const bridge = relay(port, 'fixture', tab);
      t.after(() => bridge.close());
      return { port: await bridge.start(), tab };
    },
  };
}

for (const multiplex of [false, true]) {
  test(multiplex ? 'HTTP/2 relay' : 'direct HTTP/1', { timeout: 30000 }, async t => {
    const streams = new Map();
    const pending = [];
    const f = await fixture(t, multiplex, async (req, res) => {
      const tab = req.headers['x-maiterm-tab'];
      assert.equal(req.headers[auth], 'fixture');
      if (req.method === 'GET') {
        streams.set(tab + req.url, res);
        res.writeHead(200, { 'content-type': 'text/event-stream' });
        res.flushHeaders();
      } else {
        const body = JSON.parse(await read(req));
        assert.deepEqual(body, { tab, path: req.url });
        assert.equal(req.headers['mcp-session-id'], tab + req.url);
        pending.push(() => {
          res.setHeader('mcp-session-id', tab + req.url);
          res.end(JSON.stringify(body));
        });
      }
    });
    const clients = await Promise.all(Array.from({ length: agents }, (_, i) => f.client('tab' + i)));
    const live = await Promise.all(clients.flatMap(client =>
      [...proxies, '/sse', '/hooks/inbox?wait=10'].map(path => request(client, path))));
    t.after(() => live.forEach(res => res.destroy()));
    assert.equal(streams.size, agents * 13);
    await pause(100);
    const idle = f.count();
    assert.equal(idle, agents * (multiplex ? 1 : 13));

    async function wave(paths) {
      // Hold every response until the last call arrives to force overlap.
      const results = Promise.all(clients.flatMap(client => paths.map(async path => {
        const sid = client.tab + path;
        const res = await request(client, path, 'POST', { 'mcp-session-id': sid });
        assert.equal(res.headers['mcp-session-id'], sid);
        assert.deepEqual(JSON.parse(await read(res)), { tab: client.tab, path });
      })));
      const deadline = Date.now() + 10000;
      while (pending.length < agents * paths.length && Date.now() < deadline) await pause(5);
      assert.equal(pending.length, agents * paths.length);
      const count = f.count();
      pending.splice(0).forEach(send => send());
      await results;
      while (f.count() > idle && Date.now() < deadline) await pause(5);
      assert.equal(f.count(), idle);
      return count;
    }
    const concurrent = await wave(proxies);
    const resume = await wave([...proxies, '/message?sessionId=fixture']);
    assert.equal(concurrent, agents * (multiplex ? 1 : 24));
    assert.equal(resume, agents * (multiplex ? 1 : 25));
    t.diagnostic(JSON.stringify({ agents, idle, concurrent, resume, peak: f.peak() }));
    const note = 'event: message\ndata: {"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n\n';
    const changes = live.map((res, i) => {
      if (i % 13 >= 11) return;
      return once(res, 'data').then(([chunk]) => assert.equal(chunk.toString(), note));
    });
    for (const [key, res] of streams) if (key.includes('/mcp/x/')) res.write(note);
    await Promise.all(changes);
  });
}

test('tab isolation, approvals, cancelled SSE, dropped calls and reconnect', { timeout: 10000 }, async t => {
  let calls = 0;
  let closed;
  const f = await fixture(t, true, (req, res) => {
    calls++;
    if (req.url === '/sse') {
      closed = once(res, 'close');
      res.write('event: endpoint\ndata: /message?sessionId=test\n\n');
    } else if (req.url === '/mcp/x/drop') {
      req.stream.session.destroy();
    } else if (req.url === '/hooks/ask?id=one&wait=10') {
      res.end('{"decision":"deny"}');
    } else {
      res.writeHead(204).end();
    }
  });
  const client = await f.client('tab');
  for (const bad of [{ [auth]: 'wrong' }, { 'x-maiterm-tab': 'other' }, { host: 'wrong' }]) {
    assert.equal((await request(client, '/sse', 'GET', bad)).statusCode, 403);
  }
  assert.equal((await request(client, '/hooks/inbox?tab_id=other')).statusCode, 403);
  assert.equal(calls, 0);
  const sse = await request(client, '/sse');
  sse.destroy();
  await closed;
  assert.equal((await request(client, '/mcp/x/drop', 'POST')).statusCode, 502);
  assert.equal(await read(await request(client, '/hooks/ask?id=one&wait=10')), '{"decision":"deny"}');
  assert.equal((await request(client, '/mcp/x/test', 'DELETE')).statusCode, 204);
  assert.equal(calls, 4);
});

test('tunnel loss midway through an event aborts the response', { timeout: 5000 }, async t => {
  let tunnel;
  const f = await fixture(t, true, (req, res) => {
    if (req.url === '/sse') {
      tunnel = req.stream.session;
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.write('data: {"partial":');
    } else {
      res.end('reconnected');
    }
  });
  const client = await f.client('tab');
  const response = await request(client, '/sse');
  await once(response, 'data');
  const completion = read(response);
  tunnel.destroy();
  await assert.rejects(completion);
  assert.equal(response.complete, false);
  assert.equal(await read(await request(client, '/hooks/inbox')), 'reconnected');
});

test('an early rejection completes while a chunked upload is still open', { timeout: 3000 }, async t => {
  const f = await fixture(t, true, (req, res) => {
    req.once('data', () => res.writeHead(413).end('too big'));
  });
  const { port } = await f.client('tab');
  const req = http.request({
    host: '127.0.0.1', port, path: '/hooks', method: 'POST',
    headers: { [auth]: 'fixture' },
  });
  t.after(() => req.destroy());
  req.write('partial upload');
  const [res] = await once(req, 'response');
  assert.equal(res.statusCode, 413);
  assert.equal(await read(res), 'too big');
});
