import { describe, expect, it } from "vitest";
import type { TaskState } from "./cliTypes";
import {
  everyArg,
  everyText,
  lastRun,
  rulesText,
  ruleValue,
  safetyText,
  splitEvery,
  worstOutcome,
} from "./settingsHelpers";

describe("intervalos", () => {
  it("mostra na maior unidade inteira", () => {
    expect(everyText(1440)).toBe("1 dia");
    expect(everyText(10080)).toBe("7 dias");
    expect(everyText(360)).toBe("6 horas");
    expect(everyText(90)).toBe("90 minutos");
    expect(everyText(1)).toBe("1 minuto");
    expect(splitEvery(43200)).toEqual({ n: 30, unit: "d" });
  });
  it("só aceita o que a CLI aceita", () => {
    expect(everyArg(6, "h")).toBe("6h");
    expect(everyArg(366, "d")).toBe("366d");
    expect(everyArg(367, "d")).toBeNull();
    expect(everyArg(0, "m")).toBeNull();
    expect(everyArg(1.5, "h")).toBeNull();
  });
});

const st = (p: Partial<TaskState>): TaskState => ({
  repositoryId: "r",
  task: "send",
  target: "",
  lastAttemptAt: null,
  lastOutcome: null,
  lastCode: null,
  lastDoneAt: null,
  failures: 0,
  ...p,
});

describe("última execução", () => {
  it("pega a mais recente e o pior resultado entre destinos", () => {
    const list = [
      st({
        target: "a",
        lastAttemptAt: "2026-12-01T00:00:00Z",
        lastOutcome: "failed",
      }),
      st({
        target: "b",
        lastAttemptAt: "2026-12-02T00:00:00Z",
        lastOutcome: "ok",
      }),
      st({
        task: "repoCheck",
        lastAttemptAt: "2026-12-03T00:00:00Z",
        lastOutcome: "ok",
      }),
    ];
    expect(lastRun("send", list)?.target).toBe("b");
    expect(worstOutcome("send", list)).toBe("failed");
    expect(lastRun("retention", list)).toBeNull();
  });
});

describe("regras de retenção", () => {
  it("vira frases simples, com singular e plural", () => {
    expect(
      rulesText({
        keepLast: 1,
        keepDaily: 7,
        keepWeekly: null,
        keepMonthly: 12,
        keepYearly: null,
        keepWithinDays: null,
        safetyDays: 7,
      }),
    ).toEqual([
      "O último backup",
      "Um por dia, de 7 dias",
      "Um por mês, de 12 meses",
    ]);
    expect(safetyText(1)).toContain("1 dia");
  });
  it("campo vazio é regra não usada; zero e texto são recusados", () => {
    expect(ruleValue("")).toBeNull();
    expect(ruleValue(" 3 ")).toBe(3);
    expect(ruleValue("0")).toBe("bad");
    expect(ruleValue("-1")).toBe("bad");
    expect(ruleValue("2.5")).toBe("bad");
  });
});
