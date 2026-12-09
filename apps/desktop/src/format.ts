/** Converte um instante UTC (RFC 3339) para data/hora local em pt-BR. */
export function formatUtc(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString("pt-BR", { dateStyle: "short", timeStyle: "medium" });
}

const UNITS = ["bytes", "KB", "MB", "GB", "TB"];

/** Tamanho legível (base 1024, como o Explorador do Windows). */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n)) return "—";
  const neg = n < 0;
  let v = Math.abs(n);
  let i = 0;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i += 1;
  }
  const s =
    i === 0
      ? `${v} ${v === 1 ? "byte" : "bytes"}`
      : `${v.toLocaleString("pt-BR", { maximumFractionDigits: v < 10 ? 2 : 1 })} ${UNITS[i]}`;
  return neg ? `−${s}` : s;
}

/** "há 5 minutos", "há 2 dias"; `null` = "nunca". */
export function formatAgo(iso: string | null, now: Date = new Date()): string {
  if (!iso) return "nunca";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const s = Math.max(0, Math.round((now.getTime() - d.getTime()) / 1000));
  if (s < 60) return "agora há pouco";
  const m = Math.round(s / 60);
  if (m < 60) return `há ${m} minuto${m === 1 ? "" : "s"}`;
  const h = Math.round(m / 60);
  if (h < 48) return `há ${h} hora${h === 1 ? "" : "s"}`;
  const dd = Math.round(h / 24);
  return `há ${dd} dias`;
}

/** Porcentagem inteira de `part` em `whole`; `null` se não dá para medir. */
export function percent(part: number, whole: number): number | null {
  if (!(whole > 0)) return null;
  return Math.round((part / whole) * 100);
}
