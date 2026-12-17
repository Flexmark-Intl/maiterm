/**
 * aiTerm update-counter Worker
 *
 * Sits in front of the Tauri updater manifest (latest.json). Every update check
 * the app already makes (on launch + hourly, gated by the "auto check for
 * updates" preference) passes through here. We count it as an anonymous active
 * user and then serve the *real* latest.json unchanged.
 *
 * Privacy model (the Plausible model — no persistent identifier is stored):
 *   - We never store the IP address, User-Agent, or any cookie/device ID.
 *   - To de-duplicate the hourly pings into "unique users per day" we compute
 *     a salted hash:  uhash = SHA-256(daily_secret_salt | ip | user_agent).
 *   - The salt is random, rotates every day, and old salts are deleted — so a
 *     hash cannot be reversed to an IP, nor linked across days.
 *   - Users behind the same NAT collapse to one (privacy-favouring undercount).
 *
 * Robustness: this Worker is in the update-check path, so it fails safe. If the
 * upstream manifest can't be fetched it returns a non-2XX, and Tauri's updater
 * automatically falls through to the GitHub endpoint listed second in
 * tauri.conf.json. Logging happens in waitUntil() and can never delay or break
 * the update response.
 */

const ALLOWED_TARGET = new Set(["darwin", "linux", "windows"]);
const ALLOWED_ARCH = new Set(["x86_64", "aarch64", "i686", "armv7"]);
const VERSION_RE = /^[0-9]{1,3}(?:\.[0-9]{1,4}){0,3}$/;

function utcDay() {
  return new Date().toISOString().slice(0, 10); // YYYY-MM-DD (UTC)
}

function pick(value, allowed) {
  if (!value) return "unknown";
  const v = String(value).slice(0, 16);
  return allowed.has(v) ? v : "other";
}

function pickVersion(value) {
  const v = String(value || "").slice(0, 16);
  return VERSION_RE.test(v) ? v : "unknown";
}

async function sha256short(input) {
  const buf = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  let bin = "";
  for (const b of new Uint8Array(buf)) bin += String.fromCharCode(b);
  return btoa(bin).replace(/[+/=]/g, "").slice(0, 22);
}

async function dailySalt(env, day) {
  const existing = await env.DB.prepare("SELECT value FROM salt WHERE day = ?").bind(day).first();
  if (existing?.value) return existing.value;
  const rnd = new Uint8Array(16);
  crypto.getRandomValues(rnd);
  const salt = [...rnd].map((b) => b.toString(16).padStart(2, "0")).join("");
  // INSERT OR IGNORE so concurrent requests on a fresh day don't fight.
  await env.DB.prepare("INSERT OR IGNORE INTO salt (day, value) VALUES (?, ?)").bind(day, salt).run();
  const settled = await env.DB.prepare("SELECT value FROM salt WHERE day = ?").bind(day).first();
  return settled?.value ?? salt;
}

async function logPing(env, request, meta) {
  try {
    const day = utcDay();
    const ip = request.headers.get("CF-Connecting-IP") || "";
    const ua = request.headers.get("User-Agent") || "";
    const salt = await dailySalt(env, day);
    const uhash = await sha256short(`${salt}|${ip}|${ua}`);
    await env.DB
      .prepare("INSERT OR IGNORE INTO pings (day, uhash, os, arch, version) VALUES (?, ?, ?, ?, ?)")
      .bind(day, uhash, meta.os, meta.arch, meta.version)
      .run();
  } catch {
    // Counting must never affect update delivery — swallow everything.
  }
}

