import { Fragment, h, type VNode, type VNodeChild, type VNodeProps } from "./ui.ts";

export { Fragment };

export namespace JSX {
  export type Element = VNode;
  export interface ElementChildrenAttribute {
    children: {};
  }
  export interface IntrinsicElements {
    box: VNodeProps;
    div: VNodeProps;
    row: VNodeProps;
    column: VNodeProps;
    col: VNodeProps;
    scrollview: VNodeProps;
    scroll: VNodeProps;
    spacer: VNodeProps;
    divider: VNodeProps;
    hr: VNodeProps;
    text: VNodeProps;
    span: VNodeProps;
    p: VNodeProps;
    icon: VNodeProps;
    image: VNodeProps;
    img: VNodeProps;
    button: VNodeProps;
    toggle: VNodeProps;
    switch: VNodeProps;
    checkbox: VNodeProps;
    radio: VNodeProps;
    progress: VNodeProps;
    spinner: VNodeProps;
    tabs: VNodeProps;
    card: VNodeProps;
    input: VNodeProps;
    select: VNodeProps;
    slider: VNodeProps;
    badge: VNodeProps;
    tooltip: VNodeProps;
    codeblock: VNodeProps;
    code: VNodeProps;
    markdown: VNodeProps;
  }
}

export function jsx(
  type: string | typeof Fragment | ((props: VNodeProps) => VNode),
  props: VNodeProps | null,
): VNode {
  const { children, ...rest } = props ?? {};
  const list: VNodeChild[] = children === undefined ? [] : Array.isArray(children) ? children : [children];
  return h(type, rest, ...list);
}

export const jsxs = jsx;
export const jsxDEV = jsx;
