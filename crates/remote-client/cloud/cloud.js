//! Connects a signed-in browser to a listed computer without granting access to that computer.
import { h, icon, redraw } from "./dom.js";
import { copy } from "./language.js";
import { browserDirectory, logoutConfirmation } from "./devices.js";
import { CloudAccount, environmentRows } from "./session.js";

const account = new CloudAccount();
const main = document.getElementById("cloud");
const modal = document.getElementById("confirm");
const status = h("p",{role:"status",class:"account-message"});
const requests = h("section",{class:"host-requests", "aria-label":copy.requests, hidden:true});
const rows = h("section",{class:"computer-list", "aria-label":copy.machines});
const browsers = browserDirectory(confirmBrowser);
const channel = typeof BroadcastChannel === "function" ? new BroadcastChannel("queryone-connect") : null;
let email = "";
let busy = false;
let expiry;
let refresh;
let target = null;
const button = (label, action, props) => h("button",{ type:"button", onclick: action, ...props },label);
const brand = () => h("div",{class:"q-wordmark"},
  h("strong",{},"QueryOne",h("small",{},"api")),h("span",{},"Connect"));
const errorText = error => error.status === 401 && !account.session ? copy.expired : copy.errors[error.status] ?? copy.errors[502];

function report(text, error = false) {
  status.textContent = text;
  status.hidden = !text;
  status.dataset.tone = error ? "error" : "normal";
}

function credentials(computer) {
  const challenge = account.pending;
  const label = challenge ? copy.verify : computer ? copy.unlink : copy.continue;
  const fields = [];
  const user = h("input", {type:"email", name:"email", autocomplete:"username", required:true, value:email, autocapitalize:"none", spellcheck:false});
  if (!challenge && !computer) fields.push(h("label",{},copy.email,user));
  const secret = challenge
    ? h("input",{ type:"text", inputmode:"numeric", name:"totp_code", autocomplete:"one-time-code",
        required:true, pattern:"[0-9]{6}", maxlength:"6", placeholder:"000000", class:"otp" })
    : h("input",{type:"password", name:"password", autocomplete:"current-password", required:true});
  fields.push(h("label",{},challenge ? copy.code : copy.password,secret));
  const error = h("p",{class:"field-error", role:"alert",hidden:true});
  const cancel = challenge || computer ? button(computer ? copy.cancel : copy.back, () => {
    if (computer) modal.close();
    else { account.cancel(); render(); }
  }) : null;
  const submit = h("button",{type:"submit",class:computer ? "remove" : "primary"},label);
  const form = h("form",{},
    h("h1",{id:computer ? "confirm-title" : "login-title"},challenge ? copy.otp : computer ? copy.confirm(computer.name) : copy.signIn),
    h("p",{},challenge ? copy.otpHelp(challenge.masked) : computer ? copy.warning : copy.signInHelp),
    fields, error, h("div",{class:"submit-row"},cancel,submit));
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (busy) return;
    busy = true;
    if (!challenge && !computer) email = user.value.trim();
    const value = secret.value;
    secret.value = "";
    error.hidden = true;
    for (const input of form.elements) input.disabled = true;
    form.setAttribute("aria-busy","true");
    submit.textContent = copy.loading;
    try {
      if (challenge) await account.verify(value);
      else if (computer) await account.unlink(computer.id,value);
      else await account.login(email,value);
      if (!form.isConnected) return;
      if (!account.pending && account.session?.user) channel?.postMessage("account");
      if (computer && account.pending) {
        modal.replaceChildren(credentials(computer));
        modal.querySelector("input").focus();
      } else {
        if (computer) modal.close();
        render(computer ? copy.disconnected : "");
        if (account.pending) main.querySelector("input")?.focus();
      }
    } catch (reason) {
      if (!form.isConnected) return;
      if (!account.session || [403,404,409,410].includes(reason.status)) {
        if (modal.open) modal.close();
        render(errorText(reason),true);
      } else {
        error.textContent = errorText(reason);
        error.hidden = false;
      }
    } finally {
      busy = false;
      form.setAttribute("aria-busy","false");
      for (const input of form.elements) input.disabled = false;
      submit.textContent = label;
      if (form.isConnected) secret.focus();
    }
  });
  return form;
}

function confirmBrowser(device) {
  if (busy || modal.open || device.current) return;
  modal.setAttribute("aria-labelledby","confirm-title");
  modal.setAttribute("aria-describedby","confirm-detail");
  modal.replaceChildren(logoutConfirmation(device, () => modal.close(), () => endBrowser(device)));
  modal.showModal();
  modal.querySelector("button").focus();
}

