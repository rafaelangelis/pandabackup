// Fase 12c1: configurações e ações de administrador. Cada ação roda pela CLI
// (lista fechada da ponte); as que reduzem a proteção ou o histórico pedem
// administrador, e o Windows confirma (UAC). Nada aqui apaga dados sem uma
// prévia com números reais e uma confirmação.
import { useState } from "react";
import { api } from "../api";
import type { ServiceDetail } from "../cliTypes";
import { loadOverview, useLoad } from "../data";
import { PasswordTab } from "./settings/PasswordTab";
import { RetentionTab } from "./settings/RetentionTab";
import { ScheduleTab } from "./settings/ScheduleTab";
import { ServiceTab } from "./settings/ServiceTab";

type Tab = "service" | "schedule" | "retention" | "password";

const TABS: { id: Tab; label: string }[] = [
  { id: "schedule", label: "Tarefas automáticas" },
  { id: "retention", label: "Retenção e limpeza" },
  { id: "password", label: "Senha" },
  { id: "service", label: "Serviço" },
];

export async function loadService(): Promise<ServiceDetail> {
  return (await api.cli({ op: "serviceStatus" })).data as ServiceDetail;
}

export function Settings() {
  const { value: ov, error } = useLoad(loadOverview);
  const service = useLoad(loadService);
  const [tab, setTab] = useState<Tab>("schedule");
  const [repoId, setRepoId] = useState<string | null>(null);

  if (error && !ov) {
    return (
      <div className="alert alert-error" role="alert">
        Não foi possível ler os backups: {error}
      </div>
    );
  }
  if (!ov) return <p aria-live="polite">Carregando…</p>;
  const repo = ov.repos.find((r) => r.id === repoId) ?? ov.repos[0] ?? null;
  const perRepo = tab !== "service";

  return (
    <div className="page">
      <header className="page-head">
        <h1>Configurações</h1>
        {perRepo && repo && ov.repos.length > 1 && (
          <label className="field inline">
            <span>Repositório</span>
            <select
              value={repo.id}
              onChange={(e) => {
                setRepoId(e.target.value);
              }}
            >
              {ov.repos.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.location}
                </option>
              ))}
            </select>
          </label>
        )}
      </header>

      <div className="tabs" role="tablist" aria-label="Configurações">
        {TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={`cfg-tab-${t.id}`}
            aria-selected={tab === t.id}
            aria-controls={`cfg-panel-${t.id}`}
            className={tab === t.id ? "tab active" : "tab"}
            onClick={() => {
              setTab(t.id);
            }}
          >
            {t.label}
          </button>
        ))}
      </div>

      <section
        className="tab-panel"
        role="tabpanel"
        id={`cfg-panel-${tab}`}
        aria-labelledby={`cfg-tab-${tab}`}
      >
        {perRepo && !repo ? (
          <div className="card empty">
            <p>Nenhum repositório ainda: crie um em “Meus backups”.</p>
          </div>
        ) : tab === "service" ? (
          <ServiceTab
            detail={service.value}
            error={service.error}
            onChanged={service.reload}
          />
        ) : repo && tab === "schedule" ? (
          <ScheduleTab
            key={repo.id}
            repo={repo}
            hasDestinations={ov.destinations.some(
              (d) => d.repositoryId === repo.id,
            )}
            byService={Boolean(service.value?.service.adoptedAt)}
          />
        ) : repo && tab === "retention" ? (
          <RetentionTab key={repo.id} repo={repo} />
        ) : repo ? (
          <PasswordTab key={repo.id} repo={repo} />
        ) : null}
      </section>
    </div>
  );
}
