// Intensidade das animações (UI_UX.md §7). Preferência só desta interface,
// guardada no navegador do app (localStorage): não altera o arquivo de
// configuração (formato versionado) e some com uma reinstalação limpa.

export type Motion = "auto" | "full" | "reduced" | "none";

export const MOTION_LABELS: Record<Motion, string> = {
  auto: "Seguir o sistema",
  full: "Normal",
  reduced: "Discreta",
  none: "Sem animações",
};

const KEY = "panda.motion";
const REDUCE_QUERY = "(prefers-reduced-motion: reduce)";

export function loadMotion(): Motion {
  try {
    const v = window.localStorage.getItem(KEY);
    if (v === "auto" || v === "full" || v === "reduced" || v === "none")
      return v;
  } catch {
    // Armazenamento indisponível: padrão.
  }
  return "auto";
}

export function saveMotion(m: Motion): void {
  try {
    window.localStorage.setItem(KEY, m);
  } catch {
    // Sem onde guardar: vale só nesta sessão.
  }
}

export function systemReducesMotion(): boolean {
  return (
    typeof window.matchMedia === "function" &&
    window.matchMedia(REDUCE_QUERY).matches
  );
}

/** O que vale de fato: "auto" segue o sistema (reduzir = sem animações). */
export function resolveMotion(
  m: Motion,
  systemReduces: boolean,
): Exclude<Motion, "auto"> {
  if (m === "auto") return systemReduces ? "none" : "full";
  return m;
}

/** Aplica no <html> (`data-motion`), que o CSS usa para durações. */
export function applyMotion(m: Motion): () => void {
  const root = document.documentElement;
  const set = () => {
    root.dataset["motion"] = resolveMotion(m, systemReducesMotion());
  };
  set();
  if (m !== "auto" || typeof window.matchMedia !== "function")
    return () => undefined;
  const mq = window.matchMedia(REDUCE_QUERY);
  mq.addEventListener("change", set);
  return () => {
    mq.removeEventListener("change", set);
  };
}