async function handleStats(request, env) {
  // Header-only on purpose: the secret must never ride in a URL/query string,
  // where it could land in request logs, history, or Referer headers.
  const key = request.headers.get("x-stats-key");
  if (!env.STATS_KEY || key !== env.STATS_KEY) {
    return new Response("forbidden (use the x-stats-key header)\n", { status: 403 });
  }
  // The salt rotates daily, so `uhash` identifies a machine only WITHIN a day.
  // Therefore the only honest "distinct machine" counts are per-day (the (day,uhash)
  // PK dedups those). Any COUNT(DISTINCT uhash) spanning multiple days counts
  // machine-DAYS, not machines, and silently inflates with every daily launch — so
  // those aggregates are reported under explicit `*_machine_days_*` names, and the
  // real "how many people" signal comes from avg/peak DAU + the latest-day snapshot.
  const [dau, dauStats, latest, machineDays, mdByVersion, mdByOs] = await Promise.all([
    env.DB.prepare(
      "SELECT day, COUNT(*) AS users FROM pings GROUP BY day ORDER BY day DESC LIMIT 30"
    ).all(),
    env.DB.prepare(
      "SELECT ROUND(AVG(u),1) AS avg_dau, MAX(u) AS peak_dau, COUNT(*) AS active_days " +
      "FROM (SELECT day, COUNT(*) AS u FROM pings WHERE day > date('now','-30 days') GROUP BY day)"
    ).first(),
    env.DB.prepare("SELECT MAX(day) AS day FROM pings").first(),
    env.DB.prepare(
      "SELECT COUNT(DISTINCT uhash) AS n FROM pings WHERE day > date('now','-30 days')"
    ).first(),
    env.DB.prepare(
      "SELECT version, COUNT(DISTINCT uhash) AS machine_days FROM pings WHERE day > date('now','-30 days') GROUP BY version ORDER BY machine_days DESC"
    ).all(),
    env.DB.prepare(
      "SELECT os, COUNT(DISTINCT uhash) AS machine_days FROM pings WHERE day > date('now','-30 days') GROUP BY os ORDER BY machine_days DESC"
    ).all(),
  ]);

  const latestDay = latest?.day ?? null;
  // True distinct-machine breakdown for the most recent day with data (one salt → one
  // machine per uhash), the honest snapshot of what versions/OSes are actually in use.
  const [latestByVersion, latestByOs] = latestDay
    ? await Promise.all([
        env.DB.prepare(
          "SELECT version, COUNT(*) AS machines FROM pings WHERE day = ? GROUP BY version ORDER BY machines DESC"
        ).bind(latestDay).all(),
        env.DB.prepare(
          "SELECT os, COUNT(*) AS machines FROM pings WHERE day = ? GROUP BY os ORDER BY machines DESC"
        ).bind(latestDay).all(),
      ])
    : [{ results: [] }, { results: [] }];

  return Response.json({
    // Honest "how many people" signal — distinct machines per day, and their avg/peak.
    avg_dau_30d: dauStats?.avg_dau ?? 0,
    peak_dau_30d: dauStats?.peak_dau ?? 0,
    active_days_30d: dauStats?.active_days ?? 0,
    dau_last_30d: dau.results,
    // True snapshot of versions/OSes actually running, on the latest day with data.
    latest_day: latestDay,
    latest_day_by_version: latestByVersion.results,
    latest_day_by_os: latestByOs.results,
    // Cumulative machine-DAYS over 30d (NOT distinct machines — inflated by daily
    // relaunches because the privacy salt rotates daily). Kept for trend context only.
    machine_days_30d: machineDays?.n ?? 0,
    by_version_machine_days_30d: mdByVersion.results,
    by_os_machine_days_30d: mdByOs.results,
  });
}

async function handleManifest(request, env, ctx, url) {
  let upstream;
  try {
    upstream = await fetch(env.UPSTREAM, {
      cf: { cacheTtl: 300, cacheEverything: true },
      redirect: "follow",
    });
  } catch {
    return new Response("upstream fetch failed\n", { status: 502 });
  }
  if (!upstream.ok) {
    // Non-2XX → Tauri updater falls through to the GitHub fallback endpoint.
    return new Response("upstream not ok\n", { status: 502 });
  }

  // Only count genuine update checks (the templated URL always carries ?v=).
  if (url.searchParams.has("v")) {
    ctx.waitUntil(
      logPing(env, request, {
        os: pick(url.searchParams.get("t"), ALLOWED_TARGET),
        arch: pick(url.searchParams.get("a"), ALLOWED_ARCH),
        version: pickVersion(url.searchParams.get("v")),
      })
    );
  }

  const body = await upstream.text();
  return new Response(body, {
    status: 200,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "public, max-age=300",
    },
  });
}

