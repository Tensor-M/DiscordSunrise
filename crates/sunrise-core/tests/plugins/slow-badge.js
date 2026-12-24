import { definePlugin, expr, snowflakeDeltaMs, ui } from "@sunrise/sdk";

const LIMIT = 2000;
const expand = (text) =>
  text
    .replace(/\{\{ts:unix:(\d+):(\w)\}\}/g, "<t:$1:$2>")
    .split("```")
    .map((part, at) => (at % 2 ? part : part.replaceAll(":shrug:", "¯\\_(ツ)_/¯")))
    .join("```");

export default definePlugin({
  id: "slow-badge",
  name: "SlowBadge",
  version: "1.0.0",
  description: "Draws next to slow messages, and changes what is sent.",
  authors: [],
  permissions: ["GATEWAY_LISTEN", "REST_INTERCEPT", "UI_SLOTS", "COMMANDS"],
  subscribedEvents: ["MESSAGE_CREATE"],
  start(ctx) {
    const offCreate = ctx.gateway.on("MESSAGE_CREATE", ({ id, nonce }) => {
      const delta = nonce ? snowflakeDeltaMs(String(nonce), String(id)) : null;
      if (delta === null) return null;
      ctx.meta.set(String(id), "delta", delta);
      if (delta >= LIMIT) ctx.gui.append(`#message-time-${id}`, ui.badge("slow"), `slow-${id}`);
      return null;
    });
    const offSlot = ctx.slots.mountTemplate("message.time", {
      when: expr.gte(expr.meta("delta"), LIMIT),
      badgeText: expr.formatDecimal(expr.div(expr.meta("delta"), 1000), 1, "s"),
    });
    const offRest = ctx.rest.onRequest((request) => {
      if (request.method.toUpperCase() !== "POST" || !request.path.endsWith("/messages") || !request.body) return null;
      const message = JSON.parse(request.body);
      return { ...request, body: JSON.stringify({ ...message, content: expand(message.content) }) };
    });
    const offCommand = ctx.commands.register(
      {
        name: "timestamp",
        description: "Sends a time.",
        options: [
          { name: "time", description: "Like unix:1700000000", option_type: "String", required: true },
          { name: "format", description: "Like R", option_type: "String", required: true },
        ],
      },
      (_invocation, { time, format }) => ({
        ok: true,
        reply_text: null,
        send_content: `<t:${String(time).replace("unix:", "")}:${format}>`,
      }),
    );
    return () => {
      offCreate();
      offSlot();
      offRest();
      offCommand();
    };
  },
});
