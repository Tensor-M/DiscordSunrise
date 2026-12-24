function toSnowflake(id) {
  if (id === null || id === undefined)
    return "";
  return String(id);
}
var nextHandlerSeed = 1000;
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
          done?.(JSON.parse(event.Input));
      });
      raw().markAllRead(dms, mutedServers, handlerId);
    }
  };
}

var STATUS_DOT = "avatar-status-";
function createDecorate(host) {
  const client = {
    replaceStatusDots: (draw) => client.decorate(STATUS_DOT, draw),
    canReplaceStatusDots: () => host.raw().canReplaceStatusDots(),
    decorate(prefix, draw, options) {
      const handlerId = allocateHandlerId();
      const drawOne = (id) => {
        try {
          const drawing = draw(id);
          const { tree = null, style = null } = drawing && "tag" in drawing ? { tree: drawing } : drawing ?? {};
          const { root, nodes } = host.flatten(tree);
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
        if (typeof event !== "object" || !("Submit" in event))
          return;
        const ids = JSON.parse(event.Submit);
        host.raw().setDecorations(handlerId, JSON.stringify(ids.map(drawOne)));
      });
      host.raw().addDecorator(prefix, handlerId, options?.beside);
      return {
        refresh(id) {
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw().refreshDecorations(handlerId, ids);
        },
        stop: () => host.raw().removeDecorator(handlerId)
      };
    }
  };
  return client;
}

function createLoaded(raw) {
  return {
    loaded: (channelId) => JSON.parse(raw().loaded(channelId)),
    get: (id) => JSON.parse(raw().get(id) ?? "null"),
    keep: (id) => raw().keep(id),
    forget: (id) => raw().forget(id),
    onLoaded(handler) {
      const host = raw();
      const id = host.onLoaded((messagesJson) => handler(JSON.parse(messagesJson)));
      return () => host.offLoaded(id);
    }
  };
}

