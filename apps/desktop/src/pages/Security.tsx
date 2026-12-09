// Fase 12c2: tela Segurança. Alertas de atividade suspeita (ransomware) e de
// repositório alterado, com a decisão do usuário ("foi eu" ou "é ataque"),
// pastas pausadas, repositórios congelados e a sensibilidade da detecção.
// Tudo pela CLI (lista fechada da ponte); decidir, descongelar e mudar a
// detecção pedem a senha e, pelo serviço, administrador (ADR-031).
import { useState, type SyntheticEvent } from "react";
import { api } from "../api";
import type {
  AlertDecision,
  FolderSecurity,
  FrozenRepo,
  MonitoredFolder,
  Repository,
  SecurityAlert,
  SecurityStatus,
  Sensitivity,
  Signal,
} from "../cliTypes";
import { Modal } from "../components/Modal";
import { loadOverview, useLoad, type Overview } from "../data";
import { formatUtc } from "../format";
import {
  ALERT_RESULT_LABEL,
  alertReasons,
  alertScale,
  extensionProblem,
  folderName,
  parseExtensions,
  SENSITIVITY_HELP,
  SENSITIVITY_LABEL,
  SIGNAL_LABEL,
  subfolderProblem,
} from "../securityHelpers";
import { ConfirmDialog, useOperation } from "../useOperation";

interface Loaded {
  ov: Overview;
  sec: SecurityStatus;
}

async function loadSecurity(): Promise<Loaded> {
  const [ov, sec] = await Promise.all([
    loadOverview(),
    api.cli({ op: "securityStatusAll" }).then((r) => r.data as SecurityStatus),
  ]);
  return { ov, sec };
}

/** Pedido de abrir a tela Restaurar num backup (o de antes do alerta). */
export interface RestoreFrom {
  repoId: string;
  snapshot: string;
}

type Asking =
  | { kind: "falsePositive"; alert: SecurityAlert }
  | { kind: "attack"; alert: SecurityAlert }
  | { kind: "resume"; folderId: string; path: string; afterAttack: boolean }
  | { kind: "freeze"; repo: Repository }
  | { kind: "unfreeze"; repo: Repository }
  | { kind: "detection"; folder: MonitoredFolder };

