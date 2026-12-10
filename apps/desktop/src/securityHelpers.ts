// Textos da tela Segurança e da Atividade (Fase 12c2): rótulos em português
// para os códigos da CLI e leitura do resumo do alerta.
import type { AuditEvent } from "./bindings/AuditEvent";
import type { SecurityAlert, Sensitivity, Signal } from "./cliTypes";

export const SIGNAL_LABEL: Record<Signal, string> = {
  typeMismatch: "Conteúdo que não bate com o tipo do arquivo",
  textRandom: "Texto que virou conteúdo aleatório",
  newExtension: "Extensão nova em massa",
  ransomNote: "O mesmo arquivo novo em várias pastas (bilhete de resgate?)",
  repositoryDamage: "Backup que passou a ter problema",
  repositoryFile: "Arquivo do repositório alterado ou sumido",
};

export const SENSITIVITY_LABEL: Record<Sensitivity, string> = {
  low: "Baixa",
  medium: "Média",
  high: "Alta",
};

export const SENSITIVITY_HELP: Record<Sensitivity, string> = {
  low: "Só avisa quando muitos arquivos mudam de jeito suspeito. Menos alarmes falsos.",
  medium: "O equilíbrio recomendado.",
  high: "Avisa com poucos arquivos suspeitos. Mais alarmes falsos.",
};

/** Resumo do alerta em frases (sem números inventados: só o que veio). */
export function alertReasons(a: SecurityAlert): string[] {
  let v: unknown;
  try {
    v = JSON.parse(a.summary);
  } catch {
    return [];
  }
  if (typeof v !== "object" || v === null) return [];
  const o = v as Record<string, unknown>;
  if (a.kind === "repository") {
    const out: string[] = [];
    const d = o["damagedSnapshots"];
    const f = o["changedFiles"];
    if (typeof d === "number" && d > 0) {
      out.push(`${d} backup(s) passaram a ter problema`);
    }
    if (typeof f === "number" && f > 0) {
      out.push(`${f} arquivo(s) do repositório alterados ou sumidos`);
    }
    return out;
  }
  const reasons = o["reasons"];
  return Array.isArray(reasons)
    ? reasons.filter((r): r is string => typeof r === "string")
    : [];
}

/** "N de M arquivos lidos pareciam suspeitos", quando o resumo tem os dois. */
export function alertScale(a: SecurityAlert): string | null {
  try {
    const o = JSON.parse(a.summary) as Record<string, unknown>;
    const s = o["suspiciousFiles"];
    const r = o["filesRead"];
    if (typeof s === "number" && typeof r === "number" && r > 0) {
      return `${s} de ${r} arquivo(s) lidos neste backup pareciam suspeitos`;
    }
  } catch {
    // Resumo ilegível: a tela mostra só as evidências.
  }
  return null;
}

export const ALERT_RESULT_LABEL: Record<SecurityAlert["status"], string> = {
  open: "Aberto",
  falsePositive: "Foi você (alarme falso)",
  confirmed: "Ataque confirmado",
};

/** Nome curto da pasta (o último pedaço do caminho). */
export function folderName(path: string | null): string {
  if (!path) return "";
  const parts = path.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] ?? path;
}

/** Extensões digitadas separadas por vírgula ou espaço, sem o ponto. */
export function parseExtensions(text: string): string[] {
  return [
    ...new Set(
      text
        .split(/[\s,;]+/)
        .map((e) => e.trim().replace(/^\.+/, "").toLowerCase())
        .filter((e) => e.length > 0),
    ),
  ];
}

/** Problema numa extensão (a ponte confere de novo). */
export function extensionProblem(e: string): string | null {
  if (e.length > 32) return `extensão longa demais: ${e}`;
  if (e.startsWith("-") || e.endsWith(".") || !/^[\p{L}\p{N}._-]+$/u.test(e)) {
    return `extensão inválida: ${e} (só letras, números, ponto, - e _)`;
  }
  return null;
}

