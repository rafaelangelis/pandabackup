import { useState, type SyntheticEvent } from "react";
import { api, describeError } from "../api";
import type { CliRequest } from "../bindings/CliRequest";
import type {
  CopyCheck,
  Destination,
  Repository,
  SendResult,
} from "../cliTypes";
import {
  IconCheck,
  IconPlus,
  IconTrash,
  IconUpload,
} from "../components/Icons";
import { Modal } from "../components/Modal";
import { ProgressBar } from "../components/ProgressBar";
import { committed, KIND_LABEL, loadOverview, useLoad } from "../data";
import { formatAgo, formatBytes } from "../format";
import { ConfirmDialog, useOperation } from "../useOperation";

export function Destinations() {
  const { value: ov, error, reload } = useLoad(loadOverview);
  const op = useOperation();
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<Destination | null>(null);
  const [result, setResult] = useState<{
    tone: "ok" | "warn" | "error";
    text: string;
  } | null>(null);

  if (error && !ov) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler os destinos: {error}
      </div>
    );
  }
  if (!ov) return <p aria-live="polite">Carregando…</p>;

  const send = async (d: Destination) => {
    setResult(null);
    const r = await op.run(() => ({ op: "destSend", id: d.id }));
    if (r) {
      const s = r.data as SendResult;
      setResult(
        s.problems.length > 0
          ? {
              tone: "error",
              text: `Envio com ${s.problems.length} problema(s); tente de novo (o envio retoma de onde parou).`,
            }
          : {
              tone: "ok",
              text: `Cópia em dia: ${s.filesSent} arquivo(s) enviado(s) (${formatBytes(s.bytesSent)}), ${s.filesAlreadyThere} já estavam lá; ${s.snapshotsOnCopy} snapshot(s) na cópia.`,
            },
      );
      await reload();
    }
  };
  const verify = async (d: Destination, full: boolean) => {
    setResult(null);
    // A conferência completa de uma cópia num servidor (SFTP, S3) baixa a
    // cópia inteira numa pasta local vazia antes de abrir.
    let downloadTo: string | null = null;
    if (full && d.kind !== "folder") {
      try {
        downloadTo = await api.pickFolder(
          "Pasta vazia para baixar a cópia (conferência completa)",
        );
      } catch (e: unknown) {
        op.setError(describeError(e));
        return;
      }
      if (!downloadTo) return;
    }
    const r = await op.run((password) => ({
      op: "destVerify",
      id: d.id,
      full,
      password: full ? password : null,
      downloadTo,
    }));
    if (r) {
      const c = r.data as CopyCheck;
      const bad = c.corrupt.length + c.sizeMismatch.length;
      setResult(
        bad > 0 || r.problems
          ? {
              tone: "error",
              text: `A cópia tem problema: ${c.corrupt.length} arquivo(s) danificado(s), ${c.sizeMismatch.length} com tamanho errado. Envie de novo; se continuar, troque o destino.`,
            }
          : c.notYetSent.length > 0
            ? {
                tone: "warn",
                text: `A cópia está íntegra, mas faltam ${c.notYetSent.length} arquivo(s): use “Enviar agora”.`,
              }
            : {
                tone: "ok",
                text: `A cópia está íntegra e completa (${c.snapshotsOnCopy} snapshot(s)).`,
              },
      );
      await reload();
    }
  };
  const remove = async (d: Destination) => {
    setRemoving(null);
    if (await op.run(() => ({ op: "destRemove", id: d.id }))) await reload();
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Destinos</h1>
        <button
          type="button"
          className="btn"
          disabled={ov.repos.length === 0}
          onClick={() => {
            setAdding(true);
          }}
        >
          <IconPlus /> Novo destino
        </button>
      </header>
      <p className="muted">
        Um destino recebe uma cópia do repositório (já cifrada): outro disco, um
        servidor SFTP ou um bucket S3. Ter uma cópia fora deste computador
        protege contra perda do disco e ransomware.
      </p>
      {ov.repos.length === 0 && (
        <p className="alert alert-warn" role="status">
          Crie um repositório em “Meus backups” antes de cadastrar um destino.
        </p>
      )}

      {op.running && <ProgressBar progress={op.progress} />}
      {op.error && (
        <p className="alert alert-error" role="alert">
          {op.error}
        </p>
      )}
      {result && !op.running && (
        <p className={`alert alert-${result.tone}`} role="status">
          {result.text}
        </p>
      )}

      {ov.repos.length > 0 && ov.destinations.length === 0 && (
        <div className="card empty">
          <p>Nenhum destino ainda.</p>
        </div>
      )}

      {ov.repos.map((repo) => {
        const list = ov.destinations.filter((d) => d.repositoryId === repo.id);
        if (list.length === 0) return null;
        const n = committed(ov.snapshots[repo.id]).length;
        return (
          <section
            key={repo.id}
            className="card"
            aria-label={`Destinos de ${repo.location}`}
          >
            <div className="card-head">
              <h2 className="path mono">{repo.location}</h2>
            </div>
            <ul className="list">
              {list.map((d) => {
                const behind =
                  d.snapshotsOnCopy === null || d.snapshotsOnCopy < n;
                return (
                  <li key={d.id} className="row">
                    <div className="grow">
                      <p>
                        <strong>{KIND_LABEL[d.kind] ?? d.kind}</strong>{" "}
                        <span className="path mono">{d.location}</span>
                      </p>
                      <p className="small muted">
                        <span className={`badge badge-${lastTone(d, behind)}`}>
                          {lastLabel(d, behind)}
                        </span>{" "}
                        último envio completo {formatAgo(d.lastSuccessAt)}
                        {d.snapshotsOnCopy !== null &&
                          ` · ${d.snapshotsOnCopy} de ${n} snapshot(s) na cópia`}
                      </p>
                      {d.lastResult &&
                        d.lastResult !== "ok" &&
                        d.lastDetail && (
                          <p className="small alert alert-warn">
                            {d.lastDetail}
                          </p>
                        )}
                    </div>
                    <div className="actions">
                      <button
                        type="button"
                        className="btn"
                        disabled={op.running}
                        onClick={() => void send(d)}
                      >
                        <IconUpload /> Enviar agora
                      </button>
                      <button
                        type="button"
                        className="btn-secondary"
                        disabled={op.running}
                        title="Relê cada arquivo da cópia e confere a integridade, sem senha."
                        onClick={() => void verify(d, false)}
                      >
                        <IconCheck /> Conferir
                      </button>
                      <button
                        type="button"
                        className="btn-secondary"
                        disabled={op.running}
                        title="Abre a cópia com a senha e decifra tudo: prova que dá para restaurar dela."
                        onClick={() => void verify(d, true)}
                      >
                        Conferir completo
                      </button>
                      <button
                        type="button"
                        className="btn-ghost"
                        aria-label={`Remover o destino ${d.location}`}
                        disabled={op.running}
                        onClick={() => {
                          setRemoving(d);
                        }}
                      >
                        <IconTrash />
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}

      {adding && (
        <AddDestination
          repos={ov.repos}
          onClose={(added) => {
            setAdding(false);
            if (added) void reload();
          }}
        />
      )}
      {removing && (
        <ConfirmDialog
          title="Remover destino?"
          confirmLabel="Remover cadastro"
          danger
          onAnswer={(yes) => {
            if (yes) void remove(removing);
            else setRemoving(null);
          }}
        >
          <p>
            Remove só o cadastro e a senha guardada de{" "}
            <span className="mono path">{removing.location}</span>.{" "}
            <strong>A cópia que já está lá não é apagada.</strong>
          </p>
        </ConfirmDialog>
      )}
      {op.dialog}
    </div>
  );
}

function lastTone(
  d: Destination,
  behind: boolean,
): "ok" | "warn" | "error" | "muted" {
  if (d.lastResult && d.lastResult !== "ok") return "error";
  if (!d.lastSuccessAt) return "muted";
  return behind ? "warn" : "ok";
}

function lastLabel(d: Destination, behind: boolean): string {
  if (d.lastResult && d.lastResult !== "ok") return "Último envio falhou";
  if (!d.lastSuccessAt) return "Nunca enviado";
  return behind ? "Desatualizado" : "Em dia";
}

type Kind = "folder" | "sftp" | "s3";

/** Cadastro de destino. Nada é enviado no cadastro. */
export function AddDestination({
  repos,
  onClose,
}: {
  repos: Repository[];
  onClose: (added: boolean) => void;
}) {
  const [repo, setRepo] = useState(repos[0]?.location ?? "");
  const [kind, setKind] = useState<Kind>("folder");
  const [folder, setFolder] = useState("");
  const [target, setTarget] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [keyFile, setKeyFile] = useState("");
  const [secret, setSecret] = useState("");
  const [url, setUrl] = useState("");
  const [region, setRegion] = useState("");
  const [accessKey, setAccessKey] = useState("");
  const [immutable, setImmutable] = useState("");
  const op = useOperation();

  const days = immutable.trim() === "" ? null : Number(immutable);
  const problem =
    repo === ""
      ? "Escolha o repositório."
      : kind === "folder"
        ? folder === ""
          ? "Escolha a pasta da cópia."
          : null
        : kind === "sftp"
          ? !/^[^@\s]+@[^\s]+$/.test(target)
            ? "Endereço: usuario@servidor:porta/pasta"
            : !fingerprint.startsWith("SHA256:")
              ? "Impressão digital do servidor: SHA256:… (peça ao administrador)"
              : keyFile === "" && secret === ""
                ? "Informe a senha do servidor ou escolha um arquivo de chave SSH."
                : null
          : !url.startsWith("https://")
            ? "Endereço do bucket: https://…"
            : region.trim() === "" || accessKey.trim() === "" || secret === ""
              ? "Preencha região, chave de acesso e segredo."
              : days !== null && !(Number.isInteger(days) && days > 0)
                ? "Dias de imutabilidade: número inteiro maior que zero."
                : null;

  const request = (): CliRequest =>
    kind === "folder"
      ? { op: "destAddFolder", repo, path: folder }
      : kind === "sftp"
        ? {
            op: "destAddSftp",
            repo,
            target: target.trim(),
            fingerprint: fingerprint.trim(),
            keyFile: keyFile || null,
            secret: secret || null,
          }
        : {
            op: "destAddS3",
            repo,
            url: url.trim(),
            region: region.trim(),
            accessKey: accessKey.trim(),
            addressing: null,
            immutableDays: days,
            secret,
          };

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (problem) return;
    const r = await op.run(() => request());
    if (r) {
      setSecret("");
      onClose(true);
    }
  };

  return (
    <Modal
      title="Novo destino"
      onClose={() => {
        onClose(false);
      }}
      closable={!op.running}
    >
      <form className="form" onSubmit={(e) => void submit(e)}>
        <label className="field">
          <span>Repositório</span>
          <select
            value={repo}
            onChange={(e) => {
              setRepo(e.target.value);
            }}
          >
            {repos.map((r) => (
              <option key={r.id} value={r.location}>
                {r.location}
              </option>
            ))}
          </select>
        </label>
        <fieldset className="choices choices-row">
          <legend>Tipo</legend>
          {(["folder", "sftp", "s3"] as Kind[]).map((k) => (
            <label key={k} className="choice">
              <input
                type="radio"
                name="kind"
                checked={kind === k}
                onChange={() => {
                  setKind(k);
                  setSecret("");
                }}
              />
              <span>{KIND_LABEL[k]}</span>
            </label>
          ))}
        </fieldset>

        {kind === "folder" && (
          <div className="field">
            <span>Pasta da cópia (outro disco, pendrive ou pasta de rede)</span>
            <div className="row">
              <input
                readOnly
                value={folder}
                placeholder="Nenhuma pasta escolhida"
                aria-label="Pasta da cópia"
              />
              <button
                type="button"
                className="btn-secondary"
                onClick={() =>
                  void api.pickFolder("Pasta da cópia").then((p) => {
                    if (p) setFolder(p);
                  })
                }
              >
                Escolher…
              </button>
            </div>
          </div>
        )}

        {kind === "sftp" && (
          <>
            <label className="field">
              <span>Endereço</span>
              <input
                value={target}
                placeholder="usuario@servidor:22/backups/pc1"
                onChange={(e) => {
                  setTarget(e.target.value);
                }}
              />
            </label>
            <label className="field">
              <span>Impressão digital do servidor</span>
              <input
                value={fingerprint}
                placeholder="SHA256:…"
                onChange={(e) => {
                  setFingerprint(e.target.value);
                }}
              />
              <small className="muted">
                Confirma que é o servidor certo. Peça ao administrador; o app
                recusa se não bater.
              </small>
            </label>
            <div className="field">
              <span>Arquivo de chave SSH (opcional; sem ele, usa a senha)</span>
              <div className="row">
                <input
                  readOnly
                  value={keyFile}
                  placeholder="Nenhum"
                  aria-label="Arquivo de chave SSH"
                />
                <button
                  type="button"
                  className="btn-secondary"
                  onClick={() =>
                    void api.pickFile("Chave SSH").then((p) => {
                      if (p) setKeyFile(p);
                    })
                  }
                >
                  Escolher…
                </button>
              </div>
            </div>
            <label className="field">
              <span>
                {keyFile ? "Frase da chave (se tiver)" : "Senha do servidor"}
              </span>
              <input
                type="password"
                autoComplete="off"
                value={secret}
                onChange={(e) => {
                  setSecret(e.target.value);
                }}
              />
            </label>
          </>
        )}

        {kind === "s3" && (
          <>
            <label className="field">
              <span>Endereço do bucket</span>
              <input
                value={url}
                placeholder="https://s3.us-east-1.amazonaws.com/meu-bucket/pc1"
                onChange={(e) => {
                  setUrl(e.target.value);
                }}
              />
            </label>
            <div className="row">
              <label className="field grow">
                <span>Região</span>
                <input
                  value={region}
                  onChange={(e) => {
                    setRegion(e.target.value);
                  }}
                />
              </label>
              <label className="field grow">
                <span>Chave de acesso</span>
                <input
                  value={accessKey}
                  onChange={(e) => {
                    setAccessKey(e.target.value);
                  }}
                />
              </label>
            </div>
            <label className="field">
              <span>Segredo da chave de acesso</span>
              <input
                type="password"
                autoComplete="off"
                value={secret}
                onChange={(e) => {
                  setSecret(e.target.value);
                }}
              />
            </label>
            <label className="field">
              <span>
                Imutável por quantos dias (opcional; o bucket precisa ter Object
                Lock)
              </span>
              <input
                inputMode="numeric"
                value={immutable}
                onChange={(e) => {
                  setImmutable(e.target.value);
                }}
              />
            </label>
          </>
        )}

        <p className="small muted">
          O cadastro confere o acesso e guarda a senha protegida pelo Windows.
          Nada é enviado agora.
        </p>
        {problem && <p className="small muted">{problem}</p>}
        {op.running && (
          <ProgressBar progress={op.progress} label="Conferindo o acesso" />
        )}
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
            onClick={() => {
              onClose(false);
            }}
          >
            Cancelar
          </button>
          <button
            type="submit"
            className="btn"
            disabled={op.running || problem !== null}
          >
            Cadastrar
          </button>
        </div>
      </form>
    </Modal>
  );
}
