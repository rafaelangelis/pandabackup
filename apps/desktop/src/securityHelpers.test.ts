import { describe, expect, it } from "vitest";
import type { SecurityAlert } from "./cliTypes";
import {
  alertReasons,
  alertScale,
  auditCategory,
  auditLabel,
  exportName,
  extensionProblem,
  folderName,
  parseExtensions,
  subfolderProblem,
} from "./securityHelpers";

const base: SecurityAlert = {
  id: "a",
  repositoryId: "r",
  kind: "activity",
  folderId: null,
  folderPath: "C:\\Users\\x\\Docs\\",
  snapshotId: null,
  openedAt: "2026-12-09T12:00:00Z",
  summary: "{}",
  status: "open",
  resolvedAt: null,
  evidence: [],
  lastBefore: null,
  lastBeforeAt: null,
};

describe("resumo do alerta", () => {
  it("usa só o que veio do motor", () => {
    const a = {
      ...base,
      summary: JSON.stringify({
        suspiciousFiles: 12,
        filesRead: 30,
        reasons: ["12 arquivo(s) de texto com conteúdo aleatório", 7],
      }),
    };
    expect(alertReasons(a)).toEqual([
      "12 arquivo(s) de texto com conteúdo aleatório",
    ]);
    expect(alertScale(a)).toBe(
      "12 de 30 arquivo(s) lidos neste backup pareciam suspeitos",
    );
  });

  it("alerta de repositório e resumo ilegível", () => {
    const r = {
      ...base,
      kind: "repository" as const,
      summary: JSON.stringify({ damagedSnapshots: 2, changedFiles: 0 }),
    };
    expect(alertReasons(r)).toEqual(["2 backup(s) passaram a ter problema"]);
    expect(alertScale(r)).toBeNull();
    const bad = { ...base, summary: "não é json" };
    expect(alertReasons(bad)).toEqual([]);
    expect(alertScale(bad)).toBeNull();
  });

  it("nome da pasta para a confirmação do ataque", () => {
    expect(folderName("C:\\Users\\x\\Docs\\")).toBe("Docs");
    expect(folderName("E:/Backups/repo")).toBe("repo");
    expect(folderName(null)).toBe("");
  });
});

describe("exceções da detecção", () => {
  it("extensões: sem ponto, minúsculas, sem repetição", () => {
    expect(parseExtensions(" .HC, kdbx;hc  .tar.gz ")).toEqual([
      "hc",
      "kdbx",
      "tar.gz",
    ]);
    expect(extensionProblem("hc")).toBeNull();
    expect(extensionProblem("ação")).toBeNull();
    expect(extensionProblem("-x")).not.toBeNull();
    expect(extensionProblem("a b")).not.toBeNull();
    expect(extensionProblem("x".repeat(33))).not.toBeNull();
  });

  it("subpastas: só dentro da pasta monitorada", () => {
    expect(subfolderProblem("Cache\\Temp")).toBeNull();
    expect(subfolderProblem("Cache/Temp/")).toBeNull();
    for (const bad of [
      "..\\fora",
      "a\\..\\b",
      "C:\\Windows",
      "\\\\srv\\x",
      "\\raiz",
      "-r",
      "a*",
      " ",
    ]) {
      expect(subfolderProblem(bad), bad).not.toBeNull();
    }
  });
});

describe("atividade", () => {
  it("categorias e rótulos", () => {
    expect(auditCategory("snapshot.committed")).toBe("backup");
    expect(auditCategory("task.repo_check")).toBe("tasks");
    expect(auditCategory("restore.failed")).toBe("restore");
    expect(auditCategory("destination.send")).toBe("destination");
    expect(auditCategory("security.alert_opened")).toBe("security");
    expect(auditCategory("monitor.paused")).toBe("security");
    expect(auditCategory("repository.password_changed")).toBe("settings");
    expect(auditLabel("restore.completed")).toBe("Restauração concluída");
    expect(auditLabel("x.y")).toBe("Outro evento (x.y)");
  });

  it("nome sugerido do arquivo, sem dois-pontos", () => {
    expect(exportName(new Date(2026, 11, 9, 15, 30))).toBe(
      "auditoria-2026-12-09.jsonl",
    );
  });
});
