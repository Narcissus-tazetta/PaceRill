// Receives the observation results of PaceRill runs and serves the friends' installer.
//
//   GET  /ping                          reachability check (no credential)
//   GET  /dist/<file>                   friends' installer and package, from R2 `dist/`
//   PUT  /upload/<friend>/<stamp>.jsonl.gz   a friend's result; Bearer HMAC-SHA256(MASTER_KEY, friend)
//   POST /v1/register                   a new public install: {"id", "key"}; rate limited per IP
//   PUT  /v1/report/<id>                that install's daily report; Bearer key; one per UTC day
//
// A token only lets its own id write, so one leaking says nothing about the others, and it can be
// cut off with REVOKED. An object is never overwritten.
//
// Public keys are HMAC-SHA256(MASTER_KEY, "report:" + id), so nothing has to be stored to check
// them. The prefix keeps a public key from also being a friend token for the same string, which
// would let it bypass the daily limit through /upload/.

const MAX_BYTES = 25 * 1024 * 1024;
const FRIEND = /^[a-z0-9-]{1,32}$/;
const NAME = /^[0-9]{8}-[0-9]{6}\.jsonl\.gz$/;
const DIST = /^[A-Za-z0-9._-]{1,100}$/;
const REPORT_MAX_BYTES = 5 * 1024 * 1024;
const REPORT_ID = /^p-[0-9a-f]{16}$/;

async function expectedToken(key, friend) {
  const k = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(key),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(friend)));
  return [...sig].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function sameString(a, b) {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

const text = (body, status = 200) =>
  new Response(body, { status, headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });

const json = (value, status = 200) =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store" },
  });

const hex = (bytes) => [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");

const revoked = (env, id) => (env.REVOKED || "").split(",").map((s) => s.trim()).includes(id);

function bearer(req) {
  const auth = req.headers.get("authorization") || "";
  return auth.startsWith("Bearer ") ? auth.slice(7) : "";
}

// R2 needs the length up front for a streamed body; a missing or oversize one is refused before
// anything is read. Returns the refusal, or null when the length is acceptable.
function badLength(req, max) {
  const len = Number(req.headers.get("content-length"));
  if (!Number.isInteger(len) || len <= 0) return text("length required", 411);
  if (len > max) return text("too large", 413);
  return null;
}

// head() decides; onlyIf only covers two uploads of the same name racing each other. A 409 means
// the object is already there, which the sender counts as delivered.
async function putOnce(env, key, body) {
  if (await env.BUCKET.head(key)) return text("exists", 409);
  const stored = await env.BUCKET.put(key, body, {
    onlyIf: { etagDoesNotMatch: "*" },
    httpMetadata: { contentType: "application/gzip" },
  });
  if (stored === null) return text("exists", 409);
  return json({ ok: true, bytes: stored.size }, 201);
}

function utcDay(now) {
  return now.toISOString().slice(0, 10).replaceAll("-", "");
}

export default {
  async fetch(req, env) {
    const { pathname } = new URL(req.url);

    if (req.method === "GET" && pathname === "/ping") return text("ok");

    if (req.method === "GET" && pathname.startsWith("/dist/")) {
      const name = pathname.slice("/dist/".length);
      if (!DIST.test(name)) return text("not found", 404);
      const obj = await env.BUCKET.get(`dist/${name}`);
      if (!obj) return text("not found", 404);
      const type = name.endsWith(".sh") ? "text/plain; charset=utf-8" : "application/gzip";
      return new Response(obj.body, { headers: { "content-type": type, "cache-control": "no-store" } });
    }

    const m = pathname.match(/^\/upload\/([^/]+)\/([^/]+)$/);
    if (req.method === "PUT" && m) {
      const [, friend, name] = m;
      if (!FRIEND.test(friend) || !NAME.test(name)) return text("bad path", 400);
      if (revoked(env, friend)) return text("revoked", 403);
      if (!sameString(bearer(req), await expectedToken(env.MASTER_KEY, friend))) return text("unauthorized", 401);
      const refused = badLength(req, MAX_BYTES);
      if (refused) return refused;
      return putOnce(env, `logs/${friend}/${name}`, req.body);
    }

    if (req.method === "POST" && pathname === "/v1/register") {
      // Without a client address there is nothing to count against, so every such request
      // shares one bucket rather than going unlimited.
      const ip = req.headers.get("cf-connecting-ip") || "unknown";
      const { success } = await env.REGISTER_LIMITER.limit({ key: ip });
      if (!success) return text("slow down", 429);
      const id = `p-${hex(crypto.getRandomValues(new Uint8Array(8)))}`;
      return json({ id, key: await expectedToken(env.MASTER_KEY, `report:${id}`) }, 201);
    }

    const r = pathname.match(/^\/v1\/report\/([^/]+)$/);
    if (req.method === "PUT" && r) {
      const [, id] = r;
      if (!REPORT_ID.test(id)) return text("bad path", 400);
      if (revoked(env, id)) return text("revoked", 403);
      if (!sameString(bearer(req), await expectedToken(env.MASTER_KEY, `report:${id}`))) {
        return text("unauthorized", 401);
      }
      const refused = badLength(req, REPORT_MAX_BYTES);
      if (refused) return refused;
      // The day is the server's, so a client clock cannot make room for a second report.
      return putOnce(env, `reports/${id}/${utcDay(new Date())}.jsonl.gz`, req.body);
    }

    return text("not found", 404);
  },
};
