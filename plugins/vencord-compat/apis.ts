import {
  createSunriseClient,
  hasRawHost,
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

interface PreSendEntry {
  listener: PreSendListener;
}

interface PreEditEntry {
  listener: PreEditListener;
}

const preSendListeners: PreSendEntry[] = [];
const preEditListeners: PreEditEntry[] = [];
const slotResetters: (() => void)[] = [];

function slotRegistry(slotId: SlotId) {
  const entries = new Map<string, RegisteredRenderEntry<any>>();
  slotResetters.push(() => entries.clear());

  function removeEntry(id: string, expected?: RegisteredRenderEntry<any>) {
    const prev = entries.get(id);
    if (!prev) return;
    if (expected && prev !== expected) return;
    entries.delete(id);
    if (prev.targetId !== undefined && hasRawHost()) {
      createSunriseClient().slots.unmount(slotId, prev.targetId);
    }
  }

  return {
    add(
      id: string,
      render: (props: any) => VNode | null,
      opts?: { targetId?: Snowflake; intrinsicSize?: IntrinsicSize; scrollPolicy?: ScrollPolicy },
    ) {
      const entry: RegisteredRenderEntry<any> = { id, render, ...opts };
      entries.set(id, entry);
      if (opts?.targetId !== undefined && hasRawHost()) {
        const node = render({ id, targetId: opts.targetId });
        createSunriseClient().slots.mount(slotId, opts.targetId, node, {
          intrinsicSize: opts.intrinsicSize,
          scrollPolicy: opts.scrollPolicy,
        });
      }
      let disposed = false;
      return () => {
        if (disposed) return;
        disposed = true;
        removeEntry(id, entry);
      };
    },
    remove(id: string) {
      removeEntry(id);
    },
    list() {
      return Array.from(entries.values());
    },
    renderAll(targetId: Snowflake, props: Record<string, any> = {}) {
      const results: VNode[] = [];
      for (const entry of Array.from(entries.values())) {
        let node: VNode | null;
        try {
          node = entry.render({ ...props, targetId });
        } catch {
          continue;
        }
        if (node) {
          results.push(node);
          if (hasRawHost()) {
            createSunriseClient().slots.mount(slotId, targetId, node, {
              intrinsicSize: entry.intrinsicSize,
              scrollPolicy: entry.scrollPolicy,
            });
          }
        }
      }
      return results;
    },
  };
}

export const MessageEvents = {
  addPreSendListener(listener: PreSendListener) {
    const entry: PreSendEntry = { listener };
    preSendListeners.push(entry);
    let disposed = false;
    return () => {
      if (disposed) return;
      disposed = true;
      const idx = preSendListeners.indexOf(entry);
      if (idx >= 0) preSendListeners.splice(idx, 1);
    };
  },
  removePreSendListener(listener: PreSendListener) {
    const idx = preSendListeners.findIndex((entry) => entry.listener === listener);
    if (idx >= 0) preSendListeners.splice(idx, 1);
  },
  addPreEditListener(listener: PreEditListener) {
    const entry: PreEditEntry = { listener };
    preEditListeners.push(entry);
    let disposed = false;
    return () => {
      if (disposed) return;
      disposed = true;
      const idx = preEditListeners.indexOf(entry);
      if (idx >= 0) preEditListeners.splice(idx, 1);
    };
  },
  removePreEditListener(listener: PreEditListener) {
    const idx = preEditListeners.findIndex((entry) => entry.listener === listener);
    if (idx >= 0) preEditListeners.splice(idx, 1);
  },
  runPreSend(channelId: Snowflake, message: { content: string; [key: string]: any }): boolean {
    for (const entry of preSendListeners.slice()) {
      try {
        const res = entry.listener(channelId, message);
        if (res?.cancel) return false;
      } catch {
        // Isolate throwing listener so remaining listeners still run.
      }
    }
    return true;
  },
  runPreEdit(channelId: Snowflake, messageId: Snowflake, message: { content: string; [key: string]: any }): boolean {
    for (const entry of preEditListeners.slice()) {
      try {
        const res = entry.listener(channelId, messageId, message);
        if (res?.cancel) return false;
      } catch {
        // Isolate throwing listener so remaining listeners still run.
      }
    }
    return true;
  },
};

export const Gui = {
  prepend: (selector: string, tree: VNode, ruleId?: string) => createSunriseClient().gui.prepend(selector, tree, ruleId),
  append: (selector: string, tree: VNode, ruleId?: string) => createSunriseClient().gui.append(selector, tree, ruleId),
  replaceChildren: (selector: string, tree: VNode, ruleId?: string) =>
    createSunriseClient().gui.replaceChildren(selector, tree, ruleId),
  removeChildren: (selector: string, ruleId?: string) => createSunriseClient().gui.removeChildren(selector, ruleId),
  hide: (selector: string, ruleId?: string) => createSunriseClient().gui.hide(selector, ruleId),
  removeRule: (ruleId: string) => createSunriseClient().gui.removeRule(ruleId),
  registerSvgAsset: (assetPath: string, svgSource: string) =>
    createSunriseClient().gui.registerSvgAsset(assetPath, svgSource),
  addChatbarButton: (opts: {
    id: string;
    tooltip: string;
    iconId?: number;
    activeIconId?: number | null;
    svgAssetPath?: string | null;
    active?: boolean;
    onClick?: () => void;
  }) => createSunriseClient().gui.addChatbarButton(opts),
  addContextMenuItem: (opts: { id: string; label: string; danger?: boolean; onClick?: () => void }) =>
    createSunriseClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts: { id: string; title: string; description?: string; tree: VNode | null }) =>
    createSunriseClient().gui.registerSettingsSection(opts),
  openModal: (opts: OpenModalOptions) => createSunriseClient().gui.openModal(opts),
  closeModal: (modalId?: string) => createSunriseClient().gui.closeModal(modalId),
};

