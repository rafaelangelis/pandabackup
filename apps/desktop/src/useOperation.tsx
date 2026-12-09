import {
  useCallback,
  useRef,
  useState,
  type SyntheticEvent,
  type ReactNode,
} from "react";
import {
  api,
  describeError,
  isCommandError,
  needsAdmin,
  needsPassword,
} from "./api";
import type { CliRequest } from "./bindings/CliRequest";
import type { CliResult } from "./bindings/CliResult";
import type { Progress } from "./cliTypes";
import { Modal } from "./components/Modal";

/**
 * Roda um pedido à CLI com progresso e erro visíveis. Se o repositório
 * pedir a senha (não lembrada, ou errada), abre a janela de senha e tenta de
 * novo com ela; a senha vive só durante a operação (não é guardada aqui).
 * Se a ação exigir administrador, explica e, com o "sim" do usuário, tenta
 * de novo como administrador (o Windows confirma). Com `admin: true`, já
 * começa como administrador (a tela explicou antes).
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
  const [adminAsk, setAdminAsk] = useState<{
    resolve: (yes: boolean) => void;
  } | null>(null);
  const asked = useRef(0);
  const busy = useRef(false);

  const run = useCallback(
    async (
      build: (password: string | null) => CliRequest,
      opts?: {
        admin?: boolean;
        /** A senha digitada funcionou (a tela pode guardá-la na memória). */
        onPassword?: (password: string) => void;
        /** `false`: a senha já vai no pedido (trocar a senha); erro de
         * senha vira mensagem, sem abrir a janela de senha. */
        askPassword?: boolean;
      },
    ): Promise<CliResult | null> => {
      if (busy.current) return null;
      busy.current = true;
      setRunning(true);
      setError(null);
      setProgress(null);
      let password: string | null = null;
      let admin = opts?.admin ?? false;
      try {
        for (;;) {
          try {
            const r = await api.cli(build(password), setProgress, admin);
            if (password !== null) opts?.onPassword?.(password);
            return r;
          } catch (e) {
            if (needsAdmin(e) && !admin) {
              const yes = await new Promise<boolean>((resolve) => {
                setAdminAsk({ resolve });
              });
              setAdminAsk(null);
              if (!yes) return null;
              admin = true;
              setProgress(null);
              continue;
            }
            // Com a senha dada, "faltou a senha" seria outro problema:
            // mostra o erro em vez de pedir de novo para sempre.
            if (
              !needsPassword(e) ||
              opts?.askPassword === false ||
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
  ) : adminAsk ? (
    <ConfirmDialog
      title="Precisa de administrador"
      confirmLabel="Continuar como administrador"
      onAnswer={(yes) => {
        adminAsk.resolve(yes);
      }}
    >
      <p>
        Esta ação reduz a proteção ou o histórico dos backups, por isso só um
        administrador do computador pode fazê-la.
      </p>
      <p className="muted">
        O Windows vai pedir a sua confirmação. Nada mais roda como
        administrador: só esta ação.
      </p>
    </ConfirmDialog>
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
