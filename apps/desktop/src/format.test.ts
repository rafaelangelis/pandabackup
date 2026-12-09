import { describe, expect, it } from "vitest";
import { formatAgo, formatBytes, percent } from "./format";
import { resolveMotion } from "./motion";

describe("formatBytes", () => {
  it("usa base 1024 e vírgula decimal", () => {
    expect(formatBytes(1)).toBe("1 byte");
    expect(formatBytes(512)).toBe("512 bytes");
    expect(formatBytes(2048)).toBe("2 KB");
    expect(formatBytes(1536)).toBe("1,5 KB");
    expect(formatBytes(3 * 1024 ** 3)).toBe("3 GB");
    expect(formatBytes(-96)).toBe("−96 bytes");
  });
});

describe("formatAgo", () => {
  const now = new Date("2026-12-08T12:00:00Z");
  it("descreve o tempo passado", () => {
    expect(formatAgo(null, now)).toBe("nunca");
    expect(formatAgo("2026-12-08T11:59:30Z", now)).toBe("agora há pouco");
    expect(formatAgo("2026-12-08T11:55:00Z", now)).toBe("há 5 minutos");
    expect(formatAgo("2026-12-08T11:00:00Z", now)).toBe("há 1 hora");
    expect(formatAgo("2026-12-05T12:00:00Z", now)).toBe("há 3 dias");
  });
});

describe("percent", () => {
  it("não inventa porcentagem sem base", () => {
    expect(percent(5, 0)).toBeNull();
    expect(percent(3072, 4096)).toBe(75);
  });
});

describe("resolveMotion", () => {
  it("'seguir o sistema' respeita prefers-reduced-motion", () => {
    expect(resolveMotion("auto", true)).toBe("none");
    expect(resolveMotion("auto", false)).toBe("full");
    expect(resolveMotion("reduced", false)).toBe("reduced");
  });
});