// ───────────────────────────── maiLink doorbell relay ─────────────────────────────
//
// POST /push is the maiLink content-free wake relay (docs/mailink-protocol.md §6/§6.1).
// The maiTerm desktop POSTs {push_token, platform, env, tab_id, kind, title} when a
// maiLink-native tab needs a human AND no phone holds a live LAN WebSocket. We hold the
// secrets that can't live safely on every desktop install (the APNs .p8 + the FCM
// service-account key) and fan out to Apple / Google. We NEVER see terminal content —
// only the tab title + kind ride along, which the contract permits in the alert.
//
// Stateless. The phone wakes, opens its WS over LAN/WireGuard, and pulls the real content.

// `kind` is permission | question | idle_done (docs §6.1), escalation (§13, an Overlord card) or
// account (§14.5, a chat NOT running as the account it was meant to), plus the later kinds below
// (ask, script, request, queue). maiLink registers no
// didReceiveRemoteNotification handler — iOS renders what we send, verbatim — so this table IS the
// notification the human reads. The default sits on the URGENT end on purpose: an unrecognised kind
// is one the desktop grew after this relay shipped, and guessing "Agent finished" would announce the
// opposite of a human being waited on. A wrongly-urgent push costs a glance; a wrongly-calm one
// costs the turn.
const KIND_BODY = {
  permission: "Needs your approval",
  question: "Needs your answer",
  idle_done: "Agent finished",
  // Both fell to "Needs you" until this table learned them — the safe direction, and still wrong
  // copy. `account` is fixed text by contract (§14.5): never the reason or the account label, which
  // would carry host names and an email through this public relay onto a lock screen.
  escalation: "Needs your decision",
  account: "Agent account not applied",
  // maiLink 0.16: waits that don't open a prompt in the terminal — a question on one of the
  // agent's tasks, and a watch script it wants maiTerm to run.
  ask: "Has a question for you",
  script: "Wants to run a watch script",
  // maiLink 0.23: a mesh change or a restart only the human may approve (docs/agent-requests.md).
  request: "Asks for your approval",
  // maiLink 0.32: the task queue switched itself off (finished, hit the stop line, or stopped
  // for any other reason). An FYI like idle_done: nobody is waiting on the human.
  queue: "Task queue stopped",
};

// `Object.hasOwn`, not `??`: `kind` arrives over the network, and a plain object literal answers
// inherited Object.prototype keys with truthy NON-STRINGS that sail past `??`. `kind:"toString"`
// yields a function, which JSON.stringify drops — a push with a title and no body; `"__proto__"`
// yields an object, which FCM's type-checked `notification.body` rejects as 400, so the human is
// told nothing at all. Unreachable from a real desktop (the Rust side emits only fixed literals), but
// this relay is public and multi-tenant, so the lookup is closed rather than argued about.
const kindBody = (kind) => (Object.hasOwn(KIND_BODY, kind) ? KIND_BODY[kind] : "Needs you");

// Only a finished turn or a stopped task queue is an FYI. Every other kind, known or not, is
// someone waiting.
const FYI_KINDS = new Set(["idle_done", "queue"]);
const kindIsWaiting = (kind) => !FYI_KINDS.has(kind);

// Which desktop rang, for a phone paired with several (protocol §6.3). Both optional: a string
// that is present and non-blank is passed on, capped; anything else is left out entirely, so an
// older desktop's push builds exactly the payload it always did (and FCM's string-only `data`
// never receives "undefined"). Capped by code point, as the desktop counts: a UTF-16 slice
// could cut an emoji in half and send APNs/FCM a lone surrogate.
const optField = (v, max) =>
  typeof v === "string" && v.trim() ? [...v.trim()].slice(0, max).join("") : undefined;
