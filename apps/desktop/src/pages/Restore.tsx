// Fase 12b: linha do tempo, explorador de um backup, arquivos excluídos e
// restauração. Restaurar sempre cria uma pasta NOVA (a CLI recusa pasta que
// já existe) e confere cada arquivo pelo hash; nada da origem é tocado.
import { useEffect, useMemo, useRef, useState } from "react";
import { api, describeError } from "../api";
import type { CliRequest } from "../bindings/CliRequest";
import type {
  Change,
  ChangeKind,
  DeletedGroup,
  Destination,
  Listing,
  Repository,
  RestoreResult,
  Snapshot,
  Timeline,
  Versions,
} from "../cliTypes";
import { IconFolder, IconRestore } from "../components/Icons";
import { Modal } from "../components/Modal";
import { ProgressBar } from "../components/ProgressBar";
import { committed, KIND_LABEL, loadOverview, useLoad } from "../data";
import { formatBytes, formatUtc } from "../format";
import { useOperation } from "../useOperation";

/** Senha digitada nesta tela, só na memória e só enquanto ela está aberta. */
interface PwMemory {
  get: (repoId: string) => string | null;
  set: (repoId: string, password: string) => void;
}

type Tab = "timeline" | "explore" | "deleted";

/** O que a janela de restauração vai restaurar. */
export type RestoreTarget =
  | {
      kind: "snapshot";
      snapshot: string;
      /** Só este item (por partes); ausente = o backup inteiro. */
      path?: string[] | undefined;
      label: string;
    }
  | { kind: "version"; file: string; version: number; label: string };

export const CHANGE_LABEL: Record<ChangeKind, string> = {
  added: "Novo",
  modified: "Alterado",
  metadata: "Datas ou atributos",
  renamed: "Renomeado",
  movedOut: "Movido",
  deleted: "Excluído",
  notCopied: "Não copiado",
  returned: "Voltou",
};

const CHANGE_TONE: Record<ChangeKind, string> = {
  added: "ok",
  modified: "info",
  metadata: "muted",
  renamed: "info",
  movedOut: "muted",
  deleted: "error",
  notCopied: "warn",
  returned: "ok",
};

