import { useState } from "react";
import type { RepoStats } from "../cliTypes";
import { SavingsChart } from "../components/SavingsChart";
import { IconAlert, IconShield } from "../components/Icons";
import { ProgressBar } from "../components/ProgressBar";
import {
  committed,
  folderState,
  lastCommitted,
  loadDashboard,
  useLoad,
} from "../data";
import { formatAgo, formatBytes, formatUtc } from "../format";
import { useOperation } from "../useOperation";

/** Intervalo de atualização do painel (R109: medido, ver ADR-028). */
export const DASHBOARD_REFRESH_MS = 30_000;

export function Dashboard() {
  const {
    value: d,
    error,
    reload,
  } = useLoad(loadDashboard, DASHBOARD_REFRESH_MS);
  const [stats, setStats] = useState<Record<string, RepoStats>>({});
  const op = useOperation();

  if (error && !d) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler o estado: {error}
      </div>
    );
  }
  if (!d) return <p aria-live="polite">Carregando…</p>;

  const allCommitted = d.repos.flatMap((r) => committed(d.snapshots[r.id]));
  const last = d.repos
    .map((r) => lastCommitted(d.snapshots[r.id]))
    .filter((s) => s !== null)
    .sort((a, b) =>
      (b.committedAt ?? "") > (a.committedAt ?? "") ? 1 : -1,
    )[0];
  const pending = d.folders.reduce((n, f) => n + f.folder.pendingEvents, 0);
  const monitoring = d.folders.filter(
    (f) => !f.pause && f.folder.state === "active",
  ).length;
  const outdated = d.destinations.filter((dest) => {
    const n = committed(d.snapshots[dest.repositoryId]).length;
    return dest.snapshotsOnCopy === null || dest.snapshotsOnCopy < n;
  });
  const alerts =
    (d.security?.alerts.length ?? 0) + (d.security?.frozen.length ?? 0);
  const svc = d.service?.service;

  const measure = async (repoId: string, location: string) => {
    const r = await op.run((password) => ({
      op: "repoStats",
      repo: location,
      password,
    }));
    if (r) setStats((s) => ({ ...s, [repoId]: r.data as RepoStats }));
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Painel</h1>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void reload()}
        >
          Atualizar
        </button>
      </header>
      {error && (
        <p className="alert alert-warn" role="status">
          Última atualização falhou ({error}); mostrando a anterior.
        </p>
      )}

      {d.summary && d.summary.nivel !== "ok" && (
        <div className="alert alert-warn" role="status">
          <IconAlert /> {d.summary.avisos.join(" ") || "Há avisos no resumo."}
        </div>
      )}

      <section className="tiles" aria-label="Resumo">
        <Tile
          label="Serviço"
          value={
            !svc
              ? "não medido"
              : !svc.installed
                ? "não instalado"
                : svc.running
                  ? "rodando"
                  : "parado"
          }
          hint="O serviço do Windows faz o monitoramento contínuo e os agendamentos com o computador sem ninguém conectado."
          tone={svc?.running ? "ok" : "muted"}
        />
        <Tile
          label="Pastas monitoradas"
          value={`${d.folders.length}`}
          sub={
            d.folders.length
              ? `${monitoring} monitorando agora`
              : "nenhuma ainda"
          }
          hint="Pastas cadastradas para backup a cada alteração."
        />
        <Tile
          label="Último backup confirmado"
          value={last?.committedAt ? formatAgo(last.committedAt) : "nunca"}
          sub={last?.committedAt ? formatUtc(last.committedAt) : undefined}
          hint="Só conta snapshot confirmado (gravado por inteiro e com o registro final)."
          tone={last ? "ok" : "warn"}
        />
        <Tile
          label="Versões guardadas"
          value={`${allCommitted.length}`}
          sub={`em ${d.repos.length} repositório(s)`}
          hint="Snapshots confirmados em todos os repositórios."
        />
        <Tile
          label="Fila local"
          value={`${pending}`}
          sub="alterações esperando backup"
          hint="Mudanças vistas nas pastas monitoradas que ainda não entraram num snapshot."
          tone={pending > 0 ? "warn" : "ok"}
        />
        <Tile
          label="Cópias desatualizadas"
          value={`${outdated.length} de ${d.destinations.length}`}
          sub="destinos sem os snapshots mais novos"
          hint="Destinos cuja cópia tem menos snapshots que o repositório (ou que nunca receberam envio)."
          tone={outdated.length > 0 ? "warn" : "ok"}
        />
        <Tile
          label="Alertas de segurança"
          value={d.security ? `${alerts}` : "não medido"}
          hint="Suspeitas de ransomware e versões congeladas pelo sistema de proteção."
          tone={alerts > 0 ? "error" : "ok"}
          icon={<IconShield />}
        />
      </section>

      <section className="card" aria-labelledby="economia">
        <div className="card-head">
          <h2 id="economia">Tamanho e economia</h2>
        </div>
        {d.repos.length === 0 && (
          <p className="muted">
            Nenhum repositório ainda. Crie um em “Meus backups”.
          </p>
        )}
        {op.running && <ProgressBar progress={op.progress} label="Medindo" />}
        {op.error && (
          <p className="alert alert-error" role="alert">
            {op.error}
          </p>
        )}
        {d.repos.map((r) => {
          const st = stats[r.id];
          return (
            <div key={r.id} className="repo-block">
              <div className="row">
                <div>
                  <p className="path mono">{r.location}</p>
                  {d.snapshotErrors[r.id] && (
                    <p className="alert alert-warn small" role="status">
                      Versões não lidas: {d.snapshotErrors[r.id]}
                    </p>
                  )}
                  <p className="muted small">
                    {committed(d.snapshots[r.id]).length} versão(ões) ·{" "}
                    {formatBytes(
                      committed(d.snapshots[r.id]).reduce(
                        (n, s) => n + (s.logicalBytes ?? 0),
                        0,
                      ),
                    )}{" "}
                    no total
                  </p>
                </div>
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  onClick={() => void measure(r.id, r.location)}
                >
                  {st ? "Medir de novo" : "Medir economia"}
                </button>
              </div>
              {st ? (
                <>
                  {st.problems > 0 && (
                    <p className="alert alert-error" role="alert">
                      A verificação achou {st.problems} problema(s) neste
                      repositório.
                    </p>
                  )}
                  <SavingsChart stats={st} />
                </>
              ) : (
                <p className="muted small">
                  Deduplicação e compressão: não medido. A medição lê os
                  registros do repositório (sem decifrar os arquivos) e pode
                  levar alguns segundos.
                </p>
              )}
            </div>
          );
        })}
      </section>

      {d.folders.length > 0 && (
        <section className="card" aria-labelledby="pastas">
          <div className="card-head">
            <h2 id="pastas">Pastas</h2>
          </div>
          <ul className="list">
            {d.folders.map((f) => {
              const s = folderState(f);
              return (
                <li key={f.folder.id} className="row">
                  <span className="path mono">{f.folder.sourcePath}</span>
                  <span className={`badge badge-${s.tone}`}>{s.label}</span>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {op.dialog}
    </div>
  );
}

function Tile({
  label,
  value,
  sub,
  hint,
  tone = "muted",
  icon,
}: {
  label: string;
  value: string;
  sub?: string | undefined;
  hint: string;
  tone?: "ok" | "warn" | "error" | "muted";
  icon?: React.ReactNode;
}) {
  return (
    <div className={`tile tile-${tone}`} title={hint}>
      <p className="tile-label">
        {icon}
        {label}
      </p>
      <p className="tile-value">{value}</p>
      {sub && <p className="tile-sub">{sub}</p>}
      <p className="sr-only">{hint}</p>
    </div>
  );
}
