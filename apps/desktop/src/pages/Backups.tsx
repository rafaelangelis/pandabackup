import { useState, type SyntheticEvent } from "react";
import { api, describeError } from "../api";
import type {
  MonitoredFolder,
  RepoInitResult,
  Repository,
  SnapshotCreated,
} from "../cliTypes";
import {
  IconFolder,
  IconPause,
  IconPlay,
  IconPlus,
  IconTrash,
} from "../components/Icons";
import { Modal } from "../components/Modal";
import { ProgressBar } from "../components/ProgressBar";
import {
  committed,
  folderState,
  lastCommitted,
  loadOverview,
  useLoad,
} from "../data";
import { formatAgo, formatBytes } from "../format";
import { AUDIT_NOTICE } from "../notices";
import { OpenRepo } from "./OpenRepo";
import { ConfirmDialog, useOperation } from "../useOperation";

/** Mínimo de caracteres da senha nova: o mesmo do motor (MIN_PASSWORD_CHARS), que confere de novo. */
export const MIN_PASSWORD = 10;

export function Backups() {
  const { value: ov, error, reload } = useLoad(loadOverview);
  const op = useOperation();
  const [creating, setCreating] = useState(false);
  const [opening, setOpening] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [removing, setRemoving] = useState<MonitoredFolder | null>(null);

  if (error && !ov) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler os backups: {error}
      </div>
    );
  }
  if (!ov) return <p aria-live="polite">Carregando…</p>;

  const backupNow = async (repo: Repository, dir: string) => {
    setDone(null);
    const r = await op.run((password) => ({
      op: "snapshotCreate",
      repo: repo.location,
      dir,
      password,
    }));
    if (r) {
      const id = (r.data as SnapshotCreated).snapshotId;
      setDone(`Backup concluído e confirmado (snapshot ${id.slice(0, 8)}).`);
      await reload();
    }
  };
  const backupOther = async (repo: Repository) => {
    const dir = await api.pickFolder("Pasta para fazer backup agora");
    if (dir) await backupNow(repo, dir);
  };
  const addFolder = async (repo: Repository) => {
    const dir = await api.pickFolder("Pasta para monitorar");
    if (!dir) return;
    setDone(null);
    const r = await op.run(() => ({
      op: "monitorAdd",
      repo: repo.location,
      dir,
    }));
    if (r) {
      setDone(
        "Pasta cadastrada. O backup a cada alteração roda pelo serviço (ou `monitor run`).",
      );
      await reload();
    }
  };
  const pause = async (f: MonitoredFolder) => {
    if (await op.run(() => ({ op: "monitorPause", folder: f.folder.id })))
      await reload();
  };
  const resume = async (f: MonitoredFolder) => {
    if (
      await op.run((password) => ({
        op: "monitorResume",
        folder: f.folder.id,
        password,
      }))
    )
      await reload();
  };
  const remove = async (f: MonitoredFolder) => {
    setRemoving(null);
    if (await op.run(() => ({ op: "monitorRemove", folder: f.folder.id })))
      await reload();
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Meus backups</h1>
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            onClick={() => {
              setOpening(true);
            }}
          >
            <IconFolder /> Abrir repositório existente
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => {
              setCreating(true);
            }}
          >
            <IconPlus /> Novo repositório
          </button>
        </div>
      </header>
      <p className="muted">
        Um repositório é a pasta cifrada onde as versões ficam guardadas.
        Escolha um disco diferente do que tem os originais.
      </p>

      {op.running && <ProgressBar progress={op.progress} />}
      {op.error && (
        <p className="alert alert-error" role="alert">
          {op.error}
        </p>
      )}
      {done && !op.running && (
        <p className="alert alert-ok" role="status">
          {done}
        </p>
      )}

      {ov.repos.length === 0 && (
        <div className="card empty">
          <p>Nenhum repositório ainda.</p>
          <p className="muted small">
            Já tem backups de outro computador ou de um disco externo? Use
            “Abrir repositório existente”.
          </p>
          <button
            type="button"
            className="btn"
            onClick={() => {
              setCreating(true);
            }}
          >
            Criar o primeiro
          </button>
        </div>
      )}

      {ov.repos.map((repo) => {
        const snaps = committed(ov.snapshots[repo.id]);
        const last = lastCommitted(ov.snapshots[repo.id]);
        const folders = ov.folders.filter(
          (f) => f.folder.repositoryId === repo.id,
        );
        return (
          <section
            key={repo.id}
            className="card"
            aria-label={`Repositório ${repo.location}`}
          >
            <div className="card-head">
              <div>
                <h2 className="path mono">{repo.location}</h2>
                {ov.snapshotErrors[repo.id] && (
                  <p className="alert alert-warn small" role="status">
                    Versões não lidas: {ov.snapshotErrors[repo.id]}
                  </p>
                )}
                <p className="muted small">
                  {snaps.length} versão(ões) · último backup{" "}
                  {last?.committedAt ? formatAgo(last.committedAt) : "nunca"}
                  {last?.logicalBytes != null &&
                    ` · ${formatBytes(last.logicalBytes)}`}
                </p>
              </div>
              <div className="actions">
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  onClick={() => void backupOther(repo)}
                >
                  Backup de uma pasta…
                </button>
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  onClick={() => void addFolder(repo)}
                >
                  <IconFolder /> Monitorar pasta
                </button>
              </div>
            </div>
            {folders.length === 0 ? (
              <p className="muted small">
                Nenhuma pasta monitorada neste repositório.
              </p>
            ) : (
              <ul className="list">
                {folders.map((f) => {
                  const s = folderState(f);
                  return (
                    <li key={f.folder.id} className="row">
                      <div className="grow">
                        <p className="path mono">{f.folder.sourcePath}</p>
                        <p className="small muted">
                          <span className={`badge badge-${s.tone}`}>
                            {s.label}
                          </span>
                          {f.folder.pendingEvents > 0 &&
                            ` · ${f.folder.pendingEvents} alteração(ões) na fila`}
                          {f.folder.stateDetail && ` · ${f.folder.stateDetail}`}
                        </p>
                      </div>
                      <div className="actions">
                        <button
                          type="button"
                          className="btn"
                          disabled={op.running}
                          onClick={() =>
                            void backupNow(repo, f.folder.sourcePath)
                          }
                        >
                          Backup agora
                        </button>
                        {f.pause ? (
                          <button
                            type="button"
                            className="btn-secondary"
                            disabled={op.running}
                            onClick={() => void resume(f)}
                          >
                            <IconPlay /> Retomar
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="btn-secondary"
                            disabled={op.running}
                            onClick={() => void pause(f)}
                          >
                            <IconPause /> Pausar
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn-ghost"
                          aria-label={`Parar de monitorar ${f.folder.sourcePath}`}
                          disabled={op.running}
                          onClick={() => {
                            setRemoving(f);
                          }}
                        >
                          <IconTrash />
                        </button>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        );
      })}

      {creating && (
        <CreateRepo
          onClose={(created) => {
            setCreating(false);
            if (created) void reload();
          }}
        />
      )}
      {opening && (
        <OpenRepo
          onClose={(opened) => {
            setOpening(false);
            if (opened) void reload();
          }}
        />
      )}
      {removing && (
        <ConfirmDialog
          title="Parar de monitorar?"
          confirmLabel="Parar de monitorar"
          danger
          onAnswer={(yes) => {
            if (yes) void remove(removing);
            else setRemoving(null);
          }}
        >
          <p>
            A pasta{" "}
            <span className="mono path">{removing.folder.sourcePath}</span>{" "}
            deixa de ter backup automático.{" "}
            <strong>Nenhum backup já feito é apagado.</strong>
          </p>
        </ConfirmDialog>
      )}
      {op.dialog}
    </div>
  );
}

/** Criar repositório: pasta, senha duas vezes e a chave de recuperação. */
export function CreateRepo({
  onClose,
}: {
  onClose: (created: boolean) => void;
}) {
  const [path, setPath] = useState("");
  const [pw, setPw] = useState("");
  const [pw2, setPw2] = useState("");
  const [remember, setRemember] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [key, setKey] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const problem =
    path === ""
      ? "Escolha a pasta do repositório."
      : pw.length < MIN_PASSWORD
        ? `A senha precisa de pelo menos ${MIN_PASSWORD} caracteres.`
        : pw !== pw2
          ? "As duas senhas não são iguais."
          : null;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (problem) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.cli({ op: "repoInit", path, password: pw, remember });
      setPw("");
      setPw2("");
      setKey((r.data as RepoInitResult).recoveryKey);
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  if (key) {
    return (
      <Modal
        title="Chave de recuperação"
        onClose={() => {
          onClose(true);
        }}
        closable={saved}
      >
        <div className="form">
          <p>
            Se a senha for esquecida, <strong>só esta chave</strong> abre o
            repositório. Ela aparece <strong>uma única vez</strong>: anote no
            papel ou guarde num gerenciador de senhas, longe deste computador.
          </p>
          <p className="recovery-key mono" aria-label="Chave de recuperação">
            {key}
          </p>
          <label className="check">
            <input
              type="checkbox"
              checked={saved}
              onChange={(e) => {
                setSaved(e.target.checked);
              }}
            />
            <span>Guardei a chave de recuperação em lugar seguro</span>
          </label>
          <div className="actions">
            <button
              type="button"
              className="btn"
              disabled={!saved}
              onClick={() => {
                onClose(true);
              }}
            >
              Concluir
            </button>
          </div>
        </div>
      </Modal>
    );
  }

  return (
    <Modal
      title="Novo repositório"
      onClose={() => {
        onClose(false);
      }}
      closable={!busy}
    >
      <form className="form" onSubmit={(e) => void submit(e)}>
        <p className="alert alert-warn small" role="note">
          {AUDIT_NOTICE}
        </p>
        <div className="field">
          <span>Pasta do repositório (vazia)</span>
          <div className="row">
            <input
              readOnly
              value={path}
              placeholder="Nenhuma pasta escolhida"
              aria-label="Pasta do repositório"
            />
            <button
              type="button"
              className="btn-secondary"
              onClick={() =>
                void api.pickFolder("Pasta do novo repositório").then((p) => {
                  if (p) setPath(p);
                })
              }
            >
              Escolher…
            </button>
          </div>
        </div>
        <label className="field">
          <span>Senha</span>
          <input
            type="password"
            autoComplete="new-password"
            value={pw}
            onChange={(e) => {
              setPw(e.target.value);
            }}
          />
        </label>
        <label className="field">
          <span>Repita a senha</span>
          <input
            type="password"
            autoComplete="new-password"
            value={pw2}
            onChange={(e) => {
              setPw2(e.target.value);
            }}
          />
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => {
              setRemember(e.target.checked);
            }}
          />
          <span>
            Lembrar a chave neste computador (protegida pelo Windows na sua
            conta). Permite backup automático sem digitar a senha.
          </span>
        </label>
        {problem && path !== "" && <p className="small muted">{problem}</p>}
        {error && (
          <p className="alert alert-error" role="alert">
            {error}
          </p>
        )}
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={busy}
            onClick={() => {
              onClose(false);
            }}
          >
            Cancelar
          </button>
          <button
            type="submit"
            className="btn"
            disabled={busy || problem !== null}
          >
            {busy ? "Criando…" : "Criar repositório"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
