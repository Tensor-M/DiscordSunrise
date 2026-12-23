import type {
  BindTarget,
  ClockSpec,
  ColorToken,
  ColorValue,
  Edges,
  FlexDir,
  HandlerId,
  HoverMotion,
  MotionPreset,
  NodeId,
  StyleProps,
  TabItemSpec,
  UiEvent,
  UiNode,
  UiOp,
  WidgetType,
} from "./types.ts";

export interface VNodeStyle {
  direction?: FlexDir;
  gap?: number;
  padding?: Edges | number | [number, number];
  margin?: Edges | number | [number, number];
  width?: number;
  height?: number;
  radius?: number;
  bg?: ColorValue | ColorToken | string;
  fg?: ColorValue | ColorToken | string;
  border_width?: number;
  borderWidth?: number;
  border_color?: ColorValue | ColorToken | string;
  borderColor?: ColorValue | ColorToken | string;
  opacity?: number;
  font_size?: number;
  fontSize?: number;
  font_weight?: number;
  fontWeight?: number;
  monospace?: boolean;
  flex_grow?: number;
  flexGrow?: number;
  flex_shrink?: number;
  flexShrink?: number;
  flex_wrap?: boolean;
  flexWrap?: boolean;
  align_items?: string;
  alignItems?: string;
  justify_content?: string;
  justifyContent?: string;
  min_width?: number;
  minWidth?: number;
  min_height?: number;
  minHeight?: number;
  max_width?: number;
  maxWidth?: number;
  max_height?: number;
  maxHeight?: number;
  /** "ellipsis" keeps a text on one line and cuts it where the room ends. */
  overflow?: string;
  cursor?: string;
  /**
   * Only there while the pointer is over the closest element around it that has a `hover` style.
   * With `false` it is only there while the pointer is not.
   */
  showOnHover?: boolean;
  hover?: VNodeStyle;
  focus?: VNodeStyle;
  motion?: MotionPreset;
  /**
   * For the outermost element of `gui.append` and `gui.prepend`: it is hidden while the element it
   * is added to is narrower than this. The selector has to name one element, without `*`.
   */
  hideBelow?: number;
  /** For `ui.icon`: how it moves once when the pointer gets on the button around it. */
  hoverMotion?: HoverMotion;
}

export interface VNodeProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  className?: string;
  class?: string;
  classes?: string[];
  style?: VNodeStyle;
  onClick?: HandlerId | ((event: UiEvent) => void);
  onChange?: HandlerId | ((event: UiEvent) => void);
  label?: string;
  description?: string;
  title?: string;
  subtitle?: string;
  variant?: string;
  disabled?: boolean;
  value?: string | number | boolean;
  checked?: boolean;
  placeholder?: string;
  password?: boolean;
  selected?: string | boolean;
  options?: [string, string][] | { label: string; value: string }[];
  tabs?: TabItemDef[];
  items?: TabItemSpec[];
  activeId?: string;
  active?: string;
  indeterminate?: boolean;
  collapsible?: boolean;
  open?: boolean;
  size?: number;
  min?: number;
  max?: number;
  step?: number;
  url?: string;
  width?: number;
  height?: number;
  language?: string;
  code?: string;
  markdown?: string;
  text?: string;
  name?: string;
  children?: VNodeChild | VNodeChild[];
}

export interface VNode {
  tag: "fragment" | WidgetType;
  id?: NodeId;
  key?: string | null;
  tooltip?: string | null;
  bind?: BindTarget | null;
  disabled?: boolean;
  style: StyleProps;
  classes: string[];
  onClick: HandlerId | null;
  onChange: HandlerId | null;
  clickCallback?: (event: UiEvent) => void;
  changeCallback?: (event: UiEvent) => void;
  children: VNode[];
}

export type VNodeChild = VNode | string | number | boolean | null | undefined | VNodeChild[];

export interface FlattenedTree {
  root: NodeId | null;
  nodes: UiNode[];
  handlers: Map<HandlerId, (event: UiEvent) => void>;
}

let nextHandlerSeed = 1000;

export function allocateHandlerId(): HandlerId {
  return nextHandlerSeed++;
}

export function resetHandlerIds(seed = 1000): void {
  nextHandlerSeed = seed;
}

