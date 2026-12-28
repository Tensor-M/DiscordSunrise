import {
  ui,
  type ButtonProps,
  type CheckboxProps,
  type CommandInvocation,
  type CommandOption,
  type CommandOptionType,
  type CommandResult,
  type IntrinsicSize,
  type MarkdownProps,
  type NoticeLevel,
  type OpenModalOptions,
  type ProgressProps,
  type RadioProps,
  type ScrollPolicy,
  type SelectProps,
  type SliderProps,
  type SlotId,
  type Snowflake,
  type SpinnerProps,
  type StyleLayer,
  type SwitchProps,
  type TabsProps,
  type TextInputProps,
  type VNode,
  type VNodeChild,
} from "@sunrise/sdk";
import { getCompatClient } from "./client.ts";

export type PreSendListener = (
  channelId: Snowflake,
  message: { content: string; [key: string]: any },
) => void | { cancel?: boolean };

export type PreEditListener = (
  channelId: Snowflake,
  messageId: Snowflake,
  message: { content: string; [key: string]: any },
) => void | { cancel?: boolean };

export interface RegisteredRenderEntry<T> {
  id: string;
  render: T;
  targetId?: Snowflake;
  intrinsicSize?: IntrinsicSize;
  scrollPolicy?: ScrollPolicy;
}

const preSendListeners: PreSendListener[] = [];
const preEditListeners: PreEditListener[] = [];

function slotRegistry(slotId: SlotId) {
  const entries = new Map<string, RegisteredRenderEntry<any>>();
  return {
    add(
      id: string,
      render: (props: any) => VNode | null,
      opts?: { targetId?: Snowflake; intrinsicSize?: IntrinsicSize; scrollPolicy?: ScrollPolicy },
    ) {
      entries.set(id, { id, render, ...opts });
      if (opts?.targetId !== undefined) {
        const node = render({ id, targetId: opts.targetId });
        getCompatClient().slots.mount(slotId, opts.targetId, node, {
          intrinsicSize: opts.intrinsicSize,
          scrollPolicy: opts.scrollPolicy,
        });
      }
      return () => {
        entries.delete(id);
        getCompatClient().slots.unmount(slotId, opts?.targetId);
      };
    },
    remove(id: string) {
      const prev = entries.get(id);
      entries.delete(id);
      getCompatClient().slots.unmount(slotId, prev?.targetId);
    },
    list() {
      return Array.from(entries.values());
    },
    renderAll(targetId: Snowflake, props: Record<string, any> = {}) {
      const results: VNode[] = [];
      let client: ReturnType<typeof getCompatClient> | null = null;
      for (const entry of entries.values()) {
        const node = entry.render({ ...props, targetId });
        if (node) {
          results.push(node);
          client ??= getCompatClient();
          client.slots.mount(slotId, targetId, node, {
            intrinsicSize: entry.intrinsicSize,
            scrollPolicy: entry.scrollPolicy,
          });
        }
      }
      return results;
    },
  };
}

export const MessageEvents = {
  addPreSendListener(listener: PreSendListener) {
    preSendListeners.push(listener);
    return () => MessageEvents.removePreSendListener(listener);
  },
  removePreSendListener(listener: PreSendListener) {
    const idx = preSendListeners.indexOf(listener);
    if (idx >= 0) preSendListeners.splice(idx, 1);
  },
  addPreEditListener(listener: PreEditListener) {
    preEditListeners.push(listener);
    return () => MessageEvents.removePreEditListener(listener);
  },
  removePreEditListener(listener: PreEditListener) {
    const idx = preEditListeners.indexOf(listener);
    if (idx >= 0) preEditListeners.splice(idx, 1);
  },
  runPreSend(channelId: Snowflake, message: { content: string; [key: string]: any }): boolean {
    for (const listener of preSendListeners) {
      const res = listener(channelId, message);
      if (res?.cancel) return false;
    }
    return true;
  },
  runPreEdit(channelId: Snowflake, messageId: Snowflake, message: { content: string; [key: string]: any }): boolean {
    for (const listener of preEditListeners) {
      const res = listener(channelId, messageId, message);
      if (res?.cancel) return false;
    }
    return true;
  },
};

