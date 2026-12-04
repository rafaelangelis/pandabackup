import type { Diagnostics } from "../bindings/Diagnostics";

export function AppCard({ diag }: { diag: Diagnostics }) {
  return (
    <section className="card" aria-labelledby="app-title">
      <div className="card-head">
        <h2 id="app-title">Aplicativo</h2>
      </div>
      <dl className="facts">
        <dt>Versão</dt>
        <dd>
          {diag.appVersion}
          {diag.debugBuild ? " (desenvolvimento)" : ""}
        </dd>
        <dt>Plataforma</dt>
        <dd>
          {diag.targetOs} / {diag.targetArch}
        </dd>
        <dt>Pasta de dados</dt>
        <dd className="mono path">{diag.dataDir ?? "indisponível"}</dd>
        <dt>Registros (logs)</dt>
        <dd className="mono path">{diag.logDir ?? "indisponível"}</dd>
      </dl>
    </section>
  );
}
