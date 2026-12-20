//! Binds a short-lived directory session and each verification challenge to one relay operation.
import { verifiedHostRequestCode } from "./host-request.js";

const activityPriority = ["waiting_for_approval","waiting_for_input","failed","running","completed"];
const requestsPath = "/v1/client/host-requests";

export function environmentRows(environments, origin) {
  const rows = [];
  const seen = new Set();
  for (const entry of environments) {
    if (!entry || typeof entry.id !== "string" || !/^[a-zA-Z0-9_-]+$/.test(entry.id) || seen.has(entry.id)) continue;
    const target = origin + "/m/" + entry.id;
    if (entry.url !== target && entry.url !== target + "/") continue;
    seen.add(entry.id);
    const online = entry.online === true;
    const activity = online ? activityPriority.flatMap(phase => {
      const count = entry.activity?.[phase];
      return Number.isSafeInteger(count) && count > 0 ? [[phase,count]] : [];
    }) : [];
    rows.push({ id:entry.id, name:String(entry.name || entry.id), online, activity, href:online ? target + "/" : null });
  }
  return rows;
}

// ConnectionsSettings.logic.ts sorts this client first and the others by sign-in time.
export function browserSessions(sessions, now) {
  const seen = new Set();
  return sessions
    .filter(session => /^[0-9a-f]{32}$/.test(session.id) && session.expires_at_ms > now)
    .map((session) => ({ session, time: session.issued_at_ms }))
    .sort(
      (left, right) =>
        Number(right.session.current) - Number(left.session.current) ||
        right.time - left.time,
    )
    .map(({ session }) => session)
    .filter(({id}) => !seen.has(id) && seen.add(id));
}

function failure(status) {
  return Object.assign(new Error("QueryOne Connect request failed (" + status + ")"), {status});
}

export class CloudAccount {
  #fetch;
  #version = 0;
  #challenge = null;
  #reading = null;
  #hostPoll = null;
  #ending = null;
  session = null;