export const Gui = {
  prepend: (selector: string, tree: VNode, ruleId?: string) => getCompatClient().gui.prepend(selector, tree, ruleId),
  append: (selector: string, tree: VNode, ruleId?: string) => getCompatClient().gui.append(selector, tree, ruleId),
  replaceChildren: (selector: string, tree: VNode, ruleId?: string) =>
    getCompatClient().gui.replaceChildren(selector, tree, ruleId),
  removeChildren: (selector: string, ruleId?: string) => getCompatClient().gui.removeChildren(selector, ruleId),
  hide: (selector: string, ruleId?: string) => getCompatClient().gui.hide(selector, ruleId),
  removeRule: (ruleId: string) => getCompatClient().gui.removeRule(ruleId),
  registerSvgAsset: (assetPath: string, svgSource: string) =>
    getCompatClient().gui.registerSvgAsset(assetPath, svgSource),
  addChatbarButton: (opts: {
    id: string;
    tooltip: string;
    iconId?: number;
    activeIconId?: number | null;
    svgAssetPath?: string | null;
    active?: boolean;
    onClick?: () => void;
  }) => getCompatClient().gui.addChatbarButton(opts),
  addContextMenuItem: (opts: { id: string; label: string; danger?: boolean; onClick?: () => void }) =>
    getCompatClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts: { id: string; title: string; description?: string; tree: VNode | null }) =>
    getCompatClient().gui.registerSettingsSection(opts),
  openModal: (opts: OpenModalOptions) => getCompatClient().gui.openModal(opts),
  closeModal: (modalId?: string) => getCompatClient().gui.closeModal(modalId),
};

export function openModal(opts: OpenModalOptions): () => void {
  return getCompatClient().gui.openModal(opts);
}

export function closeModal(modalId?: string): void {
  getCompatClient().gui.closeModal(modalId);
}

export function closeAllModals(): void {
  getCompatClient().gui.closeModal();
}

export const Forms = {
  FormTitle: (title: string) => ui.text(title, { style: { fontSize: 16, fontWeight: 700 } }),
  FormText: (text: string) => ui.text(text, { style: { fontSize: 13 } }),
  FormSection: (props: { title?: string; subtitle?: string }, ...children: VNodeChild[]) =>
    ui.card(props, ...children),
  FormDivider: () => ui.divider(),
  FormSwitch: (props: SwitchProps) => ui.switch(props),
  FormCheckbox: (props: CheckboxProps) => ui.checkbox(props),
  FormRadio: (props: RadioProps) => ui.radio(props),
  FormSelect: (props: SelectProps) => ui.select(props),
  FormSlider: (props: SliderProps) => ui.slider(props),
  FormButton: (props: ButtonProps) => ui.button(props),
  FormTextInput: (props: TextInputProps) => ui.textInput(props),
  FormTabs: (props: TabsProps) => ui.tabs(props),
  FormProgress: (props: ProgressProps | number) => ui.progress(props),
  FormSpinner: (props?: SpinnerProps | number) => ui.spinner(props),
  FormMarkdown: (content: string, props?: MarkdownProps) => ui.markdown(content, props),
};

export const MessageDecorations = slotRegistry("message.time");
export const MessageAccessories = slotRegistry("message.accessory");
export const MessagePopover = slotRegistry("message.popover");
export const ChatButtons = slotRegistry("chatbar.button");
export const HeaderBar = slotRegistry("headerbar.action");
export const MemberListDecorators = slotRegistry("member_list.decorator");
export const ChannelListDecorators = slotRegistry("channel_list.decorator");
export const UserArea = {
  panels: slotRegistry("user_area.panel"),
  buttons: slotRegistry("user_area.button"),
};
export const ServerList = slotRegistry("server_list.item");
export const Badges = slotRegistry("profile.badge");

const contextMenuHandlers = new Map<string, ((children: VNode[], data: any) => VNode[] | void)[]>();