export function parseColor(input: ColorValue | string): ColorValue {
  if (typeof input !== "string") return input;
  const s = input.trim();
  if (s.startsWith("#")) {
    const hex = s.slice(1);
    if (hex.length === 3) {
      const r = parseInt(hex[0] + hex[0], 16);
      const g = parseInt(hex[1] + hex[1], 16);
      const b = parseInt(hex[2] + hex[2], 16);
      return { Rgba: [r, g, b, 255] };
    }
    if (hex.length === 6) {
      return {
        Rgba: [
          parseInt(hex.slice(0, 2), 16),
          parseInt(hex.slice(2, 4), 16),
          parseInt(hex.slice(4, 6), 16),
          255,
        ],
      };
    }
    if (hex.length === 8) {
      return {
        Rgba: [
          parseInt(hex.slice(0, 2), 16),
          parseInt(hex.slice(2, 4), 16),
          parseInt(hex.slice(4, 6), 16),
          parseInt(hex.slice(6, 8), 16),
        ],
      };
    }
  }
  const rgbaMatch = s.match(/^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)$/i);
  if (rgbaMatch) {
    const r = Math.max(0, Math.min(255, Math.round(Number(rgbaMatch[1]))));
    const g = Math.max(0, Math.min(255, Math.round(Number(rgbaMatch[2]))));
    const b = Math.max(0, Math.min(255, Math.round(Number(rgbaMatch[3]))));
    const aRaw = rgbaMatch[4] === undefined ? 1 : Number(rgbaMatch[4]);
    const a = aRaw <= 1 ? Math.round(Math.max(0, Math.min(1, aRaw)) * 255) : Math.max(0, Math.min(255, Math.round(aRaw)));
    return { Rgba: [r, g, b, a] };
  }
  return { Token: s };
}

export function normalizeEdges(input: Edges | number | [number, number]): Edges {
  if (typeof input === "number") {
    return { top: input, right: input, bottom: input, left: input };
  }
  if (Array.isArray(input)) {
    return { top: input[0], right: input[1], bottom: input[0], left: input[1] };
  }
  return input;
}

export function normalizeStyle(input?: VNodeStyle): StyleProps {
  if (!input) return {};
  const out: StyleProps = {};
  if (input.direction !== undefined) out.direction = input.direction;
  if (input.gap !== undefined) out.gap = input.gap;
  if (input.padding !== undefined) out.padding = normalizeEdges(input.padding);
  if (input.margin !== undefined) out.margin = normalizeEdges(input.margin);
  if (input.width !== undefined) out.width = input.width;
  if (input.height !== undefined) out.height = input.height;
  if (input.radius !== undefined) out.radius = input.radius;
  if (input.bg !== undefined) out.bg = parseColor(input.bg);
  if (input.fg !== undefined) out.fg = parseColor(input.fg);
  const bw = input.border_width ?? input.borderWidth;
  if (bw !== undefined) out.border_width = bw;
  const bc = input.border_color ?? input.borderColor;
  if (bc !== undefined) out.border_color = parseColor(bc);
  if (input.opacity !== undefined) out.opacity = input.opacity;
  const fs = input.font_size ?? input.fontSize;
  if (fs !== undefined) out.font_size = fs;
  const fw = input.font_weight ?? input.fontWeight;
  if (fw !== undefined) out.font_weight = fw;
  if (input.monospace !== undefined) out.monospace = input.monospace;
  const fg = input.flex_grow ?? input.flexGrow;
  if (fg !== undefined) out.flex_grow = fg;
  const fsh = input.flex_shrink ?? input.flexShrink;
  if (fsh !== undefined) out.flex_shrink = fsh;
  const fwr = input.flex_wrap ?? input.flexWrap;
  if (fwr !== undefined) out.flex_wrap = fwr;
  const ai = input.align_items ?? input.alignItems;
  if (ai !== undefined) out.align_items = ai;
  const jc = input.justify_content ?? input.justifyContent;
  if (jc !== undefined) out.justify_content = jc;
  const mnw = input.min_width ?? input.minWidth;
  if (mnw !== undefined) out.min_width = mnw;
  const mnh = input.min_height ?? input.minHeight;
  if (mnh !== undefined) out.min_height = mnh;
  const mxw = input.max_width ?? input.maxWidth;
  if (mxw !== undefined) out.max_width = mxw;
  const mxh = input.max_height ?? input.maxHeight;
  if (mxh !== undefined) out.max_height = mxh;
  if (input.overflow !== undefined) out.overflow = input.overflow;
  if (input.cursor !== undefined) out.cursor = input.cursor;
  if (input.showOnHover !== undefined) out.show_on_hover = input.showOnHover;
  if (input.hover !== undefined) out.hover = normalizeStyle(input.hover);
  if (input.focus !== undefined) out.focus = normalizeStyle(input.focus);
  if (input.motion !== undefined) out.motion = input.motion;
  if (input.hideBelow !== undefined) out.hide_below = input.hideBelow;
  if (input.hoverMotion !== undefined) out.hover_motion = input.hoverMotion;
  return out;
}

