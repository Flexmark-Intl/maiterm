// Opt-in SSH launcher. Only the Claude child sees this loopback port. Keep
// each MCP server, session and event stream independent on the SSH channel.
'use strict';
const http = require('node:http');
const http2 = require('node:http2');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const host = '127.0.0.1';
const authHeader = 'x-claude-code-ide-authorization';

function relay(port, auth, tab) {
  if (!Number.isInteger(port) || port < 1 || port > 65535 || !auth || !tab) {
    throw Error('Start this launcher in a connected maiTerm SSH tab.');
  }
  const sessions = new Set();
  let current;
  function connect() {
    if (current && !current.closed && !current.destroyed) return current;
    const session = http2.connect('http://' + host + ':' + port);
    sessions.add(session);
    current = session;
    const timer = setTimeout(() => session.destroy(Error('No HTTP/2 response')), 10000);
    session.once('remoteSettings', () => clearTimeout(timer));
    session.on('goaway', () => {
      if (current === session) current = undefined;
      session.close();
    });
    session.on('error', () => session.destroy());
    session.on('close', () => {
      clearTimeout(timer);
      sessions.delete(session);
    });
    return session;
  }

  const server = http.createServer((req, res) => {
    const headers = req.headers;
    const query = new URLSearchParams(req.url.split('?')[1]);
    if (headers.host !== host + ':' + server.address().port ||
        headers[authHeader] !== auth ||
        (headers['x-maiterm-tab'] !== undefined && headers['x-maiterm-tab'] !== tab) ||
        (req.url.startsWith('/mcp/x/') && headers['x-maiterm-tab'] !== tab) ||
        query.getAll('tab_id').some(id => id !== tab) ||
        !/^\/(sse|message|hooks(?:\/(?:ask|inbox|appended))?|hive\/gate|mcp(?:\/x\/[\w.-]+)?)(?:\?|$)/.test(req.url)) {
      res.writeHead(403).end();
      return;
    }
    // Rebuild framing for HTTP/2. Never supply credentials or a tab on
    // behalf of the caller. Leave the body and response bytes untouched.
    const out = { ':method': req.method, ':path': req.url };
    for (const key of [authHeader, 'x-maiterm-tab', 'x-maiterm-proxy', 'content-type',
      'accept', 'mcp-session-id', 'mcp-protocol-version', 'last-event-id', 'user-agent']) {
      if (headers[key] !== undefined) out[key] = headers[key];
    }
    function failed() {
      if (res.destroyed || res.writableEnded) return;
      if (res.headersSent) res.destroy();
      else res.writeHead(502).end();
    }
    let session, stream;
    try {
      session = connect();
      stream = session.request(out, { endStream: false });
    } catch {
      return failed();
    }
    // Never replay a POST, including when the tunnel drops mid-call.
    stream.on('error', failed);
    stream.on('aborted', failed);
    stream.on('close', failed);
    res.on('close', () => stream.close(http2.constants.NGHTTP2_CANCEL));
    res.on('error', () => stream.destroy());
    req.on('error', () => stream.destroy());
    stream.on('response', ({ ':status': status, ...fields }) => {
      if (res.destroyed || res.writableEnded) return;
      res.writeHead(status, fields);
      res.flushHeaders();
      // Complete the response independently of the upload (e.g. early 413).
      // Tunnel loss can also emit readable 'end', even with rstCode zero.
      stream.once('end', () => {
        if (session.destroyed || stream.rstCode) failed();
        else if (!res.destroyed && !res.writableEnded) res.end();
      });
      stream.pipe(res, { end: false });
    });
    req.pipe(stream);
  });
  return {
    async start() {
      // Require a compatible bridge before handing the port to Claude.
      const session = connect();
      await Promise.race([
        once(session, 'remoteSettings'),
        once(session, 'close').then(() => { throw Error('Bridge closed during startup'); }),
      ]);
      server.listen(0, host);
      await once(server, 'listening');
      return server.address().port;
    },
    close() {
      server.close();
      server.closeAllConnections();
      for (const session of sessions) session.destroy();
    },
  };
}

module.exports = relay;

async function main() {
  const { MAITERM_PORT, MAITERM_AUTH, MAITERM_TAB_ID } = process.env;
  const bridge = relay(Number(MAITERM_PORT), MAITERM_AUTH, MAITERM_TAB_ID);
  try {
    const port = await bridge.start();
    const child = spawn('claude', process.argv.slice(2), {
      stdio: 'inherit',
      env: { ...process.env, MAITERM_PORT: String(port) },
    });
    // The foreground process group already receives terminal Ctrl+C.
    process.on('SIGINT', () => {});
    for (const sig of ['SIGHUP', 'SIGTERM']) process.on(sig, () => child.kill(sig));
    child.on('error', err => console.error(err.message));
    child.once('close', code => {
      bridge.close();
      process.exitCode = code ?? 1;
    });
  } catch (err) {
    bridge.close();
    throw err;
  }
}

if (require.main === module) main().catch(err => {
  console.error('Cannot start maiTerm HTTP/2 relay. Check the bridge or run claude directly.', err.message);
  process.exitCode = 1;
});