/** Caminho da origem com barras do Windows. */
export function winPath(p: string): string {
  return p.replace(/\//g, "\\");
}

/** Junta pasta e partes com `\` (sem barra dobrada na raiz "D:\"). */
export function joinPath(base: string, ...parts: string[]): string {
  const b = winPath(base).replace(/\\+$/, "");
  return [b, ...parts].join("\\");
}

const BAD_NAME = /[<>:"/\\|?*]/;

function hasControl(s: string): boolean {
  for (let i = 0; i < s.length; i += 1) if (s.charCodeAt(i) < 32) return true;
  return false;
}

/** Nome de pasta aceito pelo Windows; `null` = válido, senão o motivo. */
export function folderNameProblem(name: string): string | null {
  if (name.trim() === "") return "Digite um nome para a pasta nova.";
  if (BAD_NAME.test(name) || hasControl(name))
    return 'O nome não pode ter \\ / : * ? " < > |';
  if (/[ .]$/.test(name))
    return "O nome não pode terminar com ponto ou espaço.";
  return null;
}

/** "Restaurado 2026-12-09 14h05" na hora local. */
export function defaultFolderName(now: Date = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `Restaurado ${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())} ${p(now.getHours())}h${p(now.getMinutes())}`;
}

export function Restore({
  initial = null,
}: {
  /** Abrir já explorando este backup (vindo de um alerta de segurança). */
  initial?: { repoId: string; snapshot: string } | null;
} = {}) {
  const { value: ov, error } = useLoad(loadOverview);
  const [repoId, setRepoId] = useState<string | null>(initial?.repoId ?? null);
  const [tab, setTab] = useState<Tab>(initial ? "explore" : "timeline");
  const [exploreAt, setExploreAt] = useState<string | null>(
    initial?.snapshot ?? null,
  );
  const [restoring, setRestoring] = useState<RestoreTarget | null>(null);
  const pwStore = useRef<Record<string, string>>({});
  const pw = useMemo<PwMemory>(
    () => ({
      get: (id) => pwStore.current[id] ?? null,
      set: (id, v) => {
        pwStore.current[id] = v;
      },
    }),
    [],
  );
  useEffect(
    () => () => {
      pwStore.current = {};
    },
    [],
  );

  if (error && !ov) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler os backups: {error}
      </div>
    );
  }
  if (!ov) return <p aria-live="polite">Carregando…</p>;
  if (ov.repos.length === 0) {
    return (
      <div className="page">
        <h1>Restaurar</h1>
        <div className="card empty">
          <p>Nenhum repositório ainda: crie um em “Meus backups”.</p>
        </div>
      </div>
    );
  }
  const repo = ov.repos.find((r) => r.id === repoId) ?? ov.repos[0];
  if (!repo) return null;
  const snaps = committed(ov.snapshots[repo.id]).sort((a, b) =>
    (b.committedAt ?? "").localeCompare(a.committedAt ?? ""),
  );
  const dests = ov.destinations.filter((d) => d.repositoryId === repo.id);

  const explore = (snapshot: string) => {
    setExploreAt(snapshot);
    setTab("explore");
  };

  const tabs: { id: Tab; label: string }[] = [
    { id: "timeline", label: "Linha do tempo" },
    { id: "explore", label: "Explorar um backup" },
    { id: "deleted", label: "Arquivos excluídos" },
  ];

  return (
    <div className="page">
      <header className="page-head">
        <h1>Restaurar</h1>
        {ov.repos.length > 1 && (
          <label className="field inline">
            <span>Repositório</span>
            <select
              value={repo.id}
              onChange={(e) => {
                setRepoId(e.target.value);
                setExploreAt(null);
              }}
            >
              {ov.repos.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.location}
                </option>
              ))}
            </select>
          </label>
        )}
      </header>
      {exploreAt === initial?.snapshot && tab === "explore" && (
        <p className="alert alert-warn" role="status">
          Explorando o último backup bom antes do alerta de segurança. Restaure
          numa pasta nova, confira e só depois retome a pasta em “Segurança”.
        </p>
      )}
      <p className="muted">
        Restaurar cria sempre uma <strong>pasta nova</strong> e confere cada
        arquivo; os originais e as pastas existentes nunca são sobrescritos.
      </p>
      {ov.snapshotErrors[repo.id] && (
        <p className="alert alert-warn" role="status">
          Versões não lidas: {ov.snapshotErrors[repo.id]}
        </p>
      )}

      <div className="tabs" role="tablist" aria-label="Como procurar">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={`tab-${t.id}`}
            aria-selected={tab === t.id}
            aria-controls={`panel-${t.id}`}
            className={tab === t.id ? "tab active" : "tab"}
            onClick={() => {
              setTab(t.id);
            }}
          >
            {t.label}
          </button>
        ))}
      </div>

      <div
        role="tabpanel"
        id={`panel-${tab}`}
        aria-labelledby={`tab-${tab}`}
        className="tab-panel"
      >
        {snaps.length === 0 ? (
          <div className="card empty">
            <p>Este repositório ainda não tem nenhum backup concluído.</p>
          </div>
        ) : tab === "timeline" ? (
          <TimelineTab
            key={repo.id}
            repo={repo}
            snaps={snaps}
            onExplore={explore}
            onRestore={setRestoring}
          />
        ) : tab === "explore" ? (
          <ExploreTab
            key={`${repo.id}-${exploreAt ?? ""}`}
            repo={repo}
            snaps={snaps}
            initial={exploreAt ?? snaps[0]?.id ?? ""}
            pw={pw}
            onRestore={setRestoring}
          />
        ) : (
          <DeletedTab key={repo.id} repo={repo} onRestore={setRestoring} />
        )}
      </div>

      {restoring && (
        <RestoreDialog
          repo={repo}
          destinations={dests}
          target={restoring}
          pw={pw}
          onClose={() => {
            setRestoring(null);
          }}
        />
      )}
    </div>
  );
}

function Badge({ change }: { change: ChangeKind }) {
  return (
    <span className={`badge badge-${CHANGE_TONE[change]}`}>
      {CHANGE_LABEL[change]}
    </span>
  );
}

