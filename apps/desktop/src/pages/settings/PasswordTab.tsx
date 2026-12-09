// Aba "Senha": trocar, redefinir com a chave de recuperação, lembrar e
// esquecer neste computador. As senhas vão só pela entrada da CLI (nunca em
// argumentos), não ficam guardadas na tela e somem quando a janela fecha.
import { useState, type SyntheticEvent } from "react";
import type { Repository } from "../../cliTypes";
import { Modal } from "../../components/Modal";
import { ConfirmDialog, useOperation } from "../../useOperation";
import { MIN_PASSWORD } from "../Backups";

type Dialog = "change" | "reset" | "forget" | null;

export function PasswordTab({ repo }: { repo: Repository }) {
  const op = useOperation();
  const [dialog, setDialog] = useState<Dialog>(null);
  const [done, setDone] = useState<string | null>(null);

  const remember = async () => {
    setDone(null);
    const r = await op.run((password) => ({
      op: "passwordRemember",
      repo: repo.location,
      password,
    }));
    if (r) {
      setDone(
        "Chave lembrada neste computador, protegida pelo Windows para o seu usuário. A senha não será mais pedida aqui.",
      );
    }
  };
  const forget = async () => {
    setDialog(null);
    setDone(null);
    const r = await op.run(() => ({
      op: "passwordForget",
      repo: repo.location,
    }));
    if (r) {
      setDone(
        "Chave esquecida neste computador: a senha volta a ser pedida. O repositório não mudou.",
      );
    }
  };

  const rows: {
    title: string;
    text: string;
    label: string;
    onClick: () => void;
  }[] = [
    {
      title: "Trocar a senha",
      text: "Pede a senha atual e a nova. Nenhum dado é cifrado de novo; a chave de recuperação continua a mesma.",
      label: "Trocar…",
      onClick: () => {
        setDialog("change");
      },
    },
    {
      title: "Esqueci a senha",
      text: "Use a chave de recuperação (mostrada uma vez, quando o repositório foi criado) para definir uma senha nova.",
      label: "Redefinir…",
      onClick: () => {
        setDialog("reset");
      },
    },
    {
      title: "Lembrar neste computador",
      text: "Guarda a chave protegida pelo Windows, só para o seu usuário: backups e tarefas deixam de pedir a senha. Qualquer programa rodando como você também consegue usá-la.",
      label: "Lembrar…",
      onClick: () => {
        void remember();
      },
    },
    {
      title: "Esquecer neste computador",
      text: "Apaga a chave lembrada aqui. O repositório não muda; a senha volta a ser pedida.",
      label: "Esquecer…",
      onClick: () => {
        setDialog("forget");
      },
    },
  ];

  return (
    <div className="stack">
      <ul className="list">
        {rows.map((r) => (
          <li key={r.title} className="row">
            <div className="grow">
              <p>
                <strong>{r.title}</strong>
              </p>
              <p className="small muted">{r.text}</p>
            </div>
            <div className="actions">
              <button
                type="button"
                className="btn-secondary small"
                disabled={op.running}
                onClick={() => {
                  setDone(null);
                  r.onClick();
                }}
              >
                {r.label}
              </button>
            </div>
          </li>
        ))}
      </ul>
      {op.running && (
        <p className="muted" aria-live="polite">
          Trabalhando…
        </p>
      )}
      {done && (
        <p className="alert alert-ok" role="status">
          {done}
        </p>
      )}
      {op.error && (
        <p className="alert alert-error" role="alert">
          {op.error}
        </p>
      )}
      {(dialog === "change" || dialog === "reset") && (
        <NewPasswordDialog
          repo={repo}
          reset={dialog === "reset"}
          onClose={(msg) => {
            setDialog(null);
            if (msg) setDone(msg);
          }}
        />
      )}
      {dialog === "forget" && (
        <ConfirmDialog
          title="Esquecer a chave neste computador"
          confirmLabel="Esquecer"
          onAnswer={(yes) => {
            if (yes) void forget();
            else setDialog(null);
          }}
        >
          <p>
            Backups e tarefas automáticas deste repositório vão pedir a senha de
            novo. Pelo serviço, as tarefas automáticas que precisam da senha
            ficam esperando.
          </p>
        </ConfirmDialog>
      )}
      {op.dialog}
    </div>
  );
}

/** Problema da senha nova, ou `null` se está boa (o motor confere de novo). */
export function newPasswordProblem(pw: string, again: string): string | null {
  if (pw.length === 0) return null;
  if (Array.from(pw).length < MIN_PASSWORD)
    return `Use pelo menos ${String(MIN_PASSWORD)} caracteres.`;
  if (/[\r\n]/.test(pw)) return "A senha não pode ter quebra de linha.";
  if (again.length > 0 && pw !== again) return "As duas senhas não conferem.";
  return null;
}

function NewPasswordDialog({
  repo,
  reset,
  onClose,
}: {
  repo: Repository;
  reset: boolean;
  onClose: (done: string | null) => void;
}) {
  const op = useOperation();
  const [current, setCurrent] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const problem = newPasswordProblem(pw, again);
  const ready =
    current.trim().length > 0 && pw.length > 0 && pw === again && !problem;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!ready) return;
    const r = await op.run(
      () =>
        reset
          ? {
              op: "passwordReset",
              repo: repo.location,
              recoveryKey: current.trim(),
              new: pw,
            }
          : {
              op: "passwordChange",
              repo: repo.location,
              current,
              new: pw,
            },
      { askPassword: false },
    );
    if (r) {
      onClose(
        reset
          ? "Senha nova definida com a chave de recuperação."
          : "Senha trocada. Atenção: cópias antigas deste repositório ainda abrem com a senha antiga.",
      );
    }
  };

  return (
    <>
      <Modal
        title={reset ? "Esqueci a senha" : "Trocar a senha"}
        closable={!op.running}
        onClose={() => {
          onClose(null);
        }}
      >
        <form
          className="form"
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          <label className="field">
            <span>{reset ? "Chave de recuperação" : "Senha atual"}</span>
            <input
              type="password"
              autoComplete={reset ? "off" : "current-password"}
              value={current}
              onChange={(e) => {
                setCurrent(e.target.value);
              }}
            />
          </label>
          <label className="field">
            <span>Senha nova</span>
            <input
              type="password"
              autoComplete="new-password"
              value={pw}
              aria-invalid={problem !== null}
              onChange={(e) => {
                setPw(e.target.value);
              }}
            />
          </label>
          <label className="field">
            <span>Repita a senha nova</span>
            <input
              type="password"
              autoComplete="new-password"
              value={again}
              onChange={(e) => {
                setAgain(e.target.value);
              }}
            />
          </label>
          {problem && (
            <p className="field-error" role="alert">
              {problem}
            </p>
          )}
          <p className="small muted">
            Pelo serviço, trocar ou redefinir a senha pede administrador.
          </p>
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
                onClose(null);
              }}
            >
              Cancelar
            </button>
            <button
              type="submit"
              className="btn"
              disabled={op.running || !ready}
            >
              {op.running
                ? "Trocando…"
                : reset
                  ? "Definir a senha nova"
                  : "Trocar"}
            </button>
          </div>
        </form>
      </Modal>
      {op.dialog}
    </>
  );
}
