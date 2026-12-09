// Contraste das cores dos temas (revisão de acessibilidade, Fase 12c2): cada
// par texto/fundo usado pela interface precisa de pelo menos 4,5:1 (WCAG AA
// para texto normal), nos dois temas. Lido do próprio styles.css.
import { describe, expect, it } from "vitest";
import css from "./styles.css?raw";

function vars(selector: string): Record<string, string> {
  const i = css.indexOf(selector);
  if (i < 0) throw new Error(`bloco ${selector} não achado`);
  const body = css.slice(i, css.indexOf("}", i));
  const out: Record<string, string> = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*(#[0-9a-fA-F]{6})\b/g)) {
    if (m[1] && m[2]) out[m[1]] = m[2];
  }
  return out;
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (r ?? 0) + 0.7152 * (g ?? 0) + 0.0722 * (b ?? 0);
}

export function contrast(a: string, b: string): number {
  const x = luminance(a);
  const y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** [texto, fundo] como a interface usa. */
const PAIRS: [string, string][] = [
  ["text", "bg"],
  ["text", "surface"],
  ["text", "surface-2"],
  ["muted", "bg"],
  ["muted", "surface"],
  ["muted", "surface-2"],
  ["accent", "surface"],
  ["accent", "surface-2"],
  ["accent-text", "accent"],
  ["danger-text", "danger"],
  ["ok-text", "ok-bg"],
  ["warn-text", "warn-bg"],
  ["err-text", "err-bg"],
  ["busy-text", "busy-bg"],
  ["ok-text", "surface"],
  ["warn-text", "surface"],
  ["err-text", "surface"],
  ["side-text", "side"],
  ["side-text", "side-active"],
];

describe("contraste dos temas (AA, 4,5:1)", () => {
  it("o cálculo bate com a referência", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
  });

  for (const [theme, selector] of [
    ["claro", ':root[data-theme="light"] {'],
    ["escuro", ':root[data-theme="dark"] {'],
  ] as const) {
    it(`tema ${theme}`, () => {
      const v = vars(selector);
      const fails = PAIRS.flatMap(([fg, bg]) => {
        const a = v[fg];
        const b = v[bg];
        if (!a || !b) return [`${fg}/${bg}: cor ausente`];
        const r = contrast(a, b);
        return r < 4.5 ? [`${fg} sobre ${bg}: ${r.toFixed(2)}`] : [];
      });
      expect(fails).toEqual([]);
    });
  }
});