export function bindSetting(pluginId: string, key: string): BindTarget {
  return { Setting: { plugin_id: pluginId, key } };
}

export function bindLocal(surfaceId: string, key: string): BindTarget {
  return { Local: { surface_id: surfaceId, key } };
}

function collectClasses(props?: VNodeProps): string[] {
  if (!props) return [];
  const out: string[] = [];
  if (props.classes) out.push(...props.classes);
  const raw = props.className ?? props.class;
  if (raw) {
    for (const cls of raw.split(/\s+/)) {
      if (cls) out.push(cls);
    }
  }
  return out;
}

function normalizeChildren(input: VNodeChild | VNodeChild[] | undefined): VNode[] {
  if (input === null || input === undefined || typeof input === "boolean") return [];
  if (Array.isArray(input)) {
    const out: VNode[] = [];
    for (const item of input) {
      out.push(...normalizeChildren(item));
    }
    return out;
  }
  if (typeof input === "string" || typeof input === "number") {
    return [makeNode({ Text: String(input) })];
  }
  if (input.tag === "fragment") {
    return input.children;
  }
  return [input];
}

function makeNode(tag: VNode["tag"], props?: VNodeProps, children?: VNodeChild[]): VNode {
  const clickCb = typeof props?.onClick === "function" ? props.onClick : undefined;
  const changeCb = typeof props?.onChange === "function" ? props.onChange : undefined;
  const onClick = typeof props?.onClick === "number" ? props.onClick : clickCb ? allocateHandlerId() : null;
  const onChange = typeof props?.onChange === "number" ? props.onChange : changeCb ? allocateHandlerId() : null;
  const merged = children && children.length > 0 ? children : props?.children;
  return {
    tag,
    id: props?.id,
    key: props?.key ?? null,
    tooltip: props?.tooltip ?? null,
    bind: props?.bind ?? null,
    disabled: Boolean(props?.disabled),
    style: normalizeStyle(props?.style),
    classes: collectClasses(props),
    onClick,
    onChange,
    clickCallback: clickCb,
    changeCallback: changeCb,
    children: normalizeChildren(merged),
  };
}

function normalizeOptions(
  opts: [string, string][] | { label: string; value: string }[] | undefined,
): [string, string][] {
  if (!opts) return [];
  return opts.map((entry) => (Array.isArray(entry) ? entry : [entry.value, entry.label]));
}

function clockSpec(props: ClockProps): ClockSpec {
  const finite = (value: number | null | undefined, fallback: number) =>
    typeof value === "number" && Number.isFinite(value) ? value : fallback;
  return {
    from_ms: finite(props.from, 0),
    to_ms: typeof props.to === "number" && Number.isFinite(props.to) ? props.to : null,
    at_ms: finite(props.at, Date.now()),
    rate: finite(props.rate, 1),
    running: props.running ?? true,
  };
}

export const Fragment = Symbol.for("sunrise.fragment");

function collectText(nodes: VNodeChild[]): string {
  let out = "";
  for (const c of nodes) {
    if (Array.isArray(c)) {
      out += collectText(c);
    } else if (typeof c === "string" || typeof c === "number") {
      out += String(c);
    }
  }
  return out;
}

