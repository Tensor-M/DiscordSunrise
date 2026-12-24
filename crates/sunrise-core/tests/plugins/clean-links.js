import { definePlugin } from "@sunrise/sdk";

const clean = (text) => text.replace(/(utm_[a-z]+|fbclid)=[^&\s]*&?/g, "");

export default definePlugin({
  id: "clean-links",
  name: "CleanLinks",
  version: "1.0.0",
  description: "Changes messages in both directions.",
  authors: [],
  permissions: ["GATEWAY_LISTEN", "GATEWAY_MUTATE", "REST_INTERCEPT"],
  subscribedEvents: ["MESSAGE_CREATE"],
  start(ctx) {
    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (message) => {
      const content = clean(message.content ?? "");
      if (content === (message.content ?? "")) return null;
      return { MutateJson: JSON.stringify({ ...message, content }) };
    });
    const offRest = ctx.rest.onRequest((request) => {
      if (request.method.toUpperCase() !== "POST" || !request.path.endsWith("/messages") || !request.body) return null;
      const message = JSON.parse(request.body);
      return { ...request, body: JSON.stringify({ ...message, content: clean(message.content) }) };
    });
    return () => {
      offCreate();
      offRest();
    };
  },
});
