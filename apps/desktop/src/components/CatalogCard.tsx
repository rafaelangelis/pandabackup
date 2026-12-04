import { useState } from "react";
import { api, describeError } from "../api";
import type { CatalogDiag } from "../bindings/CatalogDiag";
import type { VerifyReport } from "../bindings/VerifyReport";
import { formatUtc } from "../format";

type VerifyState =
  | { kind: "idle" }
  | { kind: "running" }
  | { kind: "done"; report: VerifyReport; at: Date }
  | { kind: "error"; message: string };

function problemsOf(r: VerifyReport): string[] {
  const out = [...r.integrityProblems, ...r.cipherProblems];
  if (r.foreignKeyViolations > 0) out.push(`${r.foreignKeyViolations} violações de chave estrangeira`);
  if (r.migrationProblem) out.push(r.migrationProblem);
  return out;
}

export function CatalogCard({ catalog }: { catalog: CatalogDiag }) {
  const [verify, setVerify] = useState<VerifyState>({ kind: "idle" });

  const runVerify = async () => {
    setVerify({ kind: "running" });
    try {
      const report = await api.verifyCatalog();
      setVerify({ kind: "done", report, at: new Date() });
    } catch (e) {
      setVerify({ kind: "error", message: describeError(e) });
    }
  };

  return (
    <section className="card card-wide" aria-labelledby="catalog-title">
      <div className="card-head">
        <h2 id="catalog-title">Catálogo local</h2>
        <StatusBadge catalog={catalog} />
      </div>

      <div aria-live="polite">
        {catalog.state === "opening" && (
          <p className="muted">Abrindo o catálogo cifrado e verificando a estrutura…</p>
        )}

        {catalog.state === "failed" && (
          <div className="alert alert-error" role="alert">
            <strong>O catálogo não pôde ser aberto.</strong>
            <p>{catalog.message}</p>
            <p className="code">Código: {catalog.code}</p>
          </div>
        )}

        {catalog.state === "ready" && (
          <dl className="facts">
            <dt>Identificador</dt>
            <dd className="mono">{catalog.catalogId}</dd>
            <dt>Criado em</dt>
            <dd>{formatUtc(catalog.createdAt)}</dd>
            <dt>Versão do esquema</dt>
            <dd>v{catalog.schemaVersion}</dd>
            <dt>Proteção</dt>
            <dd>Cifrado (SQLCipher); chave protegida pelo Windows (DPAPI) para este usuário</dd>
            <dt>Nesta abertura</dt>
            <dd>
              {catalog.report.created
                ? "Catálogo criado agora."
                : catalog.report.migrationsApplied.length > 0
                  ? `Migrações aplicadas: ${catalog.report.migrationsApplied.join(", ")}.`
                  : "Nenhuma alteração de estrutura necessária."}
              {catalog.report.preMigrationBackup &&
                ` Cópia de segurança antes da migração: ${catalog.report.preMigrationBackup}.`}
            </dd>
          </dl>
        )}
      </div>

      {catalog.state === "ready" && (
        <div className="verify">
          <button
            type="button"
            className="btn"
            onClick={() => void runVerify()}
            disabled={verify.kind === "running"}
          >
            {verify.kind === "running" ? "Verificando…" : "Verificar integridade agora"}
          </button>
          <div aria-live="polite">
            {verify.kind === "done" && <VerifyResult report={verify.report} at={verify.at} />}
            {verify.kind === "error" && (
              <div className="alert alert-error" role="alert">
                A verificação não pôde ser executada: {verify.message}
              </div>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

function VerifyResult({ report, at }: { report: VerifyReport; at: Date }) {
  const problems = problemsOf(report);
  const when = at.toLocaleTimeString("pt-BR");
  if (problems.length === 0) {
    return (
      <p className="alert alert-ok">
        Verificação concluída às {when}: estrutura do banco, assinatura de cada página, chaves
        estrangeiras e histórico de migrações sem problemas.
      </p>
    );
  }
  return (
    <div className="alert alert-error" role="alert">
      <strong>Verificação às {when} encontrou problemas:</strong>
      <ul>
        {problems.map((p, i) => (
          <li key={i}>{p}</li>
        ))}
      </ul>
    </div>
  );
}

function StatusBadge({ catalog }: { catalog: CatalogDiag }) {
  switch (catalog.state) {
    case "opening":
      return <span className="badge badge-busy">Abrindo</span>;
    case "ready":
      return <span className="badge badge-ok">Pronto</span>;
    case "failed":
      return <span className="badge badge-error">Erro</span>;
  }
}
