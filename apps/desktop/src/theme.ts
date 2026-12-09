import type { Theme } from "./bindings/Theme";

export type ResolvedTheme = "light" | "dark";

export function resolveTheme(
  pref: Theme,
  systemPrefersDark: boolean,
): ResolvedTheme {
  if (pref === "system") return systemPrefersDark ? "dark" : "light";
  return pref;
}

const DARK_QUERY = "(prefers-color-scheme: dark)";

export function systemPrefersDark(): boolean {
  return (
    typeof window.matchMedia === "function" &&
    window.matchMedia(DARK_QUERY).matches
  );
}

/** Aplica o tema no <html> e acompanha mudanças do sistema quando "system". */
export function applyTheme(pref: Theme): () => void {
  const root = document.documentElement;
  const set = () => {
    root.dataset["theme"] = resolveTheme(pref, systemPrefersDark());
  };
  set();
  if (pref !== "system" || typeof window.matchMedia !== "function") {
    return () => undefined;
  }
  const mq = window.matchMedia(DARK_QUERY);
  mq.addEventListener("change", set);
  return () => {
    mq.removeEventListener("change", set);
  };
}

export const THEME_LABELS: Record<Theme, string> = {
  system: "Seguir o sistema",
  light: "Claro",
  dark: "Escuro",
};
