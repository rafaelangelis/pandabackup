// Textos e contas da tela Configurações (Fase 12c1), sem React: testados à
// parte em settingsHelpers.test.ts.
import type {
  KeepRule,
  RetentionPolicy,
  TaskKind,
  TaskOutcome,
  TaskState,
} from "./cliTypes";

export const TASK_ORDER: TaskKind[] = [
  "send",
  "copyCheck",
  "copyCheckFull",
  "repoCheck",
  "retention",
];

export const TASK_LABEL: Record<TaskKind, string> = {
  send: "Enviar às cópias",
  copyCheck: "Conferir as cópias",
  copyCheckFull: "Conferência completa das cópias",
  repoCheck: "Verificar o repositório",
  retention: "Aplicar a retenção e limpar",
};

export const TASK_HELP: Record<TaskKind, string> = {
  send: "Leva os backups novos para cada destino. Também roda logo depois de cada backup.",
  copyCheck:
    "Relê cada arquivo das cópias e confere a integridade, sem precisar da senha.",
  copyCheckFull:
    "Abre as cópias em pasta e decifra tudo (precisa da chave lembrada).",
  repoCheck: "Confere se o repositório está íntegro e restaurável.",
  retention:
    "Marca o que as regras não mantêm e apaga o que já passou do período de segurança. A primeira vez é só uma prévia.",
};

export const OUTCOME_LABEL: Record<TaskOutcome, string> = {
  ok: "Tudo certo",
  problems: "Encontrou problema",
  failed: "Não conseguiu rodar",
  skipped: "Esperando",
  preview: "Só prévia",
};

export const OUTCOME_TONE: Record<TaskOutcome, string> = {
  ok: "ok",
  problems: "error",
  failed: "error",
  skipped: "warn",
  preview: "info",
};

export type Unit = "m" | "h" | "d";

export const UNIT_LABEL: Record<Unit, [string, string]> = {
  m: ["minuto", "minutos"],
  h: ["hora", "horas"],
  d: ["dia", "dias"],
};

const UNIT_MIN: Record<Unit, number> = { m: 1, h: 60, d: 1440 };

/** Maior unidade inteira: 1440 → 1 dia; 90 → 90 minutos. */
export function splitEvery(minutes: number): { n: number; unit: Unit } {
  if (minutes >= 1440 && minutes % 1440 === 0)
    return { n: minutes / 1440, unit: "d" };
  if (minutes >= 60 && minutes % 60 === 0)
    return { n: minutes / 60, unit: "h" };
  return { n: minutes, unit: "m" };
}

export function everyText(minutes: number): string {
  const { n, unit } = splitEvery(minutes);
  const [one, many] = UNIT_LABEL[unit];
  return `${String(n)} ${n === 1 ? one : many}`;
}

/** Valor para a CLI (`6h`), ou `null` se fora do que ela aceita (1m a 366d). */
export function everyArg(n: number, unit: Unit): string | null {
  if (!Number.isInteger(n) || n < 1) return null;
  const minutes = n * UNIT_MIN[unit];
  if (minutes > 366 * 1440) return null;
  return `${String(n)}${unit}`;
}

/** A execução mais recente de uma tarefa (entre os destinos). */
export function lastRun(task: TaskKind, states: TaskState[]): TaskState | null {
  let best: TaskState | null = null;
  for (const s of states) {
    if (s.task !== task || !s.lastAttemptAt) continue;
    if (!best || (best.lastAttemptAt ?? "") < s.lastAttemptAt) best = s;
  }
  return best;
}

/** Algum destino com problema na última vez (pior resultado). */
export function worstOutcome(
  task: TaskKind,
  states: TaskState[],
): TaskOutcome | null {
  const rank: TaskOutcome[] = [
    "ok",
    "preview",
    "skipped",
    "problems",
    "failed",
  ];
  let worst: TaskOutcome | null = null;
  for (const s of states) {
    if (s.task !== task || !s.lastOutcome) continue;
    if (worst === null || rank.indexOf(s.lastOutcome) > rank.indexOf(worst))
      worst = s.lastOutcome;
  }
  return worst;
}

export const KEEP_RULE_LABEL: Record<KeepRule, string> = {
  newest: "o mais recente de cada pasta",
  newestIntact: "o mais recente sem falhas",
  last: "um dos últimos",
  daily: "um por dia",
  weekly: "um por semana",
  monthly: "um por mês",
  yearly: "um por ano",
  within: "dentro dos últimos dias",
  degraded: "backup incompleto mantido por segurança",
  unknownDate: "data desconhecida (mantido)",
};

function plural(n: number, one: string, many: string): string {
  return `${String(n)} ${n === 1 ? one : many}`;
}

/** As regras em frases simples, na ordem da tela. */
export function rulesText(p: RetentionPolicy): string[] {
  const out: string[] = [];
  if (p.keepLast)
    out.push(
      p.keepLast === 1
        ? "O último backup"
        : `Os ${String(p.keepLast)} últimos backups`,
    );
  if (p.keepWithinDays)
    out.push(
      `Tudo dos ${plural(p.keepWithinDays, "último dia", "últimos dias")}`,
    );
  if (p.keepDaily)
    out.push(`Um por dia, de ${plural(p.keepDaily, "dia", "dias")}`);
  if (p.keepWeekly)
    out.push(`Um por semana, de ${plural(p.keepWeekly, "semana", "semanas")}`);
  if (p.keepMonthly)
    out.push(`Um por mês, de ${plural(p.keepMonthly, "mês", "meses")}`);
  if (p.keepYearly)
    out.push(`Um por ano, de ${plural(p.keepYearly, "ano", "anos")}`);
  return out;
}

export function safetyText(days: number): string {
  return `o que for marcado só é apagado depois de ${plural(days, "dia", "dias")}`;
}

/** Campo numérico de regra: vazio = regra não usada; senão 1..100000. */
export function ruleValue(text: string): number | null | "bad" {
  const t = text.trim();
  if (t === "") return null;
  if (!/^\d+$/.test(t)) return "bad";
  const n = Number(t);
  return n >= 1 && n <= 100000 ? n : "bad";
}