export function h(
  type: string | typeof Fragment | ((props: VNodeProps) => VNode),
  props: VNodeProps | null,
  ...children: VNodeChild[]
): VNode {
  const p = props ?? {};
  if (typeof type === "function") {
    return type({ ...p, children });
  }
  if (type === Fragment) {
    return makeNode("fragment", p, children);
  }
  const textContent = collectText(children);
  switch (type.toLowerCase()) {
    case "box":
    case "div":
      return makeNode("Box", p, children);
    case "row":
      return makeNode("Row", { ...p, style: { direction: "Row", ...p.style } }, children);
    case "column":
    case "col":
      return makeNode("Column", { ...p, style: { direction: "Column", ...p.style } }, children);
    case "scrollview":
    case "scroll":
      return makeNode("ScrollView", p, children);
    case "spacer":
      return makeNode("Spacer", p);
    case "divider":
    case "hr":
      return makeNode("Divider", p);
    case "text":
    case "span":
    case "p":
      return makeNode({ Text: p.text ?? textContent }, p);
    case "icon":
      return makeNode({ Icon: p.name ?? p.text ?? textContent }, p);
    case "image":
    case "img":
      return makeNode(
        {
          Image: {
            url: p.url ?? "",
            width: p.width ?? null,
            height: p.height ?? null,
          },
        },
        p,
      );
    case "button":
      return makeNode(
        {
          Button: {
            label: p.label ?? textContent,
            variant: p.variant ?? "primary",
            disabled: Boolean(p.disabled),
          },
        },
        p,
      );
    case "toggle":
    case "switch":
      return makeNode({ Toggle: Boolean(p.checked ?? p.value) }, p);
    case "checkbox":
      return makeNode(
        {
          Checkbox: {
            checked: Boolean(p.checked ?? p.value),
            label: p.label ?? (textContent || null),
            disabled: Boolean(p.disabled),
          },
        },
        p,
      );
    case "radio":
      return makeNode(
        {
          Radio: {
            selected: Boolean(p.selected ?? p.checked),
            value: String(p.value ?? p.label ?? textContent ?? ""),
            label: p.label ?? (textContent || null),
            disabled: Boolean(p.disabled),
          },
        },
        p,
      );
    case "progress":
      return makeNode(
        {
          Progress: {
            value: typeof p.value === "number" ? p.value : null,
            indeterminate: Boolean(p.indeterminate),
            label: p.label ?? (textContent || null),
          },
        },
        p,
      );
    case "spinner":
      return makeNode({ Spinner: { size: p.size ?? null } }, p);
    case "tabs": {
      const tabItems: TabItemSpec[] = p.items
        ? p.items
        : (p.tabs ?? []).map((t) => ({
            id: t.id,
            label: t.label,
            badge: t.badge !== undefined ? String(t.badge) : null,
          }));
      return makeNode(
        {
          Tabs: {
            active: p.active ?? p.activeId ?? tabItems[0]?.id ?? "",
            items: tabItems,
          },
        },
        p,
      );
    }
    case "card":
      return makeNode(
        {
          Card: {
            title: p.title ?? null,
            subtitle: p.subtitle ?? null,
            collapsible: Boolean(p.collapsible),
            open: p.open ?? true,
          },
        },
        p,
        children,
      );
    case "markdown":
      return makeNode({ Markdown: p.markdown ?? p.text ?? textContent }, p);
    case "input":
      return makeNode(
        {
          Input: {
            value: String(p.value ?? ""),
            placeholder: p.placeholder ?? "",
            password: Boolean(p.password),
          },
        },
        p,
      );
    case "select":
      return makeNode(
        {
          Select: {
            selected: typeof p.selected === "string" ? p.selected : String(p.value ?? ""),
            options: normalizeOptions(p.options),
          },
        },
        p,
      );
    case "slider":
      return makeNode(
        {
          Slider: {
            value: Number(p.value ?? 0),
            min: p.min ?? 0,
            max: p.max ?? 100,
            step: p.step ?? 1,
          },
        },
        p,
      );
    case "badge":
      return makeNode({ Badge: p.text ?? textContent }, p);
    case "tooltip":
      return makeNode({ Tooltip: p.text ?? textContent }, p, children);
    case "codeblock":
    case "code":
      return makeNode(
        {
          CodeBlock: {
            language: p.language ?? "text",
            code: p.code ?? textContent,
          },
        },
        p,
      );
    default:
      return makeNode("Box", p, children);
  }
}

