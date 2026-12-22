function toSnowflake(id) {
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
  if (input.hover !== undefined)
    out.hover = normalizeStyle(input.hover);
  if (input.focus !== undefined)
    out.focus = normalizeStyle(input.focus);
  if (input.motion !== undefined)
    out.motion = input.motion;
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
    currentUserId: () => resolveHost().store.currentUserId(),
    getUser: (id) => parseJsonOrNull(resolveHost().store.getUser(toSnowflake(id))),
    getGuild: (id) => parseJsonOrNull(resolveHost().store.getGuild(toSnowflake(id))),
    getChannel: (id) => parseJsonOrNull(resolveHost().store.getChannel(toSnowflake(id))),
    getMember: (guildId, userId) => parseJsonOrNull(resolveHost().store.getMember(toSnowflake(guildId), toSnowflake(userId))),
    getMessage: (id) => parseJsonOrNull(resolveHost().store.getMessage(toSnowflake(id))),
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
    get: (key) => resolveHost().secrets.get(key),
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
    fetch: (url, options) => {
      const raw = resolveHost().fetch(url, options ? JSON.stringify(options) : undefined);
      return parseJsonOrNull(raw);
    },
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
  addContextMenuItem: (opts) => createSunriseClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts) => createSunriseClient().gui.registerSettingsSection(opts),
  openModal: (opts) => createSunriseClient().gui.openModal(opts),
  closeModal: (modalId) => createSunriseClient().gui.closeModal(modalId),
  clearAll: () => createSunriseClient().gui.clearAll()
};
var ui2 = Object.assign({}, ui, { gui: guiFacade });

