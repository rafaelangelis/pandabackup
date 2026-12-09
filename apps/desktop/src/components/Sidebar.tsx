import type { ReactNode } from "react";
import pandaLogo from "../assets/panda.png";
import {
  IconActivity,
  IconAppearance,
  IconBackups,
  IconDashboard,
  IconDestinations,
  IconRestore,
  IconSettings,
  IconShield,
} from "./Icons";

export type Page =
  | "dashboard"
  | "backups"
  | "restore"
  | "destinations"
  | "security"
  | "activity"
  | "settings"
  | "appearance";

/** Só as telas que existem de verdade nesta versão (Fases 12a a 12c2). */
export const PAGES: { id: Page; label: string; icon: ReactNode }[] = [
  { id: "dashboard", label: "Painel", icon: <IconDashboard /> },
  { id: "backups", label: "Meus backups", icon: <IconBackups /> },
  { id: "restore", label: "Restaurar", icon: <IconRestore /> },
  { id: "destinations", label: "Destinos", icon: <IconDestinations /> },
  { id: "security", label: "Segurança", icon: <IconShield /> },
  { id: "activity", label: "Atividade", icon: <IconActivity /> },
  { id: "settings", label: "Configurações", icon: <IconSettings /> },
  { id: "appearance", label: "Aparência", icon: <IconAppearance /> },
];

export function Sidebar({
  page,
  onNavigate,
  version,
}: {
  page: Page;
  onNavigate: (p: Page) => void;
  version: string | null;
}) {
  return (
    <nav className="sidebar" aria-label="Menu principal">
      <div className="sidebar-brand">
        <img src={pandaLogo} alt="" width={36} height={36} />
        <span>PANDA BACKUP</span>
      </div>
      <ul>
        {PAGES.map((p) => (
          <li key={p.id}>
            <button
              type="button"
              className={p.id === page ? "nav-item active" : "nav-item"}
              aria-current={p.id === page ? "page" : undefined}
              onClick={() => {
                onNavigate(p.id);
              }}
            >
              {p.icon}
              <span>{p.label}</span>
            </button>
          </li>
        ))}
      </ul>
      {version && <p className="sidebar-foot">versão {version}</p>}
    </nav>
  );
}
