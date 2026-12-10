import { useState, type SyntheticEvent } from "react";
import { api, describeError } from "../api";
import type { CliRequest } from "../bindings/CliRequest";
import type { DownloadReport, RepoOpenResult } from "../cliTypes";
import { Modal } from "../components/Modal";
import { AUDIT_NOTICE } from "../notices";

type Source = "folder" | "sftp" | "s3";

const SOURCE_LABEL: Record<Source, string> = {
  folder: "Pasta (disco externo, pendrive, pasta de rede)",
  sftp: "Servidor SFTP",
  s3: "Bucket S3",
};

/** "AAAA-MM-DD HH:MM", como a CLI lê `--em`. */
const AT_FORMAT = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/;

/**
 * Abrir um repositório que já existe (computador novo, disco levado de
 * outro computador): pasta e senha, ou a chave de recuperação (R134). Se
 * só sobrou a cópia num servidor SFTP ou S3, ela é baixada antes, sem
 * cadastro, conferida arquivo por arquivo (R135).
 */
export function OpenRepo({ onClose }: { onClose: (opened: boolean) => void }) {
  const [source, setSource] = useState<Source>("folder");
  const [path, setPath] = useState("");
  const [target, setTarget] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [keyFile, setKeyFile] = useState("");
  const [serverSecret, setServerSecret] = useState("");
  const [url, setUrl] = useState("");
  const [region, setRegion] = useState("");
  const [accessKey, setAccessKey] = useState("");
  const [at, setAt] = useState("");
  const [downloaded, setDownloaded] = useState<string | null>(null);
  const [byKey, setByKey] = useState(false);
  const [secret, setSecret] = useState("");
  const [remember, setRemember] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<RepoOpenResult | null>(null);
  const [usedKey, setUsedKey] = useState(false);

  const fromServer = source !== "folder";
  // Já baixada nesta janela (senha errada na abertura): não baixa de novo.
  const needsDownload = fromServer && downloaded !== path;
  const serverProblem = !needsDownload
    ? null
    : source === "sftp"
      ? !/^[^@\s]+@[^\s]+$/.test(target)
        ? "Endereço: usuario@servidor:porta/pasta"
        : !fingerprint.startsWith("SHA256:")
          ? "Impressão digital do servidor: SHA256:… (peça ao administrador)"
          : keyFile === "" && serverSecret === ""
            ? "Informe a senha do servidor ou escolha um arquivo de chave SSH."
            : null
      : !url.startsWith("https://")
        ? "Endereço do bucket: https://…"
        : region.trim() === "" || accessKey.trim() === "" || serverSecret === ""
          ? "Preencha região, chave de acesso e segredo."
          : at.trim() !== "" && !AT_FORMAT.test(at.trim())
            ? "Data da cópia: AAAA-MM-DD HH:MM (ou deixe vazio)."
            : null;
  const problem =
    path === ""
      ? fromServer
        ? "Escolha a pasta onde baixar a cópia."
        : "Escolha a pasta do repositório."
      : (serverProblem ??
        (secret.trim() === ""
          ? byKey
            ? "Digite a chave de recuperação."
            : "Digite a senha."
          : null));

  const recoverRequest = (): CliRequest =>
    source === "sftp"
      ? {
          op: "copyRecoverSftp",
          to: path,
          target: target.trim(),
          fingerprint: fingerprint.trim(),
          keyFile: keyFile || null,
          secret: serverSecret || null,
        }
      : {
          op: "copyRecoverS3",
          to: path,
          url: url.trim(),
          region: region.trim(),
          accessKey: accessKey.trim(),
          addressing: null,
          at: at.trim() === "" ? null : at.trim(),
          secret: serverSecret,
        };

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (problem) return;
    setError(null);
    try {
      if (needsDownload) {
        setBusy("Baixando e conferindo a cópia…");
        const d = (await api.cli(recoverRequest())).data as DownloadReport;
        if (!d.complete) {
          setError(
            `A cópia não veio inteira: ${String(d.problems.length)} arquivo(s) com problema (${d.problems[0]?.detail ?? "veja o registro"}). O que veio ficou na pasta; tentar de novo continua de onde parou.`,
          );
          return;
        }
        setServerSecret("");
        setDownloaded(path);
      }
      setBusy("Abrindo…");
      const r = await api.cli({
        op: "repoOpen",
        path,
        secret: byKey ? secret.trim() : secret,
        recovery: byKey,
        remember,
      });
      setSecret("");
      setUsedKey(byKey);
      setResult(r.data as RepoOpenResult);
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(null);
    }
  };

  if (result) {
    return (
      <Modal
        title="Repositório aberto"
        onClose={() => {
          onClose(true);
        }}
      >
        <div className="form">
          <p role="status">
            {result.versions === 1
              ? "1 versão encontrada."
              : `${String(result.versions)} versões encontradas.`}{" "}
            Elas já aparecem em “Meus backups” e em “Restaurar”.
          </p>
          {fromServer && (
            <p className="small muted">
              A cópia foi baixada para {path}, e esta pasta passou a ser o
              repositório neste computador.
            </p>
          )}
          {result.movedFrom && (
            <p className="small muted">
              Este repositório estava registrado em {result.movedFrom}; o local
              foi atualizado.
            </p>
          )}
          {result.warnings.map((w) => (
            <p key={w} className="alert alert-warn small" role="alert">
              {w}
            </p>
          ))}
          {usedKey && (
            <p className="small">
              Você abriu com a chave de recuperação. Se não lembra a senha, crie
              uma nova em Configurações → Senha → “Esqueci a senha”.
            </p>
          )}
          <div className="actions">
            <button
              type="button"
              className="btn"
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
      title="Abrir repositório existente"
      onClose={() => {
        onClose(false);
      }}
      closable={busy === null}
    >
      <form className="form" onSubmit={(e) => void submit(e)}>
        <p className="small muted">
          Para um repositório que já existe: num disco externo, numa pasta de
          rede, copiado de outro computador ou só numa cópia num servidor. Nada
          no repositório (nem na cópia) é alterado.
        </p>
        <p className="alert alert-warn small" role="note">
          {AUDIT_NOTICE}
        </p>
        <fieldset className="field">
          <legend>Onde ele está</legend>
          {(["folder", "sftp", "s3"] as const).map((s) => (
            <label key={s} className="check">
              <input
                type="radio"
                name="onde-esta"
                checked={source === s}
                onChange={() => {
                  setSource(s);
                  setPath("");
                  setServerSecret("");
                  setError(null);
                }}
              />
              <span>{SOURCE_LABEL[s]}</span>
            </label>
          ))}
        </fieldset>

        {source === "sftp" && (
          <>
            <label className="field">
              <span>Endereço da cópia</span>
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
                value={serverSecret}
                onChange={(e) => {
                  setServerSecret(e.target.value);
                }}
              />
            </label>
          </>
        )}

        {source === "s3" && (
          <>
            <label className="field">
              <span>Endereço da cópia no bucket</span>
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
                value={serverSecret}
                onChange={(e) => {
                  setServerSecret(e.target.value);
                }}
              />
            </label>
            <label className="field">
              <span>
                Como a cópia era em (opcional; só bucket com versões, por
                exemplo antes de um ataque)
              </span>
              <input
                value={at}
                placeholder="AAAA-MM-DD HH:MM"
                onChange={(e) => {
                  setAt(e.target.value);
                }}
              />
            </label>
          </>
        )}

        <div className="field">
          <span>
            {fromServer
              ? "Pasta onde baixar a cópia (vazia; vira o repositório neste computador)"
              : "Pasta do repositório"}
          </span>
          <div className="row">
            <input
              readOnly
              value={path}
              placeholder="Nenhuma pasta escolhida"
              aria-label={
                fromServer ? "Pasta onde baixar" : "Pasta do repositório"
              }
            />
            <button
              type="button"
              className="btn-secondary"
              onClick={() =>
                void api
                  .pickFolder(
                    fromServer
                      ? "Pasta onde baixar a cópia"
                      : "Pasta do repositório existente",
                  )
                  .then((p) => {
                    if (p) setPath(p);
                  })
              }
            >
              Escolher…
            </button>
          </div>
        </div>

        <fieldset className="field">
          <legend>Como abrir</legend>
          <label className="check">
            <input
              type="radio"
              name="como-abrir"
              checked={!byKey}
              onChange={() => {
                setByKey(false);
                setSecret("");
              }}
            />
            <span>Com a senha</span>
          </label>
          <label className="check">
            <input
              type="radio"
              name="como-abrir"
              checked={byKey}
              onChange={() => {
                setByKey(true);
                setSecret("");
              }}
            />
            <span>Esqueci a senha: usar a chave de recuperação</span>
          </label>
        </fieldset>
        <label className="field">
          <span>{byKey ? "Chave de recuperação" : "Senha do repositório"}</span>
          <input
            type={byKey ? "text" : "password"}
            className={byKey ? "mono" : undefined}
            autoComplete="off"
            spellCheck={false}
            value={secret}
            onChange={(e) => {
              setSecret(e.target.value);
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
        {busy && (
          <p className="small" aria-live="polite">
            {busy}
          </p>
        )}
        {error && (
          <p className="alert alert-error" role="alert">
            {error}
          </p>
        )}
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={busy !== null}
            onClick={() => {
              onClose(false);
            }}
          >
            Cancelar
          </button>
          <button
            type="submit"
            className="btn"
            disabled={busy !== null || problem !== null}
          >
            {busy !== null
              ? "Aguarde…"
              : needsDownload
                ? "Baixar e abrir"
                : "Abrir"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
