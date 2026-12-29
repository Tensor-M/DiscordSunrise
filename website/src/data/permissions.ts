const PERMISSION_MEANINGS: Record<string, string> = {
  STORE_READ: "Read the servers, channels, people and messages Discord has loaded",
  GATEWAY_LISTEN: "Notice what happens in Discord, such as new messages",
  GATEWAY_MUTATE: "Change what arrives before Discord shows it",
  GATEWAY_REPLAY: "Show something again, such as a deleted message",
  REST_SEND: "Send requests to Discord, without your login",
  REST_INTERCEPT: "Stop your typing signal, and change what plugins load from Discord",
  UI_SLOTS: "Add buttons and labels to Discord",
  STYLESHEETS: "Add CSS",
  STORAGE_KV: "Save its data on your PC",
  STORAGE_SECRETS: "Save keys for other services, encrypted by Windows",
  COMMANDS: "Add slash commands",
  KEYBINDS: "Add keyboard shortcuts",
  LOCAL_IPC: "Set your activity through Discord on your PC",
  MESSAGE_BOX: "Choose which message you reply to",
  MESSAGE_SEND: "Change or stop your messages before they are sent",
  MEDIA_CONTROL: "See what Spotify plays on your PC and control it",
  ACCOUNT_ACTIONS: "Change your activity sharing and mark messages as read when you click",
  VOICE_VOLUME: "Change how loud people and streams are for you",
  ADD_EXPRESSIONS: "Add an emoji or sticker to one of your servers when you click",
  MESSAGE_DELETE: "Delete messages when you click them",
  EXTERNAL_FETCH: "Contact a server that you enter in its settings",
};

export function permissionMeaning(permission: string): string {
  const [, host] = permission.split("network:");
  return host ? `Contact ${host}` : (PERMISSION_MEANINGS[permission] ?? permission);
}
