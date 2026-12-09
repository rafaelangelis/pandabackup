// Aba "Tarefas automáticas": quando cada tarefa roda, como foi a última vez,
// mudar o intervalo, ligar/desligar e rodar agora. Deixar menos frequente
// que o padrão, desligar ou mexer na retenção exige administrador quando os
// backups são do serviço (a CLI recusa e a tela oferece o UAC).
import { useCallback, useState, type SyntheticEvent } from "react";
import { api } from "../../api";
import type {
  Repository,
  Schedule,
  Schedules,
  TaskKind,
  TaskRunLine,
} from "../../cliTypes";
import { Modal } from "../../components/Modal";
import { ProgressBar } from "../../components/ProgressBar";
import { useLoad } from "../../data";
import { formatAgo } from "../../format";
import {
  everyArg,
  everyText,
  lastRun,
  OUTCOME_LABEL,
  OUTCOME_TONE,
  splitEvery,
  TASK_HELP,
  TASK_LABEL,
  TASK_ORDER,
  UNIT_LABEL,
  worstOutcome,
  type Unit,
} from "../../settingsHelpers";
import { useOperation } from "../../useOperation";

const PER_DESTINATION: TaskKind[] = ["send", "copyCheck", "copyCheckFull"];

export function ScheduleTab({
  repo,
  hasDestinations,
  byService,
}: {
  repo: Repository;
  hasDestinations: boolean;
  byService: boolean;
}) {
  const load = useCallback(
    async () =>
      (await api.cli({ op: "scheduleShow", repo: repo.location }))
        .data as Schedules,
    [repo.location],
  );
  const { value, error, reload } = useLoad(load);
  const op = useOperation();
  const [editing, setEditing] = useState<Schedule | null>(null);
  const [done, setDone] = useState<string | null>(null);

  if (error && !value) {
    return (
      <p className="alert alert-error" role="alert">
        Não foi possível ler as tarefas: {error}
      </p>
    );
  }
  if (!value) return <p aria-live="polite">Carregando…</p>;
  const mine = value.agendas.filter((a) => a.repositoryId === repo.id);
  const states = value.estados.filter((s) => s.repositoryId === repo.id);
  const ordered = TASK_ORDER.map((t) => mine.find((a) => a.task === t)).filter(
    (a): a is Schedule => a !== undefined,
  );

  const runNow = async (task: TaskKind) => {
    setDone(null);
    const r = await op.run((password) => ({
      op: "scheduleRunNow",
      repo: repo.location,
      task,
      password,
    }));
    if (r) {
      const lines = r.data as TaskRunLine[];
      const bad = lines.filter(
        (l) => l.resultado !== "ok" && l.resultado !== "preview",
      );
      setDone(
        bad.length === 0
          ? `${TASK_LABEL[task]}: tudo certo${lines.length > 1 ? ` nos ${String(lines.length)} destinos` : ""}.`
          : `${TASK_LABEL[task]}: ${bad
              .map(
                (l) =>
                  `${OUTCOME_LABEL[l.resultado]}${l.codigo ? ` [${l.codigo}]` : ""}`,
              )
              .join("; ")}.`,
      );
      await reload();
    }
  };

  return (
    <div className="stack">
      <p className="muted">
        {byService
          ? "As tarefas rodam sozinhas pelo serviço, mesmo com esta janela fechada."
          : "As tarefas só rodam sozinhas pelo serviço (aba “Serviço”). Sem ele, use “Rodar agora”."}
      </p>
      {op.running && (
        <ProgressBar progress={op.progress} label="Rodando a tarefa" />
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
      <ul className="list">
        {ordered.map((a) => {
          const last = lastRun(a.task, states);
          const worst = worstOutcome(a.task, states);
          const needsDest =
            PER_DESTINATION.includes(a.task) && !hasDestinations;
          return (
            <li key={a.task} className="row">
              <div className="grow">
                <p>
                  <strong>{TASK_LABEL[a.task]}</strong>{" "}
                  <span className={`badge badge-${a.enabled ? "ok" : "muted"}`}>
                    {a.enabled
                      ? `a cada ${everyText(a.everyMinutes)}`
                      : "desligada"}
                  </span>
                </p>
                <p className="small muted">{TASK_HELP[a.task]}</p>
                <p className="small">
                  Última vez: {formatAgo(last?.lastAttemptAt ?? null)}
                  {worst && (
                    <>
                      {" "}
                      <span className={`badge badge-${OUTCOME_TONE[worst]}`}>
                        {OUTCOME_LABEL[worst]}
                      </span>
                    </>
                  )}
                  {last?.lastCode && worst !== "ok" && (
                    <span className="mono"> [{last.lastCode}]</span>
                  )}
                </p>
                {needsDest && (
                  <p className="small muted">
                    Sem destino cadastrado: nada para enviar ou conferir.
                  </p>
                )}
              </div>
              <div className="actions">
                <button
                  type="button"
                  className="btn-secondary small"
                  disabled={op.running}
                  aria-label={`Mudar: ${TASK_LABEL[a.task]}`}
                  onClick={() => {
                    setDone(null);
                    setEditing(a);
                  }}
                >
                  Mudar…
                </button>
                <button
                  type="button"
                  className="btn-secondary small"
                  disabled={op.running || needsDest}
                  aria-label={`Rodar agora: ${TASK_LABEL[a.task]}`}
                  onClick={() => {
                    void runNow(a.task);
                  }}
                >
                  Rodar agora
                </button>
              </div>
            </li>
          );
        })}
      </ul>
      {editing && (
        <EditSchedule
          repo={repo}
          schedule={editing}
          onClose={(msg) => {
            setEditing(null);
            if (msg) {
              setDone(msg);
              void reload();
            }
          }}
        />
      )}
      {op.dialog}
    </div>
  );
}

function EditSchedule({
  repo,
  schedule,
  onClose,
}: {
  repo: Repository;
  schedule: Schedule;
  onClose: (done: string | null) => void;
}) {
  const op = useOperation();
  const start = splitEvery(schedule.everyMinutes);
  const [n, setN] = useState(String(start.n));
  const [unit, setUnit] = useState<Unit>(start.unit);
  const arg = /^\d+$/.test(n.trim()) ? everyArg(Number(n), unit) : null;
  const label = TASK_LABEL[schedule.task];

  const save = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!arg) return;
    const r = await op.run(() => ({
      op: "scheduleSet",
      repo: repo.location,
      task: schedule.task,
      every: arg,
    }));
    if (r) {
      onClose(
        schedule.task === "retention" && !schedule.enabled
          ? `${label}: ligada. A primeira execução automática é só uma prévia (nada é marcado nem apagado).`
          : `${label}: ligada.`,
      );
    }
  };
  const turnOff = async () => {
    const r = await op.run(() => ({
      op: "scheduleOff",
      repo: repo.location,
      task: schedule.task,
    }));
    if (r) onClose(`${label}: desligada.`);
  };

  return (
    <>
      <Modal
        title={label}
        closable={!op.running}
        onClose={() => {
          onClose(null);
        }}
      >
        <form
          className="form"
          onSubmit={(e) => {
            void save(e);
          }}
        >
          <p className="muted">{TASK_HELP[schedule.task]}</p>
          <div className="row">
            <label className="field grow">
              <span>Rodar a cada</span>
              <input
                inputMode="numeric"
                value={n}
                aria-invalid={arg === null}
                onChange={(e) => {
                  setN(e.target.value);
                }}
              />
            </label>
            <label className="field">
              <span>Unidade</span>
              <select
                value={unit}
                onChange={(e) => {
                  setUnit(e.target.value as Unit);
                }}
              >
                {(Object.keys(UNIT_LABEL) as Unit[]).map((u) => (
                  <option key={u} value={u}>
                    {UNIT_LABEL[u][1]}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {arg === null && (
            <p className="field-error" role="alert">
              Use um número inteiro, de 1 minuto até 366 dias.
            </p>
          )}
          <p className="small muted">
            Pelo serviço, deixar mais espaçado que o padrão, desligar ou mexer
            na retenção pede administrador.
          </p>
          {op.error && (
            <p className="alert alert-error" role="alert">
              {op.error}
            </p>
          )}
          <div className="actions">
            {schedule.enabled && (
              <button
                type="button"
                className="btn-secondary"
                disabled={op.running}
                onClick={() => {
                  void turnOff();
                }}
              >
                Desligar
              </button>
            )}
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
            <button type="submit" className="btn" disabled={op.running || !arg}>
              {schedule.enabled ? "Salvar" : "Ligar"}
            </button>
          </div>
        </form>
      </Modal>
      {/* Fora do Modal: a janela da senha/administrador abre por cima. */}
      {op.dialog}
    </>
  );
}