const serverFields = (msg) => ({
  fp: optField(msg.server_fp, 128),
  name: optField(msg.server_name, 40),
});

function b64urlFromBytes(bytes) {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function b64urlFromString(str) {
  return b64urlFromBytes(new TextEncoder().encode(str));
}

function pemToDer(pem) {
  const body = pem
    .replace(/-----BEGIN [^-]+-----/, "")
    .replace(/-----END [^-]+-----/, "")
    .replace(/\s+/g, "");
  const bin = atob(body);
  const der = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) der[i] = bin.charCodeAt(i);
  return der;
}

// The doorbell is multi-tenant: ONE relay serves every maiTerm user of the one published
// maiLink app, so it can't authenticate desktops with a single shared secret (that secret
// would have to ship in every install). Instead each phone mints a per-device *capability*
// once, at pairing, via POST /push-capability — cap = HMAC(CAP_SECRET, platform:push_token).
// The phone hands the cap to the desktops it pairs with (over the pinned-TLS LAN channel);
// the desktop presents it on every /push. CAP_SECRET never leaves the relay, and a desktop
// can't forge a cap for a token it never received from a real phone. Stateless — no DB.
async function hmacCap(secret, platform, pushToken) {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const mac = await crypto.subtle.sign(
    "HMAC",
    key,
    new TextEncoder().encode(`${platform}:${pushToken}`)
  );
  return b64urlFromBytes(new Uint8Array(mac));
}

function timingSafeEqual(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

// APNs provider JWT (ES256). Apple wants this refreshed no more than once per ~20 min and
// no less than once per hour, so cache it in the isolate global and reuse for 30 min.
let _apnsJwtCache = { token: null, iat: 0, kid: null };

async function apnsJwt(env) {
  const kid = env.APNS_KEY_ID;
  const iss = env.APNS_TEAM_ID;
  const now = Math.floor(Date.now() / 1000);
  if (_apnsJwtCache.token && _apnsJwtCache.kid === kid && now - _apnsJwtCache.iat < 1800) {
    return _apnsJwtCache.token;
  }
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pemToDer(env.APNS_KEY_P8),
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign"]
  );
  const header = b64urlFromString(JSON.stringify({ alg: "ES256", kid }));
  const claims = b64urlFromString(JSON.stringify({ iss, iat: now }));
  const signingInput = `${header}.${claims}`;
  // WebCrypto ECDSA returns the raw r||s (IEEE P1363) signature JWS ES256 expects.
  const sig = await crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    key,
    new TextEncoder().encode(signingInput)
  );
  const token = `${signingInput}.${b64urlFromBytes(new Uint8Array(sig))}`;
  _apnsJwtCache = { token, iat: now, kid };
  return token;
}

async function sendApns(env, msg) {
  if (!env.APNS_KEY_P8 || !env.APNS_KEY_ID || !env.APNS_TEAM_ID || !env.APNS_TOPIC) {
    return { ok: false, status: 503, detail: "apns not configured" };
  }
  // gateway-by-env: only "production" tokens go to the prod gateway; everything else
  // (sandbox dev builds, or an unknown/missing env) uses the sandbox gateway.
  const host =
    msg.env === "production" ? "api.push.apple.com" : "api.sandbox.push.apple.com";
  const jwt = await apnsJwt(env);
  const server = serverFields(msg);
  const alert = {
    title: msg.title || "maiTerm",
    body: kindBody(msg.kind),
  };
  if (server.name) alert.subtitle = server.name;
  const payload = {
    aps: {
      alert,
      sound: "default",
      "thread-id": msg.tab_id,
      "interruption-level": kindIsWaiting(msg.kind) ? "time-sensitive" : "active",
    },
    tabId: msg.tab_id,
    kind: msg.kind,
  };
  if (server.fp) payload.serverFp = server.fp;
  if (server.name) payload.serverName = server.name;
  const body = JSON.stringify(payload);
  const resp = await fetch(`https://${host}/3/device/${msg.push_token}`, {
    method: "POST",
    headers: {
      authorization: `bearer ${jwt}`,
      "apns-topic": env.APNS_TOPIC,
      "apns-push-type": "alert",
      "apns-priority": "10",
      "apns-collapse-id": String(msg.tab_id).slice(0, 64),
    },
    body,
  });
  const detail = await resp.text();
  return { ok: resp.ok, status: resp.status, detail: detail || "" };
}