/** Origens (pastas) que têm backup neste repositório. */
function origins(snaps: Snapshot[]): string[] {
  return [
    ...new Set(snaps.map((s) => s.sourcePath).filter((p): p is string => !!p)),
  ];
}

/** Mudanças de cada backup, do mais novo para o mais antigo. */
export function groupBySnapshot(
  changes: Change[],
): { snapshotId: string; committedAt: string; changes: Change[] }[] {
  const groups = new Map<
    string,
    { snapshotId: string; committedAt: string; changes: Change[] }
  >();
  for (const c of changes) {
    let g = groups.get(c.snapshotId);
    if (!g) {
      g = { snapshotId: c.snapshotId, committedAt: c.committedAt, changes: [] };
      groups.set(c.snapshotId, g);
    }
    g.changes.push(c);
  }
  return [...groups.values()].sort((a, b) =>
    b.committedAt.localeCompare(a.committedAt),
  );
}

/** Singular e plural de cada mudança, para o resumo. */
const CHANGE_COUNT: Record<ChangeKind, [string, string]> = {
  added: ["novo", "novos"],
  modified: ["alterado", "alterados"],
  metadata: ["com datas ou atributos novos", "com datas ou atributos novos"],
  renamed: ["renomeado", "renomeados"],
  movedOut: ["movido", "movidos"],
  deleted: ["excluído", "excluídos"],
  notCopied: ["não copiado", "não copiados"],
  returned: ["voltou", "voltaram"],
};

/** "3 novos · 1 alterado" (só os tipos que aparecem). */
export function changeSummary(changes: Change[]): string {
  const count = new Map<ChangeKind, number>();
  for (const c of changes) count.set(c.change, (count.get(c.change) ?? 0) + 1);
  return [...count.entries()]
    .map(([k, n]) => `${String(n)} ${CHANGE_COUNT[k][n === 1 ? 0 : 1]}`)
    .join(" · ");
}

function TimelineTab({
  repo,
  snaps,
  onExplore,
  onRestore,
}: {
  repo: Repository;
  snaps: Snapshot[];
  onExplore: (snapshot: string) => void;
  onRestore: (t: RestoreTarget) => void;
}) {
  const list = origins(snaps);
  const [origin, setOrigin] = useState<string | null>(list[0] ?? null);
  if (!origin) {
    return (
      <p className="muted">
        Os backups deste repositório são de arquivos soltos; use “Explorar um
        backup”.
      </p>
    );
  }
  return (
    <div className="stack">
      {list.length > 1 && (
        <label className="field inline">
          <span>Pasta</span>
          <select
            value={origin}
            onChange={(e) => {
              setOrigin(e.target.value);
            }}
          >
            {list.map((o) => (
              <option key={o} value={o}>
                {winPath(o)}
              </option>
            ))}
          </select>
        </label>
      )}
      <TimelineList
        key={origin}
        repo={repo}
        origin={origin}
        onExplore={onExplore}
        onRestore={onRestore}
      />
    </div>
  );
}