var settings = definePluginSettings({
  logDeletes: {
    type: OptionType.BOOLEAN,
    title: "Log deleted messages",
    description: "Persist deleted messages locally and highlight them inline.",
    default: true
  },
  logEdits: {
    type: OptionType.BOOLEAN,
    title: "Log message edits",
    description: "Keep edit revisions and render collapsible diffs below messages.",
    default: true
  },
  ignoreBots: {
    type: OptionType.BOOLEAN,
    title: "Ignore bots",
    description: "Skip messages authored by bot accounts.",
    default: false
  },
  maxCachedMessages: {
    type: OptionType.SLIDER,
    title: "Max in-memory messages",
    description: "Upper bound on cached messages kept ready for deletion lookup.",
    default: 500,
    min: 50,
    max: 4000,
    step: 50
  },
  deletedColor: {
    type: OptionType.COLOR,
    title: "Deleted highlight color",
    description: "Accent border and tint for deleted messages.",
    default: "#da373c"
  }
});
var MAX_INDEX_ENTRIES = 2000;
var INDEX_KEY = "ml:index";
var MSG_PREFIX = "ml:msg:";
function makeManagedStyle(accent) {
  return `@layer plugin {
  [data-deleted="true"] {
    background: color-mix(in srgb, ${accent} 14%, transparent);
    border-left: 2px solid ${accent};
    padding-left: 8px;
  }
  .ml-diff-card {
    border-radius: 6px;
    padding: 6px 8px;
    margin-top: 4px;
    border-left: 2px solid var(--status-warning);
  }
  .ml-deleted-badge {
    border-radius: 4px;
    padding: 1px 6px;
  }
}`;
}
var message_logger_default = definePlugin({
  id: "message-logger",
  name: "MessageLogger",
  version: "1.0.0",
  description: "Logs deleted and edited messages to persistent KV storage with collapsible diff cards and synthetic replay.",
  authors: ["Sunrise"],
  permissions: [
    "GATEWAY_LISTEN",
    "GATEWAY_MUTATE",
    "GATEWAY_REPLAY",
    "REST_INTERCEPT",
    "STORE_READ",
    "UI_SLOTS",
    "STYLESHEETS",
    "STORAGE_KV",
    "COMMANDS"
  ],
  subscribedEvents: ["MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"],
  settings,
  start(ctx) {
    const cache = new Map;
    const expanded = new Set;
    const activeGuiRules = [];
    let indexList = ctx.storage.get(INDEX_KEY) ?? [];
    const persistEntry = (entry) => {
      ctx.storage.set(`${MSG_PREFIX}${entry.id}`, entry);
      if (!indexList.includes(entry.id)) {
        indexList.push(entry.id);
        while (indexList.length > MAX_INDEX_ENTRIES) {
          const evicted = indexList.shift();
          if (evicted)
            ctx.storage.delete(`${MSG_PREFIX}${evicted}`);
        }
        ctx.storage.set(INDEX_KEY, indexList);
      }
    };
    const loadEntry = (id) => {
      const mem = cache.get(id);
      if (mem)
        return mem;
      const saved = ctx.storage.get(`${MSG_PREFIX}${id}`);
      if (saved) {
        cache.set(id, saved);
        return saved;
      }
      const stored = ctx.store.getMessage(id);
      if (stored) {
        const entry = {
          id: String(stored.id),
          channelId: String(stored.channel_id),
          guildId: stored.guild_id !== null ? String(stored.guild_id) : null,
          authorId: String(stored.author_id),
          content: stored.content,
          timestamp: stored.timestamp,
          deleted: stored.deleted,
          deletedAt: null,
          edits: ctx.store.getMessageEdits(id).map((e) => ({
            editedAt: e.edited_at,
            previousContent: e.previous_content,
            newContent: e.new_content
          }))
        };
        cache.set(id, entry);
        return entry;
      }
      return null;
    };
    const trimCache = () => {
      const limit = Math.max(50, Math.trunc(settings.store.maxCachedMessages));
      while (cache.size > limit) {
        const oldest = cache.keys().next().value;
        if (!oldest)
          break;
        cache.delete(oldest);
      }
    };
    const buildAccessory = (entry) => {
      const isExpanded = expanded.has(entry.id);
      const children = [];
      if (entry.deleted) {
        children.push(ui2.row({ classes: ["ml-deleted-row"], style: { gap: 6, padding: [2, 4] } }, ui2.badge("Deleted", {
          classes: ["ml-deleted-badge"],
          style: { bg: settings.store.deletedColor, fg: "#ffffff", font_size: 11, font_weight: 600 }
        }), ui2.text(entry.content || "(empty message)", {
          style: { fg: "#e0e3ea", font_size: 12 }
        })));
      }
      if (entry.edits.length > 0) {
        const toggleLabel = isExpanded ? `Hide ${entry.edits.length} edit(s)` : `Show ${entry.edits.length} edit(s)`;
        children.push(ui2.button(toggleLabel, {
          variant: "secondary",
          classes: ["ml-diff-toggle"],
          onClick: () => {
            if (expanded.has(entry.id)) {
              expanded.delete(entry.id);
            } else {
              expanded.add(entry.id);
            }
            mountAccessory(ctx, entry);
          }
        }));
        if (isExpanded) {
          const diffRows = entry.edits.map((edit) => ui2.column({ classes: ["ml-diff-entry"], style: { gap: 2, padding: [4, 6] } }, ui2.text(`- ${edit.previousContent}`, {
            style: { fg: "#f25f6a", font_size: 12, monospace: true }
          }), ui2.text(`+ ${edit.newContent}`, {
            style: { fg: "#43d17a", font_size: 12, monospace: true }
          })));
          children.push(ui2.column({
            classes: ["ml-diff-card"],
            style: { gap: 4, bg: "rgba(32, 34, 42, 0.85)", radius: 6, padding: 6 }
          }, ...diffRows));
        }
      }
      return ui2.column({ classes: ["ml-accessory"], style: { gap: 4, padding: [2, 0] } }, ...children);
    };
    const mountAccessory = (client, entry) => {
      const estimatedHeight = (entry.deleted ? 24 : 0) + (entry.edits.length > 0 ? 28 : 0) + (expanded.has(entry.id) ? entry.edits.length * 40 : 0);
      const accessory = buildAccessory(entry);
      client.slots.mount("message.accessory", entry.id, accessory, {
        intrinsicSize: { min_height: Math.max(24, estimatedHeight) },
        scrollPolicy: "Reserve"
      });
      const ruleId = `ml-${entry.id}`;
      client.gui.append(`#message-content-${entry.id}`, accessory, ruleId);
      if (!activeGuiRules.includes(ruleId))
        activeGuiRules.push(ruleId);
      if (entry.deleted) {
        const styleRuleId = `ml-del-style-${entry.id}`;
        client.gui.patchStyle(`#message-content-${entry.id}`, { border_width: 2, border_color: settings.store.deletedColor, padding: [2, 6] }, styleRuleId);
        if (!activeGuiRules.includes(styleRuleId))
          activeGuiRules.push(styleRuleId);
      }
      while (activeGuiRules.length > 128) {
        const evicted = activeGuiRules.shift();
        if (evicted)
          client.gui.removeRule(evicted);
      }
    };
    const handleDelete = (messageId, channelId) => {
      if (!settings.store.logDeletes)
        return false;
      const entry = loadEntry(messageId);
      if (!entry)
        return false;
      entry.deleted = true;
      entry.deletedAt = new Date().toISOString();
      persistEntry(entry);
      ctx.meta.set(entry.id, "deleted", true);
      mountAccessory(ctx, entry);
      ctx.gateway.replay("MESSAGE_UPDATE", {
        id: entry.id,
        channel_id: channelId ?? entry.channelId,
        guild_id: entry.guildId,
        author: { id: entry.authorId },
        content: entry.content,
        timestamp: entry.timestamp,
        sunrise_deleted: true
      });
      return true;
    };
    const offStyle = ctx.styles.add("message-logger.style", makeManagedStyle(settings.store.deletedColor), 1);
    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      const id = payload.id ? String(payload.id) : "";
      if (!id)
        return null;
      if (settings.store.ignoreBots && payload.author?.bot)
        return null;
      const entry = {
        id,
        channelId: payload.channel_id ? String(payload.channel_id) : "",
        guildId: payload.guild_id ? String(payload.guild_id) : null,
        authorId: payload.author?.id ? String(payload.author.id) : "",
        content: typeof payload.content === "string" ? payload.content : "",
        timestamp: typeof payload.timestamp === "string" ? payload.timestamp : new Date().toISOString(),
        deleted: false,
        deletedAt: null,
        edits: []
      };
      cache.set(id, entry);
      trimCache();
      return null;
    });
    const offUpdate = ctx.gateway.on("MESSAGE_UPDATE", (payload) => {
      if (payload.sunrise_deleted)
        return null;
      if (!settings.store.logEdits)
        return null;
      const id = payload.id ? String(payload.id) : "";
      if (!id || typeof payload.content !== "string")
        return null;
      const entry = loadEntry(id);
      if (!entry) {
        cache.set(id, {
          id,
          channelId: payload.channel_id ? String(payload.channel_id) : "",
          guildId: payload.guild_id ? String(payload.guild_id) : null,
          authorId: payload.author?.id ? String(payload.author.id) : "",
          content: payload.content,
          timestamp: typeof payload.timestamp === "string" ? payload.timestamp : new Date().toISOString(),
          deleted: false,
          deletedAt: null,
          edits: []
        });
        trimCache();
        return null;
      }
      if (entry.content !== payload.content) {
        const edit = {
          editedAt: typeof payload.edited_timestamp === "string" ? payload.edited_timestamp : new Date().toISOString(),
          previousContent: entry.content,
          newContent: payload.content
        };
        entry.edits.push(edit);
        entry.content = payload.content;
        persistEntry(entry);
        ctx.meta.set(entry.id, "editCount", entry.edits.length);
        mountAccessory(ctx, entry);
      }
      return null;
    });
    const offDelete = ctx.gateway.on("MESSAGE_DELETE", (payload) => {
      const id = payload.id ? String(payload.id) : "";
      const channelId = payload.channel_id ? String(payload.channel_id) : undefined;
      if (id && handleDelete(id, channelId)) {
        return "Drop";
      }
      return null;
    });
    const offBulkDelete = ctx.gateway.on("MESSAGE_DELETE_BULK", (payload) => {
      const ids = Array.isArray(payload.ids) ? payload.ids.map(String) : [];
      const channelId = payload.channel_id ? String(payload.channel_id) : undefined;
      let handled = false;
      for (const id of ids) {
        if (handleDelete(id, channelId))
          handled = true;
      }
      return handled ? "Drop" : null;
    });
    const offRest = ctx.rest.onResponse((req, resp) => {
      if (req.method.toUpperCase() !== "GET" || !/\/channels\/\d+\/messages(?:\?|$)/i.test(req.path)) {
        return null;
      }
      if (resp.status < 200 || resp.status >= 300)
        return null;
      try {
        const rows = JSON.parse(resp.body);
        if (!Array.isArray(rows))
          return null;
        for (const row of rows) {
          const id = row?.id ? String(row.id) : "";
          if (!id)
            continue;
          const saved = ctx.storage.get(`${MSG_PREFIX}${id}`);
          if (saved && (saved.deleted || saved.edits.length > 0)) {
            cache.set(id, saved);
            mountAccessory(ctx, saved);
          }
        }
      } catch {
        return null;
      }
      return null;
    });
    const offStats = ctx.commands.register({
      name: "ml-stats",
      description: "Display MessageLogger storage counts.",
      options: []
    }, () => {
      let deleted = 0;
      let edited = 0;
      for (const id of indexList) {
        const entry = loadEntry(id);
        if (!entry)
          continue;
        if (entry.deleted)
          deleted += 1;
        if (entry.edits.length > 0)
          edited += 1;
      }
      return {
        ok: true,
        reply_text: `MessageLogger: ${deleted} deleted, ${edited} edited (${indexList.length} persisted, ${cache.size} cached).`,
        send_content: null
      };
    });
    const offClear = ctx.commands.register({
      name: "ml-clear",
      description: "Clear persisted MessageLogger history.",
      options: []
    }, () => {
      for (const id of indexList) {
        ctx.storage.delete(`${MSG_PREFIX}${id}`);
      }
      indexList = [];
      cache.clear();
      expanded.clear();
      ctx.storage.set(INDEX_KEY, indexList);
      ctx.meta.clear();
      ctx.slots.unmount("message.accessory");
      return { ok: true, reply_text: "MessageLogger history cleared.", send_content: null };
    });
    return () => {
      offStyle();
      offCreate();
      offUpdate();
      offDelete();
      offBulkDelete();
      offRest();
      offStats();
      offClear();
      for (const id of activeGuiRules)
        ctx.gui.removeRule(id);
      ctx.slots.unmount("message.accessory");
    };
  },
  onSettingChange(key, value, ctx) {
    if (key === "deletedColor" && typeof value === "string") {
      ctx.styles.add("message-logger.style", makeManagedStyle(value), 1);
    }
  }
});
export {
  settings,
  message_logger_default as default
};