async function endBrowser(device) {
  if (busy || !modal.open) return;
  busy = true;
  requestVersion++;
  modal.setAttribute("aria-busy","true");
  const owner = account.session;
  let message = copy.ended, error = false;
  try {
    if (!await account.logoutDevice(device.id)) return;
    channel?.postMessage("devices");
  } catch (reason) {
    error = true;
    message = reason.status === 404 ? copy.browserGone : reason.status === 409 ? copy.browserBusy
      : reason.status === 401 ? copy.expired : errorText(reason);
  } finally {
    modal.setAttribute("aria-busy","false");
    modal.close();
    busy = false;
  }
  if (owner?.csrf_token !== account.session?.csrf_token) {
    render(message,error);
  } else {
    drawDirectory();
    browsers.focus();
    report(message,error);
  }
}

function confirmUnlink(computer) {
  if (busy) return;
  target = computer;
  modal.setAttribute("aria-labelledby","confirm-title");
  modal.replaceChildren(credentials(computer));
  modal.showModal();
  modal.querySelector("input").focus();
}
modal.addEventListener("cancel", event => { if (busy) event.preventDefault(); });
modal.addEventListener("click", event => { if (event.target === modal && !busy) modal.close(); });
modal.addEventListener("close", () => {
  if (target && account.pending?.target === target.id) account.cancel();
  target = null;
  modal.removeAttribute("aria-describedby");
  modal.replaceChildren();
});

// T3 CloudEnvironmentConnectRows keeps the list and its actions mounted across refreshes.
function drawComputers() {
  const computers = environmentRows(account.session.environments,location.origin);
  redraw(rows,JSON.stringify(computers),() => computers.length ? computers.map(computer => {
    const {online,name,href,activity} = computer;
    return h("article",{class:"computer"},
      h("div",{class:"device-icon"},icon("monitor")),
      h("div",{class:"identity"},h("strong",{},name),h("span",{"data-online":String(online)},online ? copy.online : copy.offline),
        activity.length > 0 && h("div",{class:"agent-counts"},activity.map(([phase,count]) =>
          h("small",{"data-phase":phase},copy.activity[phase]," ",String(count))))),
      h("div",{class:"device-actions"},
        button(copy.unlink,() => confirmUnlink(computer),{"data-action":"unlink","aria-label":copy.unlink+" "+name}),
        href ? h("a",{class:"primary",href},copy.open,icon("right")) : null));
  }) : [h("div",{class:"empty-computers"},icon("monitor"),h("strong",{},copy.noMachines),h("p",{},copy.guide))]);
}

let requestVersion = 0;
async function refreshHostRequests() {
  const version = ++requestVersion;
  const session = account.session;
  if (!session?.user || modal.open || document.hidden || !navigator.onLine) return;
  try {
    const pending = await account.hostRequests();
    if (requestVersion !== version || session !== account.session) return;
    requests.hidden = !pending.length;
    // Poll timestamps are deliberately excluded to preserve focus on a decision.
    const signature = pending.map(row => [row.requestId,row.status,row.reported,row.code,row.expiresAt]);
    redraw(requests,JSON.stringify(signature),() => pending.map(row => {
      const {hostName,platform,arch,version} = row.reported;
      const approved = row.status === "approved";
      return h("article",{class:"host-request"},
        h("small",{},copy.requests),
        h("strong",{},icon("monitor"),hostName),
        h("small",{},[platform,arch,version].filter(Boolean).join(" · ")),
        row.code ? h("code",{},row.code) : null,
        h("p",{role:row.code ? "status":"alert"},row.code ? approved ? copy.linking : copy.compare : copy.wrongKey),
        h("div",{class:"submit-row"},
          button(approved ? copy.revoke : copy.reject,()=>decide(row,false),{"data-action":"reject"}),
          row.code && !approved ? button(copy.add,()=>decide(row,true),{"data-action":"approve",class:"primary"}) : null));
    }));
  } catch (error) {
    if (version !== requestVersion || session !== account.session) return;
    requests.hidden = true;
    // A rejected host endpoint must not trigger a session → hosts retry loop.
    if (error.status === 401 || error.status === 403) return load({background:true,hosts:false});
    report(errorText(error),true);
  }
}

async function decide(row,allow) {
  if (busy || !account.session?.user) return;
  busy = true;
  requestVersion++;
  main.setAttribute("aria-busy","true");
  try {
    await account.decide(row,allow);
    await refreshHostRequests();
  } catch (error) {
    requests.hidden = true;
    report(errorText(error),true);
  } finally {
    main.setAttribute("aria-busy","false");
    busy = false;
  }
}