function TimelineList({
  repo,
  origin,
  onExplore,
  onRestore,
}: {
  repo: Repository;
  origin: string;
  onExplore: (snapshot: string) => void;
  onRestore: (t: RestoreTarget) => void;
}) {
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const { value, error } = useLoad(() =>
    api
      .cli({
        op: "historyTimeline",
        repo: repo.location,
        folder: winPath(origin),
      })
      .then((r) => r.data as Timeline),
  );
  return (
    <>
      {error && (
        <p className="alert alert-error" role="alert">
          {error}
        </p>
      )}
      {!value && !error && <p aria-live="polite">Carregando…</p>}
      {value?.changes.length === 0 && (
        <p className="muted">Nenhuma mudança registrada nesta pasta.</p>
      )}
      {value && (
        <ol className="timeline" aria-label={`Mudanças em ${winPath(origin)}`}>
          {groupBySnapshot(value.changes).map((g) => {
            const expanded = open[g.snapshotId] ?? false;
            const shown = expanded ? g.changes : g.changes.slice(0, 5);
            return (
              <li key={g.snapshotId} className="timeline-item">
                <div className="row">
                  <div className="grow">
                    <p>
                      <strong>{formatUtc(g.committedAt)}</strong>
                    </p>
                    <p className="small muted">{changeSummary(g.changes)}</p>
                  </div>
                  <div className="actions">
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => {
                        onExplore(g.snapshotId);
                      }}
                    >
                      <IconFolder /> Explorar
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        onRestore({
                          kind: "snapshot",
                          snapshot: g.snapshotId,
                          label: `o backup inteiro de ${formatUtc(g.committedAt)}`,
                        });
                      }}
                    >
                      <IconRestore /> Restaurar tudo
                    </button>
                  </div>
                </div>
                <ul className="changes">
                  {shown.map((c, i) => (
                    <li key={`${c.path}-${String(i)}`}>
                      <Badge change={c.change} />{" "}
                      <span className="mono path">{c.path}</span>
                      {c.otherPath && (
                        <span className="small muted">
                          {c.change === "movedOut" ? " → " : " ← "}
                          {c.otherPath}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
                {g.changes.length > 5 && (
                  <button
                    type="button"
                    className="btn-ghost small"
                    aria-expanded={expanded}
                    onClick={() => {
                      setOpen((o) => ({ ...o, [g.snapshotId]: !expanded }));
                    }}
                  >
                    {expanded
                      ? "Mostrar menos"
                      : `Mostrar todas (${String(g.changes.length)})`}
                  </button>
                )}
              </li>
            );
          })}
        </ol>
      )}
      {value?.truncated && (
        <p className="small muted">
          Há mais mudanças além das mostradas (as mais antigas ficaram de fora).
        </p>
      )}
      {value && value.pending.length > 0 && (
        <p className="alert alert-warn small" role="status">
          {value.pending.length} alteração(ões) detectada(s) e ainda sem backup:
          elas ainda não podem ser restauradas.
        </p>
      )}
    </>
  );
}

function ExploreTab({
  repo,
  snaps,
  initial,
  pw,
  onRestore,
}: {
  repo: Repository;
  snaps: Snapshot[];
  initial: string;
  pw: PwMemory;
  onRestore: (t: RestoreTarget) => void;
}) {
  const op = useOperation();
  const [snapshot, setSnapshot] = useState(initial);
  const [folder, setFolder] = useState<string[]>([]);
  const [listing, setListing] = useState<Listing | null>(null);
  const [versionsOf, setVersionsOf] = useState<string | null>(null);
  const snap = snaps.find((s) => s.id === snapshot) ?? null;

  const { run } = op;
  const wanted = useRef("");
  useEffect(() => {
    const key = JSON.stringify([snapshot, folder]);
    wanted.current = key;
    const got: { pw: string | null } = { pw: null };
    void run((password) => {
      got.pw = password ?? pw.get(repo.id);
      return {
        op: "snapshotExplore",
        repo: repo.location,
        snapshot,
        folder,
        password: got.pw,
      };
    }).then((r) => {
      if (!r || wanted.current !== key) return;
      if (got.pw !== null) pw.set(repo.id, got.pw);
      setListing(r.data as Listing);
    });
  }, [run, repo, snapshot, folder, pw]);

  const crumbs = listing?.path ?? folder;
  const where = crumbs.length ? crumbs.join("\\") : "a raiz";
  return (
    <div className="stack">
      <div className="row">
        <label className="field inline grow">
          <span>Backup de</span>
          <select
            value={snapshot}
            disabled={op.running}
            onChange={(e) => {
              setSnapshot(e.target.value);
              setFolder([]);
              setListing(null);
            }}
          >
            {snaps.map((s) => (
              <option key={s.id} value={s.id}>
                {s.committedAt ? formatUtc(s.committedAt) : s.id}
                {s.sourcePath ? ` — ${winPath(s.sourcePath)}` : ""}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          className="btn"
          disabled={op.running}
          onClick={() => {
            onRestore({
              kind: "snapshot",
              snapshot,
              path: crumbs.length ? crumbs : undefined,
              label: crumbs.length
                ? `a pasta ${crumbs.join("\\")}`
                : "o backup inteiro",
            });
          }}
        >
          <IconRestore />{" "}
          {crumbs.length ? "Restaurar esta pasta" : "Restaurar tudo"}
        </button>
      </div>

      <nav aria-label="Caminho dentro do backup" className="crumbs">
        <button
          type="button"
          className="btn-ghost"
          disabled={op.running || crumbs.length === 0}
          onClick={() => {
            setFolder([]);
          }}
        >
          {snap?.sourcePath ? winPath(snap.sourcePath) : "Início"}
        </button>
        {crumbs.map((c, i) => (
          <span key={`${c}-${String(i)}`}>
            <span aria-hidden="true"> › </span>
            <button
              type="button"
              className="btn-ghost"
              disabled={op.running || i === crumbs.length - 1}
              aria-current={i === crumbs.length - 1 ? "page" : undefined}
              onClick={() => {
                setFolder(crumbs.slice(0, i + 1));
              }}
            >
              {c}
            </button>
          </span>
        ))}
      </nav>

      {op.error && (
        <p className="alert alert-error" role="alert">
          {op.error}
        </p>
      )}
      {op.running && <p aria-live="polite">Abrindo {where}…</p>}
      {listing && !op.running && (
        <table className="files">
          <caption className="sr-only">Conteúdo de {where}</caption>
          <thead>
            <tr>
              <th scope="col">Nome</th>
              <th scope="col" className="num">
                Tamanho
              </th>
              <th scope="col">Modificado</th>
              <th scope="col">
                <span className="sr-only">Ações</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {listing.entries.length === 0 && (
              <tr>
                <td colSpan={4} className="muted">
                  Pasta vazia.
                </td>
              </tr>
            )}
            {listing.entries.map((e) => {
              const parts = [...crumbs, e.name];
              return (
                <tr key={e.name}>
                  <td className="path">
                    {e.kind === "directory" ? (
                      <button
                        type="button"
                        className="link"
                        onClick={() => {
                          setFolder(parts);
                        }}
                      >
                        <IconFolder /> {e.name}
                      </button>
                    ) : (
                      <span className="mono">{e.name}</span>
                    )}
                  </td>
                  <td className="num">
                    {e.kind === "directory"
                      ? `${String(e.files)} arquivo(s) · ${formatBytes(e.bytes)}`
                      : formatBytes(e.size)}
                  </td>
                  <td className="small">
                    {e.modified ? formatUtc(e.modified) : "—"}
                  </td>
                  <td>
                    <div className="cell-actions">
                      {e.kind === "file" && snap?.sourcePath && (
                        <button
                          type="button"
                          className="btn-ghost small"
                          onClick={() => {
                            setVersionsOf(
                              joinPath(snap.sourcePath ?? "", ...parts),
                            );
                          }}
                        >
                          Versões
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn-secondary small"
                        aria-label={`Restaurar ${e.name}`}
                        onClick={() => {
                          onRestore({
                            kind: "snapshot",
                            snapshot,
                            path: parts,
                            label: parts.join("\\"),
                          });
                        }}
                      >
                        Restaurar
                      </button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
      {listing && listing.skipped.length > 0 && (
        <div className="alert alert-warn small" role="status">
          <p>Itens desta pasta que NÃO foram copiados neste backup:</p>
          <ul>
            {listing.skipped.map((s) => (
              <li key={s.name}>
                <span className="mono">{s.name}</span>: {s.reasonText}
                {s.detail && ` (${s.detail})`}
              </li>
            ))}
          </ul>
        </div>
      )}
      {versionsOf && (
        <VersionsDialog
          repo={repo}
          file={versionsOf}
          onClose={() => {
            setVersionsOf(null);
          }}
          onRestore={(t) => {
            setVersionsOf(null);
            onRestore(t);
          }}
        />
      )}
      {op.dialog}
    </div>
  );
}

/** Versões de um arquivo (do índice do catálogo, sem senha). */
export function VersionsDialog({
  repo,
  file,
  onClose,
  onRestore,
}: {
  repo: Repository;
  file: string;
  onClose: () => void;
  onRestore: (t: RestoreTarget) => void;
}) {
  const { value, error } = useLoad(() =>
    api
      .cli({ op: "historyVersions", repo: repo.location, file })
      .then((r) => r.data as Versions),
  );
  const versions = (value?.entries ?? [])
    .filter((v) => v.number !== null)
    .reverse();
  return (
    <Modal title="Versões do arquivo" onClose={onClose}>
      <div className="form">
        <p className="mono path small">{file}</p>
        {error && (
          <p className="alert alert-error" role="alert">
            {error}
          </p>
        )}
        {!value && !error && <p aria-live="polite">Carregando…</p>}
        {value && versions.length === 0 && (
          <p className="muted">Nenhuma versão guardada deste arquivo.</p>
        )}
        <ul className="list">
          {versions.map((v) => (
            <li key={v.number} className="row">
              <div className="grow">
                <p>
                  <strong>Versão {v.number}</strong> ·{" "}
                  {formatUtc(v.committedAt)}
                </p>
                <p className="small muted">
                  <Badge change={v.change} />
                  {v.size !== null && ` · ${formatBytes(v.size)}`}
                  {!v.restorable && " · não restaurável"}
                </p>
              </div>
              <button
                type="button"
                className="btn-secondary small"
                disabled={!v.restorable || v.number === null}
                onClick={() => {
                  if (v.number === null) return;
                  onRestore({
                    kind: "version",
                    file,
                    version: v.number,
                    label: `a versão ${String(v.number)} de ${v.path}`,
                  });
                }}
              >
                Restaurar esta versão
              </button>
            </li>
          ))}
        </ul>
        <div className="actions">
          <button type="button" className="btn-secondary" onClick={onClose}>
            Fechar
          </button>
        </div>
      </div>
    </Modal>
  );
}

function DeletedTab({
  repo,
  onRestore,
}: {
  repo: Repository;
  onRestore: (t: RestoreTarget) => void;
}) {
  const { value, error } = useLoad(() =>
    api
      .cli({ op: "historyDeleted", repo: repo.location })
      .then((r) => r.data as DeletedGroup[]),
  );
  if (error) {
    return (
      <p className="alert alert-error" role="alert">
        {error}
      </p>
    );
  }
  if (!value) return <p aria-live="polite">Carregando…</p>;
  const total = value.reduce((n, g) => n + g.deleted.length, 0);
  if (total === 0) {
    return (
      <p className="muted">
        Nenhum arquivo excluído das pastas com backup neste repositório.
      </p>
    );
  }
  return (
    <div className="stack">
      {value
        .filter((g) => g.deleted.length > 0)
        .map((g) => (
          <section
            key={g.origin.line.sourcePath}
            className="card"
            aria-label={`Excluídos de ${winPath(g.origin.line.sourcePath)}`}
          >
            <h2 className="path mono">{winPath(g.origin.line.sourcePath)}</h2>
            <ul className="list">
              {g.deleted.slice(0, 500).map((d) => {
                const last = d.lastVersion;
                return (
                  <li key={d.path} className="row">
                    <div className="grow">
                      <p className="mono path">{d.path}</p>
                      <p className="small muted">
                        Excluído antes do backup de {formatUtc(d.deletedAt)}
                        {last?.size != null &&
                          ` · última versão ${formatBytes(last.size)} de ${formatUtc(last.committedAt)}`}
                      </p>
                    </div>
                    <button
                      type="button"
                      className="btn-secondary small"
                      disabled={!last?.restorable}
                      onClick={() => {
                        if (!last) return;
                        onRestore({
                          kind: "snapshot",
                          snapshot: last.snapshotId,
                          path: last.path.split("\\"),
                          label: `${d.path} (última versão guardada)`,
                        });
                      }}
                    >
                      Restaurar
                    </button>
                  </li>
                );
              })}
            </ul>
            {g.deleted.length > 500 && (
              <p className="small muted">
                Mostrando 500 de {g.deleted.length}. Para restaurar todos,
                explore o backup de antes da exclusão e restaure a pasta.
              </p>
            )}
          </section>
        ))}
    </div>
  );
}

/** Onde restaurar e de onde (repositório ou uma cópia); roda e mostra o resultado. */
export function RestoreDialog({
  repo,
  destinations,
  target,
  pw,
  onClose,
}: {
  repo: Repository;
  destinations: Destination[];
  target: RestoreTarget;
  pw: PwMemory;
  onClose: () => void;
}) {
  const op = useOperation();
  const [parent, setParent] = useState<string | null>(null);
  const [name, setName] = useState(defaultFolderName);
  const [source, setSource] = useState("");
  const [download, setDownload] = useState<string | null>(null);
  const [permissions, setPermissions] = useState(false);
  const [result, setResult] = useState<RestoreResult | null>(null);
  const copy = destinations.find((d) => d.id === source) ?? null;
  const nameProblem = folderNameProblem(name);
  // SFTP e S3: a cópia é baixada inteira antes de abrir (o motor exige a
  // pasta para os dois).
  const needsDownload = copy !== null && copy.kind !== "folder";
  const ready =
    parent !== null &&
    nameProblem === null &&
    (!needsDownload || download !== null) &&
    !op.running;

  const go = async () => {
    if (!parent) return;
    const to = joinPath(parent, name);
    const got: { pw: string | null } = { pw: null };
    const build = (password: string | null): CliRequest => {
      const used = password ?? pw.get(repo.id);
      got.pw = used;
      return target.kind === "snapshot"
        ? {
            op: "restore",
            repo: repo.location,
            snapshot: target.snapshot,
            to,
            path: target.path ?? null,
            copy: copy ? copy.id : null,
            downloadTo: needsDownload ? download : null,
            permissions,
            password: used,
          }
        : {
            op: "restoreVersion",
            repo: repo.location,
            file: target.file,
            version: target.version,
            to,
            password: used,
          };
    };
    const r = await op.run(build);
    if (r) {
      if (got.pw !== null) pw.set(repo.id, got.pw);
      setResult(r.data as RestoreResult);
    }
  };

  const warnings = result
    ? result.notInBackup.length +
      result.previousVersion.length +
      result.metadataMissing.length +
      result.metadataWarnings.length
    : 0;

  return (
    <>
      <Modal title="Restaurar" onClose={onClose} closable={!op.running}>
        <div className="form">
          <p>
            Restaurar <strong>{target.label}</strong>.
          </p>
          {result ? (
            <>
              <p className="alert alert-ok" role="status">
                Pronto: {result.files} arquivo(s) e {result.directories}{" "}
                pasta(s) restaurados e conferidos (
                {formatBytes(result.bytesVerified)}).
              </p>
              <p>
                Estão em <span className="mono path">{result.destination}</span>
              </p>
              {(result.streams > 0 ||
                result.hardLinks > 0 ||
                result.permissionsApplied > 0) && (
                <ul className="small">
                  {result.streams > 0 && (
                    <li>
                      {result.streams} informação(ões) extra dos arquivos
                      (fluxos alternativos, como a marca “baixado da internet”)
                      também voltaram.
                    </li>
                  )}
                  {result.hardLinks > 0 && (
                    <li>
                      {result.hardLinks} nome(s) voltaram como outro nome do
                      mesmo arquivo (hard link), como era no original.
                    </li>
                  )}
                  {result.permissionsApplied > 0 && (
                    <li>
                      Permissões aplicadas em {result.permissionsApplied}{" "}
                      item(ns)
                      {result.permissionsOwnerKept > 0 &&
                        `; em ${String(result.permissionsOwnerKept)} o dono ficou sendo você (só um administrador pode trocar o dono)`}
                      .
                    </li>
                  )}
                </ul>
              )}
              {result.permissionsAvailable &&
                result.permissionsApplied === 0 && (
                  <p className="small muted">
                    As permissões originais não foram aplicadas: os arquivos
                    ficaram com as permissões da pasta onde foram criados.
                  </p>
                )}
              {warnings > 0 && (
                <div className="alert alert-warn small" role="status">
                  <p>Atenção:</p>
                  <ul>
                    {result.notInBackup.length > 0 && (
                      <li>
                        {result.notInBackup.length} item(ns) não estavam neste
                        backup (não copiados na época).
                      </li>
                    )}
                    {result.previousVersion.length > 0 && (
                      <li>
                        {result.previousVersion.length} item(ns) vieram de uma
                        versão anterior.
                      </li>
                    )}
                    {result.metadataMissing.length > 0 && (
                      <li>
                        {result.metadataMissing.length} item(ns) sem as
                        permissões ou informações extra, que não puderam ser
                        lidas naquele backup (o conteúdo está certo).
                      </li>
                    )}
                    {result.metadataWarnings.length > 0 && (
                      <li>
                        {result.metadataWarnings.length} item(ns) sem as datas,
                        atributos, permissões ou informações extra originais (o
                        conteúdo está certo).
                      </li>
                    )}
                  </ul>
                </div>
              )}
              <div className="actions">
                <button type="button" className="btn" onClick={onClose}>
                  Fechar
                </button>
              </div>
            </>
          ) : (
            <>
              <div className="field">
                <span>Onde criar a pasta nova</span>
                <div className="row">
                  <span className="mono path grow">
                    {parent ?? "nenhum lugar escolhido"}
                  </span>
                  <button
                    type="button"
                    className="btn-secondary"
                    disabled={op.running}
                    onClick={() =>
                      void api
                        .pickFolder("Onde criar a pasta restaurada")
                        .then((p) => {
                          if (p) setParent(p);
                        })
                        .catch((e: unknown) => {
                          op.setError(describeError(e));
                        })
                    }
                  >
                    <IconFolder /> Escolher…
                  </button>
                </div>
              </div>
              <label className="field">
                <span>Nome da pasta nova</span>
                <input
                  value={name}
                  disabled={op.running}
                  aria-invalid={nameProblem !== null}
                  onChange={(e) => {
                    setName(e.target.value);
                  }}
                />
              </label>
              {nameProblem && (
                <p className="small field-error">{nameProblem}</p>
              )}
              {destinations.length > 0 && (
                <label className="field">
                  <span>Restaurar de</span>
                  <select
                    value={source}
                    disabled={op.running}
                    onChange={(e) => {
                      setSource(e.target.value);
                      setDownload(null);
                    }}
                  >
                    <option value="">
                      Repositório original ({repo.location})
                    </option>
                    {destinations.map((d) => (
                      <option key={d.id} value={d.id}>
                        Cópia: {KIND_LABEL[d.kind] ?? d.kind} — {d.location}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {copy && (
                <p className="small muted">
                  Use a cópia quando o repositório original se perdeu ou está
                  danificado. O conteúdo é conferido do mesmo jeito.
                </p>
              )}
              {needsDownload && (
                <div className="field">
                  <span>Pasta local para baixar a cópia do servidor</span>
                  <div className="row">
                    <span className="mono path grow">
                      {download ?? "nenhuma escolhida"}
                    </span>
                    <button
                      type="button"
                      className="btn-secondary"
                      disabled={op.running}
                      onClick={() =>
                        void api
                          .pickFolder("Pasta vazia para baixar a cópia")
                          .then((p) => {
                            if (p) setDownload(p);
                          })
                          .catch((e: unknown) => {
                            op.setError(describeError(e));
                          })
                      }
                    >
                      <IconFolder /> Escolher…
                    </button>
                  </div>
                </div>
              )}
              {target.kind === "snapshot" && (
                <>
                  <label className="check">
                    <input
                      type="checkbox"
                      checked={permissions}
                      disabled={op.running}
                      onChange={(e) => {
                        setPermissions(e.target.checked);
                      }}
                    />
                    <span>Restaurar também as permissões</span>
                  </label>
                  <p className="small muted">
                    {permissions
                      ? "Cada arquivo volta com quem podia abrir e alterar, como no backup. Cuidado: se o backup veio de outro computador ou de outro usuário, você pode ficar sem acesso aos arquivos restaurados."
                      : "Recomendado deixar desmarcado: os arquivos ficam com as permissões da pasta onde forem criados, e você consegue abri-los."}
                  </p>
                </>
              )}
              {parent && !nameProblem && (
                <p className="small muted">
                  Vai criar{" "}
                  <span className="mono path">{joinPath(parent, name)}</span>.
                  Se ela já existir, nada é feito.
                </p>
              )}
              {op.running && <ProgressBar progress={op.progress} />}
              {op.error && (
                <p className="alert alert-error" role="alert">
                  {op.error}
                </p>
              )}
              <div className="actions">
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  onClick={onClose}
                >
                  Cancelar
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={!ready}
                  onClick={() => void go()}
                >
                  <IconRestore /> Restaurar
                </button>
              </div>
            </>
          )}
        </div>
      </Modal>
      {op.dialog}
    </>
  );
}