export const ContextMenu = {
  addContextMenuPatch(navId: string, patch: (children: VNode[], data: any) => VNode[] | void) {
    const list = contextMenuHandlers.get(navId) ?? [];
    list.push(patch);
    contextMenuHandlers.set(navId, list);
    return () => ContextMenu.removeContextMenuPatch(navId, patch);
  },
  removeContextMenuPatch(navId: string, patch: (children: VNode[], data: any) => VNode[] | void) {
    const list = contextMenuHandlers.get(navId);
    if (!list) return;
    const idx = list.indexOf(patch);
    if (idx >= 0) list.splice(idx, 1);
  },
  build(navId: string, base: VNode[] = [], data: any = {}): VNode[] {
    const patches = contextMenuHandlers.get(navId) ?? [];
    let current = base.slice();
    for (const patch of patches) {
      const next = patch(current, data);
      if (Array.isArray(next)) current = next;
    }
    return current;
  },
};

export interface VencordCommandChoice {
  name: string;
  label?: string;
  displayName?: string;
  value: string | number;
}

export interface VencordCommandOption {
  name: string;
  description: string;
  type: CommandOptionType | number;
  required?: boolean;
  choices?: VencordCommandChoice[];
}

export interface VencordCommand {
  name: string;
  description: string;
  options?: VencordCommandOption[];
  execute: (
    args: { name: string; value: any }[],
    ctx: { channelId: Snowflake | null; guildId: Snowflake | null; invocation: CommandInvocation },
  ) => CommandResult | string | void;
}

function mapOptionType(type: CommandOptionType | number): CommandOptionType {
  if (typeof type === "string") return type;
  switch (type) {
    case 4:
      return "Integer";
    case 5:
      return "Boolean";
    case 6:
      return "User";
    case 7:
      return "Channel";
    case 8:
      return "Role";
    case 10:
      return "Number";
    default:
      return "String";
  }
}

export const Commands = {
  registerCommand(cmd: VencordCommand, pluginId?: string) {
    const options: CommandOption[] = (cmd.options ?? []).map((opt) => ({
      name: opt.name,
      description: opt.description,
      option_type: mapOptionType(opt.type),
      required: Boolean(opt.required),
      choices: opt.choices?.map((choice) => ({
        name: choice.displayName ?? choice.label ?? choice.name,
        value: choice.value,
      })),
    }));
    return getCompatClient(pluginId).commands.register(
      {
        plugin_id: pluginId,
        name: cmd.name,
        description: cmd.description,
        options,
      },
      (invocation, rawArgs) => {
        const argList = Object.entries(rawArgs).map(([name, value]) => ({ name, value }));
        const out = cmd.execute(argList, {
          channelId: invocation.channel_id !== null ? String(invocation.channel_id) : null,
          guildId: invocation.guild_id !== null ? String(invocation.guild_id) : null,
          invocation,
        });
        if (!out) return { ok: true, reply_text: null, send_content: null };
        if (typeof out === "string") return { ok: true, reply_text: out, send_content: null };
        return out;
      },
    );
  },
  unregisterAll(pluginId?: string) {
    getCompatClient(pluginId).commands.unregisterAll();
  },
};

export const Styles = {
  enableStyle(id: string, css: string, layer: StyleLayer = 1) {
    return getCompatClient().styles.add(id, css, layer);
  },
  disableStyle(id: string) {
    getCompatClient().styles.remove(id);
  },
  toggleStyle(id: string, enabled: boolean) {
    getCompatClient().styles.setEnabled(id, enabled);
  },
};

export const DataStore = {
  async get<T = unknown>(key: string): Promise<T | null> {
    return getCompatClient().storage.get<T>(key);
  },
  async set(key: string, value: unknown, ttlSecs?: number): Promise<void> {
    getCompatClient().storage.set(key, value, ttlSecs);
  },
  async del(key: string): Promise<void> {
    getCompatClient().storage.delete(key);
  },
  async keys(prefix?: string): Promise<string[]> {
    return getCompatClient().storage.listKeys(prefix);
  },
};

export const Notices = {
  showNotice(message: string, level: NoticeLevel = "Info", durationMs = 4000) {
    getCompatClient().notices.show(level, message, durationMs);
  },
  popNotice() {
    return;
  },
};

export const MessageUpdater = {
  updateMessage(channelId: Snowflake, messageId: Snowflake) {
    const client = getCompatClient();
    const msg = client.store.getMessage(messageId);
    if (!msg) return;
    client.gateway.replay("MESSAGE_UPDATE", {
      ...msg,
      id: String(msg.id),
      channel_id: String(channelId),
    });
  },
};
