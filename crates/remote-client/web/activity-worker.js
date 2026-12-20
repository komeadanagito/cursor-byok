//! Delivers local alerts for one machine and routes taps back to their original browser tab.
const local = (client) => client?.type === "window" &&
  new URL(client.url).pathname === new URL(self.registration.scope).pathname;

// Serialize a late notification with a concurrent disconnect. This worker never handles fetch.
let draining = Promise.resolve();
self.addEventListener("message", (event) => {
  const { source, data } = event;
  if (!local(source)) return;
  draining = draining.then(async () => {
    const client = source.id;
    if (data?.type === "clear") {
      const visible = await self.registration.getNotifications();
      for (const item of visible) if (item.data?.client === client) item.close();
    } else if (data?.type === "show" && source.visibilityState === "hidden") {
      await self.registration.showNotification("QueryOne Agent", {
        body: data.body, icon: "icon-256.png", data: { client, token: data.token },
      });
    } else source.postMessage({ type: "close", token: data?.token });
  }).catch(() => source.postMessage({ type: "error", token: data?.token }));
  event.waitUntil(draining);
});

function route(event, open) {
  const { client, token } = event.notification.data;
  event.waitUntil(self.clients.get(client).then(async (target) => {
    if (!local(target)) return;
    target.postMessage({ type: open ? "open" : "close", token });
    if (open) await target.focus();
  }));
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  route(event, true);
});
self.addEventListener("notificationclose", (event) => route(event, false));
