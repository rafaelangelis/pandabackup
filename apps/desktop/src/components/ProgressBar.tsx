import type { Progress, Stage } from "../cliTypes";
import { formatBytes } from "../format";

export const STAGE_LABELS: Record<Stage, string> = {
  backup: "Fazendo backup",
  verify: "Verificando",
  send: "Enviando",
  copyCheck: "Conferindo a cópia",
  restore: "Restaurando",
};

const COUNT_UNIT: Record<Stage, string> = {
  backup: "arquivo(s)",
  verify: "snapshot(s)",
  send: "arquivo(s)",
  copyCheck: "arquivo(s)",
  restore: "arquivo(s)",
};

/**
 * Progresso real vindo da CLI. Com total conhecido: barra proporcional.
 * Sem total (backup: a pasta é percorrida uma vez só): contagem que sobe e
 * barra "indeterminada", nunca uma porcentagem inventada.
 */
export function ProgressBar({
  progress,
  label,
}: {
  progress: Progress | null;
  label?: string;
}) {
  const stage = progress?.stage;
  const title = label ?? (stage ? STAGE_LABELS[stage] : "Preparando");
  const total = progress?.total ?? null;
  const pct =
    progress && total !== null && total > 0
      ? Math.min(100, Math.round((progress.done / total) * 100))
      : null;
  const detail = progress
    ? [
        total !== null
          ? `${progress.done} de ${total} ${COUNT_UNIT[progress.stage]}`
          : `${progress.done} ${COUNT_UNIT[progress.stage]}`,
        progress.bytes > 0 ? formatBytes(progress.bytes) : null,
      ]
        .filter(Boolean)
        .join(" · ")
    : "iniciando…";
  return (
    <div className="progress" aria-live="polite">
      <div className="progress-text">
        <span className="progress-title">{title}</span>
        <span className="muted small">{detail}</span>
      </div>
      <div
        className={
          pct === null ? "progress-track indeterminate" : "progress-track"
        }
        role="progressbar"
        aria-label={title}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct ?? undefined}
        aria-valuetext={detail}
      >
        <div
          className="progress-fill"
          style={pct === null ? undefined : { width: `${pct}%` }}
        />
      </div>
    </div>
  );
}
