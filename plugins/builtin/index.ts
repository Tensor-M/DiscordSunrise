import type { SunrisePlugin } from "@sunrise/sdk";
import silentTyping from "./silent-typing.ts";
import noTrack from "./no-track.ts";
import messageLogger from "./message-logger.ts";
import translate from "./translate.ts";
import callTimer from "./call-timer.ts";
import platformIndicators from "./platform-indicators.ts";
import readAllNotifications from "./read-all-notifications.ts";
import spotifyControls from "./spotify-controls.ts";
import quickDelete from "./quick-delete.ts";
import quickReply from "./quick-reply.ts";
import gameActivity from "./game-activity.ts";
import volumeBooster from "./volume-booster.ts";
import emojiCloner from "./emoji-cloner.ts";

export const builtinPlugins: SunrisePlugin<any>[] = [
  silentTyping,
  noTrack,
  messageLogger,
  translate,
  callTimer,
  platformIndicators,
  readAllNotifications,
  spotifyControls,
  quickDelete,
  quickReply,
  gameActivity,
  volumeBooster,
  emojiCloner,
];

export {
  silentTyping,
  noTrack,
  messageLogger,
  translate,
  callTimer,
  platformIndicators,
  readAllNotifications,
  spotifyControls,
  quickDelete,
  quickReply,
  gameActivity,
  volumeBooster,
  emojiCloner,
};
