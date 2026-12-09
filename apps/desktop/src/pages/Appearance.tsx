import { useState } from "react";
import { api, describeError } from "../api";
import type { AppInfo } from "../bindings/AppInfo";
import type { ConfigDiag } from "../bindings/ConfigDiag";
import type { Theme } from "../bindings/Theme";
import { MOTION_LABELS, type Motion } from "../motion";
import { THEME_LABELS } from "../theme";

const THEMES: Theme[] = ["system", "light", "dark"];
const MOTIONS: Motion[] = ["auto", "full", "reduced", "none"];

export function Appearance({
  info,
  motion,
  onTheme,
  onMotion,
}: {
  info: AppInfo;
  motion: Motion;
  onTheme: (c: ConfigDiag) => void;
  onMotion: (m: Motion) => void;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const cfg = info.config;

  const choose = async (theme: Theme) => {
    setSaving(true);
    setError(null);
    try {
      onTheme(await api.setTheme(theme));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Aparência</h1>
      </header>
      <div className="grid">
        <section className="card">
          <fieldset className="choices" disabled={saving || !cfg.writable}>
            <legend>Tema</legend>
            {THEMES.map((t) => (
              <label key={t} className="choice">
                <input
                  type="radio"
                  name="theme"
                  checked={cfg.theme === t}
                  onChange={() => void choose(t)}
                />
                <span>{THEME_LABELS[t]}</span>
              </label>
            ))}
          </fieldset>
          {!cfg.writable && (
            <p className="alert alert-warn">
              O arquivo de configuração está inválido e não será sobrescrito
              {cfg.problem ? `: ${cfg.problem}` : "."}
            </p>
          )}
          {error && (
            <p className="alert alert-error" role="alert">
              {error}
            </p>
          )}
        </section>
        <section className="card">
          <fieldset className="choices">
            <legend>Animações</legend>
            {MOTIONS.map((m) => (
              <label key={m} className="choice">
                <input
                  type="radio"
                  name="motion"
                  checked={motion === m}
                  onChange={() => {
                    onMotion(m);
                  }}
                />
                <span>{MOTION_LABELS[m]}</span>
              </label>
            ))}
          </fieldset>
          <p className="small muted">
            “Seguir o sistema” respeita a opção do Windows de reduzir animações.
            O progresso continua sendo mostrado em qualquer escolha.
          </p>
        </section>
        <section className="card card-wide">
          <h2>Sobre</h2>
          <dl className="facts">
            <dt>Versão</dt>
            <dd>
              {info.appVersion}
              {info.debugBuild && " (compilação de desenvolvimento)"}
            </dd>
            <dt>Dados</dt>
            <dd className="mono path">{info.dataDir ?? "indisponível"}</dd>
            <dt>Registros (logs)</dt>
            <dd className="mono path">{info.logDir ?? "indisponível"}</dd>
          </dl>
        </section>
      </div>
    </div>
  );
}
