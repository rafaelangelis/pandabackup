import { useEffect, useState } from "react";
import { api, describeError } from "./api";
import type { Diagnostics } from "./bindings/Diagnostics";
import type { Theme } from "./bindings/Theme";
import { applyTheme } from "./theme";
import { CatalogCard } from "./components/CatalogCard";
import { AppCard } from "./components/AppCard";
import { ThemeCard } from "./components/ThemeCard";
import pandaLogo from "./assets/panda.png";

/** Intervalo de consulta enquanto o catálogo ainda está abrindo. */
export const OPENING_POLL_MS = 400;

export function App() {
  const [diag, setDiag] = useState<Diagnostics | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);

  // Assinatura do estado real: consulta uma vez e, enquanto o catálogo
  // estiver abrindo em segundo plano, consulta de novo a cada intervalo.
  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;
    const tick = async () => {
      try {
        const next = await api.getDiagnostics();
        if (cancelled) return;
        setDiag(next);
        setLoadError(null);
        if (next.catalog.state === "opening") {
          timer = window.setTimeout(() => void tick(), OPENING_POLL_MS);
        }
      } catch (e) {
        if (!cancelled) setLoadError(describeError(e));
      }
    };
    void tick();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, []);

  const theme: Theme = diag?.config.theme ?? "system";
  useEffect(() => applyTheme(theme), [theme]);

  return (
    <div className="shell">
      <header className="topbar">
        <img src={pandaLogo} alt="" className="brand-logo" width={40} height={40} />
        <div>
          <h1 className="brand-title">PANDA BACKUP</h1>
          <p className="brand-subtitle">Fundação do sistema — diagnóstico</p>
        </div>
      </header>

      <main className="content" aria-busy={diag === null}>
        <p className="notice">
          Esta versão contém a base técnica e um repositório experimental, cifrado e protegido por
          senha (ainda sem revisão profissional da criptografia), com backup de pastas, restauração,
          monitoramento contínuo, versões por arquivo, linha do tempo e deduplicação por pedaços
          disponíveis só pela linha de comando (Fase 7). Ainda não há telas de backup.
        </p>

        {loadError && (
          <div className="alert alert-error" role="alert">
            Não foi possível consultar o aplicativo: {loadError}
          </div>
        )}

        {diag === null && !loadError && <p aria-live="polite">Carregando…</p>}

        {diag && (
          <div className="grid">
            <CatalogCard catalog={diag.catalog} />
            <ThemeCard
              config={diag.config}
              onChanged={(config) => {
                setDiag((d) => (d ? { ...d, config } : d));
              }}
            />
            <AppCard diag={diag} />
          </div>
        )}
      </main>
    </div>
  );
}
