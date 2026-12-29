# Submit a plugin

Plugins get into the Marketplace through pull requests. There is nothing to host and nothing to sign: once your pull request is merged, everyone sees your plugin in the Marketplace within a few minutes.

## 1. Add your plugin

Fork this repository and add one folder, `plugins/community/<your-plugin-id>/`, with three files.

`index.ts` is the plugin. Its `id` must be the name of the folder.

```ts
import { definePlugin } from "@sunrise/sdk";

export default definePlugin({
  id: "hello-world",
  name: "HelloWorld",
  version: "1.0.0",
  description: "Adds a button to the chat bar that says hello.",
  permissions: ["UI_SLOTS"],
  start(ctx) {
    const icon = ctx.gui.registerSvgIcon(
      "circle",
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9" /></svg>',
    );
    return ctx.gui.mountChatbarButton({
      id: "hello-world",
      icon,
      tooltip: "Say hello",
      onClick: () => ctx.notices.info("Hello!"),
    });
  },
});
```

`plugin.json` says where it belongs and who made it. The category is `Privacy`, `Utility`, `Chat` or `Appearance`. `discord_server` is an optional `https://discord.gg/` link.

```json
{
  "category": "Utility",
  "authors": [{ "name": "your-name" }],
  "discord_server": null
}
```

`README.md` is what people read in the Marketplace before they install the plugin.

The plugins in [`plugins/builtin`](plugins/builtin) are good examples to start from.

## 2. Try it

