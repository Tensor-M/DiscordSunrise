import type { ExprValue, TemplateExpr } from "./types.ts";

function toExpr(value: TemplateExpr | string | number | boolean | null): TemplateExpr {
  if (value === null) return { Const: "Null" };
  if (typeof value === "boolean") return { Const: { Bool: value } };
  if (typeof value === "number") {
    return { Const: Number.isInteger(value) ? { Int: value } : { Float: value } };
  }
  if (typeof value === "string") return { Const: { Str: value } };
  return value;
}

export const expr = {
  null(): TemplateExpr {
    return { Const: "Null" };
  },
  const(value: ExprValue | string | number | boolean | null): TemplateExpr {
    if (value === null || typeof value === "boolean" || typeof value === "number" || typeof value === "string") {
      return toExpr(value);
    }
    return { Const: value };
  },
  bool(value: boolean): TemplateExpr {
    return { Const: { Bool: value } };
  },
  int(value: number): TemplateExpr {
    return { Const: { Int: Math.trunc(value) } };
  },
  float(value: number): TemplateExpr {
    return { Const: { Float: value } };
  },
  str(value: string): TemplateExpr {
    return { Const: { Str: value } };
  },
  meta(key: string): TemplateExpr {
    return { Meta: key };
  },
  setting(key: string): TemplateExpr {
    return { Setting: key };
  },
  store(field: string): TemplateExpr {
    return { StoreField: field };
  },
  eq(a: TemplateExpr | string | number | boolean | null, b: TemplateExpr | string | number | boolean | null): TemplateExpr {
    return { Eq: [toExpr(a), toExpr(b)] };
  },
  gt(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Gt: [toExpr(a), toExpr(b)] };
  },
  gte(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Gte: [toExpr(a), toExpr(b)] };
  },
  lt(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Lt: [toExpr(a), toExpr(b)] };
  },
  and(...items: TemplateExpr[]): TemplateExpr {
    if (items.length === 0) return { Const: { Bool: true } };
    return items.reduce((acc, item) => ({ And: [acc, item] }));
  },
  or(...items: TemplateExpr[]): TemplateExpr {
    if (items.length === 0) return { Const: { Bool: false } };
    return items.reduce((acc, item) => ({ Or: [acc, item] }));
  },
  not(item: TemplateExpr): TemplateExpr {
    return { Not: item };
  },
  add(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Add: [toExpr(a), toExpr(b)] };
  },
  sub(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Sub: [toExpr(a), toExpr(b)] };
  },
  mul(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Mul: [toExpr(a), toExpr(b)] };
  },
  div(a: TemplateExpr | number, b: TemplateExpr | number): TemplateExpr {
    return { Div: [toExpr(a), toExpr(b)] };
  },
  formatDecimal(value: TemplateExpr | number, precision: number, suffix = ""): TemplateExpr {
    return {
      FormatDecimal: {
        value: toExpr(value),
        precision: Math.max(0, Math.min(255, Math.trunc(precision))),
        suffix,
      },
    };
  },
  concat(...parts: (TemplateExpr | string | number)[]): TemplateExpr {
    return { Concat: parts.map((p) => toExpr(p)) };
  },
};

export type ExprBuilder = typeof expr;