// maiPush (push.maisoft.app) — maiSoft's own push server, which every mai app sends through
// (Darryl, 2026-12-13). Used for APNs once MAIPUSH_SEND_KEY is set; until then sendApns above
// still goes to Apple directly, so this can deploy before the key exists. This relay stays
// maiPush's ONLY caller: a send key can ring every phone in the project, so no desktop may hold
// one, and the /push capability check in front of it is unchanged.
//
// Stateless: the device is registered (idempotently) on every push. Its installation id is the
// sha256 of the push token, so the same phone always lands on the same record. maiPush is async,
// so a dead token no longer comes back here (it shows as the delivery's `dead_token` in maiPush);
// the desktop logs only the relay HTTP status.
const MAIPUSH = "https://push.maisoft.app";

async function sha256hex(input) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// One retry, only on a 500 (maiPush's fix for two registrations at the same moment isn't live
// yet). The send's Idempotency-Key is the same on the retry, so it can't deliver twice.
async function maipushCall(env, method, path, body, extraHeaders = {}) {
  const init = {
    method,
    headers: {
      authorization: `Bearer ${env.MAIPUSH_SEND_KEY}`,
      "content-type": "application/json",
      ...extraHeaders,
    },
    body: JSON.stringify(body),
  };
  let resp = await fetch(`${MAIPUSH}${path}`, init);
  if (resp.status === 500) resp = await fetch(`${MAIPUSH}${path}`, init);
  return { status: resp.status, ok: resp.ok, text: await resp.text() };
}

// `platform` is the caller's "apns" | "fcm". Both go through maiPush's `mailink` project, which
// holds the APNs key and the Firebase service account, so no Apple or Google secret lives here.
async function sendMaipush(env, msg, platform) {
  const token = String(msg.push_token);
  const iid = await sha256hex(token);
  const device =
    platform === "fcm"
      ? { provider: "fcm", token, platform: "android", client: "plain" }
      : {
          provider: "apns",
          token,
          platform: "ios",
          apns_environment: msg.env === "production" ? "production" : "sandbox",
          client: "plain",
        };
  const reg = await maipushCall(env, "PUT", `/v1/devices/${iid}`, device);
  if (!reg.ok) return { ok: false, status: reg.status, detail: reg.text || "" };

  const server = serverFields(msg);
  const tabId = String(msg.tab_id);
  // The phone reads these as top-level keys of the notification, exactly as the direct APNs
  // payload carried them: tabId, kind, serverFp, serverName.
  const data = { tabId: msg.tab_id, kind: msg.kind };
  if (server.fp) data.serverFp = server.fp;
  if (server.name) data.serverName = server.name;
  // maiPush's kind sets more than delivery priority: channel ("urgent"/"default"), lock-screen
  // visibility, TTL and, through `collapse` below, which notification replaces which. So FYIs stay
  // "standard" on Android too, although there FCM sends them at NORMAL priority and Doze may hold
  // them until a maintenance window (the old direct sendFcm sent every push HIGH). Forcing
  // "urgent" let a late FYI replace a pending approval on screen. Fast FYIs on Android need maiPush
  // to take delivery priority separately from kind.
  const fcm = platform === "fcm";
  const priority = kindIsWaiting(msg.kind) ? "urgent" : "standard";
  const message = {
    to: { devices: [iid] },
    kind: priority,
    sound: "default",
    // FCM has no subtitle (maiPush drops it), so on Android the desktop's name leads the title, as
    // sendFcm did: with several desktops paired, the alert must say which one rang.
    title: fcm && server.name ? `${server.name} · ${msg.title || "maiTerm"}` : msg.title || "maiTerm",
    body: kindBody(msg.kind),
    thread: tabId,
    // A delayed FYI retry must not replace a newer approval. Hash to fit APNs' 64 bytes.
    collapse: await sha256hex(`${priority}:${tabId}`),
    data,
  };
  if (server.name && !fcm) message.subtitle = server.name;
  const sent = await maipushCall(env, "POST", "/v1/messages", message, {
    "idempotency-key": crypto.randomUUID(),
  });
  if (sent.status !== 202) return { ok: false, status: sent.status, detail: sent.text || "" };
  let reply;
  try {
    reply = JSON.parse(sent.text);
  } catch {
    return { ok: false, status: 202, detail: `unreadable maiPush reply: ${sent.text}` };
  }
  if (reply.targeted_devices === 0) return { ok: false, status: "no_device", detail: reply.id || "" };
  return { ok: true, status: 202, detail: reply.id || "" };
}

