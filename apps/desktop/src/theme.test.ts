import { describe, expect, it } from "vitest";
import { resolveTheme } from "./theme";
import { formatUtc } from "./format";
import { describeError, isCommandError } from "./api";

describe("resolveTheme", () => {
  it("segue o sistema quando a preferência é 'system'", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
  });

  it("respeita escolha explícita independentemente do sistema", () => {
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
  });
});

describe("formatUtc", () => {
  it("devolve o texto original se a data for inválida", () => {
    expect(formatUtc("não é data")).toBe("não é data");
  });

  it("formata data válida", () => {
    expect(formatUtc("2026-12-04T03:00:00.000000Z")).toMatch(/2026/);
  });
});

describe("erros do IPC", () => {
  it("reconhece CommandError e inclui o código", () => {
    const e = { code: "config.read_only", message: "somente leitura" };
    expect(isCommandError(e)).toBe(true);
    expect(describeError(e)).toBe("somente leitura [config.read_only]");
  });

  it("trata valores desconhecidos sem quebrar", () => {
    expect(isCommandError("x")).toBe(false);
    expect(describeError(new Error("falhou"))).toBe("falhou");
    expect(describeError(42)).toBe("42");
  });
});
