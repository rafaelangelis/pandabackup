import { describe, expect, it } from "vitest";
import type { Change } from "./cliTypes";
import {
  changeSummary,
  defaultFolderName,
  folderNameProblem,
  groupBySnapshot,
  joinPath,
  winPath,
} from "./pages/Restore";

const c = (path: string, change: Change["change"], snap: string, at: string): Change => ({
  number: null,
  restorable: true,
  path,
  otherPath: null,
  snapshotId: snap,
  committedAt: at,
  status: "committed",
  change,
  isDir: false,
  size: 1,
  reason: null,
  detail: null,
});

describe("restauração: auxiliares", () => {
  it("monta caminhos do Windows sem barra dobrada", () => {
    expect(winPath("C:/Docs/a")).toBe("C:\\Docs\\a");
    expect(joinPath("D:\\", "Volta")).toBe("D:\\Volta");
    expect(joinPath("D:\\Backups\\", "Volta", "x.txt")).toBe(
      "D:\\Backups\\Volta\\x.txt",
    );
    expect(joinPath("C:/Docs", "a.txt")).toBe("C:\\Docs\\a.txt");
  });

  it("recusa nomes de pasta que o Windows não aceita", () => {
    expect(folderNameProblem("Restaurado")).toBeNull();
    expect(folderNameProblem("  ")).not.toBeNull();
    for (const bad of ["a/b", "a\\b", "a:b", "a*", "a?", 'a"', "a<", "a|", "a.", "a ", "a\u0001"])
      expect(folderNameProblem(bad), bad).not.toBeNull();
    expect(folderNameProblem(defaultFolderName(new Date(2026, 11, 9, 7, 5)))).toBeNull();
    expect(defaultFolderName(new Date(2026, 11, 9, 7, 5))).toBe(
      "Restaurado 2026-12-09 07h05",
    );
  });

  it("agrupa mudanças por backup, do mais novo para o mais antigo", () => {
    const g = groupBySnapshot([
      c("a", "added", "s1", "2026-12-01T00:00:00Z"),
      c("b", "added", "s1", "2026-12-01T00:00:00Z"),
      c("a", "modified", "s2", "2026-12-02T00:00:00Z"),
    ]);
    expect(g.map((x) => x.snapshotId)).toEqual(["s2", "s1"]);
    expect(changeSummary(g[1]?.changes ?? [])).toBe("2 novos");
    expect(changeSummary(g[0]?.changes ?? [])).toBe("1 alterado");
  });
});