export function Security({
  onRestoreFrom,
}: {
  onRestoreFrom: (r: RestoreFrom) => void;
}) {
  const { value, error, reload } = useLoad(loadSecurity);
  const op = useOperation();
  const [asking, setAsking] = useState<Asking | null>(null);
  const [done, setDone] = useState<string | null>(null);

  if (error && !value) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler a segurança: {error}
      </div>
    );
  }
  if (!value) return <p aria-live="polite">Carregando…</p>;
  const { ov, sec } = value;
  const open = sec.alerts.filter((a) => a.status === "open");
  const resolved = sec.alerts
    .filter((a) => a.status !== "open")
    .sort((a, b) => (b.resolvedAt ?? "").localeCompare(a.resolvedAt ?? ""));
  const repoOf = (id: string) => ov.repos.find((r) => r.id === id) ?? null;
  const frozenOf = (id: string): FrozenRepo | null =>
    sec.frozen.find((f) => f.repositoryId === id) ?? null;
  const confirmedAttack = (alertId: string | null) =>
    sec.alerts.some((a) => a.id === alertId && a.status === "confirmed");

  const after = async (message: string) => {
    setDone(message);
    await reload();
  };

  const decide = async (alert: SecurityAlert, attack: boolean) => {
    setAsking(null);
    setDone(null);
    const r = await op.run((password) => ({
      op: "securityResolve",
      alert: alert.id,
      attack,
      password,
    }));
    if (!r) return;
    const d = r.data as AlertDecision;
    const frozen = d.stillFrozen
      ? " As exclusões do repositório continuam congeladas (outro alerta aberto ou congelamento manual)."
      : "";
    await after(
      attack
        ? alert.kind === "repository"
          ? `Dano no repositório confirmado. Confira-o em Configurações e restaure o que precisar a partir de uma cópia.${frozen}`
          : `Ataque confirmado: os backups suspeitos ficam guardados e fora da limpeza para sempre, e a pasta continua pausada. Restaure a versão de antes do alerta e só depois retome a pasta.${frozen}`
        : `Marcado como alarme falso.${d.resumedFolders.length > 0 ? " A pasta voltou a ser monitorada; as mudanças da fila entram no próximo backup." : ""}${frozen}`,
    );
  };

  const resume = async (folderId: string) => {
    setAsking(null);
    setDone(null);
    const r = await op.run((password) => ({
      op: "monitorResume",
      folder: folderId,
      password,
    }));
    if (r) await after("Pasta retomada: o monitor volta a acompanhá-la.");
  };

  const freeze = async (repo: Repository, on: boolean) => {
    setAsking(null);
    setDone(null);
    const r = await op.run((password) =>
      on
        ? { op: "securityFreeze", repo: repo.location }
        : { op: "securityUnfreeze", repo: repo.location, password },
    );
    if (r) {
      await after(
        on
          ? "Exclusões congeladas: nenhuma regra de retenção, marca ou limpeza roda neste repositório até você descongelar."
          : (r.data as { stillFrozen: boolean }).stillFrozen
            ? "Congelamento manual desfeito, mas o repositório continua congelado por um alerta aberto."
            : "Descongelado: a retenção e a limpeza voltam a valer.",
      );
    }
  };

  // Congelar à mão é escolha do usuário, não um problema: "tudo certo" vale
  // sem alerta aberto e sem pasta pausada.
  const nothing = open.length === 0 && sec.pauses.length === 0;

  return (
    <div className="page">
      <header className="page-head">
        <h1>Segurança</h1>
        <button
          type="button"
          className="btn-secondary"
          disabled={op.running}
          onClick={() => {
            setDone(null);
            void reload();
          }}
        >
          Atualizar
        </button>
      </header>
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
      {op.running && (
        <p aria-live="polite" className="muted">
          Aplicando…
        </p>
      )}

      {nothing ? (
        <div className="card">
          <div className="card-head">
            <h2>Tudo certo</h2>
            <span className="badge badge-ok">Sem alertas</span>
          </div>
          <p>
            A cada backup das pastas monitoradas, o PANDA BACKUP procura sinais
            de ransomware: arquivos que viram conteúdo embaralhado, extensões
            novas em massa e o mesmo bilhete em várias pastas. Se aparecer, a
            pasta é pausada, nada é apagado e você decide aqui.
          </p>
        </div>
      ) : (
        <>
          {open.map((a) => (
            <AlertCard
              key={a.id}
              alert={a}
              repo={repoOf(a.repositoryId)}
              busy={op.running}
              onFalsePositive={() => {
                setAsking({ kind: "falsePositive", alert: a });
              }}
              onAttack={() => {
                setAsking({ kind: "attack", alert: a });
              }}
              onRestore={(snapshot) => {
                onRestoreFrom({ repoId: a.repositoryId, snapshot });
              }}
            />
          ))}
          {sec.pauses.length > 0 && (
            <section className="card" aria-labelledby="sec-pauses">
              <div className="card-head">
                <h2 id="sec-pauses">Pastas pausadas</h2>
                <span className="badge badge-warn">{sec.pauses.length}</span>
              </div>
              <ul className="list">
                {sec.pauses.map((p) => {
                  const byOpenAlert =
                    p.reason === "alert" &&
                    open.some((a) => a.id === p.alertId);
                  const path = p.folder ?? p.folderId;
                  return (
                    <li key={p.folderId} className="row">
                      <div className="grow">
                        <span className="path">{path}</span>
                        <p className="small muted">
                          {p.reason === "alert"
                            ? "Pausada por um alerta de segurança"
                            : "Pausada à mão"}{" "}
                          desde {formatUtc(p.since)}. As mudanças ficam na fila;
                          nada é perdido.
                        </p>
                      </div>
                      <button
                        type="button"
                        className="btn-secondary"
                        disabled={op.running || byOpenAlert}
                        aria-label={`Retomar: ${path}`}
                        title={
                          byOpenAlert ? "Decida o alerta antes" : undefined
                        }
                        onClick={() => {
                          setAsking({
                            kind: "resume",
                            folderId: p.folderId,
                            path,
                            afterAttack: confirmedAttack(p.alertId),
                          });
                        }}
                      >
                        Retomar…
                      </button>
                    </li>
                  );
                })}
              </ul>
              {sec.pauses.some(
                (p) =>
                  p.reason === "alert" && open.some((a) => a.id === p.alertId),
              ) && (
                <p className="small muted">
                  Uma pasta pausada por um alerta aberto só volta depois que
                  você decide o alerta.
                </p>
              )}
            </section>
          )}
        </>
      )}

      <section className="card" aria-labelledby="sec-repos">
        <div className="card-head">
          <h2 id="sec-repos">Exclusões dos repositórios</h2>
        </div>
        <p className="muted small">
          Congelar impede qualquer regra de retenção, marca ou limpeza de apagar
          backups. Um alerta aberto congela o repositório sozinho.
        </p>
        {ov.repos.length === 0 ? (
          <p className="muted">Nenhum repositório ainda.</p>
        ) : (
          <ul className="list">
            {ov.repos.map((r) => {
              const f = frozenOf(r.id);
              return (
                <li key={r.id} className="row">
                  <div className="grow">
                    <span className="path">{r.location}</span>
                    <p className="small muted">
                      {!f
                        ? "Normal: a retenção e a limpeza valem."
                        : [
                            f.manualSince &&
                              `Congelado à mão desde ${formatUtc(f.manualSince)}`,
                            f.openAlerts.length > 0 &&
                              `congelado por ${String(f.openAlerts.length)} alerta(s) aberto(s)`,
                          ]
                            .filter(Boolean)
                            .join("; ")
                            .replace(/^./, (c) => c.toUpperCase()) + "."}
                    </p>
                  </div>
                  <span className={`badge badge-${f ? "warn" : "ok"}`}>
                    {f ? "Congelado" : "Normal"}
                  </span>
                  {f?.manualSince ? (
                    <button
                      type="button"
                      className="btn-secondary"
                      disabled={op.running}
                      aria-label={`Descongelar: ${r.location}`}
                      onClick={() => {
                        setAsking({ kind: "unfreeze", repo: r });
                      }}
                    >
                      Descongelar…
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="btn-secondary"
                      disabled={op.running}
                      aria-label={`Congelar: ${r.location}`}
                      onClick={() => {
                        setAsking({ kind: "freeze", repo: r });
                      }}
                    >
                      Congelar…
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </section>

      <section className="card" aria-labelledby="sec-detection">
        <div className="card-head">
          <h2 id="sec-detection">Detecção por pasta</h2>
        </div>
        {ov.folders.length === 0 ? (
          <p className="muted">
            Nenhuma pasta monitorada: a detecção roda nos backups das pastas
            monitoradas (cadastre em “Meus backups”).
          </p>
        ) : (
          <ul className="list">
            {ov.folders.map((f) => (
              <li key={f.folder.id} className="row">
                <div className="grow">
                  <span className="path">{f.folder.sourcePath}</span>
                </div>
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  aria-label={`Sensibilidade e exceções: ${f.folder.sourcePath}`}
                  onClick={() => {
                    setDone(null);
                    setAsking({ kind: "detection", folder: f });
                  }}
                >
                  Sensibilidade e exceções…
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {resolved.length > 0 && (
        <section className="card" aria-labelledby="sec-history">
          <div className="card-head">
            <h2 id="sec-history">Alertas já decididos</h2>
            <span className="badge badge-muted">{resolved.length}</span>
          </div>
          <ul className="list">
            {resolved.map((a) => (
              <li key={a.id} className="row">
                <div className="grow">
                  <span>{alertTitle(a, repoOf(a.repositoryId))}</span>
                  <p className="small muted">
                    Aberto em {formatUtc(a.openedAt)}
                    {a.resolvedAt && `, decidido em ${formatUtc(a.resolvedAt)}`}
                    .
                  </p>
                </div>
                <span
                  className={`badge badge-${a.status === "confirmed" ? "error" : "muted"}`}
                >
                  {ALERT_RESULT_LABEL[a.status]}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}

      {asking?.kind === "falsePositive" && (
        <ConfirmDialog
          title="Foi você?"
          confirmLabel="Sim, foi eu"
          onAnswer={(yes) => {
            if (yes) void decide(asking.alert, false);
            else setAsking(null);
          }}
        >
          <p>
            Use quando as mudanças foram suas (ou você já sabia delas): por
            exemplo, compactou, cifrou ou converteu muitos arquivos de
            propósito.
          </p>
          <p className="muted">
            O backup marcado volta ao normal, a pasta volta a ser monitorada e
            as exclusões descongelam (se não houver outro alerta). Pede a senha
            do repositório.
          </p>
        </ConfirmDialog>
      )}
      {asking?.kind === "attack" && (
        <AttackDialog
          alert={asking.alert}
          repo={repoOf(asking.alert.repositoryId)}
          onAnswer={(yes) => {
            if (yes) void decide(asking.alert, true);
            else setAsking(null);
          }}
        />
      )}
      {asking?.kind === "resume" && (
        <ConfirmDialog
          title="Retomar a pasta"
          confirmLabel="Retomar"
          onAnswer={(yes) => {
            if (yes) void resume(asking.folderId);
            else setAsking(null);
          }}
        >
          <p>
            <span className="path">{asking.path}</span> volta a ser monitorada,
            e as mudanças da fila entram no próximo backup.
          </p>
          {asking.afterAttack && (
            <p className="alert alert-warn">
              Esta pasta foi atacada. Retome só depois de restaurar a versão de
              antes do alerta; senão, os arquivos estragados viram o backup mais
              novo.
            </p>
          )}
        </ConfirmDialog>
      )}
      {asking?.kind === "freeze" && (
        <ConfirmDialog
          title="Congelar as exclusões"
          confirmLabel="Congelar"
          onAnswer={(yes) => {
            if (yes) void freeze(asking.repo, true);
            else setAsking(null);
          }}
        >
          <p>
            Nenhum backup de{" "}
            <span className="path">{asking.repo.location}</span> será marcado ou
            apagado até você descongelar. Os backups novos continuam.
          </p>
          <p className="muted">
            Use se suspeitar de algo e quiser tempo para olhar com calma.
          </p>
        </ConfirmDialog>
      )}
      {asking?.kind === "unfreeze" && (
        <ConfirmDialog
          title="Descongelar as exclusões"
          confirmLabel="Descongelar"
          danger
          onAnswer={(yes) => {
            if (yes) void freeze(asking.repo, false);
            else setAsking(null);
          }}
        >
          <p>
            A retenção e a limpeza voltam a valer em{" "}
            <span className="path">{asking.repo.location}</span>.
          </p>
          <p className="muted">
            Pede a senha do repositório (e, pelo serviço, administrador).
          </p>
        </ConfirmDialog>
      )}
      {asking?.kind === "detection" && (
        <DetectionDialog
          folder={asking.folder}
          onClose={(message) => {
            setAsking(null);
            if (message) void after(message);
          }}
        />
      )}
      {op.dialog}
    </div>
  );
}

function alertTitle(a: SecurityAlert, repo: Repository | null): string {
  return a.kind === "repository"
    ? `Repositório alterado: ${repo?.location ?? a.repositoryId}`
    : `Atividade suspeita em ${a.folderPath ?? "uma pasta"}`;
}

function AlertCard({
  alert,
  repo,
  busy,
  onFalsePositive,
  onAttack,
  onRestore,
}: {
  alert: SecurityAlert;
  repo: Repository | null;
  busy: boolean;
  onFalsePositive: () => void;
  onAttack: () => void;
  onRestore: (snapshot: string) => void;
}) {
  const reasons = alertReasons(alert);
  const scale = alertScale(alert);
  const bySignal = new Map<Signal, SecurityAlert["evidence"]>();
  for (const e of alert.evidence) {
    bySignal.set(e.signal, [...(bySignal.get(e.signal) ?? []), e]);
  }
  const titleId = `alert-${alert.id}`;
  return (
    <section
      className="card alert-card"
      aria-labelledby={titleId}
      role="region"
    >
      <div className="card-head">
        <h2 id={titleId}>{alertTitle(alert, repo)}</h2>
        <span className="badge badge-error">Alerta aberto</span>
      </div>
      <p className="small muted">Detectado em {formatUtc(alert.openedAt)}.</p>
      {reasons.length > 0 && (
        <ul className="bullets">
          {reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      )}
      {scale && <p className="small">{scale}.</p>}
      <p>
        {alert.kind === "activity"
          ? "A pasta foi pausada e nada foi apagado: os backups de antes continuam guardados, e a retenção e a limpeza deste repositório estão congeladas."
          : "Arquivos do repositório mudaram ou sumiram fora do PANDA BACKUP. A retenção e a limpeza estão congeladas até você decidir."}
      </p>
      {bySignal.size > 0 && (
        <details className="evidence">
          <summary>Ver os exemplos ({alert.evidence.length})</summary>
          {[...bySignal.entries()].map(([signal, list]) => (
            <div key={signal}>
              <h3 className="small">{SIGNAL_LABEL[signal]}</h3>
              <ul className="files compact">
                {list.map((e, i) => (
                  <li key={`${e.item}-${String(i)}`}>
                    <span className="path">{e.item}</span>
                    {e.detail && (
                      <span className="small muted"> — {e.detail}</span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </details>
      )}
      {alert.lastBefore && alert.lastBeforeAt && (
        <p className="small">
          Último backup bom antes do alerta:{" "}
          <strong>{formatUtc(alert.lastBeforeAt)}</strong>.
        </p>
      )}
      <div className="actions">
        {alert.lastBefore && (
          <button
            type="button"
            className="btn-secondary"
            onClick={() => {
              if (alert.lastBefore) onRestore(alert.lastBefore);
            }}
          >
            Restaurar a versão de antes…
          </button>
        )}
        <button
          type="button"
          className="btn-secondary"
          disabled={busy}
          onClick={onFalsePositive}
        >
          Foi eu…
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={onAttack}
        >
          É ataque…
        </button>
      </div>
    </section>
  );
}

/** Confirmação forte: digitar o nome da pasta (não tem volta). */
function AttackDialog({
  alert,
  repo,
  onAnswer,
}: {
  alert: SecurityAlert;
  repo: Repository | null;
  onAnswer: (yes: boolean) => void;
}) {
  const word = folderName(alert.folderPath ?? repo?.location ?? null);
  const [typed, setTyped] = useState("");
  const ok =
    word.length > 0 && typed.trim().toLowerCase() === word.toLowerCase();
  const submit = (e: SyntheticEvent) => {
    e.preventDefault();
    if (ok) onAnswer(true);
  };
  return (
    <Modal
      title="Confirmar o ataque"
      onClose={() => {
        onAnswer(false);
      }}
    >
      <form className="form" onSubmit={submit}>
        {alert.kind === "activity" ? (
          <>
            <p>
              Os backups suspeitos <strong>ficam guardados para sempre</strong>{" "}
              e fora da contagem da retenção, para servirem de prova. A pasta
              continua pausada até você restaurar e retomar.
            </p>
            <p className="muted">
              Isso não tem volta pela tela. Depois, restaure a versão de antes
              do alerta em “Restaurar”.
            </p>
          </>
        ) : (
          <p>
            Registra que o repositório foi danificado. Depois, confira-o e
            restaure o que precisar a partir de uma cópia (destino).
          </p>
        )}
        <label className="field">
          <span>
            Para confirmar, digite o nome da pasta: <strong>{word}</strong>
          </span>
          <input
            value={typed}
            autoComplete="off"
            onChange={(e) => {
              setTyped(e.target.value);
            }}
          />
        </label>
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
          <button type="submit" className="btn btn-danger" disabled={!ok}>
            Confirmar o ataque
          </button>
        </div>
      </form>
    </Modal>
  );
}

const SENSITIVITIES: Sensitivity[] = ["low", "medium", "high"];

function DetectionDialog({
  folder,
  onClose,
}: {
  folder: MonitoredFolder;
  onClose: (message: string | null) => void;
}) {
  const id = folder.folder.id;
  const { value, error } = useLoad(async () => {
    const r = await api.cli({ op: "securityConfigShow", folder: id });
    return r.data as FolderSecurity;
  });
  const op = useOperation();
  const [sens, setSens] = useState<Sensitivity | null>(null);
  const [dropExt, setDropExt] = useState<string[]>([]);
  const [dropSub, setDropSub] = useState<string[]>([]);
  const [extText, setExtText] = useState("");
  const [subText, setSubText] = useState("");

  const addExt = parseExtensions(extText).filter(
    (e) => !value?.excludedExtensions.includes(e),
  );
  const addSub = [
    ...new Set(
      subText
        .split(/[\n;]+/)
        .map((s) => s.trim())
        .filter((s) => s.length > 0),
    ),
  ];
  const problems = [
    ...addExt.map(extensionProblem),
    ...addSub.map(subfolderProblem),
  ].filter((p): p is string => p !== null);
  const sensitivity = sens ?? value?.sensitivity ?? "medium";
  const changed =
    (value !== null && sensitivity !== value.sensitivity) ||
    dropExt.length + dropSub.length + addExt.length + addSub.length > 0;

  const save = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!value || !changed || problems.length > 0) return;
    const r = await op.run(() => ({
      op: "securityConfigSet",
      folder: id,
      sensitivity: sensitivity !== value.sensitivity ? sensitivity : null,
      addExtensions: addExt,
      addSubfolders: addSub,
      removeExtensions: dropExt,
      removeSubfolders: dropSub,
    }));
    if (r) {
      onClose(
        `Detecção de ${folder.folder.sourcePath} atualizada: sensibilidade ${SENSITIVITY_LABEL[sensitivity].toLowerCase()}.`,
      );
    }
  };

  // A janela de senha/administrador fica fora desta (uma de cada vez).
  return (
    <>
      <Modal
        title="Sensibilidade e exceções"
        closable={!op.running}
        onClose={() => {
          onClose(null);
        }}
      >
        {error && !value ? (
          <p className="alert alert-error" role="alert">
            Não foi possível ler a detecção: {error}
          </p>
        ) : !value ? (
          <p aria-live="polite">Carregando…</p>
        ) : (
          <form className="form" onSubmit={(ev) => void save(ev)}>
            <p className="path">{folder.folder.sourcePath}</p>
            <fieldset className="choices">
              <legend>Sensibilidade</legend>
              {SENSITIVITIES.map((s) => (
                <label key={s} className="choice">
                  <input
                    type="radio"
                    name="sensitivity"
                    value={s}
                    checked={sensitivity === s}
                    onChange={() => {
                      setSens(s);
                    }}
                  />
                  <span>
                    <strong>{SENSITIVITY_LABEL[s]}</strong>
                    <span className="small muted">
                      {" "}
                      — {SENSITIVITY_HELP[s]}
                    </span>
                  </span>
                </label>
              ))}
            </fieldset>

            <p className="small muted">
              Exceções continuam tendo backup normalmente: só não contam como
              suspeitas (ex.: arquivos que já são cifrados ou compactados).
            </p>
            <Exceptions
              title="Extensões ignoradas pela detecção"
              items={value.excludedExtensions.map((e) => `.${e}`)}
              raw={value.excludedExtensions}
              dropped={dropExt}
              onToggle={setDropExt}
            />
            <label className="field">
              <span>Ignorar também estas extensões (separe por vírgula)</span>
              <input
                value={extText}
                placeholder="ex.: hc, kdbx"
                autoComplete="off"
                onChange={(ev) => {
                  setExtText(ev.target.value);
                }}
              />
            </label>
            <Exceptions
              title="Subpastas ignoradas pela detecção"
              items={value.excludedSubfolders}
              raw={value.excludedSubfolders}
              dropped={dropSub}
              onToggle={setDropSub}
            />
            <label className="field">
              <span>
                Ignorar também estas subpastas (uma por linha, dentro da pasta)
              </span>
              <textarea
                rows={2}
                value={subText}
                placeholder="ex.: Cofre"
                onChange={(ev) => {
                  setSubText(ev.target.value);
                }}
              />
            </label>
            {problems.map((p) => (
              <p key={p} className="field-error" role="alert">
                {p}
              </p>
            ))}
            {op.error && (
              <p className="alert alert-error" role="alert">
                {op.error}
              </p>
            )}
            <p className="small muted">
              Pelo serviço, mudar a detecção pede administrador.
            </p>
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
                disabled={op.running || !changed || problems.length > 0}
              >
                {op.running ? "Salvando…" : "Salvar"}
              </button>
            </div>
          </form>
        )}
      </Modal>
      {op.dialog}
    </>
  );
}

function Exceptions({
  title,
  items,
  raw,
  dropped,
  onToggle,
}: {
  title: string;
  items: string[];
  raw: string[];
  dropped: string[];
  onToggle: (next: string[]) => void;
}) {
  return (
    <div>
      <p className="small">
        <strong>{title}:</strong> {items.length === 0 && "nenhuma"}
      </p>
      {items.length > 0 && (
        <ul className="chips">
          {items.map((label, i) => {
            const v = raw[i] ?? label;
            const gone = dropped.includes(v);
            return (
              <li key={v}>
                <span className={gone ? "removed" : undefined}>{label}</span>
                <button
                  type="button"
                  className="btn-ghost"
                  aria-label={gone ? `Manter ${label}` : `Tirar ${label}`}
                  aria-pressed={gone}
                  onClick={() => {
                    onToggle(
                      gone ? dropped.filter((d) => d !== v) : [...dropped, v],
                    );
                  }}
                >
                  {gone ? "↶" : "×"}
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
