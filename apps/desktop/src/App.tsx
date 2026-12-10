import { useEffect, useState } from "react";
import { api, describeError } from "./api";
import type { AppInfo } from "./bindings/AppInfo";
import type { CatalogStatus } from "./cliTypes";
import { Sidebar, type Page } from "./components/Sidebar";
import { applyMotion, loadMotion, saveMotion, type Motion } from "./motion";
import { Activity } from "./pages/Activity";
import { Appearance } from "./pages/Appearance";
import { Backups } from "./pages/Backups";
import { Dashboard } from "./pages/Dashboard";
import { Destinations } from "./pages/Destinations";
import { Restore } from "./pages/Restore";
import { Security, type RestoreFrom } from "./pages/Security";
import { Settings } from "./pages/Settings";
import { AUDIT_NOTICE } from "./notices";
import { applyTheme } from "./theme";

type Catalog = "checking" | "missing" | "ready" | { error: string };

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<Catalog>("checking");
  const [page, setPage] = useState<Page>("dashboard");
  // Abrir a tela Restaurar já num backup (o de antes de um alerta).
  const [restoreFrom, setRestoreFrom] = useState<RestoreFrom | null>(null);
  const navigate = (p: Page) => {
    setRestoreFrom(null);
    setPage(p);
  };
  const [motion, setMotion] = useState<Motion>(loadMotion);
  const [preparing, setPreparing] = useState(false);

  useEffect(() => {
    let cancelled = false;
    api
      .getAppInfo()
      .then((i) => {
        if (cancelled) return;
        setInfo(i);
        if (!i.cliFound) return;
        return api.cli({ op: "catalogStatus" }).then((r) => {
          if (cancelled) return;
          const st = r.data as CatalogStatus;
          setCatalog(st.state === "notInitialized" ? "missing" : "ready");
        });
      })
      .catch((e: unknown) => {
        if (!cancelled) setLoadError(describeError(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const theme = info?.config.theme ?? "system";
  useEffect(() => applyTheme(theme), [theme]);
  useEffect(() => applyMotion(motion), [motion]);

  const prepare = async () => {
    setPreparing(true);
    try {
      await api.cli({ op: "catalogInit" });
      setCatalog("ready");
    } catch (e) {
      setCatalog({ error: describeError(e) });
    } finally {
      setPreparing(false);
    }
  };

  let body;
  if (loadError) {
    body = (
      <div className="alert alert-error" role="alert">
        Não foi possível iniciar a interface: {loadError}
      </div>
    );
  } else if (!info) {
    body = <p aria-live="polite">Carregando…</p>;
  } else if (!info.cliFound) {
    body = (
      <div className="alert alert-error" role="alert">
        O programa de linha de comando (pandabackup-cli.exe) não está na pasta
        do aplicativo. Reinstale o PANDA BACKUP.
      </div>
    );
  } else if (catalog === "checking") {
    body = <p aria-live="polite">Carregando…</p>;
  } else if (typeof catalog === "object") {
    body = (
      <div className="alert alert-error" role="alert">
        Não foi possível preparar o catálogo: {catalog.error}
      </div>
    );
  } else if (catalog === "missing") {
    body = (
      <section className="card welcome">
        <h1>Bem-vindo ao PANDA BACKUP</h1>
        <p>
          Para começar, o aplicativo prepara o catálogo: um banco de dados
          cifrado, nesta conta do Windows, que lembra os repositórios, as pastas
          e os destinos. Nada é enviado para fora deste computador.
        </p>
        <p className="alert alert-warn" role="note">
          {AUDIT_NOTICE}
        </p>
        <button
          type="button"
          className="btn"
          disabled={preparing}
          onClick={() => void prepare()}
        >
          {preparing ? "Preparando…" : "Preparar"}
        </button>
      </section>
    );
  } else if (page === "dashboard") {
    body = (
      <Dashboard
        onOpenSecurity={() => {
          navigate("security");
        }}
      />
    );
  } else if (page === "backups") {
    body = <Backups />;
  } else if (page === "restore") {
    body = <Restore initial={restoreFrom} />;
  } else if (page === "security") {
    body = (
      <Security
        onRestoreFrom={(r) => {
          setRestoreFrom(r);
          setPage("restore");
        }}
      />
    );
  } else if (page === "activity") {
    body = <Activity />;
  } else if (page === "settings") {
    body = <Settings />;
  } else if (page === "destinations") {
    body = <Destinations />;
  } else {
    body = (
      <Appearance
        info={info}
        motion={motion}
        onTheme={(config) => {
          setInfo((i) => (i ? { ...i, config } : i));
        }}
        onMotion={(m) => {
          saveMotion(m);
          setMotion(m);
        }}
      />
    );
  }

  return (
    <div className="shell">
      <Sidebar
        page={page}
        onNavigate={navigate}
        version={info?.appVersion ?? null}
      />
      <main className="content" aria-busy={info === null}>
        <div key={page} className="page-enter">
          {body}
        </div>
      </main>
    </div>
  );
}
