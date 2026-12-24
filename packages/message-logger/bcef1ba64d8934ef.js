function toSnowflake(id) {
  return String(id);
}
var FIRST_HANDLER_ID = 1 << 20;
var nextHandlerSeed = FIRST_HANDLER_ID;
function allocateHandlerId() {
  return nextHandlerSeed++;
}
function parseColor(input) {
  if (typeof input !== "string")
    return input;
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
          255
        ]
      };
    }
    if (hex.length === 8) {
      return {
        Rgba: [
          parseInt(hex.slice(0, 2), 16),
          parseInt(hex.slice(2, 4), 16),
          parseInt(hex.slice(4, 6), 16),
          parseInt(hex.slice(6, 8), 16)
        ]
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
function normalizeEdges(input) {
  if (typeof input === "number") {
    return { top: input, right: input, bottom: input, left: input };
  }
  if (Array.isArray(input)) {
    return { top: input[0], right: input[1], bottom: input[0], left: input[1] };
  }
  return input;
}
function normalizeStyle(input) {
  if (!input)
    return {};
  const out = {};
  if (input.direction !== undefined)
    out.direction = input.direction;
  if (input.gap !== undefined)
    out.gap = input.gap;
  if (input.padding !== undefined)
    out.padding = normalizeEdges(input.padding);
  if (input.margin !== undefined)
    out.margin = normalizeEdges(input.margin);
  if (input.width !== undefined)
    out.width = input.width;
  if (input.height !== undefined)
    out.height = input.height;
  if (input.radius !== undefined)
    out.radius = input.radius;
  if (input.bg !== undefined)
    out.bg = parseColor(input.bg);
  if (input.fg !== undefined)
    out.fg = parseColor(input.fg);
  const bw = input.border_width ?? input.borderWidth;
  if (bw !== undefined)
    out.border_width = bw;
  const bc = input.border_color ?? input.borderColor;
  if (bc !== undefined)
    out.border_color = parseColor(bc);
  if (input.opacity !== undefined)
    out.opacity = input.opacity;
  const fs = input.font_size ?? input.fontSize;
  if (fs !== undefined)
    out.font_size = fs;
  const fw = input.font_weight ?? input.fontWeight;
  if (fw !== undefined)
    out.font_weight = fw;
  if (input.monospace !== undefined)
    out.monospace = input.monospace;
  const fg = input.flex_grow ?? input.flexGrow;
  if (fg !== undefined)
    out.flex_grow = fg;
  const fsh = input.flex_shrink ?? input.flexShrink;
  if (fsh !== undefined)
    out.flex_shrink = fsh;
  const fwr = input.flex_wrap ?? input.flexWrap;
  if (fwr !== undefined)
    out.flex_wrap = fwr;
  const ai = input.align_items ?? input.alignItems;
  if (ai !== undefined)
    out.align_items = ai;
  const jc = input.justify_content ?? input.justifyContent;
  if (jc !== undefined)
    out.justify_content = jc;
  const mnw = input.min_width ?? input.minWidth;
  if (mnw !== undefined)
    out.min_width = mnw;
  const mnh = input.min_height ?? input.minHeight;
  if (mnh !== undefined)
    out.min_height = mnh;
  const mxw = input.max_width ?? input.maxWidth;
  if (mxw !== undefined)
    out.max_width = mxw;
  const mxh = input.max_height ?? input.maxHeight;
  if (mxh !== undefined)
    out.max_height = mxh;
  if (input.overflow !== undefined)
    out.overflow = input.overflow;
  if (input.cursor !== undefined)
    out.cursor = input.cursor;
  if (input.showOnHover !== undefined)
    out.show_on_hover = input.showOnHover;
  if (input.hover !== undefined)
    out.hover = normalizeStyle(input.hover);
  if (input.focus !== undefined)
    out.focus = normalizeStyle(input.focus);
  if (input.motion !== undefined)
    out.motion = input.motion;
  if (input.hideBelow !== undefined)
    out.hide_below = input.hideBelow;
  if (input.hoverMotion !== undefined)
    out.hover_motion = input.hoverMotion;
  return out;
}
function collectClasses(props) {
  if (!props)
    return [];
  const out = [];
  if (props.classes)
    out.push(...props.classes);
  const raw = props.className ?? props.class;
  if (raw) {
    for (const cls of raw.split(/\s+/)) {
      if (cls)
        out.push(cls);
    }
  }
  return out;
}
function normalizeChildren(input) {
  if (input === null || input === undefined || typeof input === "boolean")
    return [];
  if (Array.isArray(input)) {
    const out = [];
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
function makeNode(tag, props, children) {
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
    children: normalizeChildren(merged)
  };
}
function normalizeOptions(opts) {
  if (!opts)
    return [];
  return opts.map((entry) => Array.isArray(entry) ? entry : [entry.value, entry.label]);
}
function clockSpec(props) {
  const finite = (value, fallback) => typeof value === "number" && Number.isFinite(value) ? value : fallback;
  return {
    from_ms: finite(props.from, 0),
    to_ms: typeof props.to === "number" && Number.isFinite(props.to) ? props.to : null,
    at_ms: finite(props.at, Date.now()),
    rate: finite(props.rate, 1),
    running: props.running ?? true
  };
}
var Fragment = Symbol.for("sunrise.fragment");
var ui = {
  box(props, ...children) {
    return makeNode("Box", props, children);
  },
  row(props, ...children) {
    return makeNode("Row", { ...props, style: { direction: "Row", ...props?.style } }, children);
  },
  column(props, ...children) {
    return makeNode("Column", { ...props, style: { direction: "Column", ...props?.style } }, children);
  },
  scrollView(props, ...children) {
    return makeNode("ScrollView", props, children);
  },
  spacer(props) {
    return makeNode("Spacer", props);
  },
  divider(props) {
    return makeNode("Divider", props);
  },
  text(content, props) {
    return makeNode({ Text: content }, props);
  },
  icon(name, props) {
    return makeNode({ Icon: name }, props);
  },
  image(url, width, height, props) {
    return makeNode({ Image: { url, width: width ?? null, height: height ?? null } }, props);
  },
  button(labelOrProps, opts) {
    const props = typeof labelOrProps === "string" ? { label: labelOrProps, ...opts } : labelOrProps;
    const variant = props.variant ?? "primary";
    const btnNode = makeNode({
      Button: {
        label: props.label,
        variant,
        disabled: Boolean(props.disabled)
      }
    }, {
      id: props.icon ? undefined : props.id,
      onClick: props.onClick,
      style: props.icon ? undefined : props.style,
      classes: props.icon ? ["sunrise-btn", `sunrise-btn-${variant}`] : props.classes,
      className: props.icon ? undefined : props.className
    });
    if (!props.icon)
      return btnNode;
    return makeNode("Row", {
      id: props.id,
      classes: ["sunrise-btn-with-icon", `sunrise-btn-${variant}`, ...props.classes ?? []],
      className: props.className,
      style: { direction: "Row", gap: 6, ...props.style }
    }, [makeNode({ Icon: props.icon }), btnNode]);
  },
  switch(props) {
    const toggleStyle = { motion: "Switch", ...props.label || props.description ? {} : props.style };
    const toggleNode = makeNode({ Toggle: Boolean(props.checked) }, {
      id: props.label || props.description ? undefined : props.id,
      key: props.label || props.description ? undefined : props.key,
      tooltip: props.tooltip,
      bind: props.bind,
      disabled: props.disabled,
      classes: props.label || props.description ? props.disabled ? ["sunrise-switch", "sunrise-disabled"] : ["sunrise-switch"] : props.disabled ? ["sunrise-switch", "sunrise-disabled", ...props.classes ?? []] : ["sunrise-switch", ...props.classes ?? []],
      className: props.label || props.description ? undefined : props.className,
      style: toggleStyle,
      onChange: props.disabled ? undefined : props.onChange
    });
    if (!props.label && !props.description)
      return toggleNode;
    const textChildren = [];
    if (props.label) {
      textChildren.push(makeNode({ Text: props.label }, { classes: ["sunrise-switch-label"] }));
    }
    if (props.description) {
      textChildren.push(makeNode({ Text: props.description }, { classes: ["sunrise-switch-desc"] }));
    }
    return makeNode("Row", {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      classes: ["sunrise-switch-row", ...props.classes ?? []],
      className: props.className,
      style: { direction: "Row", gap: 12, ...props.style }
    }, [
      makeNode("Column", { style: { direction: "Column", gap: 2 } }, textChildren),
      toggleNode
    ]);
  },
  checkbox(props) {
    return makeNode({
      Checkbox: {
        checked: Boolean(props.checked),
        label: props.label ?? null,
        disabled: Boolean(props.disabled)
      }
    }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      bind: props.bind,
      disabled: props.disabled,
      onChange: props.disabled ? undefined : props.onChange,
      style: { motion: "Checkbox", ...props.style },
      classes: ["sunrise-checkbox", ...props.classes ?? []],
      className: props.className
    });
  },
  radio(props) {
    return makeNode({
      Radio: {
        selected: Boolean(props.selected),
        value: props.value,
        label: props.label ?? null,
        disabled: Boolean(props.disabled)
      }
    }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      bind: props.bind,
      disabled: props.disabled,
      onChange: props.disabled ? undefined : props.onChange,
      style: { motion: "Radio", ...props.style },
      classes: ["sunrise-radio", ...props.classes ?? []],
      className: props.className
    });
  },
  progress(valueOrProps) {
    const props = typeof valueOrProps === "number" ? { value: valueOrProps } : valueOrProps;
    return makeNode({
      Progress: {
        value: props.value ?? null,
        indeterminate: Boolean(props.indeterminate),
        label: props.label ?? null
      }
    }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      style: props.style,
      classes: ["sunrise-progress", ...props.classes ?? []],
      className: props.className
    });
  },
  spinner(sizeOrProps) {
    const props = typeof sizeOrProps === "number" ? { size: sizeOrProps } : sizeOrProps ?? {};
    return makeNode({ Spinner: { size: props.size ?? null } }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      style: { motion: "Spinner", ...props.style },
      classes: ["sunrise-spinner", ...props.classes ?? []],
      className: props.className
    });
  },
  clock(props) {
    return makeNode({ Clock: clockSpec(props) }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      style: props.style,
      classes: ["sunrise-clock", ...props.classes ?? []],
      className: props.className
    });
  },
  timeBar(props) {
    const clock = clockSpec(props);
    const { onSeek } = props;
    return makeNode({ TimeBar: { clock, length_ms: props.length ?? Math.max(clock.from_ms, clock.to_ms ?? 0) } }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      style: props.style,
      onChange: typeof onSeek === "function" ? (event) => {
        if (typeof event === "object" && "Slider" in event)
          onSeek(event.Slider);
      } : onSeek,
      classes: ["sunrise-time-bar", ...props.classes ?? []],
      className: props.className
    });
  },
  toggle(value, props) {
    return makeNode({ Toggle: value }, props);
  },
  textInput(props) {
    return makeNode({
      Input: {
        value: props.value,
        placeholder: props.placeholder ?? "",
        password: Boolean(props.password)
      }
    }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      bind: props.bind,
      disabled: props.disabled,
      onChange: props.disabled ? undefined : props.onChange,
      style: props.style,
      classes: ["sunrise-text-input", ...props.classes ?? []],
      className: props.className
    });
  },
  input(value, placeholder = "", opts) {
    return makeNode({ Input: { value, placeholder, password: Boolean(opts?.password) } }, { onChange: opts?.onChange, style: opts?.style, classes: opts?.classes });
  },
  select(selectedOrProps, options, props) {
    if (typeof selectedOrProps === "object") {
      return makeNode({
        Select: {
          selected: selectedOrProps.selected,
          options: normalizeOptions(selectedOrProps.options)
        }
      }, {
        id: selectedOrProps.id,
        key: selectedOrProps.key,
        tooltip: selectedOrProps.tooltip,
        bind: selectedOrProps.bind,
        disabled: selectedOrProps.disabled,
        onChange: selectedOrProps.disabled ? undefined : selectedOrProps.onChange,
        style: selectedOrProps.style,
        classes: ["sunrise-select", ...selectedOrProps.classes ?? []],
        className: selectedOrProps.className
      });
    }
    return makeNode({ Select: { selected: selectedOrProps, options: normalizeOptions(options) } }, props);
  },
  slider(valueOrProps, min, max, step = 1, props) {
    if (typeof valueOrProps === "object") {
      return makeNode({
        Slider: {
          value: valueOrProps.value,
          min: valueOrProps.min,
          max: valueOrProps.max,
          step: valueOrProps.step ?? 1
        }
      }, {
        id: valueOrProps.id,
        key: valueOrProps.key,
        tooltip: valueOrProps.tooltip,
        bind: valueOrProps.bind,
        disabled: valueOrProps.disabled,
        onChange: valueOrProps.disabled ? undefined : valueOrProps.onChange,
        style: valueOrProps.style,
        classes: ["sunrise-slider", ...valueOrProps.classes ?? []],
        className: valueOrProps.className
      });
    }
    return makeNode({ Slider: { value: valueOrProps, min: min ?? 0, max: max ?? 100, step } }, props);
  },
  tabs(props) {
    const onChange = typeof props.onChange === "function" ? (ev) => {
      if (typeof ev === "object" && "TabChange" in ev) {
        props.onChange(ev.TabChange);
      } else if (typeof ev === "string" && ev !== "Click" && ev !== "Dismiss") {
        props.onChange(ev);
      }
    } : props.onChange;
    return makeNode({
      Tabs: {
        active: props.activeId,
        items: props.tabs.map((tab) => ({
          id: tab.id,
          label: tab.label,
          badge: tab.badge !== undefined ? String(tab.badge) : null
        }))
      }
    }, {
      id: props.id,
      key: props.key,
      tooltip: props.tooltip,
      bind: props.bind,
      onChange,
      classes: ["sunrise-tabs", ...props.classes ?? []],
      className: props.className,
      style: { motion: "Tab", ...props.style }
    });
  },
  card(props, ...children) {
    const body = [];
    if (props?.children)
      body.push(props.children);
    body.push(...children);
    return makeNode({
      Card: {
        title: props?.title ?? null,
        subtitle: props?.subtitle ?? null,
        collapsible: Boolean(props?.collapsible),
        open: props?.open ?? true
      }
    }, {
      id: props?.id,
      key: props?.key,
      tooltip: props?.tooltip,
      onChange: props?.onChange,
      classes: ["sunrise-card", ...props?.classes ?? []],
      className: props?.className,
      style: { direction: "Column", gap: 10, padding: 16, radius: 8, borderWidth: 1, ...props?.style }
    }, body);
  },
  markdown(content, props) {
    return makeNode({ Markdown: content }, {
      id: props?.id,
      key: props?.key,
      tooltip: props?.tooltip,
      style: props?.style,
      classes: ["sunrise-markdown", ...props?.classes ?? []],
      className: props?.className
    });
  },
  badge(text, props) {
    return makeNode({ Badge: text }, props);
  },
  tooltip(text, props, ...children) {
    return makeNode({ Tooltip: text }, props, children);
  },
  codeBlock(language, code, props) {
    return makeNode({ CodeBlock: { language, code } }, { ...props, style: { monospace: true, ...props?.style } });
  },
  fragment(...children) {
    return makeNode("fragment", undefined, children);
  }
};
function flattenTree(rootNode, startId = 1) {
  const nodes = [];
  const handlers = new Map;
  if (!rootNode) {
    return { root: null, nodes, handlers };
  }
  const actualRoot = rootNode.tag === "fragment" ? makeNode("Box", undefined, rootNode.children) : rootNode;
  let nextId = startId;
  const visit = (vnode) => {
    const id = vnode.id ?? nextId++;
    const childIds = [];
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
      ...vnode.key !== undefined && vnode.key !== null ? { key: vnode.key } : {},
      ...vnode.tooltip !== undefined && vnode.tooltip !== null ? { tooltip: vnode.tooltip } : {},
      ...vnode.bind !== undefined && vnode.bind !== null ? { bind: vnode.bind } : {},
      ...vnode.disabled ? { disabled: true } : {}
    });
    return id;
  };
  const root = visit(actualRoot);
  return { root, nodes, handlers };
}