// FCM HTTP v1 needs an OAuth2 access token minted from the service-account JWT (RS256).
let _fcmTokenCache = { token: null, exp: 0 };

async function fcmAccessToken(sa) {
  const now = Math.floor(Date.now() / 1000);
  if (_fcmTokenCache.token && now < _fcmTokenCache.exp - 60) return _fcmTokenCache.token;
  const header = b64urlFromString(JSON.stringify({ alg: "RS256", typ: "JWT" }));
  const claims = b64urlFromString(
    JSON.stringify({
      iss: sa.client_email,
      scope: "https://www.googleapis.com/auth/firebase.messaging",
      aud: sa.token_uri,
      iat: now,
      exp: now + 3600,
    })
  );
  const signingInput = `${header}.${claims}`;
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pemToDer(sa.private_key),
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const sig = await crypto.subtle.sign(
    "RSASSA-PKCS1-v1_5",
    key,
    new TextEncoder().encode(signingInput)
  );
  const assertion = `${signingInput}.${b64urlFromBytes(new Uint8Array(sig))}`;
  const tokResp = await fetch(sa.token_uri, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion,
    }),
  });
  const tok = await tokResp.json();
  if (!tok.access_token) throw new Error(`fcm token mint failed: ${JSON.stringify(tok)}`);
  _fcmTokenCache = { token: tok.access_token, exp: now + (tok.expires_in || 3600) };
  return tok.access_token;
}

async function sendFcm(env, msg) {
  if (!env.FCM_SERVICE_ACCOUNT) {
    return { ok: false, status: 503, detail: "fcm not configured" };
  }
  const sa = JSON.parse(env.FCM_SERVICE_ACCOUNT);
  const accessToken = await fcmAccessToken(sa);
  const server = serverFields(msg);
  const title = msg.title || "maiTerm";
  const data = { tabId: String(msg.tab_id), kind: String(msg.kind) };
  if (server.fp) data.serverFp = server.fp;
  if (server.name) data.serverName = server.name;
  const body = JSON.stringify({
    message: {
      token: msg.push_token,
      notification: {
        // FCM's notification has no subtitle, so the desktop's name leads the title.
        title: server.name ? `${server.name} · ${title}` : title,
        body: kindBody(msg.kind),
      },
      // `priority` here is a DELIVERY-latency knob, not a presentation one — the APNs
      // interruption-level split has no FCM counterpart. Downgrading idle_done to "normal" would
      // let Doze defer the wake, which breaks the doorbell's actual job rather than fixing copy.
      android: { collapse_key: String(msg.tab_id), priority: "high" },
      data,
    },
  });
  const resp = await fetch(
    `https://fcm.googleapis.com/v1/projects/${sa.project_id}/messages:send`,
    {
      method: "POST",
      headers: {
        authorization: `Bearer ${accessToken}`,
        "content-type": "application/json",
      },
      body,
    }
  );
  const detail = await resp.text();
  return { ok: resp.ok, status: resp.status, detail: detail || "" };
}