export function openModal(opts: OpenModalOptions): () => void {
  return createSunriseClient().gui.openModal(opts);
}

export function closeModal(modalId?: string): void {
  createSunriseClient().gui.closeModal(modalId);
}

export function closeAllModals(): void {
  createSunriseClient().gui.closeModal();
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

type ContextMenuPatch = (children: VNode[], data: any) => VNode[] | void;

interface ContextMenuPatchEntry {
  patch: ContextMenuPatch;
}

const contextMenuHandlers = new Map<string, ContextMenuPatchEntry[]>();

export const ContextMenu = {
  addContextMenuPatch(navId: string, patch: ContextMenuPatch) {
    const list = contextMenuHandlers.get(navId) ?? [];
    const entry: ContextMenuPatchEntry = { patch };
    list.push(entry);
    contextMenuHandlers.set(navId, list);
    let disposed = false;
    return () => {
      if (disposed) return;
      disposed = true;
      const current = contextMenuHandlers.get(navId);
      if (!current) return;
      const idx = current.indexOf(entry);
      if (idx >= 0) current.splice(idx, 1);
      if (current.length === 0) contextMenuHandlers.delete(navId);
    };
  },
  removeContextMenuPatch(navId: string, patch: ContextMenuPatch) {
    const list = contextMenuHandlers.get(navId);
    if (!list) return;
    const idx = list.findIndex((entry) => entry.patch === patch);
    if (idx >= 0) list.splice(idx, 1);
    if (list.length === 0) contextMenuHandlers.delete(navId);
  },
  listNavIds(): string[] {
    return Array.from(contextMenuHandlers.keys());
  },
  build(navId: string, base: VNode[] = [], data: any = {}): VNode[] {
    const patches = contextMenuHandlers.get(navId)?.slice() ?? [];
    let current = base.slice();
    for (const entry of patches) {
      try {
        const next = entry.patch(current, data);
        if (Array.isArray(next)) current = next;
      } catch {
        // Isolate throwing patch so remaining patches still run.
      }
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

interface TrackedCommand {
  pluginId?: string;
  def: {
    plugin_id?: string;
    name: string;
    description: string;
    options: CommandOption[];
  };
  handler: (invocation: CommandInvocation, rawArgs: Record<string, any>) => CommandResult;
}

const registeredCommands = new Map<string, TrackedCommand>();

function registerTrackedCommand(entry: TrackedCommand): void {
  if (!hasRawHost()) return;
  createSunriseClient(entry.pluginId).commands.register(entry.def, entry.handler);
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
    const entry: TrackedCommand = {
      pluginId,
      def: {
        plugin_id: pluginId,
        name: cmd.name,
        description: cmd.description,
        options,
      },
      handler: (invocation, rawArgs) => {
        const argList = Object.entries(rawArgs).map(([name, value]) => ({ name, value }));
        const out = cmd.execute(argList, {
          channelId: invocation.channel_id != null ? String(invocation.channel_id) : null,
          guildId: invocation.guild_id != null ? String(invocation.guild_id) : null,
          invocation,
        });
        if (!out) return { ok: true, reply_text: null, send_content: null };
        if (typeof out === "string") return { ok: true, reply_text: out, send_content: null };
        return out;
      },
    };
    registerTrackedCommand(entry);
    registeredCommands.set(cmd.name, entry);
    let disposed = false;
    return () => {
      if (disposed) return;
      disposed = true;
      if (registeredCommands.get(cmd.name) !== entry) return;
      registeredCommands.delete(cmd.name);
      if (!hasRawHost()) return;
      createSunriseClient(pluginId).commands.unregisterAll();
      for (const other of registeredCommands.values()) {
        registerTrackedCommand(other);
      }
    };
  },
  unregisterAll(pluginId?: string) {
    registeredCommands.clear();
    if (hasRawHost()) {
      createSunriseClient(pluginId).commands.unregisterAll();
    }
  },
};

export function resetCompatApiState(): void {
  preSendListeners.length = 0;
  preEditListeners.length = 0;
  contextMenuHandlers.clear();
  registeredCommands.clear();
  for (const clearSlot of slotResetters) {
    clearSlot();
  }
}

export const Styles = {
  enableStyle(id: string, css: string, layer: StyleLayer = 1) {
    return createSunriseClient().styles.add(id, css, layer);
  },
  disableStyle(id: string) {
    createSunriseClient().styles.remove(id);
  },
  toggleStyle(id: string, enabled: boolean) {
    createSunriseClient().styles.setEnabled(id, enabled);
  },
};

export const DataStore = {
  async get<T = unknown>(key: string): Promise<T | null> {
    return createSunriseClient().storage.get<T>(key);
  },
  async set(key: string, value: unknown, ttlSecs?: number): Promise<void> {
    createSunriseClient().storage.set(key, value, ttlSecs);
  },
  async del(key: string): Promise<void> {
    createSunriseClient().storage.delete(key);
  },
  async keys(prefix?: string): Promise<string[]> {
    return createSunriseClient().storage.listKeys(prefix);
  },
};

export const Notices = {
  showNotice(message: string, level: NoticeLevel = "Info", durationMs = 4000) {
    createSunriseClient().notices.show(level, message, durationMs);
  },
  popNotice() {
    return;
  },
};

export const MessageUpdater = {
  updateMessage(channelId: Snowflake, messageId: Snowflake) {
    const msg = createSunriseClient().store.getMessage(messageId);
    if (!msg) return;
    createSunriseClient().gateway.replay("MESSAGE_UPDATE", {
      ...msg,
      id: String(msg.id),
      channel_id: String(channelId),
    });
  },
};
