/** Converte um instante UTC (RFC 3339) para data/hora local em pt-BR. */
export function formatUtc(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString("pt-BR", { dateStyle: "short", timeStyle: "medium" });
}