function parseJsonOrNull(raw) {
  if (typeof raw !== "string" || raw === "")
    return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

function createAccount(raw, listen) {
  return {
    getShowActivity: () => raw().getShowActivity() ?? null,
    setShowActivity: (on) => raw().setShowActivity(on),
    onShowActivityChange(listener) {
      const id = raw().onShowActivityChange(listener);
      return () => raw().offShowActivityChange(id);
    },
    markAllRead({ dms = true, mutedServers = true }, done) {
      const handlerId = listen((event) => {
        if (typeof event === "object" && "Input" in event)
          done?.(parseJsonOrNull(event.Input));
      });
      raw().markAllRead(dms, mutedServers, handlerId);
    }
  };
}

var STATUS_DOT = "avatar-status-";
var MAX_CLICKABLE_ROWS = 1100;
function createDecorate(host) {
  const client = {
    replaceStatusDots: (draw) => client.decorate(STATUS_DOT, draw),
    canReplaceStatusDots: () => Boolean(host.raw()?.canReplaceStatusDots()),
    decorate(prefix, draw, options) {
      const raw = host.raw();
      if (!raw) {
        return {
          refresh() {},
          stop() {}
        };
      }
      const handlerId = allocateHandlerId();
      let isStopped = false;
      const running = host.running();
      const listener = host.handlers().drawings();
      const rows = host.handlers().drawings();
      const keepHandlers = (drawn) => {
        for (const [id, own] of drawn)
          rows.set(id, own);
        const oldest = rows.dropOldest(MAX_CLICKABLE_ROWS);
        if (oldest.length > 0)
          host.raw()?.refreshDecorations(handlerId, JSON.stringify(oldest));
      };
      const drawOne = (id, own) => {
        try {
          const drawing = draw(id);
          const { tree = null, style = null } = drawing && "tag" in drawing ? { tree: drawing } : drawing ?? {};
          const { root, nodes, handlers } = host.flatten(tree);
          own.set(id, handlers.keys());
          return {
            id,
            ...root === null ? {} : { root, nodes },
            ...style === null ? {} : { style: normalizeStyle(style) }
          };
        } catch (error) {
          host.logError(`could not draw on ${prefix}*: ${error}`);
          return { id };
        }
      };
      host.onEvent(handlerId, (event) => {
        if (isStopped || typeof event !== "object" || !("Submit" in event))
          return;
        const ids = [...new Set(parseJsonOrNull(event.Submit) ?? [])];
        if (ids.length === 0)
          return;
        const own = new Map(ids.map((id) => [id, []]));
        host.raw()?.setDecorations(handlerId, JSON.stringify(ids.map((id) => drawOne(id, own))));
        keepHandlers(own);
        if (isStopped)
          rows.dropAll();
      });
      host.handlers().bound(handlerId);
      listener.set(prefix, [handlerId]);
      raw.addDecorator(prefix, handlerId, options?.beside);
      const decorator = {
        refresh(id) {
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw()?.refreshDecorations(handlerId, ids);
        },
        stop() {
          isStopped = true;
          running.delete(decorator);
          host.raw()?.removeDecorator(handlerId);
          rows.dropAll();
          listener.dropAll();
        }
      };
      running.add(decorator);
      return decorator;
    }
  };
  return client;
}

var KEPT_AFTER_USE = 2000;
var CLEANED_PER_NEW_ONE = 3;
var UNTRACKED = { set() {}, drop() {}, dropAll() {}, dropOldest: () => [] };
function createDrawnHandlers(forget) {
  if (!forget)
    return { bound() {}, called() {}, drawings: () => UNTRACKED };
  const uses = new Map;
  const undrawn = new Set;
  const unused = new Set;
  const gone = [];
  const isOwn = (id) => id !== null && (undrawn.has(id) || uses.has(id) || unused.has(id));
  const release = (ids) => {
    for (const id of ids) {
      const left = uses.get(id) - 1;
      if (left > 0) {
        uses.set(id, left);
      } else {
        uses.delete(id);
        if (!undrawn.has(id))
          unused.add(id);
      }
    }
  };
  const cleanUp = () => {
    for (let count = 0;count < CLEANED_PER_NEW_ONE && gone.length > 0; count++)
      release(gone.pop());
    let most = CLEANED_PER_NEW_ONE;
    for (const id of unused) {
      if (unused.size <= KEPT_AFTER_USE || most-- === 0)
        return;
      unused.delete(id);
      forget(id);
    }
  };
  const drawings = () => {
    const drawn = new Map;
    const set = (name, ids) => {
      const next = [...ids].filter(isOwn);
      const previous = drawn.get(name);
      for (const id of next) {
        uses.set(id, (uses.get(id) ?? 0) + 1);
        undrawn.delete(id);
        unused.delete(id);
      }
      drawn.delete(name);
      if (next.length > 0)
        drawn.set(name, next);
      if (previous)
        release(previous);
    };
    return {
      set,
      drop: (name) => set(name, []),
      dropAll() {
        for (const ids of drawn.values())
          gone.push(ids);
        drawn.clear();
      },
      dropOldest(most) {
        const dropped = [];
        for (const name of drawn.keys()) {
          if (drawn.size <= most)
            break;
          set(name, []);
          dropped.push(name);
        }
        return dropped;
      }
    };
  };
  return {
    bound(id) {
      unused.delete(id);
      undrawn.add(id);
      cleanUp();
    },
    called(id) {
      if (unused.delete(id))
        unused.add(id);
    },
    drawings
  };
}

function createLoaded(raw) {
  return {
    loaded: (channelId) => parseJsonOrNull(raw().loaded(channelId)) ?? [],
    get: (id) => parseJsonOrNull(raw().get(id)),
    keep: (id) => raw().keep(id),
    forget: (id) => raw().forget(id),
    onLoaded(handler) {
      const host = raw();
      const id = host.onLoaded((messagesJson) => {
        const messages = parseJsonOrNull(messagesJson);
        if (messages)
          handler(messages);
      });
      return () => host.offLoaded(id);
    }
  };
}

var REPEAT_MODES = ["off", "one", "all"];
function createMedia(raw) {
  const current = (app) => parseJsonOrNull(raw().current(app));
  const control = (command) => (app) => raw().control(app, command);
  return {
    current,
    onChange(app, run) {
      const id = raw().watch(app, () => {
        run(current(app));
        raw().heard(id);
      });
      return () => raw().unwatch(id);
    },
    play: control("play"),
    pause: control("pause"),
    next: control("next"),
    previous: control("previous"),
    seek: (app, ms) => raw().control(app, "seek", ms),
    setShuffle: (app, on) => raw().control(app, "shuffle", on ? 1 : 0),
    setRepeat: (app, mode) => raw().control(app, "repeat", REPEAT_MODES.indexOf(mode)),
    setVolume: (app, volume) => raw().control(app, "volume", volume),
    open: control("open")
  };
}

function createOutgoing(raw) {
  return {
    onSend(handler) {
      const id = raw().onSend((messageJson) => {
        const message = parseJsonOrNull(messageJson);
        if (!message)
          return null;
        const toRaw = (answer2) => answer2 === null ? false : answer2 ? answer2.content : null;
        const answer = handler(message);
        return answer instanceof Promise ? answer.then(toRaw) : toRaw(answer);
      });
      return () => raw().offSend(id);
    }
  };
}

var COLLECT_MS = 100;
function createPresences(host) {
  return {
    listPresences: (userIds) => parseJsonOrNull(host.raw().listPresences(userIds && JSON.stringify(userIds.map(String)))) ?? [],
    onPresences(run) {
      const handlerId = allocateHandlerId();
      let isWatching = true;
      const take = () => {
        const userIds = isWatching ? host.raw().takeChangedPresences(handlerId) : [];
        if (userIds.length > 0)
          run(userIds);
      };
      host.onEvent(handlerId, () => host.after(COLLECT_MS, take));
      host.raw().watchPresences(handlerId);
      return () => {
        isWatching = false;
        host.raw().unwatchPresences(handlerId);
      };
    }
  };
}

function createTimers(raw) {
  const start = (kind, ms, run) => {
    const id = raw()[kind](ms, run);
    return () => raw().clear(id);
  };
  return {
    every: (ms, run) => start("every", ms, run),
    after: (ms, run) => start("after", ms, run)
  };
}

function createTitleBar(raw, tools) {
  const apply = (button, opts) => {
    if (opts.tooltip !== undefined)
      button.tooltip = opts.tooltip;
    if (opts.active !== undefined)
      button.active = opts.active;
    if (opts.danger !== undefined)
      button.danger = opts.danger;
    if (opts.onClick !== undefined)
      button.handler_id = tools.bindClick(opts.onClick);
    if (opts.onClickOutside !== undefined) {
      button.outside_handler_id = opts.onClickOutside && tools.bindClick(opts.onClickOutside);
    }
    tools.setIcon(opts.icon, false, button);
    tools.setIcon(opts.activeIcon, true, button);
    tools.mounted().set(button.button_id, button);
    raw()?.addTitleBarButton(JSON.stringify(button));
    tools.drawn().set(button.button_id, [button.handler_id, button.outside_handler_id]);
  };
  const unmount = (buttonId) => {
    tools.mounted().delete(buttonId);
    raw()?.removeTitleBarButton(buttonId);
    tools.drawn().drop(buttonId);
  };
  return {
    mountTitleBarButton(opts) {
      const button = {
        button_id: opts.id,
        plugin_id: tools.pluginId(),
        tooltip: opts.tooltip,
        icon_id: 0,
        active_icon_id: null,
        svg_asset_path: null,
        active_svg_asset_path: null,
        active: false,
        danger: false,
        handler_id: 0,
        outside_handler_id: null
      };
      apply(button, opts);
      return () => unmount(opts.id);
    },
    updateTitleBarButton(opts) {
      const button = tools.mounted().get(opts.id);
      if (button)
        apply({ ...button }, opts);
    },
    unmountTitleBarButton: unmount
  };
}

function createVoice(raw) {
  let raises = 0;
  return {
    getVolume: (userId, options) => raw().getVolume(userId, options?.stream ?? false) ?? null,
    setVolume: (userId, percent, options) => raw().setVolume(userId, options?.stream ?? false, percent),
    raiseLimit({ max, saved, onChange }) {
      raw().raiseLimit(JSON.stringify({ max, saved: saved ?? {} }), allocateHandlerId(), () => {
        const boosts = parseJsonOrNull(raw().boosts());
        if (boosts)
          onChange?.(boosts);
      });
      const raise = ++raises;
      return () => {
        if (raise === raises)
          raw().restoreLimit();
      };
    }
  };
}

var hostOverride = null;
function getRawHost() {
  if (hostOverride)
    return hostOverride;
  const g = globalThis;
  if (!g.__sunrise_host) {
    throw new Error("sunrise host bridge is not initialized");
  }
  return g.__sunrise_host;
}
function nothingDrawn(host) {
  const handlers = createDrawnHandlers(host.slots?.offEvent && ((id) => host.slots.offEvent(id)));
  return {
    handlers,
    rules: handlers.drawings(),
    slots: new Map,
    chatbar: handlers.drawings(),
    titleBar: handlers.drawings(),
    menuItems: handlers.drawings(),
    sections: handlers.drawings(),
    modals: handlers.drawings(),
    chatbarButtons: new Map,
    titleBarButtons: new Map,
    decorators: new Set
  };
}
var drawnByHost = new WeakMap;
function drawnOn(host) {
  let drawn = drawnByHost.get(host);
  if (!drawn)
    drawnByHost.set(host, drawn = nothingDrawn(host));
  return drawn;
}
var runWith = (callback) => (eventJson) => callback(parseJsonOrNull(eventJson) ?? "Click");
function runTracked(handlers, id, callback, eventJson) {
  handlers.called(id);
  callback(parseJsonOrNull(eventJson) ?? "Click");
}
function normalizeOutcome(result) {
  if (result === null || result === undefined || result === "Pass")
    return null;
  if (result === "Drop")
    return JSON.stringify("Drop");
  if (typeof result === "object" && "MutateJson" in result) {
    return JSON.stringify(result);
  }
  return JSON.stringify({ MutateJson: JSON.stringify(result) });
}
function createSunriseClient(pluginIdOverride, defaultMetaScope) {
  const resolveHost = () => getRawHost();
  const scopeOf = (scope) => scope ?? defaultMetaScope ?? pluginIdOverride ?? resolveHost().pluginId;
  const pluginIdOf = () => pluginIdOverride ?? resolveHost().pluginId;
  const gateway = {
    on(eventName, handler) {
      const host = resolveHost();
      const id = host.gateway.on(eventName, (eventJson) => {
        const event = parseJsonOrNull(eventJson);
        if (!event)
          return null;
        const payload = parseJsonOrNull(event.payload_json) ?? {};
        const outcome = handler(payload, event);
        return normalizeOutcome(outcome);
      });
      return () => host.gateway.off(id);
    },
    replay(eventName, payload) {
      const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
      resolveHost().gateway.replay(eventName, raw);
    }
  };
  const rest = {
    onRequest(handler) {
      const host = resolveHost();
      let active = true;
      host.rest.onRequest((reqJson) => {
        if (!active)
          return null;
        const req = parseJsonOrNull(reqJson);
        if (!req)
          return null;
        const out = handler(req);
        if (out === false || out === "cancel")
          return false;
        if (!out)
          return null;
        return JSON.stringify(out);
      });
      return () => {
        active = false;
      };
    },
    onResponse(handler) {
      const host = resolveHost();
      let active = true;
      host.rest.onResponse((reqJson, respJson) => {
        if (!active)
          return null;
        const req = parseJsonOrNull(reqJson);
        const resp = parseJsonOrNull(respJson);
        if (!req || !resp)
          return null;
        const out = handler(req, resp);
        if (!out)
          return null;
        return JSON.stringify(out);
      });
      return () => {
        active = false;
      };
    },
    send(method, path, options) {
      const host = resolveHost();
      const headersJson = options?.headers ? JSON.stringify(options.headers) : undefined;
      const bodyStr = options?.body === undefined || options?.body === null ? null : typeof options.body === "string" ? options.body : JSON.stringify(options.body);
      const raw = host.rest.send(method, path, headersJson, bodyStr);
      return parseJsonOrNull(raw) ?? { status: 0, headers: {}, body: "" };
    },
    get(path, headers) {
      return rest.send("GET", path, { headers });
    },
    post(path, body, headers) {
      return rest.send("POST", path, { headers, body });
    },
    put(path, body, headers) {
      return rest.send("PUT", path, { headers, body });
    },
    patch(path, body, headers) {
      return rest.send("PATCH", path, { headers, body });
    },
    delete(path, headers) {
      return rest.send("DELETE", path, { headers });
    }
  };
  const store = {
    ...createPresences({
      raw: () => resolveHost().store,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      after: (ms, run) => void resolveHost().timers.after(ms, run)
    }),
    currentUserId: () => resolveHost().store.currentUserId() ?? null,
    getUser: (id) => parseJsonOrNull(resolveHost().store.getUser(toSnowflake(id))),
    getGuild: (id) => parseJsonOrNull(resolveHost().store.getGuild(toSnowflake(id))),
    getChannel: (id) => parseJsonOrNull(resolveHost().store.getChannel(toSnowflake(id))),
    getMember: (guildId, userId) => parseJsonOrNull(resolveHost().store.getMember(toSnowflake(guildId), toSnowflake(userId))),
    getMessage: (id) => parseJsonOrNull(resolveHost().store.getMessage(toSnowflake(id))),
    currentCall: () => parseJsonOrNull(resolveHost().store.currentCall()),
    getVoiceState: (userId) => parseJsonOrNull(resolveHost().store.getVoiceState(toSnowflake(userId))),
    getPresence: (userId) => parseJsonOrNull(resolveHost().store.getPresence(toSnowflake(userId))),
    getRelationships: () => parseJsonOrNull(resolveHost().store.getRelationships()) ?? [],
    isMessageDeleted: (id) => Boolean(resolveHost().store.isMessageDeleted(toSnowflake(id))),
    getMessageEdits: (id) => parseJsonOrNull(resolveHost().store.getMessageEdits(toSnowflake(id))) ?? [],
    getReadState: (channelId) => parseJsonOrNull(resolveHost().store.getReadState(toSnowflake(channelId))),
    getTyping: (channelId) => parseJsonOrNull(resolveHost().store.getTyping(toSnowflake(channelId))) ?? [],
    stats: () => parseJsonOrNull(resolveHost().store.stats())
  };
  const meta = {
    get: (id, key, scope) => parseJsonOrNull(resolveHost().meta.get(scopeOf(scope), toSnowflake(id), key)),
    set: (id, key, value, scope) => resolveHost().meta.set(scopeOf(scope), toSnowflake(id), key, JSON.stringify(value)),
    remove: (id, key, scope) => resolveHost().meta.remove(scopeOf(scope), toSnowflake(id), key),
    snapshot: (id, scope) => {
      const texts = parseJsonOrNull(resolveHost().meta.snapshot(scopeOf(scope), toSnowflake(id)));
      return Object.fromEntries(Object.entries(texts ?? {}).map(([key, text]) => [key, parseJsonOrNull(text)]));
    },
    clear: (scope) => resolveHost().meta.clear(scope ?? defaultMetaScope)
  };
  const drawnInSlot = (host, slotId) => {
    const { slots: slots2, handlers } = drawnOn(host);
    let drawn = slots2.get(slotId);
    if (!drawn)
      slots2.set(slotId, drawn = handlers.drawings());
    return drawn;
  };
  const unmountSlot = (host, slotId, target) => {
    host.slots.unmount(slotId, target);
    if (target === undefined)
      drawnInSlot(host, slotId).dropAll();
    else
      drawnInSlot(host, slotId).drop(target);
  };
  const slots = {
    mount(slotId, targetId, tree, opts) {
      const host = resolveHost();
      const flat = bindTreeHandlers(host, tree);
      const sf = toSnowflake(targetId);
      const intrinsicJson = opts?.intrinsicSize ? JSON.stringify(opts.intrinsicSize) : undefined;
      host.slots.mount(slotId, sf, JSON.stringify(flat.nodes), intrinsicJson, opts?.scrollPolicy ?? "Reserve");
      drawnInSlot(host, slotId).set(sf, flat.handlers.keys());
      return () => unmountSlot(host, slotId, sf);
    },
    mountTemplate(slotId, def) {
      const host = resolveHost();
      const onClickId = def.onClick == null ? null : bindClick(host, def.onClick);
      const template = {
        plugin_id: pluginIdOf(),
        slot_id: slotId,
        when_expr: def.when ?? null,
        badge_text: def.badgeText ?? null,
        fg_expr: def.fg ?? null,
        bg_expr: def.bg ?? null,
        classes: def.classes ?? [],
        style: normalizeStyle(def.style),
        on_click: onClickId,
        children: def.children ?? [],
        intrinsic_size: def.intrinsicSize ?? null
      };
      host.slots.mountTemplate(JSON.stringify(template));
      drawnInSlot(host, slotId).set("template", [onClickId]);
      return () => unmountSlot(host, slotId);
    },
    unmount: (slotId, targetId) => unmountSlot(resolveHost(), slotId, targetId !== undefined ? toSnowflake(targetId) : undefined),
    status: (slotId) => resolveHost().slots.status(slotId),
    onEvent(handlerId, handler) {
      resolveHost().slots.onEvent(handlerId, (eventJson) => {
        handler(parseJsonOrNull(eventJson) ?? "Click");
      });
    }
  };
  let nextRuleSeq = 1;
  const makeRuleId = (prefix, provided) => provided ?? `${pluginIdOf()}:${prefix}:${nextRuleSeq++}`;
  const bindHandler = (host, handlerId, callback) => {
    const { handlers } = drawnOn(host);
    const run = host.slots.offEvent ? runTracked.bind(null, handlers, handlerId, callback) : runWith(callback);
    host.slots.onEvent(handlerId, run);
    handlers.bound(handlerId);
  };
  const bindTreeHandlers = (host, tree, startId = 1) => {
    const flat = flattenTree(tree, startId);
    for (const [handlerId, callback] of flat.handlers.entries())
      bindHandler(host, handlerId, callback);
    return flat;
  };
  const keepRule = (host, ruleId, flat) => {
    drawnOn(host).rules.set(ruleId, flat.handlers.keys());
    return () => removeRule(host, ruleId);
  };
  const removeRule = (host, ruleId) => {
    host.gui?.removeRule(ruleId);
    drawnOn(host).rules.drop(ruleId);
  };
  const bindClick = (host, onClick) => {
    if (typeof onClick === "number")
      return onClick;
    const id = allocateHandlerId();
    if (typeof onClick === "function")
      bindHandler(host, id, onClick);
    return id;
  };
  const removeButton = (host, buttonId) => {
    drawnOn(host).chatbarButtons.delete(buttonId);
    host.gui?.removeChatbarButton(buttonId);
    drawnOn(host).chatbar.drop(buttonId);
  };
  const normalizeIconPath = (name) => {
    const cleaned = name.trim().replace(/^\/+/, "").replace(/\/+$/, "");
    if (!cleaned || cleaned.includes("..") || cleaned.includes("\\")) {
      throw new Error(`invalid icon name: ${name}`);
    }
    if (cleaned.startsWith("sunrise/icons/")) {
      return cleaned.endsWith(".svg") ? cleaned : `${cleaned}.svg`;
    }
    const fileName = cleaned.endsWith(".svg") ? cleaned : `${cleaned}.svg`;
    return `sunrise/icons/${pluginIdOf()}/${fileName}`;
  };
  const applyIconRef = (icon, isActiveSlot, target) => {
    if (icon === undefined)
      return;
    if (icon === null) {
      if (isActiveSlot) {
        target.active_icon_id = null;
        target.active_svg_asset_path = null;
      } else {
        target.icon_id = 0;
        target.svg_asset_path = null;
      }
      return;
    }
    if (typeof icon === "number") {
      if (isActiveSlot) {
        target.active_icon_id = icon;
        target.active_svg_asset_path = null;
      } else {
        target.icon_id = icon;
        target.svg_asset_path = null;
      }
      return;
    }
    const assetPath = icon.includes("/") ? icon : normalizeIconPath(icon);
    if (isActiveSlot) {
      target.active_icon_id = null;
      target.active_svg_asset_path = assetPath;
    } else {
      target.icon_id = 0;
      target.svg_asset_path = assetPath;
    }
  };
  const net = {
    setEndpointRule(opts) {
      const host = resolveHost();
      const spec = {
        rule_id: opts.id,
        plugin_id: pluginIdOf(),
        method: opts.method.toUpperCase(),
        path_pattern: opts.pathPattern,
        action: opts.action
      };
      host.net?.setEndpointRule(JSON.stringify(spec));
      return () => host.net?.removeEndpointRule(opts.id);
    },
    removeEndpointRule(ruleId) {
      resolveHost().net?.removeEndpointRule(ruleId);
    }
  };
  const closeModal = (host, modalId) => {
    host.gui?.closeModal?.(modalId);
    if (modalId === undefined)
      drawnOn(host).modals.dropAll();
    else
      drawnOn(host).modals.drop(modalId);
  };
  const gui = {
    ...createTitleBar(() => resolveHost().gui, {
      pluginId: pluginIdOf,
      bindClick: (onClick) => bindClick(resolveHost(), onClick),
      setIcon: applyIconRef,
      mounted: () => drawnOn(resolveHost()).titleBarButtons,
      drawn: () => drawnOn(resolveHost()).titleBar
    }),
    ...createDecorate({
      raw: () => resolveHost().gui,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      flatten: (tree) => bindTreeHandlers(resolveHost(), tree),
      handlers: () => drawnOn(resolveHost()).handlers,
      running: () => drawnOn(resolveHost()).decorators,
      logError: (message) => resolveHost().log("error", message)
    }),
    prepend(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("prepend", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.prepend(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    append(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("append", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.append(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    replaceChildren(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("replace", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.replaceChildren(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    removeChildren(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("clear", ruleId);
      host.gui?.removeChildren(id, selector);
      return () => host.gui?.removeRule(id);
    },
    hide(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("hide", ruleId);
      host.gui?.hide(id, selector);
      return () => host.gui?.removeRule(id);
    },
    patchStyle(selector, style, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("style", ruleId);
      host.gui?.patchStyle(id, selector, JSON.stringify(normalizeStyle(style)));
      return () => host.gui?.removeRule(id);
    },
    removeRule: (ruleId) => removeRule(resolveHost(), ruleId),
    registerSvgAsset(assetPath, svgSource) {
      resolveHost().gui?.registerSvgAsset(assetPath, svgSource);
    },
    registerSvgIcon(name, svgXml) {
      const assetPath = normalizeIconPath(name);
      resolveHost().gui?.registerSvgAsset(assetPath, svgXml);
      return assetPath;
    },
    addChatbarButton(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec = {
        button_id: opts.id,
        plugin_id: pluginIdOf(),
        anchor: opts.anchor ?? "left-of-gift",
        tooltip: opts.tooltip,
        icon_id: opts.iconId ?? 287,
        active_icon_id: opts.activeIconId ?? null,
        svg_asset_path: opts.svgAssetPath ?? null,
        active_svg_asset_path: opts.activeSvgAssetPath ?? null,
        active: Boolean(opts.active),
        handler_id: handlerId
      };
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [handlerId]);
      return () => removeButton(host, opts.id);
    },
    removeChatbarButton: (buttonId) => removeButton(resolveHost(), buttonId),
    mountChatbarButton(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec = {
        button_id: opts.id,
        plugin_id: pluginIdOf(),
        anchor: opts.anchor ?? "left-of-gift",
        tooltip: opts.tooltip,
        icon_id: 0,
        active_icon_id: null,
        svg_asset_path: null,
        active_svg_asset_path: null,
        active: Boolean(opts.active),
        handler_id: handlerId
      };
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [handlerId]);
      return () => removeButton(host, opts.id);
    },
    updateChatbarButton(opts) {
      const host = resolveHost();
      const prev = drawnOn(host).chatbarButtons.get(opts.id);
      const spec = prev ? { ...prev } : {
        button_id: opts.id,
        plugin_id: pluginIdOf(),
        anchor: opts.anchor ?? "left-of-gift",
        tooltip: opts.tooltip ?? "",
        icon_id: 0,
        active_icon_id: null,
        svg_asset_path: null,
        active_svg_asset_path: null,
        active: Boolean(opts.active),
        handler_id: bindClick(host, opts.onClick)
      };
      if (opts.anchor !== undefined)
        spec.anchor = opts.anchor;
      if (opts.tooltip !== undefined)
        spec.tooltip = opts.tooltip;
      if (opts.active !== undefined)
        spec.active = Boolean(opts.active);
      if (prev && opts.onClick !== undefined) {
        spec.handler_id = bindClick(host, opts.onClick);
      }
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [spec.handler_id]);
    },
    unmountChatbarButton: (buttonId) => removeButton(resolveHost(), buttonId),
    addContextMenuItem(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec = {
        item_id: opts.id,
        plugin_id: pluginIdOf(),
        label: opts.label,
        danger: Boolean(opts.danger),
        handler_id: handlerId
      };
      host.gui?.addContextMenuItem(JSON.stringify(spec));
      drawnOn(host).menuItems.set(opts.id, [handlerId]);
    },
    registerSettingsSection(opts) {
      const host = resolveHost();
      const flat = bindTreeHandlers(host, opts.tree);
      const spec = {
        section_id: opts.id,
        plugin_id: pluginIdOf(),
        title: opts.title,
        description: opts.description ?? "",
        root: flat.root,
        nodes: flat.nodes
      };
      host.gui?.registerSettingsSection(JSON.stringify(spec));
      drawnOn(host).sections.set(opts.id, flat.handlers.keys());
    },
    registerSettingsSchema(defs) {
      const host = resolveHost();
      const json = JSON.stringify(defs);
      if (host.settings?.registerSchema) {
        host.settings.registerSchema(json);
      } else {
        host.gui?.registerSettingsSchema?.(json);
      }
    },
    openModal(opts) {
      const host = resolveHost();
      const bodyFlat = bindTreeHandlers(host, opts.body, 1);
      const maxBodyId = bodyFlat.nodes.reduce((max, n) => n.id > max ? n.id : max, 0);
      const footerFlat = opts.footer ? bindTreeHandlers(host, opts.footer, maxBodyId + 1) : null;
      const onCloseId = opts.onClose !== undefined ? bindClick(host, opts.onClose) : null;
      const spec = {
        modal_id: opts.id,
        plugin_id: pluginIdOf(),
        title: opts.title,
        subtitle: opts.subtitle ?? null,
        size: opts.size ?? "md",
        body_root: bodyFlat.root,
        body_nodes: bodyFlat.nodes,
        footer_root: footerFlat ? footerFlat.root : null,
        footer_nodes: footerFlat ? footerFlat.nodes : [],
        on_close: onCloseId
      };
      host.gui?.openModal?.(JSON.stringify(spec));
      drawnOn(host).modals.set(opts.id, [
        ...bodyFlat.handlers.keys(),
        ...footerFlat?.handlers.keys() ?? [],
        onCloseId
      ]);
      return () => closeModal(host, opts.id);
    },
    closeModal: (modalId) => closeModal(resolveHost(), modalId),
    clearAll() {
      const host = resolveHost();
      const { decorators, rules, menuItems, sections, modals } = drawnOn(host);
      for (const decorator of [...decorators])
        decorator.stop();
      host.gui?.clearAll();
      for (const drawn of [rules, menuItems, sections, modals])
        drawn.dropAll();
    }
  };
  const styles = {
    add(styleId, cssSource, layer = 1) {
      const host = resolveHost();
      host.styles.add(styleId, cssSource, layer);
      return () => host.styles.remove(styleId);
    },
    remove: (styleId) => resolveHost().styles.remove(styleId),
    setEnabled: (styleId, enabled) => resolveHost().styles.setEnabled(styleId, enabled)
  };
  const storage = {
    get: (key) => parseJsonOrNull(resolveHost().storage.get(key)),
    set: (key, value, ttlSecs) => resolveHost().storage.set(key, JSON.stringify(value), ttlSecs),
    delete: (key) => resolveHost().storage.delete(key),
    listKeys: (prefix) => parseJsonOrNull(resolveHost().storage.listKeys(prefix)) ?? [],
    bytesUsed: () => resolveHost().storage.bytesUsed()
  };
  const secrets = {
    get: (key) => resolveHost().secrets.get(key) ?? null,
    set: (key, value) => resolveHost().secrets.set(key, value),
    delete: (key) => resolveHost().secrets.delete(key)
  };
  const commands = {
    register(def, handler) {
      const host = resolveHost();
      const full = {
        plugin_id: def.plugin_id ?? pluginIdOf(),
        name: def.name,
        description: def.description,
        options: def.options
      };
      host.commands.register(JSON.stringify(full), (invJson) => {
        const inv = parseJsonOrNull(invJson);
        if (!inv) {
          return JSON.stringify({ ok: false, reply_text: "invalid invocation", send_content: null });
        }
        const args = parseJsonOrNull(inv.args_json) ?? {};
        const out = handler(inv, args);
        if (!out) {
          return JSON.stringify({ ok: true, reply_text: null, send_content: null });
        }
        if (typeof out === "string") {
          return JSON.stringify({ ok: true, reply_text: out, send_content: null });
        }
        return JSON.stringify(out);
      });
      return () => host.commands.unregisterAll();
    },
    unregisterAll: () => resolveHost().commands.unregisterAll()
  };
  const registeredKeybinds = new Map;
  const keybinds = {
    register(def, onPress) {
      const host = resolveHost();
      const full = {
        action_id: def.action_id,
        plugin_id: pluginIdOf(),
        label: def.label,
        shortcut: def.shortcut,
        handler_id: bindClick(host, () => onPress())
      };
      host.keybinds.register(JSON.stringify(full));
      registeredKeybinds.set(full.action_id, full);
      return () => {
        if (registeredKeybinds.get(full.action_id) !== full)
          return;
        registeredKeybinds.delete(full.action_id);
        host.keybinds.unregisterAll();
        for (const other of registeredKeybinds.values())
          host.keybinds.register(JSON.stringify(other));
      };
    },
    unregisterAll() {
      registeredKeybinds.clear();
      resolveHost().keybinds.unregisterAll();
    }
  };
  const chat = {
    moveReply(to, options) {
      const reply = { to, ping: options?.ping ?? true };
      resolveHost().chat.moveReply(JSON.stringify(reply));
    }
  };
  const rpc = {
    setActivity: (activity) => resolveHost().rpc.setActivity(JSON.stringify(activity)),
    clearActivity: () => resolveHost().rpc.clearActivity()
  };
  const notices = {
    show: (level, message, durationMs = 4000) => resolveHost().notices.show(level, message, durationMs),
    info: (message, durationMs) => resolveHost().notices.show("Info", message, durationMs),
    success: (message, durationMs) => resolveHost().notices.show("Success", message, durationMs),
    warning: (message, durationMs) => resolveHost().notices.show("Warning", message, durationMs),
    error: (message, durationMs) => resolveHost().notices.show("Error", message, durationMs)
  };
  return {
    get pluginId() {
      return pluginIdOf();
    },
    capabilities: () => resolveHost().capabilities(),
    log: (level, message) => resolveHost().log(level, message),
    fetch: async (url, options) => parseJsonOrNull(await resolveHost().fetch(url, options ? JSON.stringify(options) : undefined)) ?? { status: 0, headers: {}, body: "" },
    gateway,
    rest,
    net,
    store,
    meta,
    slots,
    gui,
    styles,
    storage,
    secrets,
    commands,
    keybinds,
    chat,
    account: createAccount(() => resolveHost().account, (run) => bindClick(resolveHost(), run)),
    media: createMedia(() => resolveHost().media),
    messages: {
      ...createOutgoing(() => resolveHost().messages),
      ...createLoaded(() => resolveHost().messages)
    },
    timers: createTimers(() => resolveHost().timers),
    voice: createVoice(() => resolveHost().voice),
    rpc,
    notices,
    registerSettingsSchema(defs) {
      const host = resolveHost();
      const json = JSON.stringify(defs);
      if (host.settings?.registerSchema) {
        host.settings.registerSchema(json);
      } else {
        host.gui?.registerSettingsSchema?.(json);
      }
    }
  };
}
var OptionType = {
  BOOLEAN: 0,
  STRING: 1,
  NUMBER: 2,
  BIGINT: 3,
  SELECT: 4,
  SLIDER: 5,
  COMPONENT: 6,
  CUSTOM: 7,
  COLOR: 8,
  KEYBIND: 9,
  SECRET: 10,
  BUTTON: 11
};
function defaultForOption(def) {
  if ("default" in def && def.default !== undefined)
    return def.default;
  if (def.options && def.options.length > 0) {
    const marked = def.options.find((o) => o.default);
    return marked ? marked.value : def.options[0].value;
  }
  switch (def.type) {
    case OptionType.BOOLEAN:
      return false;
    case OptionType.STRING:
    case OptionType.COLOR:
    case OptionType.KEYBIND:
    case OptionType.SECRET:
      return "";
    case OptionType.NUMBER:
    case OptionType.SLIDER:
      return def.min ?? 0;
    default:
      return null;
  }
}
function definePluginSettings(def) {
  const backing = {};
  const listeners = new Set;
  const initDefaults = () => {
    for (const key of Object.keys(def)) {
      backing[key] = defaultForOption(def[key]);
    }
  };
  initDefaults();
  const notify = (key, value) => {
    def[key]?.onChange?.(value);
    for (const listener of listeners) {
      listener(key, value);
    }
  };
  const store = new Proxy(backing, {
    get(target, prop) {
      if (typeof prop === "string")
        return target[prop];
      return;
    },
    set(target, prop, value) {
      if (typeof prop !== "string")
        return false;
      target[prop] = value;
      notify(prop, value);
      return true;
    }
  });
  return {
    def,
    store,
    plain: backing,
    use() {
      return store;
    },
    load(values) {
      if (!values || typeof values !== "object" || Array.isArray(values))
        return;
      for (const [key, value] of Object.entries(values)) {
        if (key in def) {
          backing[key] = value;
        }
      }
    },
    set(key, value) {
      backing[key] = value;
      notify(key, value);
    },
    reset() {
      initDefaults();
      for (const key of Object.keys(def)) {
        notify(key, backing[key]);
      }
    },
    onChange(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    }
  };
}
function optionTypeName(type) {
  switch (type) {
    case OptionType.BOOLEAN:
      return "Boolean";
    case OptionType.STRING:
      return "String";
    case OptionType.NUMBER:
      return "Number";
    case OptionType.BIGINT:
      return "Integer";
    case OptionType.SELECT:
      return "Select";
    case OptionType.SLIDER:
      return "Slider";
    case OptionType.COMPONENT:
      return "Component";
    case OptionType.CUSTOM:
      return "Custom";
    case OptionType.COLOR:
      return "Color";
    case OptionType.KEYBIND:
      return "Keybind";
    case OptionType.SECRET:
      return "Secret";
    case OptionType.BUTTON:
      return "Button";
  }
}
function toPluginSettingDefs(def) {
  return Object.entries(def).map(([key, opt]) => ({
    key,
    label: opt.title ?? key,
    description: opt.description ?? "",
    option_type: optionTypeName(opt.type),
    default_json: JSON.stringify(defaultForOption(opt)),
    choices: (opt.options ?? []).map((o) => ({ label: String(o.label), value: String(o.value) })),
    min: opt.min !== undefined ? opt.min : null,
    max: opt.max !== undefined ? opt.max : null,
    step: opt.step !== undefined ? opt.step : null,
    restart_needed: Boolean(opt.restartNeeded)
  }));
}
function slugifyPluginId(name) {
  return name.replace(/([a-z0-9])([A-Z])/g, "$1-$2").replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-+|-+$/g, "").toLowerCase();
}
function definePlugin(def) {
  const id = def.id ?? slugifyPluginId(def.name);
  let cleanup = null;
  let managedStyleOff = null;
  let activeCtx = null;
  const ensureCtx = (ctx) => {
    if (ctx) {
      activeCtx = ctx;
      return ctx;
    }
    if (activeCtx)
      return activeCtx;
    activeCtx = createSunriseClient(id, id);
    return activeCtx;
  };
  return {
    id,
    name: def.name,
    version: def.version ?? "1.0.0",
    description: def.description,
    authors: def.authors ?? [],
    permissions: def.permissions ?? [],
    subscribedEvents: def.subscribedEvents ?? [],
    settings: def.settings,
    managedStyle: def.managedStyle,
    start(ctx) {
      const client = ensureCtx(ctx);
      if (def.managedStyle) {
        managedStyleOff = client.styles.add(`${id}.managed`, def.managedStyle, 1);
      }
      if (def.settings) {
        client.registerSettingsSchema?.(toPluginSettingDefs(def.settings.def));
      }
      const res = def.start?.(client);
      if (typeof res === "function") {
        cleanup = res;
      }
    },
    stop() {
      if (cleanup) {
        try {
          cleanup();
        } finally {
          cleanup = null;
        }
      }
      if (managedStyleOff) {
        try {
          managedStyleOff();
        } finally {
          managedStyleOff = null;
        }
      }
      def.stop?.();
    },
    onGatewayEvent: def.onGatewayEvent ? (event, ctx) => def.onGatewayEvent(event, ensureCtx(ctx)) : undefined,
    onRestRequest: def.onRestRequest ? (req, ctx) => def.onRestRequest(req, ensureCtx(ctx)) : undefined,
    onRestResponse: def.onRestResponse ? (req, resp, ctx) => def.onRestResponse(req, resp, ensureCtx(ctx)) : undefined,
    onUiEvent: def.onUiEvent ? (handlerId, event, ctx) => def.onUiEvent(handlerId, event, ensureCtx(ctx)) : undefined,
    onCommand: def.onCommand ? (invocation, ctx) => def.onCommand(invocation, ensureCtx(ctx)) : undefined,
    onSettingChange(key, value, ctx) {
      if (def.settings && key in def.settings.def) {
        def.settings.set(key, value);
      }
      def.onSettingChange?.(key, value, ensureCtx(ctx));
    }
  };
}

var cachedHost = null;
var cachedClient = null;
function guiClient() {
  const host = getRawHost();
  if (host !== cachedHost || !cachedClient) {
    cachedHost = host;
    cachedClient = createSunriseClient();
  }
  return cachedClient.gui;
}
var guiFacade = {
  decorate: (prefix, draw, options) => guiClient().decorate(prefix, draw, options),
  replaceStatusDots: (draw) => guiClient().replaceStatusDots(draw),
  canReplaceStatusDots: () => guiClient().canReplaceStatusDots(),
  prepend: (selector, tree, ruleId) => guiClient().prepend(selector, tree, ruleId),
  append: (selector, tree, ruleId) => guiClient().append(selector, tree, ruleId),
  replaceChildren: (selector, tree, ruleId) => guiClient().replaceChildren(selector, tree, ruleId),
  removeChildren: (selector, ruleId) => guiClient().removeChildren(selector, ruleId),
  hide: (selector, ruleId) => guiClient().hide(selector, ruleId),
  patchStyle: (selector, style, ruleId) => guiClient().patchStyle(selector, style, ruleId),
  removeRule: (ruleId) => guiClient().removeRule(ruleId),
  registerSvgAsset: (assetPath, svgSource) => guiClient().registerSvgAsset(assetPath, svgSource),
  registerSvgIcon: (name, svgXml) => guiClient().registerSvgIcon(name, svgXml),
  addChatbarButton: (opts) => guiClient().addChatbarButton(opts),
  removeChatbarButton: (buttonId) => guiClient().removeChatbarButton(buttonId),
  mountChatbarButton: (opts) => guiClient().mountChatbarButton(opts),
  updateChatbarButton: (opts) => guiClient().updateChatbarButton(opts),
  unmountChatbarButton: (buttonId) => guiClient().unmountChatbarButton(buttonId),
  mountTitleBarButton: (opts) => guiClient().mountTitleBarButton(opts),
  updateTitleBarButton: (opts) => guiClient().updateTitleBarButton(opts),
  unmountTitleBarButton: (buttonId) => guiClient().unmountTitleBarButton(buttonId),
  addContextMenuItem: (opts) => guiClient().addContextMenuItem(opts),
  registerSettingsSection: (opts) => guiClient().registerSettingsSection(opts),
  openModal: (opts) => guiClient().openModal(opts),
  closeModal: (modalId) => guiClient().closeModal(modalId),
  clearAll: () => guiClient().clearAll()
};
var ui2 = Object.assign({}, ui, { gui: guiFacade });

var settings = definePluginSettings({
  logDeletes: {
    type: OptionType.BOOLEAN,
    title: "Keep deleted messages",
    description: "They stay in the chat, with a red background.",
    default: true
  },
  logEdits: {
    type: OptionType.BOOLEAN,
    title: "Show earlier versions",
    description: "Edited messages show what they said before.",
    default: true
  },
  ignoreSelf: {
    type: OptionType.BOOLEAN,
    title: "Ignore yourself",
    description: "Leave out your own messages.",
    default: true
  },
  ignoreBots: {
    type: OptionType.BOOLEAN,
    title: "Ignore bots",
    description: "Leave out messages from bots.",
    default: false
  },
  ignored: {
    type: OptionType.STRING,
    title: "Ignored servers and channels",
    description: "Type /ml-ignore in a channel to add or remove it. You can also paste IDs here.",
    default: ""
  }
});
var MAX_MESSAGES = 1000;
var MAX_VERSIONS = 20;
var MAX_TEXT = 1e6;
var ONLY_YOU_CAN_SEE_THIS = 1 << 6;
var BLOCKED = 2;
var idsIn = (text) => text.match(/\d{17,20}/g) ?? [];
function toggleIgnored(id, name) {
  const entries = settings.store.ignored.split(",").map((entry) => entry.trim()).filter(Boolean);
  const others = entries.filter((entry) => !idsIn(entry).includes(id));
  const isNew = others.length === entries.length;
  if (isNew)
    others.push(`${name.replace(/,|\d{17,}/g, " ").trim()} ${id}`);
  settings.set("ignored", others.join(", "));
  return isNew;
}
function readRules(ctx) {
  const me = ctx.store.currentUserId();
  if (me === null) {
    ctx.log("warn", "left out a message, because Discord has not said yet who the user is");
    return () => true;
  }
  const blocked = new Set(ctx.store.getRelationships().filter((person) => person.relationship_type === BLOCKED).map((person) => Number(person.user_id)));
  const { ignoreSelf, ignoreBots } = settings.store;
  const ignored = idsIn(settings.store.ignored);
  const ignoredNumbers = ignored.map(Number);
  return (message, guildId = message.guild_id) => {
    const { author } = message;
    if (((message.flags ?? 0) & ONLY_YOU_CAN_SEE_THIS) !== 0)
      return true;
    if (ignoreSelf && author.id === me || ignoreBots && author.bot || blocked.has(Number(author.id)))
      return true;
    if (ignored.length === 0)
      return false;
    if (ignored.includes(message.channel_id) || guildId !== undefined && ignored.includes(guildId))
      return true;
    const channel = ctx.store.getChannel(message.channel_id);
    if (!channel)
      return guildId === undefined;
    return channel.parent_id !== null && ignoredNumbers.includes(Number(channel.parent_id));
  };
}
function readable(ctx, text) {
  const shown = text.replace(/\|\|[^]+?\|\|/g, "(spoiler)").replace(/<a?:(\w+):\d+>/g, ":$1:").replace(/<@!?(\d+)>/g, (raw, id) => {
    const user = ctx.store.getUser(id);
    return user ? `@${user.global_name ?? user.username}` : raw;
  }).replace(/<#(\d+)>/g, (raw, id) => {
    const name = ctx.store.getChannel(id)?.name;
    return name ? `#${name}` : raw;
  });
  return shown.trim() || "(no text)";
}
function formatTime(timestamp) {
  const at = new Date(timestamp);
  const pad = (n) => String(n).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  if (at.toDateString() === new Date().toDateString())
    return time;
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${time}`;
}
function removeSavedMessages(ctx) {
  const stop = ctx.timers.every(250, () => {
    const keys = ctx.storage.listKeys("ml:");
    for (const key of keys.slice(0, 2))
      ctx.storage.delete(key);
    if (keys.length <= 2)
      stop();
  });
  return stop;
}
var message_logger_default = definePlugin({
  id: "message-logger",
  name: "MessageLogger",
  version: "1.1.0",
  description: "Keeps deleted messages in the chat and shows what edited ones said before.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "GATEWAY_MUTATE", "STORE_READ", "UI_SLOTS", "STORAGE_KV", "COMMANDS"],
  subscribedEvents: ["MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"],
  settings,
  start(ctx) {
    const deleted = new Map;
    const edited = new Map;
    let textLength = 0;
    const drawings = ctx.gui.decorate("message-content-", (id) => {
      const files = deleted.get(id);
      const versions = edited.get(id) ?? [];
      if (!files && versions.length === 0)
        return null;
      const lines = versions.map(({ text, until }) => ui2.text(readable(ctx, text), {
        tooltip: `Before the edit at ${formatTime(until)}`,
        style: { fg: "text-muted", font_size: 14, min_width: 0 }
      }));
      if (files) {
        lines.unshift(ui2.text(["Deleted", ...files].join(" · "), {
          style: { fg: "text-feedback-critical", font_size: 12, min_width: 0 }
        }));
      }
      return {
        tree: ui2.column({ style: { gap: 2, min_width: 0 } }, ...lines),
        style: files ? { bg: "background-feedback-mod-critical", radius: 4 } : null
      };
    });
    const forgetVersions = (id) => {
      for (const { text } of edited.get(id) ?? [])
        textLength -= text.length;
      edited.delete(id);
    };
    const setVersions = (id, versions) => {
      forgetVersions(id);
      edited.set(id, versions.slice(0, MAX_VERSIONS));
      for (const { text } of edited.get(id))
        textLength += text.length;
      for (const oldest of edited.keys()) {
        if (edited.size <= MAX_MESSAGES && textLength <= MAX_TEXT)
          break;
        forgetVersions(oldest);
      }
      drawings.refresh(id);
    };
    const keep = (ids, guildId) => {
      if (!settings.store.logDeletes)
        return;
      const isIgnored = readRules(ctx);
      const kept = ids.filter((id) => {
        const message = ctx.messages.get(id);
        if (!message || isIgnored(message, guildId) || !ctx.messages.keep(id))
          return false;
        deleted.set(id, (message.attachments ?? []).map((file) => file.filename));
        return true;
      });
      for (const oldest of deleted.keys()) {
        if (deleted.size <= MAX_MESSAGES)
          break;
        deleted.delete(oldest);
      }
      if (kept.length > 0)
        drawings.refresh(kept);
    };
    const stops = [
      removeSavedMessages(ctx),
      ctx.gateway.on("MESSAGE_DELETE", (event) => keep([String(event.id)], event.guild_id)),
      ctx.gateway.on("MESSAGE_DELETE_BULK", (event) => keep(event.ids.map(String), event.guild_id)),
      ctx.gateway.on("MESSAGE_UPDATE", (event) => {
        if (!settings.store.logEdits || typeof event.content !== "string")
          return;
        const before = ctx.messages.get(String(event.id));
        if (!before || before.content === event.content || readRules(ctx)(before, event.guild_id))
          return;
        const version = { text: before.content, until: event.edited_timestamp ?? new Date().toISOString() };
        setVersions(before.id, [version, ...edited.get(before.id) ?? []]);
      }),
      ctx.messages.onLoaded((messages) => {
        if (!settings.store.logEdits)
          return;
        const isIgnored = readRules(ctx);
        for (const message of messages) {
          if (!message.edited_timestamp || isIgnored(message))
            continue;
          const versions = ctx.store.getMessageEdits(message.id);
          if (versions.length <= (edited.get(message.id)?.length ?? 0))
            continue;
          setVersions(message.id, versions.map((edit) => ({ text: edit.previous_content, until: edit.edited_at })).reverse());
        }
      }),
      ctx.commands.register({
        name: "ml-ignore",
        description: "Ignore this channel or server in MessageLogger, or stop ignoring it.",
        options: [
          {
            name: "what",
            description: "This channel if you leave it out",
            option_type: "String",
            required: false,
            choices: [
              { name: "channel", value: "channel" },
              { name: "server", value: "server" }
            ]
          }
        ]
      }, ({ channel_id, guild_id }, { what }) => {
        const isServer = what === "server";
        const id = isServer ? guild_id : channel_id;
        if (id === null)
          return { ok: false, reply_text: "This chat is not in a server.", send_content: null };
        const channel = ctx.store.getChannel(id)?.name;
        const name = isServer ? ctx.store.getGuild(id)?.name ?? "this server" : channel ? `#${channel}` : "this chat";
        const reply = toggleIgnored(String(id), name) ? `MessageLogger ignores ${name} from now on.` : `MessageLogger no longer ignores ${name}.`;
        return { ok: true, reply_text: reply, send_content: null };
      }),
      ctx.commands.register({ name: "ml-clear", description: "Remove all deleted messages and earlier versions.", options: [] }, () => {
        const count = new Set([...deleted.keys(), ...edited.keys()]).size;
        ctx.messages.forget();
        for (const id of edited.keys())
          ctx.messages.forget(id);
        deleted.clear();
        edited.clear();
        textLength = 0;
        drawings.refresh();
        const reply = count === 0 ? "There is nothing to clear." : `Cleared ${count} ${count === 1 ? "message" : "messages"}.`;
        return { ok: true, reply_text: reply, send_content: null };
      })
    ];
    return () => {
      for (const stop of stops)
        stop();
      drawings.stop();
      ctx.messages.forget();
    };
  }
});
export {
  settings,
  message_logger_default as default
};
