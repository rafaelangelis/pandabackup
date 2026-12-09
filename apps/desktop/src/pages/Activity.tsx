// Fase 12c2: tela Atividade. Os eventos da auditoria deste computador (o
// que aconteceu, quando e se deu certo), com filtros, e a exportação para
// um arquivo novo: por padrão sem caminhos nem endereços (a CLI troca por
// marcadores e nunca sobrescreve um arquivo).
import { useState } from "react";
import { api } from "../api";
import type { AuditEvent } from "../bindings/AuditEvent";
import type { AuditExported } from "../cliTypes";
import { useLoad } from "../data";
import { formatUtc } from "../format";
import {
  auditCategory,
  auditFailed,
  auditLabel,
  CATEGORY_LABEL,
  exportName,
  type AuditCategory,
} from "../securityHelpers";
import { ConfirmDialog, useOperation } from "../useOperation";

/** Eventos lidos de uma vez (os mais recentes); a exportação vai além. */
export const AUDIT_LIMIT = 500;

async function loadAudit(): Promise<AuditEvent[]> {
  const r = await api.cli({ op: "auditList", limit: AUDIT_LIMIT });
  return r.data as AuditEvent[];
}

const CATEGORIES = Object.keys(CATEGORY_LABEL) as AuditCategory[];

export function Activity() {
  const { value, error, reload } = useLoad(loadAudit);
  const op = useOperation();
  const [category, setCategory] = useState<AuditCategory | "all">("all");
  const [onlyFailures, setOnlyFailures] = useState(false);
  const [withPaths, setWithPaths] = useState(false);
  const [confirmPaths, setConfirmPaths] = useState(false);
  const [done, setDone] = useState<string | null>(null);

  if (error && !value) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler a atividade: {error}
      </div>
    );
  }
  if (!value) return <p aria-live="polite">Carregando…</p>;

  const events = [...value].sort((a, b) =>
    b.occurredAt.localeCompare(a.occurredAt),
  );
  const shown = events.filter(
    (e) =>
      (category === "all" || auditCategory(e.kind) === category) &&
      (!onlyFailures || auditFailed(e)),
  );
  const failures = events.filter(auditFailed).length;

  const doExport = async () => {
    setConfirmPaths(false);
    setDone(null);
    op.setError(null);
    const file = await api.pickSaveFile("Exportar a atividade", exportName());
    if (!file) return;
    const r = await op.run(() => ({ op: "auditExport", file, withPaths }));
    if (r) {
      const x = r.data as AuditExported;
      setDone(
        `${String(x.events)} evento(s) exportado(s) para ${x.file}${x.pathsRedacted ? ", sem caminhos nem endereços" : ", COM caminhos e endereços"}.`,
      );
    }
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Atividade</h1>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => {
            void reload();
          }}
        >
          Atualizar
        </button>
      </header>
      <p className="muted">
        Tudo o que o PANDA BACKUP fez neste computador: backups, restaurações,
        envios, alertas e mudanças de configuração. Fica no catálogo cifrado.
      </p>

      <section className="card" aria-labelledby="act-export">
        <div className="card-head">
          <h2 id="act-export">Exportar</h2>
        </div>
        <p className="small muted">
          Gera um arquivo novo com até 100 mil eventos (uma linha por evento),
          para guardar ou mandar ao suporte. Por padrão, nomes de pastas e
          endereços de servidores saem trocados por marcadores.
        </p>
        <label className="check">
          <input
            type="checkbox"
            checked={withPaths}
            onChange={(e) => {
              setWithPaths(e.target.checked);
            }}
          />
          <span>Incluir caminhos de pastas e endereços</span>
        </label>
        {withPaths && (
          <p className="alert alert-warn small">
            Com caminhos, o arquivo mostra os nomes das suas pastas, arquivos e
            servidores. Só mande para quem você confia.
          </p>
        )}
        <div className="actions">
          <button
            type="button"
            className="btn"
            disabled={op.running}
            onClick={() => {
              if (withPaths) setConfirmPaths(true);
              else void doExport();
            }}
          >
            {op.running ? "Exportando…" : "Exportar…"}
          </button>
        </div>
        {done && (
          <p className="alert alert-ok" role="status">
            {done}
          </p>
        )}
        {op.error && (
          <p className="alert alert-error" role="alert">
            {op.error.includes("audit.export")
              ? `Não foi possível criar o arquivo (se ele já existe, escolha outro nome: a exportação nunca sobrescreve). ${op.error}`
              : op.error}
          </p>
        )}
      </section>

      <section className="card" aria-labelledby="act-events">
        <div className="card-head">
          <h2 id="act-events">Eventos</h2>
          {failures > 0 && (
            <span className="badge badge-error">{failures} com falha</span>
          )}
        </div>
        <div className="filters">
          <label className="field inline">
            <span>Mostrar</span>
            <select
              value={category}
              onChange={(e) => {
                setCategory(e.target.value as AuditCategory | "all");
              }}
            >
              <option value="all">Tudo</option>
              {CATEGORIES.map((c) => (
                <option key={c} value={c}>
                  {CATEGORY_LABEL[c]}
                </option>
              ))}
            </select>
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={onlyFailures}
              onChange={(e) => {
                setOnlyFailures(e.target.checked);
              }}
            />
            <span>Só falhas</span>
          </label>
        </div>
        <p className="small muted" aria-live="polite">
          {shown.length === events.length
            ? `${String(events.length)} evento(s)`
            : `${String(shown.length)} de ${String(events.length)} evento(s)`}
          {events.length >= AUDIT_LIMIT &&
            ` (os ${String(AUDIT_LIMIT)} mais recentes; a exportação traz os anteriores)`}
          .
        </p>
        {shown.length === 0 ? (
          <p className="muted">Nenhum evento com estes filtros.</p>
        ) : (
          <div className="scroll-list">
            <table className="files events">
              <thead>
                <tr>
                  <th scope="col">Quando</th>
                  <th scope="col">O que</th>
                  <th scope="col">Resultado</th>
                  <th scope="col">Detalhes</th>
                </tr>
              </thead>
              <tbody>
                {shown.map((e) => (
                  <tr key={e.id}>
                    <td className="nowrap">{formatUtc(e.occurredAt)}</td>
                    <td>{auditLabel(e.kind)}</td>
                    <td>
                      <span
                        className={`badge badge-${auditFailed(e) ? "error" : "ok"}`}
                      >
                        {auditFailed(e) ? "Falhou" : "Ok"}
                      </span>
                    </td>
                    <td className="small detail">{e.detail ?? ""}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {confirmPaths && (
        <ConfirmDialog
          title="Exportar com caminhos?"
          confirmLabel="Exportar com caminhos"
          danger
          onAnswer={(yes) => {
            if (yes) void doExport();
            else setConfirmPaths(false);
          }}
        >
          <p>
            O arquivo vai mostrar os nomes das suas pastas, arquivos e
            servidores. Prefira exportar sem caminhos se for mandar a alguém.
          </p>
        </ConfirmDialog>
      )}
      {op.dialog}
    </div>
  );
}