export interface SelectProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  disabled?: boolean;
  options: [string, string][] | { label: string; value: string }[];
  selected: string;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface SwitchProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  checked: boolean;
  label?: string;
  description?: string;
  disabled?: boolean;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface CheckboxProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  checked: boolean;
  label?: string;
  disabled?: boolean;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface RadioProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  selected: boolean;
  value: string;
  label?: string;
  disabled?: boolean;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface ProgressProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  value?: number | null;
  indeterminate?: boolean;
  label?: string;
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface SpinnerProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  size?: number;
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

/** All times are in milliseconds. */
export interface ClockProps {
  /** What it shows now, or showed at `at`. */
  from: number;
  /** Where it stops. It counts down if this is less than `from`, and has no end without it. */
  to?: number | null;
  /** Whether the time moves. Default: true. */
  running?: boolean;
  /** 2 is twice as fast. */
  rate?: number;
  /** When it showed `from`, as in `Date.now()`. Default: now. */
  at?: number;
  id?: NodeId;
  key?: string;
  tooltip?: string;
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface TimeBarProps extends ClockProps {
  /** The time at which the bar is full. Default: the larger one of `from` and `to`. */
  length?: number;
  /** Lets the user drag the bar. Gets the time where they let go. */
  onSeek?: HandlerId | ((ms: number) => void);
}

export interface MarkdownProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface ButtonProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  label: string;
  variant?: "primary" | "secondary" | "danger" | string;
  icon?: string;
  disabled?: boolean;
  onClick?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface TextInputProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  disabled?: boolean;
  value: string;
  placeholder?: string;
  password?: boolean;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface SliderProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  disabled?: boolean;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange?: HandlerId | ((event: UiEvent) => void);
  /** A `height` below 12 makes it a thin bar. */
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface TabItemDef {
  id: string;
  label: string;
  badge?: string | number;
}

export interface TabsProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  bind?: BindTarget;
  tabs: TabItemDef[];
  activeId: string;
  onChange?: HandlerId | ((tabId: string) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
}

export interface CardProps {
  id?: NodeId;
  key?: string;
  tooltip?: string;
  title?: string;
  subtitle?: string;
  collapsible?: boolean;
  open?: boolean;
  onChange?: HandlerId | ((event: UiEvent) => void);
  style?: VNodeStyle;
  classes?: string[];
  className?: string;
  children?: VNodeChild | VNodeChild[];
}

export const ui = {
  box(props?: VNodeProps, ...children: VNodeChild[]): VNode {
    return makeNode("Box", props, children);
  },
  row(props?: VNodeProps, ...children: VNodeChild[]): VNode {
    return makeNode("Row", { ...props, style: { direction: "Row", ...props?.style } }, children);
  },
  column(props?: VNodeProps, ...children: VNodeChild[]): VNode {
    return makeNode("Column", { ...props, style: { direction: "Column", ...props?.style } }, children);
  },
  scrollView(props?: VNodeProps, ...children: VNodeChild[]): VNode {
    return makeNode("ScrollView", props, children);
  },
  spacer(props?: VNodeProps): VNode {
    return makeNode("Spacer", props);
  },
  divider(props?: VNodeProps): VNode {
    return makeNode("Divider", props);
  },
  text(content: string, props?: VNodeProps): VNode {
    return makeNode({ Text: content }, props);
  },
  icon(name: string, props?: VNodeProps): VNode {
    return makeNode({ Icon: name }, props);
  },
  image(url: string, width?: number, height?: number, props?: VNodeProps): VNode {
    return makeNode({ Image: { url, width: width ?? null, height: height ?? null } }, props);
  },
  button(
    labelOrProps: string | ButtonProps,
    opts?: {
      variant?: string;
      icon?: string;
      disabled?: boolean;
      onClick?: HandlerId | ((event: UiEvent) => void);
      style?: VNodeStyle;
      classes?: string[];
      className?: string;
    },
  ): VNode {
    const props: ButtonProps =
      typeof labelOrProps === "string"
        ? { label: labelOrProps, ...opts }
        : labelOrProps;
    const variant = props.variant ?? "primary";
    const btnNode = makeNode(
      {
        Button: {
          label: props.label,
          variant,
          disabled: Boolean(props.disabled),
        },
      },
      {
        id: props.icon ? undefined : props.id,
        onClick: props.onClick,
        style: props.icon ? undefined : props.style,
        classes: props.icon ? ["sunrise-btn", `sunrise-btn-${variant}`] : props.classes,
        className: props.icon ? undefined : props.className,
      },
    );
    if (!props.icon) return btnNode;
    return makeNode(
      "Row",
      {
        id: props.id,
        classes: ["sunrise-btn-with-icon", `sunrise-btn-${variant}`, ...(props.classes ?? [])],
        className: props.className,
        style: { direction: "Row", gap: 6, ...props.style },
      },
      [makeNode({ Icon: props.icon }), btnNode],
    );
  },
  switch(props: SwitchProps): VNode {
    const toggleStyle: VNodeStyle = { motion: "Switch", ...(props.label || props.description ? {} : props.style) };
    const toggleNode = makeNode(
      { Toggle: Boolean(props.checked) },
      {
        id: props.label || props.description ? undefined : props.id,
        key: props.label || props.description ? undefined : props.key,
        tooltip: props.tooltip,
        bind: props.bind,
        disabled: props.disabled,
        classes: props.label || props.description
          ? props.disabled
            ? ["sunrise-switch", "sunrise-disabled"]
            : ["sunrise-switch"]
          : props.disabled
            ? ["sunrise-switch", "sunrise-disabled", ...(props.classes ?? [])]
            : ["sunrise-switch", ...(props.classes ?? [])],
        className: props.label || props.description ? undefined : props.className,
        style: toggleStyle,
        onChange: props.disabled ? undefined : props.onChange,
      },
    );
    if (!props.label && !props.description) return toggleNode;
    const textChildren: VNodeChild[] = [];
    if (props.label) {
      textChildren.push(makeNode({ Text: props.label }, { classes: ["sunrise-switch-label"] }));
    }
    if (props.description) {
      textChildren.push(makeNode({ Text: props.description }, { classes: ["sunrise-switch-desc"] }));
    }
    return makeNode(
      "Row",
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        classes: ["sunrise-switch-row", ...(props.classes ?? [])],
        className: props.className,
        style: { direction: "Row", gap: 12, ...props.style },
      },
      [
        makeNode("Column", { style: { direction: "Column", gap: 2 } }, textChildren),
        toggleNode,
      ],
    );
  },
  checkbox(props: CheckboxProps): VNode {
    return makeNode(
      {
        Checkbox: {
          checked: Boolean(props.checked),
          label: props.label ?? null,
          disabled: Boolean(props.disabled),
        },
      },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        bind: props.bind,
        disabled: props.disabled,
        onChange: props.disabled ? undefined : props.onChange,
        style: { motion: "Checkbox", ...props.style },
        classes: ["sunrise-checkbox", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  radio(props: RadioProps): VNode {
    return makeNode(
      {
        Radio: {
          selected: Boolean(props.selected),
          value: props.value,
          label: props.label ?? null,
          disabled: Boolean(props.disabled),
        },
      },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        bind: props.bind,
        disabled: props.disabled,
        onChange: props.disabled ? undefined : props.onChange,
        style: { motion: "Radio", ...props.style },
        classes: ["sunrise-radio", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  progress(valueOrProps: number | ProgressProps): VNode {
    const props: ProgressProps =
      typeof valueOrProps === "number" ? { value: valueOrProps } : valueOrProps;
    return makeNode(
      {
        Progress: {
          value: props.value ?? null,
          indeterminate: Boolean(props.indeterminate),
          label: props.label ?? null,
        },
      },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        style: props.style,
        classes: ["sunrise-progress", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  spinner(sizeOrProps?: number | SpinnerProps): VNode {
    const props: SpinnerProps =
      typeof sizeOrProps === "number" ? { size: sizeOrProps } : (sizeOrProps ?? {});
    return makeNode(
      { Spinner: { size: props.size ?? null } },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        style: { motion: "Spinner", ...props.style },
        classes: ["sunrise-spinner", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  /** A time like `3:07` that counts by itself. */
  clock(props: ClockProps): VNode {
    return makeNode(
      { Clock: clockSpec(props) },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        style: props.style,
        classes: ["sunrise-clock", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  /** A bar that fills by itself while the time passes. */
  timeBar(props: TimeBarProps): VNode {
    const clock = clockSpec(props);
    const { onSeek } = props;
    return makeNode(
      { TimeBar: { clock, length_ms: props.length ?? Math.max(clock.from_ms, clock.to_ms ?? 0) } },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        style: props.style,
        onChange:
          typeof onSeek === "function"
            ? (event) => {
                if (typeof event === "object" && "Slider" in event) onSeek(event.Slider);
              }
            : onSeek,
        classes: ["sunrise-time-bar", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  toggle(value: boolean, props?: VNodeProps): VNode {
    return makeNode({ Toggle: value }, props);
  },
  textInput(props: TextInputProps): VNode {
    return makeNode(
      {
        Input: {
          value: props.value,
          placeholder: props.placeholder ?? "",
          password: Boolean(props.password),
        },
      },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        bind: props.bind,
        disabled: props.disabled,
        onChange: props.disabled ? undefined : props.onChange,
        style: props.style,
        classes: ["sunrise-text-input", ...(props.classes ?? [])],
        className: props.className,
      },
    );
  },
  input(
    value: string,
    placeholder = "",
    opts?: { password?: boolean; onChange?: HandlerId | ((event: UiEvent) => void); style?: VNodeStyle; classes?: string[] },
  ): VNode {
    return makeNode(
      { Input: { value, placeholder, password: Boolean(opts?.password) } },
      { onChange: opts?.onChange, style: opts?.style, classes: opts?.classes },
    );
  },
  select(
    selectedOrProps: string | SelectProps,
    options?: [string, string][] | { label: string; value: string }[],
    props?: VNodeProps,
  ): VNode {
    if (typeof selectedOrProps === "object") {
      return makeNode(
        {
          Select: {
            selected: selectedOrProps.selected,
            options: normalizeOptions(selectedOrProps.options),
          },
        },
        {
          id: selectedOrProps.id,
          key: selectedOrProps.key,
          tooltip: selectedOrProps.tooltip,
          bind: selectedOrProps.bind,
          disabled: selectedOrProps.disabled,
          onChange: selectedOrProps.disabled ? undefined : selectedOrProps.onChange,
          style: selectedOrProps.style,
          classes: ["sunrise-select", ...(selectedOrProps.classes ?? [])],
          className: selectedOrProps.className,
        },
      );
    }
    return makeNode({ Select: { selected: selectedOrProps, options: normalizeOptions(options) } }, props);
  },
  slider(
    valueOrProps: number | SliderProps,
    min?: number,
    max?: number,
    step = 1,
    props?: VNodeProps,
  ): VNode {
    if (typeof valueOrProps === "object") {
      return makeNode(
        {
          Slider: {
            value: valueOrProps.value,
            min: valueOrProps.min,
            max: valueOrProps.max,
            step: valueOrProps.step ?? 1,
          },
        },
        {
          id: valueOrProps.id,
          key: valueOrProps.key,
          tooltip: valueOrProps.tooltip,
          bind: valueOrProps.bind,
          disabled: valueOrProps.disabled,
          onChange: valueOrProps.disabled ? undefined : valueOrProps.onChange,
          style: valueOrProps.style,
          classes: ["sunrise-slider", ...(valueOrProps.classes ?? [])],
          className: valueOrProps.className,
        },
      );
    }
    return makeNode({ Slider: { value: valueOrProps, min: min ?? 0, max: max ?? 100, step } }, props);
  },
  tabs(props: TabsProps): VNode {
    const onChange =
      typeof props.onChange === "function"
        ? (ev: UiEvent) => {
            if (typeof ev === "object" && "TabChange" in ev) {
              (props.onChange as (tabId: string) => void)(ev.TabChange);
            } else if (typeof ev === "string" && ev !== "Click" && ev !== "Dismiss") {
              (props.onChange as (tabId: string) => void)(ev);
            }
          }
        : props.onChange;
    return makeNode(
      {
        Tabs: {
          active: props.activeId,
          items: props.tabs.map((tab) => ({
            id: tab.id,
            label: tab.label,
            badge: tab.badge !== undefined ? String(tab.badge) : null,
          })),
        },
      },
      {
        id: props.id,
        key: props.key,
        tooltip: props.tooltip,
        bind: props.bind,
        onChange,
        classes: ["sunrise-tabs", ...(props.classes ?? [])],
        className: props.className,
        style: { motion: "Tab", ...props.style },
      },
    );
  },
  card(props?: CardProps, ...children: VNodeChild[]): VNode {
    const body: VNodeChild[] = [];
    if (props?.children) body.push(props.children);
    body.push(...children);
    return makeNode(
      {
        Card: {
          title: props?.title ?? null,
          subtitle: props?.subtitle ?? null,
          collapsible: Boolean(props?.collapsible),
          open: props?.open ?? true,
        },
      },
      {
        id: props?.id,
        key: props?.key,
        tooltip: props?.tooltip,
        onChange: props?.onChange,
        classes: ["sunrise-card", ...(props?.classes ?? [])],
        className: props?.className,
        style: { direction: "Column", gap: 10, padding: 16, radius: 8, borderWidth: 1, ...props?.style },
      },
      body,
    );
  },
  markdown(content: string, props?: MarkdownProps): VNode {
    return makeNode(
      { Markdown: content },
      {
        id: props?.id,
        key: props?.key,
        tooltip: props?.tooltip,
        style: props?.style,
        classes: ["sunrise-markdown", ...(props?.classes ?? [])],
        className: props?.className,
      },
    );
  },
  badge(text: string, props?: VNodeProps): VNode {
    return makeNode({ Badge: text }, props);
  },
  tooltip(text: string, props?: VNodeProps, ...children: VNodeChild[]): VNode {
    return makeNode({ Tooltip: text }, props, children);
  },
  codeBlock(language: string, code: string, props?: VNodeProps): VNode {
    return makeNode({ CodeBlock: { language, code } }, { ...props, style: { monospace: true, ...props?.style } });
  },
  fragment(...children: VNodeChild[]): VNode {
    return makeNode("fragment", undefined, children);
  },
};

export function flattenTree(rootNode: VNode | null | undefined, startId = 1): FlattenedTree {
  const nodes: UiNode[] = [];
  const handlers = new Map<HandlerId, (event: UiEvent) => void>();
  if (!rootNode) {
    return { root: null, nodes, handlers };
  }
  const actualRoot = rootNode.tag === "fragment" ? makeNode("Box", undefined, rootNode.children) : rootNode;
  let nextId = startId;

  const visit = (vnode: VNode): NodeId => {
    const id = vnode.id ?? nextId++;
    const childIds: NodeId[] = [];
    for (const child of vnode.children) {
      if (child.tag === "fragment") {
        for (const sub of child.children) {
          childIds.push(visit(sub));
        }
      } else {
        childIds.push(visit(child));
      }
    }
    if (vnode.onClick !== null && vnode.clickCallback) {
      handlers.set(vnode.onClick, vnode.clickCallback);
    }
    if (vnode.onChange !== null && vnode.changeCallback) {
      handlers.set(vnode.onChange, vnode.changeCallback);
    }
    nodes.push({
      id,
      widget_type: vnode.tag === "fragment" ? "Box" : vnode.tag,
      style: vnode.style,
      classes: vnode.classes,
      on_click: vnode.onClick,
      on_change: vnode.onChange,
      children: childIds,
      ...(vnode.key !== undefined && vnode.key !== null ? { key: vnode.key } : {}),
      ...(vnode.tooltip !== undefined && vnode.tooltip !== null ? { tooltip: vnode.tooltip } : {}),
      ...(vnode.bind !== undefined && vnode.bind !== null ? { bind: vnode.bind } : {}),
      ...(vnode.disabled ? { disabled: true } : {}),
    });
    return id;
  };

  const root = visit(actualRoot);
  return { root, nodes, handlers };
}

export function replaceTreeOp(tree: FlattenedTree): UiOp {
  return { ReplaceTree: { root: tree.root, nodes: tree.nodes } };
}