/** Problema numa subpasta: relativa à pasta monitorada, nunca fora dela. */
export function subfolderProblem(s: string): string | null {
  const t = s.trim().replace(/\//g, "\\").replace(/\\+$/, "");
  if (t.length === 0) return "subpasta vazia";
  if (t.startsWith("\\") || t.includes(":")) {
    return `${s}: use o caminho dentro da pasta monitorada (ex.: Cache\\Temp)`;
  }
  if (t.startsWith("-") || /[<>"|?*]/.test(t)) return `subpasta inválida: ${s}`;
  if (t.split("\\").some((p) => p === "" || p === "." || p === "..")) {
    return `${s}: sem “.” ou “..” (nada fora da pasta monitorada)`;
  }
  return null;
}

// --- Atividade (auditoria) ---

export type AuditCategory =
  "backup" | "tasks" | "restore" | "destination" | "security" | "settings";

export const CATEGORY_LABEL: Record<AuditCategory, string> = {
  backup: "Backups",
  tasks: "Tarefas automáticas",
  restore: "Restaurações",
  destination: "Destinos",
  security: "Segurança",
  settings: "Configurações e sistema",
};

export const AUDIT_LABEL: Record<string, string> = {
  "snapshot.committed": "Backup concluído",
  "snapshot.failed": "Backup falhou",
  "snapshot.vss": "Cópia de sombra usada no backup",
  "task.send": "Tarefa: enviar às cópias",
  "task.copy_check": "Tarefa: conferir as cópias",
  "task.copy_check_full": "Tarefa: conferir as cópias por inteiro",
  "task.repo_check": "Tarefa: verificar o repositório",
  "task.retention": "Tarefa: aplicar a retenção",
  "restore.completed": "Restauração concluída",
  "restore.failed": "Restauração falhou",
  "destination.added": "Destino cadastrado",
  "destination.removed": "Destino removido",
  "destination.send": "Envio ao destino",
  "destination.verified": "Cópia conferida",
  "destination.keys_sent": "Chaves enviadas ao destino",
  "destination.downloaded": "Cópia baixada do destino",
  "destination.host_key_trusted": "Servidor SFTP confirmado",
  "destination.lock_extended": "Proteção contra exclusão prorrogada",
  "security.alert_opened": "Alerta de segurança aberto",
  "security.alert_resolved": "Alerta de segurança decidido",
  "security.settings_changed": "Detecção mudada (sensibilidade ou exceções)",
  "security.frozen": "Exclusões congeladas",
  "security.unfrozen": "Exclusões descongeladas",
  "monitor.paused": "Pasta pausada",
  "monitor.resumed": "Pasta retomada",
  "monitor.gap": "Período sem monitorar",
  "monitor.folder_added": "Pasta monitorada cadastrada",
  "monitor.folder_removed": "Pasta monitorada removida",
  "monitor.elevated_confirmation": "Monitor como administrador confirmado",
  "repository.created": "Repositório criado",
  "repository.opened_existing": "Repositório existente aberto neste computador",
  "repository.password_changed": "Senha trocada",
  "repository.recovered": "Senha redefinida com a chave de recuperação",
  "repository.recovery_key_replaced": "Chave de recuperação trocada",
  "repository.key_remembered": "Chave lembrada neste computador",
  "repository.key_forgotten": "Chave esquecida neste computador",
  "repository.gc": "Limpeza (backups apagados)",
  "repository.gc_simulated": "Prévia da limpeza",
  "repository.gc_finished_on_open": "Limpeza interrompida concluída",
  "repository.verified_full": "Repositório conferido por inteiro",
  "retention.policy_set": "Regras de retenção mudadas",
  "retention.marked": "Backups marcados para remoção",
  "retention.forgotten": "Backup marcado para remoção",
  "retention.unforgotten": "Marca de remoção desfeita",
  "retention.held": "Retenção adiada (congelado)",
  "schedule.set": "Tarefa automática mudada",
  "schedule.disabled": "Tarefa automática desligada",
  "agent.adopted": "Backups entregues ao serviço",
  "catalog.created": "Catálogo criado",
  "catalog.migrated": "Catálogo atualizado",
  "catalog.migration_failed": "Atualização do catálogo falhou",
  "catalog.backup_created": "Cópia do catálogo feita",
  "catalog.verified": "Catálogo conferido",
};

export function auditCategory(kind: string): AuditCategory {
  if (kind.startsWith("snapshot.")) return "backup";
  if (kind.startsWith("task.")) return "tasks";
  if (kind.startsWith("restore.")) return "restore";
  if (kind.startsWith("destination.")) return "destination";
  if (
    kind.startsWith("security.") ||
    kind === "monitor.paused" ||
    kind === "monitor.resumed" ||
    kind === "monitor.gap"
  ) {
    return "security";
  }
  return "settings";
}

/** Rótulo legível; um tipo novo aparece com o código (nunca escondido). */
export function auditLabel(kind: string): string {
  return AUDIT_LABEL[kind] ?? `Outro evento (${kind})`;
}

export function auditFailed(e: AuditEvent): boolean {
  return e.outcome !== "success";
}

/** Nome sugerido para o arquivo da exportação (data local, sem dois-pontos). */
export function exportName(now: Date = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `auditoria-${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}.jsonl`;
}