  constructor(request = globalThis.fetch.bind(globalThis)) { this.#fetch = request; }
  get pending() {
    if (!this.#challenge) return null;
    const { masked, target, expires } = this.#challenge;
    return { masked, target, expires };
  }

  cancel() {
    this.#version++;
    this.#challenge = null;
    this.#reading = null;
    this.#hostPoll = null;
    this.#ending = null;
  }

  forget() {
    this.cancel();
    this.session = null;
  }

  refresh() {
    if (this.#ending) return Promise.resolve();
    if (this.#reading) return this.#reading;
    const read = this.#request("session").finally(() => {
      if (this.#reading === read) this.#reading = null;
    });
    this.#reading = read;
    return read;
  }

  login(email, password) {
    this.cancel();
    return this.#request("login", {email:email.trim(), password});
  }

  async unlink(id, password) {
    if (!this.session?.user || !/^[a-zA-Z0-9_-]+$/.test(id) || !this.session.environments.some(entry => entry.id === id)) throw failure(404);
    this.cancel();
    return this.#request("environments/" + id + "/unlink", {password}, id);
  }

  async verify(code) {
    const challenge = this.#challenge;
    if (!challenge || challenge.expires <= Date.now()) {
      this.cancel();
      throw failure(410);
    }
    return this.#request(challenge.path + "/2fa", {
      temp_token:challenge.token, totp_code:code.trim(),
    }, challenge.target);
  }

  logout() {
    this.cancel();
    return this.#request("logout",{});
  }

  async logoutDevice(id) {
    const session = this.session;
    if (!session?.user) throw failure(401);
    if (!session.csrf_token) throw failure(403);
    const device = browserSessions(session.devices, Date.now()).find(entry => entry.id === id);
    if (!device) throw failure(404);
    if (device.current || this.#challenge || this.#ending) throw failure(409);
    this.#reading = null;
    const version = ++this.#version;
    this.#ending = version;
    let result;
    try {
      result = await this.#call("/api/cloud/devices/" + id + "/logout", {});
      if (!result) throw failure(0);
    } catch {
      if (version !== this.#version) return false;
      throw failure(0);
    } finally {
      if (this.#ending === version) this.#ending = null;
    }
    if (version !== this.#version || session !== this.session) return false;
    // Only this browser's /logout clears its cookie. The other browser's 204
    // leaves the caller signed in, even when the next refresh goes offline.
    if (result.status === 204) {
      this.session = {...session, devices:session.devices.filter(device => device.id !== id)};
      return true;
    }
    if ([401,403].includes(result.status)) this.forget();
    if ([401,403,404,409].includes(result.status)) {
      try { await this.refresh(); } catch { /* Keep the original refusal and retry on reconnect. */ }
    }
    throw failure(result.ok ? 502 : result.status);
  }

  hostRequests() {
    if (!this.session?.user) return Promise.resolve([]);
    if (this.#hostPoll) return this.#hostPoll;
    const poll = this.#listHosts().then(rows => this.#hostPoll === poll ? rows : []).finally(() => {
      if (this.#hostPoll === poll) this.#hostPoll = null;
    });
    this.#hostPoll = poll;
    return poll;
  }

  async #listHosts() {
    const {requests} = await this.#fetchHosts(requestsPath);
    const valid = requests.filter(row => /^[a-zA-Z0-9_-]+$/.test(row.requestId) &&
      ["pending","approved"].includes(row.status) && Date.parse(row.expiresAt) > Date.now());
    return Promise.all(valid.map(async row => ({...row,code:await verifiedHostRequestCode(row)})));
  }

  async decide(request, allow) {
    const session = this.session;
    if (!session?.user || !/^[a-zA-Z0-9_-]+$/.test(request.requestId)) throw failure(403);
    if (allow && (request.status !== "pending" || !(await verifiedHostRequestCode(request)))) throw failure(400);
    if (this.session !== session || !(Date.parse(request.expiresAt) > Date.now())) throw failure(410);
    this.#hostPoll = null;
    return this.#fetchHosts(requestsPath + "/" + request.requestId + (allow ? "/approve" : "/reject"),
      allow ? {hostKeyThumbprint:request.hostKeyThumbprint} : {});
  }

  async #fetchHosts(url,body) {
    const response = await this.#call(url,body);
    if (!response.ok) throw failure(response.status);
    return response.json();
  }

  #call(url,body) {
    return this.#fetch(url, {
      credentials:"same-origin", redirect:"error", cache:"no-store", signal:AbortSignal.timeout(12000),
      ...body && {method:"POST", headers:{"Content-Type":"application/json","X-QueryOne-CSRF":this.session.csrf_token}, body:JSON.stringify(body)},
    });
  }

  async #request(path, body, target = null) {
    const version = ++this.#version;
    if (body && !this.session?.csrf_token) throw failure(403);
    let result;
    let payload;
    try {
      result = await this.#call("/api/cloud/" + path, body);
      if (result.ok && result.status !== 204) payload = await result.json();
    } catch {
      if (version === this.#version) throw failure(0);
      return;
    }
    if (version !== this.#version) return;
    if (!result.ok) {
      if ([403,404,409,410].includes(result.status)) this.#challenge = null;
      if (body && [403,404,409].includes(result.status)) {
        this.session = null;
        await this.refresh();
      }
      throw failure(result.status);
    }
    if (result.status === 204) {
      this.session = null;
      return this.refresh();
    }
    if (result.status === 202) {
      if (!payload?.requires_2fa || !payload.temp_token) throw failure(502);
      this.#challenge = {path:path.replace(/\/2fa$/,""), target, token:payload.temp_token, masked:payload.user_email_masked, expires:Date.now()+300000};
      return;
    }
    if (!payload?.csrf_token || !Array.isArray(payload.environments) || !Array.isArray(payload.devices) || !Number.isFinite(payload.expires_at_ms)) throw failure(502);
    // A late response or an ahead-of-server clock would otherwise schedule a zero-delay reload.
    if (payload.expires_at_ms <= Date.now()) {
      this.forget();
      throw failure(401);
    }
    if (this.session?.csrf_token !== payload.csrf_token || body) {
      this.#challenge = null;
      this.#hostPoll = null;
    }
    this.session = payload;
  }
}
