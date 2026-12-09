import {
  useCallback,
  useRef,
  useState,
  type SyntheticEvent,
  type ReactNode,
} from "react";
import { api, describeError, isCommandError, needsPassword } from "./api";
import type { CliRequest } from "./bindings/CliRequest";
import type { CliResult } from "./bindings/CliResult";
import type { Progress } from "./cliTypes";
import { Modal } from "./components/Modal";

/**
 * Roda um pedido à CLI com progresso e erro visíveis. Se o repositório
 * pedir a senha (não lembrada, ou errada), abre a janela de senha e tenta de
 * novo com ela; a senha vive só durante a operação (não é guardada aqui).
 */
export function useOperation() {
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [ask, setAsk] = useState<{
    /** Muda a cada pedido: a janela abre limpa. */
    n: number;
    wrong: boolean;
    resolve: (pw: string | null) => void;
  } | null>(null);
  const asked = useRef(0);
  const busy = useRef(false);

  const run = useCallback(
    async (
      build: (password: string | null) => CliRequest,
    ): Promise<CliResult | null> => {
      if (busy.current) return null;
      busy.current = true;
      setRunning(true);
      setError(null);
      setProgress(null);
      let password: string | null = null;
      try {
        for (;;) {
          try {
            return await api.cli(build(password), setProgress);
          } catch (e) {
            // Com a senha dada, "faltou a senha" seria outro problema:
            // mostra o erro em vez de pedir de novo para sempre.
            if (
              !needsPassword(e) ||
              (password !== null && !isWrongPassword(e))
            ) {
              setError(describeError(e));
              return null;
            }
            const wrong = password !== null;
            asked.current += 1;
            const n = asked.current;
            password = await new Promise<string | null>((resolve) => {
              setAsk({ n, wrong, resolve });
            });
            setAsk(null);
            if (password === null) return null;
            setProgress(null);
          }
        }
      } finally {
        busy.current = false;
        setRunning(false);
      }
    },
    [],
  );

  const dialog: ReactNode = ask ? (
    <PasswordDialog
      key={ask.n}
      wrong={ask.wrong}
      onDone={(pw) => {
        ask.resolve(pw);
      }}
    />
  ) : null;

  return { run, running, progress, error, setError, dialog };
}

function isWrongPassword(e: unknown): boolean {
  return isCommandError(e) && e.code === "repo.wrong_password";
}

function PasswordDialog({
  wrong,
  onDone,
}: {
  wrong: boolean;
  onDone: (pw: string | null) => void;
}) {
  const [pw, setPw] = useState("");
  const submit = (e: SyntheticEvent) => {
    e.preventDefault();
    if (pw.length > 0) onDone(pw);
  };
  return (
    <Modal
      title="Senha do repositório"
      onClose={() => {
        onDone(null);
      }}
    >
      <form onSubmit={submit} className="form">
        {wrong ? (
          <p className="alert alert-error" role="alert">
            Senha incorreta. Confira maiúsculas e minúsculas e tente de novo.
          </p>
        ) : (
          <p className="muted">
            Este repositório não tem a chave lembrada neste computador. Digite a
            senha para continuar; ela não fica guardada.
          </p>
        )}
        <label className="field">
          <span>Senha</span>
          <input
            type="password"
            autoComplete="current-password"
            value={pw}
            onChange={(e) => {
              setPw(e.target.value);
            }}
          />
        </label>
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            onClick={() => {
              onDone(null);
            }}
          >
            Cancelar
          </button>
          <button type="submit" className="btn" disabled={pw.length === 0}>
            Continuar
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** Pergunta "tem certeza?" antes de algo que não dá para desfazer pela tela. */
export function ConfirmDialog({
  title,
  children,
  confirmLabel,
  danger = false,
  onAnswer,
}: {
  title: string;
  children: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  onAnswer: (yes: boolean) => void;
}) {
  return (
    <Modal
      title={title}
      onClose={() => {
        onAnswer(false);
      }}
    >
      <div className="form">
        {children}
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            onClick={() => {
              onAnswer(false);
            }}
          >
            Cancelar
          </button>
          <button
            type="button"
            className={danger ? "btn btn-danger" : "btn"}
            onClick={() => {
              onAnswer(true);
            }}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </Modal>
  );
}