You need [Bun](https://bun.sh) 1.3.14.

```powershell
cd plugins
bun install
bun run check
```

This checks and builds your plugin, then starts and stops it once. It cannot find everything, so try the plugin in Discord too.

Plugins do not run in a browser. `window`, `fetch`, `console`, `Intl` and `setTimeout` do not exist. `await` works, but each call into a plugin has to be done after 50 ms, and so does what runs after an `await`. What there is instead is in [`plugins/sdk/host.ts`](plugins/sdk/host.ts). Slash commands from `ctx.commands.register` run when someone sends them in Discord's message box, and Discord lists them with its own and shows fields for their options. With `choices`, an option shows a list to pick from. If Discord has a command with the same name, Discord's runs. `ctx.keybinds.register` runs a function for a keyboard shortcut, before Discord gets the keys. `ctx.chat.moveReply("older")` replies to the newest message, or to the one above the message that is being replied to. `"newer"` moves back down. It works in the open chat wherever the cursor is, and scrolls to the message. `ctx.chat.deleteOnClick("backspace")` deletes messages without asking when the user clicks them with that key held, if the user may delete them. `"delete"` works too. `ctx.timers.every(ms, run)` and `ctx.timers.after(ms, run)` run a function later, and stop with the plugin. `ctx.messages.onSend` can change or stop the user's messages and edits before Discord sends them. `ctx.voice.getVolume` and `setVolume` read and change how loud a person or a stream is for the user, and `ctx.voice.raiseLimit` lets Discord's volume sliders go past 200%. `ctx.account.setShowActivity(on)` turns "Share my activity" on or off. It works once for each click, while the click is handled. `await ctx.rest.send(method, path)` sends requests without the user's login, so it only reaches what everyone can see. `ctx.rest.onRequest` and `onResponse` run for those requests, and for typing signals that a plugin stopped with `ctx.net.setEndpointRule`. Discord's other requests are not shown to plugins.

`ctx.gui.addContextMenuItem` adds an item to Discord's right-click menus. `menus` says to which: `"message"`, `"user"`, `"channel"` and `"guild"`, which is a server.

```ts
ctx.gui.addContextMenuItem({
  id: "copy-id",
  menus: ["user", "guild"],
  label: "Say ID",
  show: ({ userId }) => userId !== ctx.store.currentUserId(),
  onClick: ({ userId, guildId }) => ctx.notices.info(`${userId ?? guildId}`),
});
```

`show` runs each time such a menu opens. It returns whether the item belongs there, or how it looks this time, as `{ label, icon, danger, disabled }`. Both functions get `messageId`, `channelId`, `userId` and `guildId`, and what a menu does not have is `null`. An item is left out of the menu if its `show` fails or takes longer than 50 ms.

`await ctx.fetch(url)` asks another service, for up to 10 seconds. Name each of its servers in `permissions`, for example `"network:api.example.com"`. Sunrise shows these names before it installs the plugin. If a new version adds one, people have to agree again before they get it. Only `https` works, a redirect to another server is not followed, and Discord's own servers and addresses at home are never reached.

To see the plugin in Discord, [build Sunrise](README.md#build) once. Then close Discord and start it with the Marketplace you just built:

```powershell
$env:SUNRISE_MARKETPLACE_DIR = "$PWD\..\marketplace"
..\target\release\sunrise-launcher.exe launch
```

A plugin can also be a `.wasm` file with the interface in [`wit/sunrise-plugin.wit`](wit/sunrise-plugin.wit). The Marketplace does not have those yet, so put it in `%LOCALAPPDATA%\DiscordSunrise\plugins\wasm` and restart Discord. What it is stands in a custom section of the file with the name `sunrise-plugin`, as JSON:

```json
{
  "id": "hello-wasm",
  "name": "HelloWasm",
  "version": "1.0.0",
  "description": "Says hello.",
  "permissions": ["gateway:listen", "network:example.com"],
  "events": ["MESSAGE_CREATE"]
}
```

It can add buttons, menu items and commands right away. If it has `permissions`, Sunrise shows them under **Plugins** and runs none of its code until someone turns it on. If a new version asks for more, it has to be turned on again. `events` names the gateway events it gets, and `*` stands for all. [`wasm-code-highlight`](plugins/wasm-code-highlight/src/lib.rs) shows how to add the section in Rust. The names are in [`permissions.rs`](crates/sunrise-runtime/src/permissions.rs), and `sunrise.log` says if one is wrong.

Install the plugin in the Marketplace. After you change it, run `bun run check` again and restart Discord the same way. The plugin then has an **Update** button.

## 3. Open a pull request

A person reads the code before it is merged. These rules keep that possible:

- Only change files in your plugin's folder.
- No minified code and no npm packages.
- Only ask for the permissions the plugin uses.
- Do not send messages or do anything else on someone's account without them asking for it, and do not collect their data.
- Give each server its exact name. `*`, IP addresses, names in a home network and Discord's servers are not allowed.
- Say in the README what the plugin sends to each server, and why.

Whoever reads the code looks at each server in `permissions`: whether the plugin needs it, whether it belongs to the service that the README names, and whether it gets nothing that the user would not expect, such as messages or IDs of other people.

To update your plugin, raise its `version` and open another pull request. People who have the plugin then get an **Update** button in the Marketplace.

## Make a theme

A theme is one `.css` file. Put it into the themes folder, which **Open Themes Folder** opens under **Themes** on Sunrise's page in Discord's settings, and turn it on there. Every time you save the file, Discord shows the new look, and the page lists the lines that do nothing.

```css
/**
 * @name Forest
 * @description Dark green
 */
@font-face {
  font-family: "My Font";
  src: url("fonts/my-font.woff2");
}

:root {
  --background-primary: #101a14;
  --text-link: #7ee0a0;
  --font-primary: "My Font", "Segoe UI";
}

#dm-shop-row {
  display: none;
}

#user-panels {
  border-radius: 0;
}
```

- Colors have the names that Discord, Vencord and BetterDiscord use. Colors you leave out follow the ones you set. `.theme-dark` and `.theme-light` can have their own.
- `--font-primary` is the font of the interface, `--font-code` that of code and `--font-headline` that of big titles. A font has to be on the PC or next to the theme. Sunrise downloads nothing for a theme.
- **GPUI Element Picker** in the settings of Sunrise copies the name of a part of Discord. A theme can hide it with `display: none` and change its size, spacing, background, border, corners and opacity. Only single names work, without `:hover`, classes or names inside each other.

## Report a plugin

Choose **Report Plugin** in the plugin's menu in the Marketplace, or [open an issue](https://github.com/Tensor-M/DiscordSunrise/issues/new?template=plugin-report.yml).
