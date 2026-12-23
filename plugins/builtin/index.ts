import type { SunrisePlugin } from "@sunrise/sdk";
import silentTyping from "./silent-typing.ts";
import clearUrls from "./clear-urls.ts";
import noTrack from "./no-track.ts";
import messageLogger from "./message-logger.ts";
import translate from "./translate.ts";
import viewRaw from "./view-raw.ts";
import relationshipNotifier from "./relationship-notifier.ts";
import memberCount from "./member-count.ts";
import callTimer from "./call-timer.ts";
import permissionsViewer from "./permissions-viewer.ts";
import serverInfo from "./server-info.ts";
import roleColorEverywhere from "./role-color-everywhere.ts";
import platformIndicators from "./platform-indicators.ts";
import typingIndicator from "./typing-indicator.ts";
import messageLatency from "./message-latency.ts";
import pronounDb from "./pronoun-db.ts";
import readAllNotifications from "./read-all-notifications.ts";
import spotifyControls from "./spotify-controls.ts";
import quickCss from "./quick-css.ts";
import quickReply from "./quick-reply.ts";
import gameActivity from "./game-activity.ts";
import sendTimestamps from "./send-timestamps.ts";
import textReplace from "./text-replace.ts";
import customRpc from "./custom-rpc.ts";
import volumeBooster from "./volume-booster.ts";

export const builtinPlugins: SunrisePlugin<any>[] = [
  silentTyping,
  clearUrls,
  noTrack,
  messageLogger,
  translate,
  viewRaw,
  relationshipNotifier,
  memberCount,
  callTimer,
  permissionsViewer,
  serverInfo,
  roleColorEverywhere,
  platformIndicators,
  typingIndicator,
  messageLatency,
  pronounDb,
  readAllNotifications,
  spotifyControls,
  quickCss,
  quickReply,
  gameActivity,
  sendTimestamps,
  textReplace,
  customRpc,
  volumeBooster,
];

export {
  silentTyping,
  clearUrls,
  noTrack,
  messageLogger,
  translate,
  viewRaw,
  relationshipNotifier,
  memberCount,
  callTimer,
  permissionsViewer,
  serverInfo,
  roleColorEverywhere,
  platformIndicators,
  typingIndicator,
  messageLatency,
  pronounDb,
  readAllNotifications,
  spotifyControls,
  quickCss,
  quickReply,
  gameActivity,
  sendTimestamps,
  textReplace,
  customRpc,
  volumeBooster,
};
