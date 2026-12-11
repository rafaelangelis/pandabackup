// Aba "Retenção e limpeza". Duas etapas, nenhuma apaga sem aviso:
// 1. aplicar as regras só MARCA os backups que elas não mantêm; eles
//    continuam restauráveis (e a marca pode ser desfeita) até a limpeza;
// 2. a limpeza apaga só o que já passou do período de segurança, depois de
//    mostrar o que sai e quanto espaço volta.
// A senha digitada fica só na memória e só enquanto a aba está aberta.
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type SyntheticEvent,
} from "react";
import { api } from "../../api";
import type { RetentionRules } from "../../bindings/RetentionRules";
import type {
  GcPreview,
  GcReport,
  Removal,
  Repository,
  RetentionApplied,
  RetentionPolicy,
  RetentionPreview,
  RetentionState,
} from "../../cliTypes";
import { Modal } from "../../components/Modal";
import { ProgressBar } from "../../components/ProgressBar";
import { useLoad } from "../../data";
import { formatBytes, formatUtc } from "../../format";
import {
  KEEP_RULE_LABEL,
  rulesText,
  ruleValue,
  safetyText,
} from "../../settingsHelpers";
import { ConfirmDialog, useOperation } from "../../useOperation";

export function RetentionTab({ repo }: { repo: Repository }) {
  const load = useCallback(
    async () =>
      (await api.cli({ op: "retentionShow", repo: repo.location }))
        .data as RetentionState,
    [repo.location],
  );
  const { value, error, reload } = useLoad(load);
  const op = useOperation();
  const pwStore = useRef<string | null>(null);
  const pw = useMemo(
    () => ({
      get: () => pwStore.current,
      set: (v: string) => {
        pwStore.current = v;
      },
    }),
    [],
  );
  useEffect(
    () => () => {
      pwStore.current = null;
    },
    [],
  );
  const [editing, setEditing] = useState(false);
  const [preview, setPreview] = useState<RetentionPreview | null>(null);
  const [gc, setGc] = useState<GcPreview | null>(null);
  const [done, setDone] = useState<string | null>(null);

  if (error && !value) {
    return (
      <p className="alert alert-error" role="alert">
        Não foi possível ler a retenção: {error}
      </p>
    );
  }
  if (!value) return <p aria-live="polite">Carregando…</p>;
  const policy = value.policy;
  const marked = value.removals
    .filter((r) => r.removedAt === null)
    .sort((a, b) => (b.committedAt ?? "").localeCompare(a.committedAt ?? ""));
  const removed = value.removals.filter((r) => r.removedAt !== null);
  const remember = { onPassword: pw.set };

  const showPreview = async () => {
    setDone(null);
    const r = await op.run(
      (password) => ({
        op: "retentionPreview",
        repo: repo.location,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) setPreview(r.data as RetentionPreview);
  };
  const apply = async () => {
    setPreview(null);
    const r = await op.run(
      (password) => ({
        op: "retentionApply",
        repo: repo.location,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) {
      const a = r.data as RetentionApplied;
      setDone(
        a.marked.length === 0
          ? "Nada para marcar: as regras mantêm todos os backups."
          : `${String(a.marked.length)} backup(s) marcado(s). Continuam restauráveis até a limpeza${a.eligibleAt ? `, que pode apagá-los a partir de ${formatUtc(a.eligibleAt)}` : ""}.`,
      );
      await reload();
    }
  };
  const unmark = async (m: Removal) => {
    setDone(null);
    const r = await op.run(
      (password) => ({
        op: "snapshotUnmark",
        repo: repo.location,
        snapshot: m.snapshotId,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) {
      setDone("Marca desfeita: esse backup fica.");
      await reload();
    }
  };
  const showGc = async () => {
    setDone(null);
    const r = await op.run(
      (password) => ({
        op: "gcPreview",
        repo: repo.location,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) setGc(r.data as GcPreview);
  };
  const runGc = async () => {
    setGc(null);
    const r = await op.run(
      (password) => ({
        op: "gcRun",
        repo: repo.location,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) {
      const g = r.data as GcReport;
      const freed = Math.max(
        0,
        g.run.deletedObjectBytes +
          g.run.deletedManifestBytes -
          (g.run.repackedBytes ?? 0),
      );
      setDone(
        `Limpeza feita: ${String(g.run.removedSnapshots.length)} backup(s) apagado(s), ${formatBytes(freed)} liberados.${g.reindexError ? " O índice será refeito na próxima abertura." : ""}`,
      );
      await reload();
    }
  };

  // Formato 4: a limpeza fica bloqueada enquanto um arquivo do índice do
  // repositório não confere; refazer lê cada pacote e regrava o índice.
  const rebuildIndex = async () => {
    setDone(null);
    const r = await op.run(
      (password) => ({
        op: "repoIndexRebuild",
        repo: repo.location,
        password: password ?? pw.get(),
      }),
      remember,
    );
    if (r) {
      setDone(
        "Índice do repositório refeito a partir dos pacotes. Pode fazer a limpeza de novo.",
      );
      await reload();
    }
  };
  const indexBlocked = op.error?.includes("refaça o índice") ?? false;

  return (
    <div className="stack">
      {op.running && <ProgressBar progress={op.progress} label="Trabalhando" />}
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
      {indexBlocked && (
        <div className="row">
          <button
            type="button"
            className="btn"
            disabled={op.running}
            onClick={() => void rebuildIndex()}
          >
            Refazer o índice
          </button>
          <span className="muted">
            Lê cada pacote do repositório e regrava o índice. Nada é apagado.
          </span>
        </div>
      )}

      <div className="card">
        <div className="card-head">
          <h2>O que manter</h2>
        </div>
        {policy ? (
          <>
            <ul className="bullets">
              {rulesText(policy).map((t) => (
                <li key={t}>{t}</li>
              ))}
              <li>O backup mais recente de cada pasta, sempre</li>
            </ul>
            <p className="small muted">
              Segurança: {safetyText(policy.safetyDays)}.
            </p>
          </>
        ) : (
          <p>
            Sem regras: <strong>nenhum backup é removido</strong>. O repositório
            só cresce.
          </p>
        )}
        <div className="actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={op.running}
            onClick={() => {
              setDone(null);
              setEditing(true);
            }}
          >
            {policy ? "Mudar as regras…" : "Definir regras…"}
          </button>
          <button
            type="button"
            className="btn"
            disabled={op.running || !policy}
            onClick={() => {
              void showPreview();
            }}
          >
            Ver prévia…
          </button>
        </div>
      </div>

      <div className="card">
        <div className="card-head">
          <h2>Marcados para remoção</h2>
          <span className="badge badge-muted">{marked.length}</span>
        </div>
        {marked.length === 0 ? (
          <p className="muted">Nenhum backup marcado.</p>
        ) : (
          <ul className="list">
            {marked.map((m) => (
              <li key={m.snapshotId} className="row">
                <div className="grow">
                  <p>
                    {m.committedAt ? formatUtc(m.committedAt) : "sem data"}
                    {m.sourceLabel && (
                      <span className="muted"> · {m.sourceLabel}</span>
                    )}
                  </p>
                  <p className="small muted">
                    Ainda restaurável. A limpeza pode apagá-lo a partir de{" "}
                    {formatUtc(m.eligibleAt)}.
                  </p>
                </div>
                <div className="actions">
                  <button
                    type="button"
                    className="btn-secondary small"
                    disabled={op.running}
                    onClick={() => {
                      void unmark(m);
                    }}
                  >
                    Desfazer a marca
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
        <div className="actions spaced">
          <button
            type="button"
            className="btn-secondary"
            disabled={op.running}
            onClick={() => {
              void showGc();
            }}
          >
            Limpar agora…
          </button>
        </div>
        {removed.length > 0 && (
          <p className="small muted">
            {removed.length} backup(s) já apagado(s) por limpezas anteriores.
          </p>
        )}
      </div>

      {editing && (
        <RulesDialog
          repo={repo}
          policy={policy}
          onClose={(saved) => {
            setEditing(false);
            if (saved) {
              setDone(
                "Regras salvas. Nada foi marcado ainda: veja a prévia e aplique quando quiser.",
              );
              void reload();
            }
          }}
        />
      )}
      {preview && (
        <PreviewDialog
          preview={preview}
          onClose={() => {
            setPreview(null);
          }}
          onApply={() => {
            void apply();
          }}
        />
      )}
      {gc && (
        <GcDialog
          gc={gc}
          onClose={() => {
            setGc(null);
          }}
          onRun={() => {
            void runGc();
          }}
        />
      )}
      {op.dialog}
    </div>
  );
}

type Field = keyof Omit<RetentionRules, "safetyDays">;

const FIELDS: { key: Field; label: string; unit: string }[] = [
  { key: "keepLast", label: "Os últimos", unit: "backups" },
  { key: "keepWithinDays", label: "Tudo dos últimos", unit: "dias" },
  { key: "keepDaily", label: "Um por dia, de", unit: "dias" },
  { key: "keepWeekly", label: "Um por semana, de", unit: "semanas" },
  { key: "keepMonthly", label: "Um por mês, de", unit: "meses" },
  { key: "keepYearly", label: "Um por ano, de", unit: "anos" },
];

const SUGGESTION: Record<Field, string> = {
  keepLast: "",
  keepWithinDays: "",
  keepDaily: "7",
  keepWeekly: "4",
  keepMonthly: "12",
  keepYearly: "2",
};

function initial(p: RetentionPolicy | null): Record<Field, string> {
  const v = (n: number | null | undefined) => (n ? String(n) : "");
  return {
    keepLast: v(p?.keepLast),
    keepWithinDays: v(p?.keepWithinDays),
    keepDaily: v(p?.keepDaily),
    keepWeekly: v(p?.keepWeekly),
    keepMonthly: v(p?.keepMonthly),
    keepYearly: v(p?.keepYearly),
  };
}

function RulesDialog({
  repo,
  policy,
  onClose,
}: {
  repo: Repository;
  policy: RetentionPolicy | null;
  onClose: (saved: boolean) => void;
}) {
  const op = useOperation();
  const [f, setF] = useState(() => initial(policy));
  const [safety, setSafety] = useState(String(policy?.safetyDays ?? 7));
  const values = FIELDS.map((x) => [x.key, ruleValue(f[x.key])] as const);
  const bad = values.some(([, v]) => v === "bad");
  const none = values.every(([, v]) => v === null);
  const safetyNum = /^\d+$/.test(safety.trim()) ? Number(safety) : NaN;
  const safetyBad = !(safetyNum >= 1 && safetyNum <= 3650);

  const save = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (bad || none || safetyBad) return;
    const rules: RetentionRules = {
      keepLast: null,
      keepDaily: null,
      keepWeekly: null,
      keepMonthly: null,
      keepYearly: null,
      keepWithinDays: null,
      safetyDays: safetyNum,
    };
    for (const [k, v] of values) if (typeof v === "number") rules[k] = v;
    const r = await op.run(() => ({
      op: "retentionSet",
      repo: repo.location,
      rules,
    }));
    if (r) onClose(true);
  };

  return (
    <>
      <Modal
        title="Regras de retenção"
        closable={!op.running}
        onClose={() => {
          onClose(false);
        }}
      >
        <form
          className="form"
          onSubmit={(e) => {
            void save(e);
          }}
        >
          <p className="muted">
            Cada regra vale para cada pasta de origem. Um backup fica se
            qualquer regra o mantiver; o mais recente de cada pasta fica sempre.
            Deixe em branco o que não quiser usar.
          </p>
          <div className="rules-grid">
            {FIELDS.map((x) => (
              <label key={x.key} className="field">
                <span>
                  {x.label} <span className="muted">({x.unit})</span>
                </span>
                <input
                  inputMode="numeric"
                  value={f[x.key]}
                  aria-invalid={ruleValue(f[x.key]) === "bad"}
                  onChange={(e) => {
                    setF({ ...f, [x.key]: e.target.value });
                  }}
                />
              </label>
            ))}
            <label className="field">
              <span>
                Período de segurança <span className="muted">(dias)</span>
              </span>
              <input
                inputMode="numeric"
                value={safety}
                aria-invalid={safetyBad}
                onChange={(e) => {
                  setSafety(e.target.value);
                }}
              />
            </label>
          </div>
          {bad && (
            <p className="field-error" role="alert">
              Use números inteiros a partir de 1 (ou deixe em branco).
            </p>
          )}
          {none && !bad && (
            <p className="field-error" role="alert">
              Escolha ao menos uma regra do que manter.
            </p>
          )}
          {safetyBad && (
            <p className="field-error" role="alert">
              Período de segurança: de 1 a 3650 dias (tempo para perceber um
              engano antes de a limpeza apagar).
            </p>
          )}
          <p className="small muted">
            Salvar não marca nem apaga nada. Pelo serviço, mudar as regras pede
            administrador.
          </p>
          {op.error && (
            <p className="alert alert-error" role="alert">
              {op.error}
            </p>
          )}
          <div className="actions">
            <button
              type="button"
              className="btn-ghost"
              disabled={op.running}
              onClick={() => {
                setF(SUGGESTION);
              }}
            >
              Usar a sugestão
            </button>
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
              disabled={op.running || bad || none || safetyBad}
            >
              Salvar
            </button>
          </div>
        </form>
      </Modal>
      {op.dialog}
    </>
  );
}

function PreviewDialog({
  preview,
  onClose,
  onApply,
}: {
  preview: RetentionPreview;
  onClose: () => void;
  onApply: () => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const e = preview.effect;
  const freed = e.objectBytes + e.manifestBytes;
  const list = [...preview.decisions].sort((a, b) =>
    (b.committedAt ?? "").localeCompare(a.committedAt ?? ""),
  );
  const leaving = preview.toMark.length;

  if (confirm) {
    return (
      <ConfirmDialog
        title="Marcar para remoção"
        confirmLabel={`Marcar ${String(leaving)} backup(s)`}
        danger
        onAnswer={(yes) => {
          if (yes) onApply();
          else setConfirm(false);
        }}
      >
        <p>
          {leaving} backup(s) serão marcados. Eles{" "}
          <strong>continuam restauráveis</strong> e a marca pode ser desfeita
          até a limpeza, que só os apaga depois de {preview.policy.safetyDays}{" "}
          dia(s).
        </p>
      </ConfirmDialog>
    );
  }

  return (
    <Modal title="Prévia da retenção" onClose={onClose}>
      <div className="form">
        <p>
          {leaving === 0 ? (
            "As regras mantêm todos os backups: nada seria marcado."
          ) : (
            <>
              Sairiam <strong>{e.snapshotsRemoved}</strong> backup(s); ficam{" "}
              {e.snapshotsRemaining}. Depois da limpeza, voltam cerca de{" "}
              <strong>{formatBytes(freed)}</strong>.
            </>
          )}
        </p>
        <p className="small muted">Nada foi marcado ainda.</p>
        {e.blocked.length > 0 && (
          <p className="alert alert-warn small">
            {e.blocked.length} backup(s) com problema de leitura: a conta do
            espaço pode estar menor que a real.
          </p>
        )}
        <div className="scroll-list">
          <table className="files compact">
            <thead>
              <tr>
                <th>Backup</th>
                <th>Pasta</th>
                <th>Fica?</th>
                <th>Por quê</th>
              </tr>
            </thead>
            <tbody>
              {list.map((d) => (
                <tr key={d.snapshotId}>
                  <td>
                    {d.committedAt ? formatUtc(d.committedAt) : "sem data"}
                  </td>
                  <td className="path">{d.sourceLabel ?? "-"}</td>
                  <td>
                    <span className={`badge badge-${d.keep ? "ok" : "warn"}`}>
                      {d.keep ? "Fica" : "Sai"}
                    </span>
                  </td>
                  <td className="small">
                    {d.keep
                      ? d.rules.map((r) => KEEP_RULE_LABEL[r]).join(", ")
                      : d.markedUntil
                        ? "já marcado"
                        : "nenhuma regra o mantém"}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div className="actions">
          <button type="button" className="btn-secondary" onClick={onClose}>
            Fechar
          </button>
          <button
            type="button"
            className="btn btn-danger"
            disabled={leaving === 0}
            onClick={() => {
              setConfirm(true);
            }}
          >
            Marcar para remoção…
          </button>
        </div>
      </div>
    </Modal>
  );
}

function GcDialog({
  gc,
  onClose,
  onRun,
}: {
  gc: GcPreview;
  onClose: () => void;
  onRun: () => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const leftovers = gc.orphanObjects.length + gc.orphanManifests.length;
  const nothing = gc.due.length === 0 && leftovers === 0;

  if (confirm) {
    return (
      <ConfirmDialog
        title="Apagar definitivamente"
        confirmLabel="Apagar"
        danger
        onAnswer={(yes) => {
          if (yes) onRun();
          else setConfirm(false);
        }}
      >
        {gc.due.length > 0 ? (
          <p>
            Isto <strong>não tem volta</strong>: {gc.due.length} backup(s)
            deixam de poder ser restaurados deste repositório.
          </p>
        ) : (
          <p>Apaga só as sobras; nenhum backup sai.</p>
        )}
        <p className="muted">
          As cópias nos destinos não são alteradas por esta limpeza.
        </p>
      </ConfirmDialog>
    );
  }

  return (
    <Modal title="Limpeza" onClose={onClose}>
      <div className="form">
        {nothing ? (
          <p>Nada para apagar agora.</p>
        ) : gc.due.length > 0 ? (
          <p>
            Seriam apagados <strong>{gc.due.length}</strong> backup(s) marcados
            que já passaram do período de segurança, liberando cerca de{" "}
            <strong>{formatBytes(gc.orphanObjectBytes)}</strong>.
          </p>
        ) : (
          <p>
            Nenhum backup sai agora; só sobras de backups interrompidos:{" "}
            {formatBytes(gc.orphanObjectBytes)}.
          </p>
        )}
        {gc.waiting > 0 && (
          <p className="small muted">
            {gc.waiting} marcado(s) ainda dentro do período de segurança
            {gc.nextEligibleAt &&
              ` (o primeiro pode sair a partir de ${formatUtc(gc.nextEligibleAt)})`}
            : esses ficam.
          </p>
        )}
        {gc.held.length > 0 && (
          <p className="small muted">
            {gc.held.length} marcado(s) estão protegidos hoje e não saem.
          </p>
        )}
        <div className="actions">
          <button type="button" className="btn-secondary" onClick={onClose}>
            Fechar
          </button>
          <button
            type="button"
            className="btn btn-danger"
            disabled={nothing}
            onClick={() => {
              setConfirm(true);
            }}
          >
            Apagar…
          </button>
        </div>
      </div>
    </Modal>
  );
}
