import { Fragment, h, type VNode, type VNodeChild, type VNodeProps } from "./ui.ts";

export { Fragment };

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