// POST /push-capability — a phone mints its per-device capability here, once, at pairing.
// Body {push_token, platform} → {cap}. Open by design (possessing the token is the gate;
// tokens are app-private and only minted by APNs/FCM for the real phone), but the cap keeps
// /push from being a blind open proxy and lets us revoke en masse by rotating CAP_SECRET.
async function handlePushCapability(request, env) {
  if (!env.CAP_SECRET) {
    return new Response("relay not configured\n", { status: 503 });
  }
  let body;
  try {
    body = await request.json();
  } catch {
    return new Response("bad json\n", { status: 400 });
  }
  if (!body || !body.push_token) {
    return new Response("missing push_token\n", { status: 400 });
  }
  const platform = body.platform === "fcm" ? "fcm" : "apns";
  const cap = await hmacCap(env.CAP_SECRET, platform, body.push_token);
  return Response.json({ cap });
}

async function handlePush(request, env, ctx) {
  // No shared per-user secret (this relay is multi-tenant). The desktop authenticates each
  // ring with the phone-minted capability instead. 503 (not 403) when CAP_SECRET is unset so
  // the desktop can tell "relay not provisioned yet" apart from "bad capability".
  if (!env.CAP_SECRET) {
    return new Response("relay not configured\n", { status: 503 });
  }
  let msg;
  try {
    msg = await request.json();
  } catch {
    return new Response("bad json\n", { status: 400 });
  }
  if (!msg || !msg.push_token || !msg.tab_id) {
    return new Response("missing push_token or tab_id\n", { status: 400 });
  }
  const platform = msg.platform === "fcm" ? "fcm" : "apns";
  const expectedCap = await hmacCap(env.CAP_SECRET, platform, msg.push_token);
  if (!msg.cap || !timingSafeEqual(msg.cap, expectedCap)) {
    return new Response("invalid capability\n", { status: 403 });
  }
  try {
    // maiPush once its send key is set (iOS since 135c991b, Android since the maiLink store
    // release); the direct Apple / Google paths remain only for a relay without it.
    const result = env.MAIPUSH_SEND_KEY
      ? await sendMaipush(env, msg, platform)
      : platform === "fcm"
        ? await sendFcm(env, msg)
        : await sendApns(env, msg);
    // The JSON carries upstream details. The desktop logs only the outer status.
    return Response.json({ platform, ...result }, { status: result.ok ? 200 : 502 });
  } catch (e) {
    return Response.json(
      { platform, ok: false, status: 500, detail: String(e && e.message ? e.message : e) },
      { status: 502 }
    );
  }
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (url.pathname === "/push") {
      if (request.method !== "POST") {
        return new Response("method not allowed\n", { status: 405 });
      }
      return handlePush(request, env, ctx);
    }
    if (url.pathname === "/push-capability") {
      if (request.method !== "POST") {
        return new Response("method not allowed\n", { status: 405 });
      }
      return handlePushCapability(request, env);
    }
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response("method not allowed\n", { status: 405 });
    }
    if (url.pathname === "/stats") return handleStats(request, env);
    // Everything else serves the manifest (the updater hits /latest.json).
    return handleManifest(request, env, ctx, url);
  },

  async scheduled(event, env, ctx) {
    // Keep only what's needed: 60 days of daily rows, 2 days of salts.
    ctx.waitUntil(
      (async () => {
        try {
          await env.DB.prepare("DELETE FROM pings WHERE day < date('now','-60 days')").run();
          await env.DB.prepare("DELETE FROM salt WHERE day < date('now','-2 days')").run();
        } catch {
          /* best effort */
        }
      })()
    );
  },
};
