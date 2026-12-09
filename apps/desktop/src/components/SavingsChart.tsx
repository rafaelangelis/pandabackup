import type { RepoStats } from "../cliTypes";
import { formatBytes, percent } from "../format";

/**
 * Três barras na mesma escala (a maior = 100%): soma das versões, conteúdo
 * único e gravado no disco. As barras partem do zero e o comprimento é
 * proporcional ao valor (sem eixo cortado). Deduplicação e compressão são
 * mostradas separadas, cada uma sobre a sua base (UI_UX.md §4).
 */
export function SavingsChart({ stats }: { stats: RepoStats }) {
  const rows = [
    {
      key: "logical",
      label: "Soma das versões",
      value: stats.logicalBytes,
      hint: "Cada snapshot contado inteiro, como se fosse uma cópia completa.",
    },
    {
      key: "unique",
      label: "Conteúdo único",
      value: stats.uniqueBytes,
      hint: "Cada pedaço de arquivo contado uma vez só (depois da deduplicação).",
    },
    {
      key: "stored",
      label: "Gravado no disco",
      value: stats.storedBytes,
      hint: "O conteúdo único depois da compressão e da criptografia.",
    },
  ];
  const max = Math.max(1, ...rows.map((r) => r.value));
  const dedup = percent(stats.dedupSavedBytes, stats.logicalBytes);
  const comp = percent(stats.compressionSavedBytes, stats.uniqueBytes);
  return (
    <div className="chart">
      <svg
        className="chart-svg"
        viewBox="0 0 100 36"
        preserveAspectRatio="none"
        role="img"
        aria-label={rows
          .map((r) => `${r.label}: ${formatBytes(r.value)}`)
          .join("; ")}
      >
        {rows.map((r, i) => (
          <g key={r.key}>
            <rect
              className="chart-track"
              x="0"
              y={i * 12 + 1}
              width="100"
              height="8"
              rx="2"
            />
            <rect
              className={`chart-bar chart-${r.key}`}
              x="0"
              y={i * 12 + 1}
              width={(r.value / max) * 100}
              height="8"
              rx="2"
            />
          </g>
        ))}
      </svg>
      <dl className="chart-legend">
        {rows.map((r) => (
          <div key={r.key} title={r.hint}>
            <dt>
              <span className={`swatch chart-${r.key}`} aria-hidden="true" />
              {r.label}
            </dt>
            <dd>{formatBytes(r.value)}</dd>
          </div>
        ))}
      </dl>
      <ul className="savings">
        <li>
          <strong>Deduplicação:</strong>{" "}
          {dedup === null
            ? "não medido (ainda não há versões)"
            : `${formatBytes(stats.dedupSavedBytes)} não gravados de novo (${dedup}% da soma das versões)`}
        </li>
        <li>
          <strong>Compressão:</strong>{" "}
          {comp === null
            ? "não medido (ainda não há conteúdo)"
            : stats.compressionSavedBytes >= 0
              ? `${formatBytes(stats.compressionSavedBytes)} a menos (${comp}% do conteúdo único)`
              : `a criptografia somou ${formatBytes(-stats.compressionSavedBytes)}: arquivos pequenos ou já comprimidos não diminuem, e cada pedaço cifrado leva um cabeçalho de proteção`}
        </li>
      </ul>
      <p className="muted small">
        As duas economias não se somam: a compressão age sobre o que sobrou
        depois da deduplicação. A pasta de objetos ocupa{" "}
        {formatBytes(stats.diskObjectBytes)} (inclui o que nenhum snapshot usa
        mais, até a coleta de lixo).
      </p>
    </div>
  );
}