function render(message="",error=false) {
  clearTimeout(expiry);
  main.setAttribute("aria-busy","false");
  report(message,error);
  const session = account.session;
  requestVersion++;
  requests.hidden = true;
  requests.replaceChildren();
  requests.drawn = null;
  if (!session?.user) {
    if (modal.open) modal.close();
    rows.replaceChildren();
    rows.drawn = null;
    browsers.clear();
    main.className = "sign-in";
    main.replaceChildren(brand(),h("section",{class:"auth-card"},
      session ? credentials(null) : button(copy.retry, () => load(),{class:"primary"}),status),
      h("small",{class:"host"},icon("link"),location.host));
    return;
  }
  main.className = "directory";
  main.replaceChildren(
    h("header",{},brand(),button(copy.logout,signOut,{"data-action":"logout"})),
    h("div",{class:"directory-head"},
      h("div",{class:"identity"}, h("h1",{},copy.machines),h("p",{},session.user.email)),
      button(copy.refresh,() => load(),{"data-action":"refresh"})),
    status,requests,rows,browsers.root);
  drawDirectory();
  void refreshHostRequests();
}

function drawDirectory() {
  const session = account.session;
  clearTimeout(expiry);
  drawComputers();
  browsers.draw(session.devices);
  // A disconnected browser must stop offering expired sessions even if polling has stopped.
  const now = Date.now();
  const next = session.devices.reduce((time, device) =>
    device.expires_at_ms > now ? Math.min(device.expires_at_ms, time) : time, session.expires_at_ms);
  expiry = setTimeout(() => {
    if (account.session !== session) return;
    if (Date.now() < session.expires_at_ms) return drawDirectory();
    account.forget();
    render(copy.expired,true);
    if (navigator.onLine) void load({message:copy.expired});
  }, Math.max(0,next - now));
}

async function load({message="",background=false,hosts=true}={}) {
  if (busy || modal.open || account.pending || document.hidden) return;
  const before = account.session;
  busy = true;
  main.setAttribute("aria-busy","true");
  try {
    await account.refresh();
    if (before && before.csrf_token === account.session?.csrf_token) {
      if (account.session.user) {
        drawDirectory();
        if (hosts) void refreshHostRequests();
      }
      if (!background || status.dataset.tone === "error") report("");
    } else {
      if (before?.user && before.user.email !== account.session?.user?.email) browsers.clear();
      render(message || (before?.user && !account.session?.user ? copy.expired : ""));
    }
  } catch (reason) {
    if (account.session && main.contains(status)) report(errorText(reason),true);
    else render(errorText(reason),true);
  } finally {
    busy = false;
    main.setAttribute("aria-busy","false");
  }
}

async function signOut() {
  if (busy) return;
  busy = true;
  try {
    await account.logout();
    channel?.postMessage("account");
    email = "";
    render();
  } catch (reason) { render(errorText(reason),true); }
  finally { busy = false; }
}

function schedule() {
  clearInterval(refresh);
  if (!document.hidden && navigator.onLine) {
    let ticks = 0;
    refresh = setInterval(() => {
      if (!account.session?.user || busy || modal.open) return;
      if (++ticks % 3 === 0) void load({background:true});
      else void refreshHostRequests();
    }, 5000);
  }
}

// A single foreground transition can deliver focus, visibilitychange and pageshow together.
// Other tabs announce only invalidation. The relay cookie remains the authority on identity.
let syncTimer;
let accountChanged = false;
function sync() {
  clearTimeout(syncTimer);
  if (document.hidden || !navigator.onLine) return;
  syncTimer = setTimeout(() => {
    if (busy) {
      if (accountChanged) sync();
      return;
    }
    accountChanged = false;
    void load({background:true});
  },100);
}
channel?.addEventListener("message", event => {
  if (event.data === "account") {
    // A different tab replaced the cookie. Hide the previous account even if we are offline.
    accountChanged = true;
    account.forget();
    email = "";
    render();
    if (navigator.onLine) main.replaceChildren(brand(),h("p",{role:"status"},copy.loading));
  }
  sync();
});
document.addEventListener("visibilitychange", () => { schedule(); sync(); });
window.addEventListener("focus", sync);
window.addEventListener("online", () => { schedule(); sync(); });
window.addEventListener("offline", () => {
  clearTimeout(syncTimer);
  clearInterval(refresh);
  report(copy.errors[0],true);
});
window.addEventListener("pageshow",event => { if (event.persisted) sync(); });
main.replaceChildren(brand(),h("p",{role:"status"},copy.loading));
schedule();
void load();
