import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";

interface BuildInfo {
  appVersion: string;
  targetOs: string;
  targetArch: string;
  debugBuild: boolean;
}

function App() {
  const [info, setInfo] = useState<BuildInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<BuildInfo>("build_info")
      .then(setInfo)
      .catch((e: unknown) => setError(String(e)));
  }, []);

  return (
    <main className="container">
      <h1>PANDA BACKUP — prova de build</h1>
      <p>Spike da Fase 0. Nenhuma função de backup existe aqui.</p>
      {error && <p role="alert">Erro no IPC: {error}</p>}
      {info && (
        <dl>
          <dt>Versão</dt>
          <dd>{info.appVersion}</dd>
          <dt>Plataforma</dt>
          <dd>
            {info.targetOs} / {info.targetArch}
          </dd>
          <dt>Build</dt>
          <dd>{info.debugBuild ? "debug" : "release"}</dd>
        </dl>
      )}
    </main>
  );
}

export default App;
