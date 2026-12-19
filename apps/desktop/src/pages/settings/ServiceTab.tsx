// Aba "Serviço": instalar, entregar os backups ao serviço (adoção), devolver,
// desinstalar e cópia de sombra. Tudo aqui exige administrador: a tela
// explica antes e o Windows confirma (UAC).
import { useEffect, useState, type ReactNode } from "react";
import { api, isCommandError } from "../../api";
import type { CliRequest } from "../../bindings/CliRequest";
import type { ServiceDetail } from "../../cliTypes";
import { formatUtc } from "../../format";
import { ConfirmDialog, useOperation } from "../../useOperation";

interface Action {
  request: CliRequest;
  title: string;
  confirmLabel: string;
  danger?: boolean;
  body: ReactNode;
  done: string;
}

export function ServiceTab({
  detail,
  error,
  onChanged,
}: {
  detail: ServiceDetail | null;
  error: string | null;
  onChanged: () => Promise<void>;
}) {
  const op = useOperation();
  const [asking, setAsking] = useState<Action | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [vss, setVss] = useState<boolean | null>(null);
  const installed = detail?.service.installed ?? false;

  useEffect(() => {
    if (!installed) return;
    let live = true;
    api
      .cli({ op: "vssState" })
      .then((r) => {
        if (live) setVss((r.data as { vss: boolean }).vss);
      })
      .catch((e: unknown) => {
        // Sem permissão de ler a configuração: o estado fica desconhecido.
        if (live && isCommandError(e)) setVss(null);
      });
    return () => {
      live = false;
    };
  }, [installed, done]);

  if (error && !detail) {
    return (
      <p className="alert alert-error" role="alert">
        Não foi possível ler o estado do serviço: {error}
      </p>
    );
  }
  if (!detail) return <p aria-live="polite">Carregando…</p>;
  const s = detail.service;
  const adopted = Boolean(s.adoptedAt);

  const go = async (a: Action) => {
    setAsking(null);
    setDone(null);
    const r = await op.run(() => a.request, { admin: true });
    if (r) {
      setDone(a.done);
      await onChanged();
    }
  };

  const install: Action = {
    request: { op: "agentInstall" },
    title: "Instalar o serviço",
    confirmLabel: "Instalar (pede administrador)",
    body: (
      <>
        <p>
          O serviço roda em segundo plano, numa conta própria do Windows sem ser
          administrador: os backups e as tarefas automáticas continuam mesmo com
          esta janela fechada.
        </p>
        <p className="muted">
          Instalar não mexe nos seus backups. O próximo passo é entregar os
          repositórios ao serviço.
        </p>
      </>
    ),
    done: "Serviço instalado e rodando. Próximo passo: entregar os seus backups a ele.",
  };
  const adopt: Action = {
    request: { op: "agentAdopt" },
    title: "Entregar os backups ao serviço",
    confirmLabel: "Entregar (pede administrador)",
    body: (
      <>
        <p>
          Depois disto, <strong>só o serviço grava nos repositórios</strong>: um
          programa malicioso rodando com o seu usuário não consegue apagá-los.
          Você continua vendo e restaurando tudo por aqui.
        </p>
        <p className="muted">
          O administrador que confirmar precisa ser você (o seu usuário do
          Windows). O catálogo original fica intacto; dá para devolver depois.
        </p>
        <p>
          <strong>Recomendado: ligue o BitLocker</strong> no disco do Windows.
          As chaves lembradas e as senhas dos destinos passam a ser protegidas
          só por este computador: sem BitLocker, quem levar o disco consegue
          abrir os backups sem a senha.
        </p>
      </>
    ),
    done: "Pronto: os repositórios agora são do serviço.",
  };
  const giveBack: Action = {
    request: { op: "agentReturn" },
    title: "Devolver os backups ao seu usuário",
    confirmLabel: "Devolver (pede administrador)",
    danger: true,
    body: (
      <>
        <p>
          Os repositórios voltam a ser do seu usuário. Isso{" "}
          <strong>tira a proteção</strong> contra programas que rodam como você.
        </p>
        <p className="muted">
          Nada é apagado; os backups feitos pelo serviço continuam no
          repositório.
        </p>
      </>
    ),
    done: "Repositórios devolvidos ao seu usuário.",
  };
  const uninstall: Action = {
    request: { op: "agentUninstall" },
    title: "Desinstalar o serviço",
    confirmLabel: "Desinstalar (pede administrador)",
    danger: true,
    body: (
      <p>
        Para e remove o serviço. Nada é apagado: catálogo, chaves e repositórios
        ficam. As tarefas automáticas param.
      </p>
    ),
    done: "Serviço desinstalado.",
  };
  const vssAction = (on: boolean): Action => ({
    request: { op: "vssSet", on },
    title: on ? "Ligar a cópia de sombra" : "Desligar a cópia de sombra",
    confirmLabel: on
      ? "Ligar (pede administrador)"
      : "Desligar (pede administrador)",
    danger: !on,
    body: on ? (
      <>
        <p>
          Permite ao serviço ler arquivos em uso (Outlook, bancos de dados) e
          copiar tudo do mesmo instante.
        </p>
        <p className="muted">
          A conta do serviço entra no grupo “Operadores de Backup”, só o que a
          cópia de sombra exige; ela continua sem poder gravar por cima dos seus
          arquivos. O serviço reinicia.
        </p>
      </>
    ) : (
      <p>
        Arquivos em uso deixam de entrar nos backups (ficam listados como não
        copiados). O serviço reinicia.
      </p>
    ),
    done: on ? "Cópia de sombra ligada." : "Cópia de sombra desligada.",
  });

  return (
    <div className="stack">
      <div className="card">
        <div className="card-head">
          <h2>Serviço do PANDA BACKUP</h2>
          <span
            className={`badge badge-${s.running ? "ok" : s.installed ? "warn" : "muted"}`}
          >
            {s.running ? "Rodando" : s.installed ? "Parado" : "Não instalado"}
          </span>
        </div>
        {!s.installed ? (
          <>
            <p>
              Sem o serviço, não há backup automático: só os que você pedir
              (“Backup agora”), e qualquer programa rodando como você consegue
              mexer nos backups.
            </p>
            <div className="actions">
              <button
                type="button"
                className="btn"
                disabled={op.running}
                onClick={() => {
                  setAsking(install);
                }}
              >
                Instalar o serviço…
              </button>
            </div>
          </>
        ) : (
          <>
            <p>
              {adopted ? (
                <>
                  Os seus backups são do serviço desde{" "}
                  {formatUtc(s.adoptedAt ?? "")}: só ele grava nos repositórios.
                </>
              ) : (
                <>
                  Instalado, mas os seus backups ainda são do seu usuário.
                  Entregue-os ao serviço para protegê-los de programas
                  maliciosos.
                </>
              )}
            </p>
            <div className="actions">
              {adopted ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={op.running}
                  onClick={() => {
                    setAsking(giveBack);
                  }}
                >
                  Devolver ao meu usuário…
                </button>
              ) : (
                <button
                  type="button"
                  className="btn"
                  disabled={op.running || !s.running}
                  onClick={() => {
                    setAsking(adopt);
                  }}
                >
                  Entregar os backups ao serviço…
                </button>
              )}
              <button
                type="button"
                className="btn-secondary"
                disabled={op.running || adopted}
                title={
                  adopted
                    ? "Devolva os backups antes de desinstalar"
                    : undefined
                }
                onClick={() => {
                  setAsking(uninstall);
                }}
              >
                Desinstalar…
              </button>
            </div>
            {adopted && (
              <p className="small muted">
                Para desinstalar, devolva os backups ao seu usuário antes.
              </p>
            )}
          </>
        )}
      </div>

      {s.installed && (
        <div className="card">
          <div className="card-head">
            <h2>Cópia de sombra (arquivos em uso)</h2>
            <span
              className={`badge badge-${vss === null ? "muted" : vss ? "ok" : "warn"}`}
            >
              {vss === null ? "Desconhecida" : vss ? "Ligada" : "Desligada"}
            </span>
          </div>
          <p className="muted">
            Lê arquivos abertos por outros programas, todos do mesmo instante.
          </p>
          <div className="actions">
            <button
              type="button"
              className={vss ? "btn-secondary" : "btn"}
              disabled={op.running}
              onClick={() => {
                setAsking(vssAction(!vss));
              }}
            >
              {vss ? "Desligar…" : "Ligar…"}
            </button>
          </div>
        </div>
      )}

      {op.running && (
        <p aria-live="polite" className="muted">
          Aguardando a confirmação do Windows e a conclusão…
        </p>
      )}
      {done && (
        <p className="alert alert-ok" role="status">
          {done}
        </p>
      )}
      {op.error && (
        <p className="alert alert-error" role="alert">
          {op.error}
        </p>
      )}
      {asking && (
        <ConfirmDialog
          title={asking.title}
          confirmLabel={asking.confirmLabel}
          danger={asking.danger ?? false}
          onAnswer={(yes) => {
            if (yes) void go(asking);
            else setAsking(null);
          }}
        >
          {asking.body}
        </ConfirmDialog>
      )}
      {op.dialog}
    </div>
  );
}
