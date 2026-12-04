import { useId, useState } from "react";
import { api, describeError } from "../api";
import type { ConfigDiag } from "../bindings/ConfigDiag";
import type { Theme } from "../bindings/Theme";
import { THEME_LABELS } from "../theme";

const THEMES: Theme[] = ["system", "light", "dark"];

export function ThemeCard({
  config,
  onChanged,
}: {
  config: ConfigDiag;
  onChanged: (config: ConfigDiag) => void;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const name = useId();

  const choose = async (theme: Theme) => {
    if (theme === config.theme) return;
    setSaving(true);
    setError(null);
    try {
      onChanged(await api.setTheme(theme));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="card" aria-labelledby="theme-title">
      <div className="card-head">
        <h2 id="theme-title">Aparência</h2>
      </div>

      {config.problem && (
        <div className="alert alert-warn" role="alert">
          <strong>Configuração inválida — usando padrões.</strong>
          <p>{config.problem}</p>
          <p>O arquivo não será sobrescrito até ser corrigido ou removido.</p>
        </div>
      )}

      <fieldset className="choices" disabled={saving || !config.writable}>
        <legend>Tema</legend>
        {THEMES.map((t) => (
          <label key={t} className="choice">
            <input
              type="radio"
              name={name}
              value={t}
              checked={config.theme === t}
              onChange={() => void choose(t)}
            />
            {THEME_LABELS[t]}
          </label>
        ))}
      </fieldset>
      {error && (
        <div className="alert alert-error" role="alert">
          Não foi possível salvar: {error}
        </div>
      )}
      <p className="muted small">
        A redução de movimento do Windows é respeitada automaticamente.
      </p>
    </section>
  );
}