var REPEAT_MODES = ["off", "one", "all"];
function createMedia(raw) {
  const current = (app) => {
    const json = raw().current(app);
    return json ? JSON.parse(json) : null;
  };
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
        const message = JSON.parse(messageJson);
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
    listPresences: (userIds) => JSON.parse(host.raw().listPresences(userIds && JSON.stringify(userIds.map(String)))),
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
  const mounted = new Map;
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
    mounted.set(button.button_id, button);
    raw()?.addTitleBarButton(JSON.stringify(button));
  };
  const unmount = (buttonId) => {
    mounted.delete(buttonId);
    raw()?.removeTitleBarButton(buttonId);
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
      const button = mounted.get(opts.id);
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
        onChange?.(JSON.parse(raw().boosts()));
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
function hasRawHost() {
  if (hostOverride)
    return true;
  const g = globalThis;
  return Boolean(g.__sunrise_host);
}
function parseJsonOrNull(raw) {
  if (raw === null || raw === undefined || raw === "")
    return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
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
    isMessageDeleted: (id) => resolveHost().store.isMessageDeleted(toSnowflake(id)),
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
  const slots = {
    mount(slotId, targetId, tree, opts) {
      const host = resolveHost();
      const flat = flattenTree(tree);
      for (const [handlerId, callback] of flat.handlers.entries()) {
        host.slots.onEvent(handlerId, (eventJson) => {
          const event = parseJsonOrNull(eventJson) ?? "Click";
          callback(event);
        });
      }
      const sf = toSnowflake(targetId);
      const intrinsicJson = opts?.intrinsicSize ? JSON.stringify(opts.intrinsicSize) : undefined;
      host.slots.mount(slotId, sf, JSON.stringify(flat.nodes), intrinsicJson, opts?.scrollPolicy ?? "Reserve");
      return () => host.slots.unmount(slotId, sf);
    },
    mountTemplate(slotId, def) {
      const host = resolveHost();
      let onClickId = null;
      if (typeof def.onClick === "number") {
        onClickId = def.onClick;
      } else if (typeof def.onClick === "function") {
        onClickId = allocateHandlerId();
        const cb = def.onClick;
        host.slots.onEvent(onClickId, (eventJson) => {
          cb(parseJsonOrNull(eventJson) ?? "Click");
        });
      }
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
      return () => host.slots.unmount(slotId);
    },
    unmount: (slotId, targetId) => resolveHost().slots.unmount(slotId, targetId !== undefined ? toSnowflake(targetId) : undefined),
    status: (slotId) => resolveHost().slots.status(slotId),
    onEvent(handlerId, handler) {
      resolveHost().slots.onEvent(handlerId, (eventJson) => {
        handler(parseJsonOrNull(eventJson) ?? "Click");
      });
    }
  };
  let nextRuleSeq = 1;
  const makeRuleId = (prefix, provided) => provided ?? `${pluginIdOf()}:${prefix}:${nextRuleSeq++}`;
  const bindTreeHandlers = (host, tree, startId = 1) => {
    const flat = flattenTree(tree, startId);
    for (const [handlerId, callback] of flat.handlers.entries()) {
      host.slots.onEvent(handlerId, (eventJson) => {
        callback(parseJsonOrNull(eventJson) ?? "Click");
      });
    }
    return flat;
  };
  const bindClick = (host, onClick) => {
    if (typeof onClick === "number")
      return onClick;
    const id = allocateHandlerId();
    if (typeof onClick === "function") {
      host.slots.onEvent(id, (eventJson) => {
        onClick(parseJsonOrNull(eventJson) ?? "Click");
      });
    }
    return id;
  };
  const mountedButtons = new Map;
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
  const gui = {
    ...createTitleBar(() => resolveHost().gui, {
      pluginId: pluginIdOf,
      bindClick: (onClick) => bindClick(resolveHost(), onClick),
      setIcon: applyIconRef
    }),
    ...createDecorate({
      raw: () => resolveHost().gui,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      flatten: (tree) => bindTreeHandlers(resolveHost(), tree),
      logError: (message) => resolveHost().log("error", message)
    }),
    prepend(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("prepend", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.prepend(id, selector, JSON.stringify(flat.nodes));
      return () => host.gui?.removeRule(id);
    },
    append(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("append", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.append(id, selector, JSON.stringify(flat.nodes));
      return () => host.gui?.removeRule(id);
    },
    replaceChildren(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("replace", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.replaceChildren(id, selector, JSON.stringify(flat.nodes));
      return () => host.gui?.removeRule(id);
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
    removeRule(ruleId) {
      resolveHost().gui?.removeRule(ruleId);
    },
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
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      return () => {
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      };
    },
    removeChatbarButton(buttonId) {
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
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
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      return () => {
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      };
    },
    updateChatbarButton(opts) {
      const host = resolveHost();
      const prev = mountedButtons.get(opts.id);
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
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
    },
    unmountChatbarButton(buttonId) {
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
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
      return () => host.gui?.closeModal?.(opts.id);
    },
    closeModal(modalId) {
      resolveHost().gui?.closeModal?.(modalId);
    },
    clearAll() {
      resolveHost().gui?.clearAll();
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
    fetch: async (url, options) => JSON.parse(await resolveHost().fetch(url, options ? JSON.stringify(options) : undefined)),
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

var guiFacade = {
  decorate: (prefix, draw, options) => createSunriseClient().gui.decorate(prefix, draw, options),
  replaceStatusDots: (draw) => createSunriseClient().gui.replaceStatusDots(draw),
  canReplaceStatusDots: () => createSunriseClient().gui.canReplaceStatusDots(),
  prepend: (selector, tree, ruleId) => createSunriseClient().gui.prepend(selector, tree, ruleId),
  append: (selector, tree, ruleId) => createSunriseClient().gui.append(selector, tree, ruleId),
  replaceChildren: (selector, tree, ruleId) => createSunriseClient().gui.replaceChildren(selector, tree, ruleId),
  removeChildren: (selector, ruleId) => createSunriseClient().gui.removeChildren(selector, ruleId),
  hide: (selector, ruleId) => createSunriseClient().gui.hide(selector, ruleId),
  patchStyle: (selector, style, ruleId) => createSunriseClient().gui.patchStyle(selector, style, ruleId),
  removeRule: (ruleId) => createSunriseClient().gui.removeRule(ruleId),
  registerSvgAsset: (assetPath, svgSource) => createSunriseClient().gui.registerSvgAsset(assetPath, svgSource),
  registerSvgIcon: (name, svgXml) => createSunriseClient().gui.registerSvgIcon(name, svgXml),
  addChatbarButton: (opts) => createSunriseClient().gui.addChatbarButton(opts),
  removeChatbarButton: (buttonId) => createSunriseClient().gui.removeChatbarButton(buttonId),
  mountChatbarButton: (opts) => createSunriseClient().gui.mountChatbarButton(opts),
  updateChatbarButton: (opts) => createSunriseClient().gui.updateChatbarButton(opts),
  unmountChatbarButton: (buttonId) => createSunriseClient().gui.unmountChatbarButton(buttonId),
  mountTitleBarButton: (opts) => createSunriseClient().gui.mountTitleBarButton(opts),
  updateTitleBarButton: (opts) => createSunriseClient().gui.updateTitleBarButton(opts),
  unmountTitleBarButton: (buttonId) => createSunriseClient().gui.unmountTitleBarButton(buttonId),
  addContextMenuItem: (opts) => createSunriseClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts) => createSunriseClient().gui.registerSettingsSection(opts),
  openModal: (opts) => createSunriseClient().gui.openModal(opts),
  closeModal: (modalId) => createSunriseClient().gui.closeModal(modalId),
  clearAll: () => createSunriseClient().gui.clearAll()
};
var ui2 = Object.assign({}, ui, { gui: guiFacade });

var preSendListeners = [];
var preEditListeners = [];
function slotRegistry(slotId) {
  const entries = new Map;
  return {
    add(id, render, opts) {
      entries.set(id, { id, render, ...opts });
      if (opts?.targetId !== undefined) {
        const node = render({ id, targetId: opts.targetId });
        createSunriseClient().slots.mount(slotId, opts.targetId, node, {
          intrinsicSize: opts.intrinsicSize,
          scrollPolicy: opts.scrollPolicy
        });
      }
      return () => {
        entries.delete(id);
        createSunriseClient().slots.unmount(slotId, opts?.targetId);
      };
    },
    remove(id) {
      const prev = entries.get(id);
      entries.delete(id);
      createSunriseClient().slots.unmount(slotId, prev?.targetId);
    },
    list() {
      return Array.from(entries.values());
    },
    renderAll(targetId, props = {}) {
      const results = [];
      for (const entry of entries.values()) {
        const node = entry.render({ ...props, targetId });
        if (node) {
          results.push(node);
          createSunriseClient().slots.mount(slotId, targetId, node, {
            intrinsicSize: entry.intrinsicSize,
            scrollPolicy: entry.scrollPolicy
          });
        }
      }
      return results;
    }
  };
}
var MessageEvents = {
  addPreSendListener(listener) {
    preSendListeners.push(listener);
    return () => MessageEvents.removePreSendListener(listener);
  },
  removePreSendListener(listener) {
    const idx = preSendListeners.indexOf(listener);
    if (idx >= 0)
      preSendListeners.splice(idx, 1);
  },
  addPreEditListener(listener) {
    preEditListeners.push(listener);
    return () => MessageEvents.removePreEditListener(listener);
  },
  removePreEditListener(listener) {
    const idx = preEditListeners.indexOf(listener);
    if (idx >= 0)
      preEditListeners.splice(idx, 1);
  },
  runPreSend(channelId, message) {
    for (const listener of preSendListeners) {
      const res = listener(channelId, message);
      if (res?.cancel)
        return false;
    }
    return true;
  },
  runPreEdit(channelId, messageId, message) {
    for (const listener of preEditListeners) {
      const res = listener(channelId, messageId, message);
      if (res?.cancel)
        return false;
    }
    return true;
  }
};
var Gui = {
  prepend: (selector, tree, ruleId) => createSunriseClient().gui.prepend(selector, tree, ruleId),
  append: (selector, tree, ruleId) => createSunriseClient().gui.append(selector, tree, ruleId),
  replaceChildren: (selector, tree, ruleId) => createSunriseClient().gui.replaceChildren(selector, tree, ruleId),
  removeChildren: (selector, ruleId) => createSunriseClient().gui.removeChildren(selector, ruleId),
  hide: (selector, ruleId) => createSunriseClient().gui.hide(selector, ruleId),
  removeRule: (ruleId) => createSunriseClient().gui.removeRule(ruleId),
  registerSvgAsset: (assetPath, svgSource) => createSunriseClient().gui.registerSvgAsset(assetPath, svgSource),
  addChatbarButton: (opts) => createSunriseClient().gui.addChatbarButton(opts),
  addContextMenuItem: (opts) => createSunriseClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts) => createSunriseClient().gui.registerSettingsSection(opts),
  openModal: (opts) => createSunriseClient().gui.openModal(opts),
  closeModal: (modalId) => createSunriseClient().gui.closeModal(modalId)
};
function openModal(opts) {
  return createSunriseClient().gui.openModal(opts);
}
function closeModal(modalId) {
  createSunriseClient().gui.closeModal(modalId);
}
function closeAllModals() {
  createSunriseClient().gui.closeModal();
}
var Forms = {
  FormTitle: (title) => ui2.text(title, { style: { fontSize: 16, fontWeight: 700 } }),
  FormText: (text) => ui2.text(text, { style: { fontSize: 13 } }),
  FormSection: (props, ...children) => ui2.card(props, ...children),
  FormDivider: () => ui2.divider(),
  FormSwitch: (props) => ui2.switch(props),
  FormCheckbox: (props) => ui2.checkbox(props),
  FormRadio: (props) => ui2.radio(props),
  FormSelect: (props) => ui2.select(props),
  FormSlider: (props) => ui2.slider(props),
  FormButton: (props) => ui2.button(props),
  FormTextInput: (props) => ui2.textInput(props),
  FormTabs: (props) => ui2.tabs(props),
  FormProgress: (props) => ui2.progress(props),
  FormSpinner: (props) => ui2.spinner(props),
  FormMarkdown: (content, props) => ui2.markdown(content, props)
};
var MessageDecorations = slotRegistry("message.time");
var MessageAccessories = slotRegistry("message.accessory");
var MessagePopover = slotRegistry("message.popover");
var ChatButtons = slotRegistry("chatbar.button");
var HeaderBar = slotRegistry("headerbar.action");
var MemberListDecorators = slotRegistry("member_list.decorator");
var ChannelListDecorators = slotRegistry("channel_list.decorator");
var UserArea = {
  panels: slotRegistry("user_area.panel"),
  buttons: slotRegistry("user_area.button")
};
var ServerList = slotRegistry("server_list.item");
var Badges = slotRegistry("profile.badge");
var contextMenuHandlers = new Map;
var ContextMenu = {
  addContextMenuPatch(navId, patch) {
    const list = contextMenuHandlers.get(navId) ?? [];
    list.push(patch);
    contextMenuHandlers.set(navId, list);
    return () => ContextMenu.removeContextMenuPatch(navId, patch);
  },
  removeContextMenuPatch(navId, patch) {
    const list = contextMenuHandlers.get(navId);
    if (!list)
      return;
    const idx = list.indexOf(patch);
    if (idx >= 0)
      list.splice(idx, 1);
  },
  build(navId, base = [], data = {}) {
    const patches = contextMenuHandlers.get(navId) ?? [];
    let current = base.slice();
    for (const patch of patches) {
      const next = patch(current, data);
      if (Array.isArray(next))
        current = next;
    }
    return current;
  }
};
function mapOptionType(type) {
  if (typeof type === "string")
    return type;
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
var Commands = {
  registerCommand(cmd, pluginId) {
    const options = (cmd.options ?? []).map((opt) => ({
      name: opt.name,
      description: opt.description,
      option_type: mapOptionType(opt.type),
      required: Boolean(opt.required),
      choices: opt.choices?.map((choice) => ({
        name: choice.displayName ?? choice.label ?? choice.name,
        value: choice.value
      }))
    }));
    return createSunriseClient(pluginId).commands.register({
      plugin_id: pluginId,
      name: cmd.name,
      description: cmd.description,
      options
    }, (invocation, rawArgs) => {
      const argList = Object.entries(rawArgs).map(([name, value]) => ({ name, value }));
      const out = cmd.execute(argList, {
        channelId: invocation.channel_id !== null ? String(invocation.channel_id) : null,
        guildId: invocation.guild_id !== null ? String(invocation.guild_id) : null,
        invocation
      });
      if (!out)
        return { ok: true, reply_text: null, send_content: null };
      if (typeof out === "string")
        return { ok: true, reply_text: out, send_content: null };
      return out;
    });
  },
  unregisterAll(pluginId) {
    createSunriseClient(pluginId).commands.unregisterAll();
  }
};
var Styles = {
  enableStyle(id, css, layer = 1) {
    return createSunriseClient().styles.add(id, css, layer);
  },
  disableStyle(id) {
    createSunriseClient().styles.remove(id);
  },
  toggleStyle(id, enabled) {
    createSunriseClient().styles.setEnabled(id, enabled);
  }
};
var DataStore = {
  async get(key) {
    return createSunriseClient().storage.get(key);
  },
  async set(key, value, ttlSecs) {
    createSunriseClient().storage.set(key, value, ttlSecs);
  },
  async del(key) {
    createSunriseClient().storage.delete(key);
  },
  async keys(prefix) {
    return createSunriseClient().storage.listKeys(prefix);
  }
};
var Notices = {
  showNotice(message, level = "Info", durationMs = 4000) {
    createSunriseClient().notices.show(level, message, durationMs);
  },
  popNotice() {
    return;
  }
};
var MessageUpdater = {
  updateMessage(channelId, messageId) {
    const msg = createSunriseClient().store.getMessage(messageId);
    if (!msg)
      return;
    createSunriseClient().gateway.replay("MESSAGE_UPDATE", {
      ...msg,
      id: String(msg.id),
      channel_id: String(channelId)
    });
  }
};

function definePlugin2(def) {
  const disposers = [];
  const authors = (def.authors ?? []).map((a) => typeof a === "string" ? a : a.name);
  return definePlugin({
    name: def.name,
    description: def.description,
    authors,
    permissions: def.permissions ?? ["STORE_READ", "UI_SLOTS", "STYLESHEETS", "COMMANDS", "STORAGE_KV"],
    settings: def.settings,
    managedStyle: def.managedStyle,
    start(ctx) {
      if (def.commands) {
        for (const cmd of def.commands) {
          disposers.push(Commands.registerCommand(cmd, ctx.pluginId));
        }
      }
      if (def.contextMenus) {
        for (const [navId, patch] of Object.entries(def.contextMenus)) {
          disposers.push(ContextMenu.addContextMenuPatch(navId, patch));
        }
      }
      if (def.renderMessageAccessory) {
        disposers.push(MessageAccessories.add(ctx.pluginId, def.renderMessageAccessory));
      }
      if (def.renderMessageDecoration) {
        disposers.push(MessageDecorations.add(ctx.pluginId, def.renderMessageDecoration));
      }
      if (def.renderMessagePopoverButton) {
        disposers.push(MessagePopover.add(ctx.pluginId, def.renderMessagePopoverButton));
      }
      if (def.renderChatBarButton) {
        disposers.push(ChatButtons.add(ctx.pluginId, def.renderChatBarButton));
      }
      if (def.renderHeaderBarButton) {
        disposers.push(HeaderBar.add(ctx.pluginId, def.renderHeaderBarButton));
      }
      if (def.renderUserAreaButton) {
        disposers.push(UserArea.buttons.add(ctx.pluginId, def.renderUserAreaButton));
      }
      if (def.renderUserAreaPanel) {
        disposers.push(UserArea.panels.add(ctx.pluginId, def.renderUserAreaPanel));
      }
      if (def.renderServerListItem) {
        disposers.push(ServerList.add(ctx.pluginId, def.renderServerListItem));
      }
      if (def.badges) {
        for (const badge of def.badges) {
          disposers.push(Badges.add(badge.id, badge.render));
        }
      }
      const ret = def.start?.(ctx);
      if (typeof ret === "function") {
        disposers.push(ret);
      }
    },
    stop() {
      while (disposers.length > 0) {
        const fn = disposers.pop();
        fn?.();
      }
      def.stop?.();
    }
  });
}
var Devs = {
  sunrise: { name: "Sunrise", id: 100000000000000001n },
  compat: { name: "Compat", id: 100000000000000002n },
  community: { name: "Community", id: 100000000000000003n }
};
function makeDev(name, id) {
  return { name, id: typeof id === "bigint" ? id : BigInt(id) };
}
var MAX_MESSAGES_PER_CHANNEL = 100;
var MAX_CACHED_CHANNELS = 100;
var MAX_KNOWN_GUILDS = 500;
var MAX_KNOWN_USERS = 1000;
var ADMINISTRATOR_PERMISSION = 1n << 3n;
var ALL_PERMISSIONS = (1n << 64n) - 1n;
var selectedChannelId = null;
var selectedGuildId = null;
var lastSelectedGuildId = null;
var channelMessageCache = new Map;
var knownGuildIds = new Set;
var knownUserIds = new Set;
var allStoreListeners = [];
function registerStoreListeners() {
  const listeners = new Set;
  const registry = {
    addChangeListener(listener) {
      if (typeof listener === "function") {
        listeners.add(listener);
      }
    },
    removeChangeListener(listener) {
      listeners.delete(listener);
    },
    emitChange() {
      for (const listener of [...listeners]) {
        listener();
      }
    },
    clear() {
      listeners.clear();
    }
  };
  allStoreListeners.push(registry);
  return registry;
}
var userStoreListeners = registerStoreListeners();
var guildStoreListeners = registerStoreListeners();
var channelStoreListeners = registerStoreListeners();
var guildMemberStoreListeners = registerStoreListeners();
var messageStoreListeners = registerStoreListeners();
var voiceStateStoreListeners = registerStoreListeners();
var presenceStoreListeners = registerStoreListeners();
var relationshipStoreListeners = registerStoreListeners();
var selectedChannelStoreListeners = registerStoreListeners();
var selectedGuildStoreListeners = registerStoreListeners();
var readStateStoreListeners = registerStoreListeners();
var typingStoreListeners = registerStoreListeners();
var permissionStoreListeners = registerStoreListeners();
function safeClient() {
  return hasRawHost() ? createSunriseClient() : null;
}
function normalizeId(id) {
  if (id === null || id === undefined)
    return null;
  const str = String(id).trim();
  return str.length > 0 ? str : null;
}
function addBoundedSet(set, value, limit) {
  if (set.has(value))
    return false;
  set.add(value);
  while (set.size > limit) {
    const oldest = set.values().next().value;
    if (oldest === undefined)
      break;
    set.delete(oldest);
  }
  return true;
}
function parsePermissionBits(raw) {
  if (typeof raw === "bigint") {
    return raw >= 0n ? raw : 0n;
  }
  if (typeof raw === "number") {
    return Number.isFinite(raw) && Number.isInteger(raw) && raw >= 0 ? BigInt(raw) : 0n;
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!/^\d+$/.test(trimmed))
      return 0n;
    try {
      return BigInt(trimmed);
    } catch {
      return 0n;
    }
  }
  return 0n;
}
function setSelectedContext(guildId, channelId) {
  const nextGuild = normalizeId(guildId);
  const nextChannel = normalizeId(channelId);
  const guildChanged = nextGuild !== selectedGuildId;
  const channelChanged = nextChannel !== selectedChannelId;
  selectedGuildId = nextGuild;
  if (nextGuild !== null) {
    lastSelectedGuildId = nextGuild;
  }
  selectedChannelId = nextChannel;
  if (guildChanged) {
    selectedGuildStoreListeners.emitChange();
  }
  if (channelChanged || guildChanged) {
    selectedChannelStoreListeners.emitChange();
  }
}
function indexMessage(message) {
  if (!message)
    return;
  const ch = normalizeId(message.channel_id);
  if (!ch)
    return;
  const existing = channelMessageCache.get(ch) ?? [];
  const msgId = normalizeId(message.id);
  const idx = msgId ? existing.findIndex((m) => normalizeId(m.id) === msgId) : -1;
  if (idx >= 0) {
    existing[idx] = message;
  } else {
    existing.push(message);
    if (existing.length > MAX_MESSAGES_PER_CHANNEL) {
      existing.splice(0, existing.length - MAX_MESSAGES_PER_CHANNEL);
    }
  }
  channelMessageCache.set(ch, existing);
  while (channelMessageCache.size > MAX_CACHED_CHANNELS) {
    const oldestChannel = channelMessageCache.keys().next().value;
    if (oldestChannel === undefined)
      break;
    channelMessageCache.delete(oldestChannel);
  }
  messageStoreListeners.emitChange();
  if (message.guild_id != null) {
    const gId = normalizeId(message.guild_id);
    if (gId && addBoundedSet(knownGuildIds, gId, MAX_KNOWN_GUILDS)) {
      guildStoreListeners.emitChange();
    }
  }
  const authorId = normalizeId(message.author_id);
  if (authorId && addBoundedSet(knownUserIds, authorId, MAX_KNOWN_USERS)) {
    userStoreListeners.emitChange();
  }
}
function indexGuildId(guildId) {
  const gId = normalizeId(guildId);
  if (!gId)
    return;
  if (addBoundedSet(knownGuildIds, gId, MAX_KNOWN_GUILDS)) {
    guildStoreListeners.emitChange();
  }
}
function indexUserId(userId) {
  const uId = normalizeId(userId);
  if (!uId)
    return;
  if (addBoundedSet(knownUserIds, uId, MAX_KNOWN_USERS)) {
    userStoreListeners.emitChange();
  }
}
function resetCompatStoreState() {
  selectedChannelId = null;
  selectedGuildId = null;
  lastSelectedGuildId = null;
  channelMessageCache.clear();
  knownGuildIds.clear();
  knownUserIds.clear();
  for (const reg of allStoreListeners) {
    reg.clear();
  }
}
var UserStore = {
  getCurrentUser() {
    const c = safeClient();
    if (!c)
      return null;
    const id = normalizeId(c.store.currentUserId());
    return id ? c.store.getUser(id) : null;
  },
  getUser(id) {
    const uId = normalizeId(id);
    if (!uId)
      return null;
    const c = safeClient();
    return c ? c.store.getUser(uId) : null;
  },
  getUsers() {
    const c = safeClient();
    if (!c)
      return {};
    const out = {};
    for (const id of knownUserIds) {
      const user = c.store.getUser(id);
      if (user)
        out[id] = user;
    }
    const selfId = normalizeId(c.store.currentUserId());
    if (selfId) {
      const self = c.store.getUser(selfId);
      if (self)
        out[selfId] = self;
    }
    return out;
  },
  addChangeListener: userStoreListeners.addChangeListener,
  removeChangeListener: userStoreListeners.removeChangeListener
};
var GuildStore = {
  getGuild(id) {
    const gId = normalizeId(id);
    if (!gId)
      return null;
    const c = safeClient();
    return c ? c.store.getGuild(gId) : null;
  },
  getGuilds() {
    const c = safeClient();
    if (!c)
      return {};
    const out = {};
    for (const id of knownGuildIds) {
      const guild = c.store.getGuild(id);
      if (guild)
        out[id] = guild;
    }
    return out;
  },
  getRoles(guildId) {
    const gId = normalizeId(guildId);
    if (!gId)
      return {};
    const c = safeClient();
    return c ? c.store.getGuild(gId)?.roles ?? {} : {};
  },
  getRole(guildId, roleId) {
    const gId = normalizeId(guildId);
    const rId = normalizeId(roleId);
    if (!gId || !rId)
      return null;
    const c = safeClient();
    if (!c)
      return null;
    const roles = c.store.getGuild(gId)?.roles;
    if (!roles)
      return null;
    return roles[rId] ?? null;
  },
  addChangeListener: guildStoreListeners.addChangeListener,
  removeChangeListener: guildStoreListeners.removeChangeListener
};
var ChannelStore = {
  getChannel(id) {
    const chId = normalizeId(id);
    if (!chId)
      return null;
    const c = safeClient();
    return c ? c.store.getChannel(chId) : null;
  },
  getDMFromUserId(userId) {
    const target = normalizeId(userId);
    if (!target)
      return null;
    const c = safeClient();
    if (!c)
      return null;
    for (const id of channelMessageCache.keys()) {
      const ch = c.store.getChannel(id);
      if (ch && ch.guild_id === null && ch.name === target)
        return ch;
    }
    return null;
  },
  addChangeListener: channelStoreListeners.addChangeListener,
  removeChangeListener: channelStoreListeners.removeChangeListener
};
var GuildMemberStore = {
  getMember(guildId, userId) {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId)
      return null;
    const c = safeClient();
    return c ? c.store.getMember(gId, uId) : null;
  },
  getNick(guildId, userId) {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId)
      return null;
    const c = safeClient();
    return c ? c.store.getMember(gId, uId)?.nick ?? null : null;
  },
  getSelfMember(guildId) {
    const gId = normalizeId(guildId);
    if (!gId)
      return null;
    const c = safeClient();
    if (!c)
      return null;
    const selfId = normalizeId(c.store.currentUserId());
    if (!selfId)
      return null;
    return c.store.getMember(gId, selfId);
  },
  getMemberHighestRole(guildId, userId) {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId)
      return null;
    const c = safeClient();
    if (!c)
      return null;
    const guild = c.store.getGuild(gId);
    const member = c.store.getMember(gId, uId);
    if (!guild || !member || !guild.roles || !Array.isArray(member.roles))
      return null;
    let best = null;
    for (const roleId of member.roles) {
      const rId = normalizeId(roleId);
      if (!rId)
        continue;
      const role = guild.roles[rId];
      if (!role)
        continue;
      if (!best || role.position > best.position) {
        best = role;
      }
    }
    return best;
  },
  addChangeListener: guildMemberStoreListeners.addChangeListener,
  removeChangeListener: guildMemberStoreListeners.removeChangeListener
};
var MessageStore = {
  getMessage(_channelId, messageId) {
    const mId = normalizeId(messageId);
    if (!mId)
      return null;
    const c = safeClient();
    return c ? c.store.getMessage(mId) : null;
  },
  getMessages(channelId) {
    const chId = normalizeId(channelId);
    if (!chId)
      return [];
    const list = channelMessageCache.get(chId);
    return list ? [...list] : [];
  },
  isDeleted(messageId) {
    const mId = normalizeId(messageId);
    if (!mId)
      return false;
    const c = safeClient();
    return c ? c.store.isMessageDeleted(mId) : false;
  },
  getEdits(messageId) {
    const mId = normalizeId(messageId);
    if (!mId)
      return [];
    const c = safeClient();
    return c ? c.store.getMessageEdits(mId) : [];
  },
  addChangeListener: messageStoreListeners.addChangeListener,
  removeChangeListener: messageStoreListeners.removeChangeListener
};
var VoiceStateStore = {
  getVoiceStateForUser(userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return null;
    const c = safeClient();
    return c ? c.store.getVoiceState(uId) : null;
  },
  getVoiceState(_guildId, userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return null;
    const c = safeClient();
    return c ? c.store.getVoiceState(uId) : null;
  },
  isInChannel(userId, channelId) {
    const uId = normalizeId(userId);
    const chId = normalizeId(channelId);
    if (!uId || !chId)
      return false;
    const c = safeClient();
    if (!c)
      return false;
    const vs = c.store.getVoiceState(uId);
    return Boolean(vs && vs.channel_id != null && normalizeId(vs.channel_id) === chId);
  },
  addChangeListener: voiceStateStoreListeners.addChangeListener,
  removeChangeListener: voiceStateStoreListeners.removeChangeListener
};
var PresenceStore = {
  getPresence(userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return null;
    const c = safeClient();
    return c ? c.store.getPresence(uId) : null;
  },
  getStatus(userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return "offline";
    const c = safeClient();
    return c ? c.store.getPresence(uId)?.status ?? "offline" : "offline";
  },
  getClientStatus(userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return {};
    const c = safeClient();
    if (!c)
      return {};
    const p = c.store.getPresence(uId);
    if (!p)
      return {};
    const out = {};
    if (p.desktop_status)
      out.desktop = p.desktop_status;
    if (p.mobile_status)
      out.mobile = p.mobile_status;
    if (p.web_status)
      out.web = p.web_status;
    if (p.embedded_status)
      out.embedded = p.embedded_status;
    if (p.vr_status)
      out.vr = p.vr_status;
    return out;
  },
  getActivities(userId) {
    const uId = normalizeId(userId);
    if (!uId)
      return [];
    const c = safeClient();
    if (!c)
      return [];
    const activities = c.store.getPresence(uId)?.activities;
    return Array.isArray(activities) ? activities : [];
  },
  addChangeListener: presenceStoreListeners.addChangeListener,
  removeChangeListener: presenceStoreListeners.removeChangeListener
};
var RelationshipStore = {
  getRelationships() {
    const c = safeClient();
    return c ? c.store.getRelationships() : [];
  },
  getRelationshipType(userId) {
    const target = normalizeId(userId);
    if (!target)
      return 0;
    const c = safeClient();
    if (!c)
      return 0;
    const rel = c.store.getRelationships().find((r) => normalizeId(r.user_id) === target);
    return rel ? rel.relationship_type : 0;
  },
  isFriend(userId) {
    return RelationshipStore.getRelationshipType(userId) === 1;
  },
  isBlocked(userId) {
    return RelationshipStore.getRelationshipType(userId) === 2;
  },
  getFriendIDs() {
    const c = safeClient();
    if (!c)
      return [];
    return c.store.getRelationships().filter((r) => r.relationship_type === 1 && normalizeId(r.user_id) !== null).map((r) => String(r.user_id));
  },
  addChangeListener: relationshipStoreListeners.addChangeListener,
  removeChangeListener: relationshipStoreListeners.removeChangeListener
};
var SelectedChannelStore = {
  getChannelId() {
    return selectedChannelId;
  },
  getCurrentlySelectedChannelId() {
    return selectedChannelId;
  },
  getGuildId() {
    return selectedGuildId;
  },
  getVoiceChannelId() {
    const c = safeClient();
    if (!c)
      return null;
    const selfId = normalizeId(c.store.currentUserId());
    if (!selfId)
      return null;
    const vs = c.store.getVoiceState(selfId);
    return vs?.channel_id != null ? normalizeId(vs.channel_id) : null;
  },
  addChangeListener: selectedChannelStoreListeners.addChangeListener,
  removeChangeListener: selectedChannelStoreListeners.removeChangeListener
};
var SelectedGuildStore = {
  getGuildId() {
    return selectedGuildId;
  },
  getLastSelectedGuildId() {
    return lastSelectedGuildId;
  },
  addChangeListener: selectedGuildStoreListeners.addChangeListener,
  removeChangeListener: selectedGuildStoreListeners.removeChangeListener
};
var ReadStateStore = {
  getReadState(channelId) {
    const chId = normalizeId(channelId);
    if (!chId)
      return null;
    const c = safeClient();
    return c ? c.store.getReadState(chId) : null;
  },
  getMentionCount(channelId) {
    const chId = normalizeId(channelId);
    if (!chId)
      return 0;
    const c = safeClient();
    return c ? c.store.getReadState(chId)?.mention_count ?? 0 : 0;
  },
  addChangeListener: readStateStoreListeners.addChangeListener,
  removeChangeListener: readStateStoreListeners.removeChangeListener
};
var TypingStore = {
  getTypingUsers(channelId) {
    const chId = normalizeId(channelId);
    if (!chId)
      return [];
    const c = safeClient();
    return c ? c.store.getTyping(chId) : [];
  },
  isTyping(channelId, userId) {
    const chId = normalizeId(channelId);
    const target = normalizeId(userId);
    if (!chId || !target)
      return false;
    const c = safeClient();
    if (!c)
      return false;
    return c.store.getTyping(chId).some((t) => normalizeId(t.user_id) === target);
  },
  addChangeListener: typingStoreListeners.addChangeListener,
  removeChangeListener: typingStoreListeners.removeChangeListener
};
function resolvePermissionGuild(c, context) {
  if (context === null || context === undefined)
    return null;
  if (typeof context === "string" || typeof context === "number") {
    const id = normalizeId(context);
    if (!id)
      return null;
    const guild = c.store.getGuild(id);
    if (guild)
      return guild;
    const channel = c.store.getChannel(id);
    const channelGuildId = channel ? normalizeId(channel.guild_id) : null;
    return channelGuildId ? c.store.getGuild(channelGuildId) : null;
  }
  if (typeof context === "object") {
    if ("guild" in context && context.guild) {
      return context.guild;
    }
    if ("guildId" in context && context.guildId != null) {
      const gId = normalizeId(context.guildId);
      return gId ? c.store.getGuild(gId) : null;
    }
    if ("channel" in context && context.channel) {
      const chGuildId = normalizeId(context.channel.guild_id);
      return chGuildId ? c.store.getGuild(chGuildId) : null;
    }
    if ("channelId" in context && context.channelId != null) {
      const chId = normalizeId(context.channelId);
      const ch = chId ? c.store.getChannel(chId) : null;
      const chGuildId = ch ? normalizeId(ch.guild_id) : null;
      return chGuildId ? c.store.getGuild(chGuildId) : null;
    }
    if ("owner_id" in context || "roles" in context) {
      return context;
    }
    if ("guild_id" in context) {
      const chGuildId = normalizeId(context.guild_id);
      return chGuildId ? c.store.getGuild(chGuildId) : null;
    }
  }
  return null;
}
function resolvePermissionUserId(c, context, userOverride) {
  if (userOverride !== undefined && userOverride !== null) {
    if (typeof userOverride === "object" && "id" in userOverride) {
      return normalizeId(userOverride.id);
    }
    return normalizeId(userOverride);
  }
  if (context && typeof context === "object") {
    if ("userId" in context && context.userId != null) {
      return normalizeId(context.userId);
    }
    if ("user" in context && context.user) {
      return normalizeId(context.user.id);
    }
  }
  return normalizeId(c.store.currentUserId());
}
var PermissionStore = {
  computePermissions(context, user) {
    if (context === null || context === undefined)
      return 0n;
    const c = safeClient();
    if (!c)
      return 0n;
    const userId = resolvePermissionUserId(c, context, user);
    if (!userId)
      return 0n;
    const guild = resolvePermissionGuild(c, context);
    if (!guild)
      return 0n;
    const ownerId = normalizeId(guild.owner_id);
    if (ownerId && ownerId === userId) {
      return ALL_PERMISSIONS;
    }
    const guildId = normalizeId(guild.id);
    if (!guildId)
      return 0n;
    const member = c.store.getMember(guildId, userId);
    if (!member)
      return 0n;
    let bits = 0n;
    const roles = guild.roles;
    if (roles && typeof roles === "object") {
      const everyone = roles[guildId];
      if (everyone) {
        bits |= parsePermissionBits(everyone.permissions);
      }
      if (Array.isArray(member.roles)) {
        for (const roleId of member.roles) {
          const rId = normalizeId(roleId);
          if (!rId)
            continue;
          const role = roles[rId];
          if (role) {
            bits |= parsePermissionBits(role.permissions);
          }
        }
      }
    }
    if ((bits & ADMINISTRATOR_PERMISSION) === ADMINISTRATOR_PERMISSION) {
      return ALL_PERMISSIONS;
    }
    return bits;
  },
  can(permission, context, user) {
    const required = parsePermissionBits(permission);
    if (required === 0n)
      return false;
    const computed = PermissionStore.computePermissions(context, user);
    return (computed & required) === required;
  },
  addChangeListener: permissionStoreListeners.addChangeListener,
  removeChangeListener: permissionStoreListeners.removeChangeListener
};
export {
  setSelectedContext,
  resetCompatStoreState,
  openModal,
  makeDev,
  indexUserId,
  indexMessage,
  indexGuildId,
  definePluginSettings,
  definePlugin2 as definePlugin,
  closeModal,
  closeAllModals,
  VoiceStateStore,
  UserStore,
  UserArea,
  TypingStore,
  Styles,
  ServerList,
  SelectedGuildStore,
  SelectedChannelStore,
  RelationshipStore,
  ReadStateStore,
  PresenceStore,
  PermissionStore,
  OptionType,
  Notices,
  MessageUpdater,
  MessageStore,
  MessagePopover,
  MessageEvents,
  MessageDecorations,
  MessageAccessories,
  MemberListDecorators,
  MAX_MESSAGES_PER_CHANNEL,
  MAX_KNOWN_USERS,
  MAX_KNOWN_GUILDS,
  MAX_CACHED_CHANNELS,
  HeaderBar,
  GuildStore,
  GuildMemberStore,
  Gui,
  Forms,
  Devs,
  DataStore,
  ContextMenu,
  Commands,
  ChatButtons,
  ChannelStore,
  ChannelListDecorators,
  Badges
};
