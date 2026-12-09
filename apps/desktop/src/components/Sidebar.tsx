import type { ReactNode } from "react";
import pandaLogo from "../assets/panda.png";
import {
  IconAppearance,
  IconBackups,
  IconDashboard,
  IconDestinations,
} from "./Icons";

export type Page = "dashboard" | "backups" | "destinations" | "appearance";

/** Só as telas que existem de verdade nesta versão (Fase 12a). */
export const PAGES: { id: Page; label: string; icon: ReactNode }[] = [
  { id: "dashboard", label: "Painel", icon: <IconDashboard /> },
  { id: "backups", label: "Meus backups", icon: <IconBackups /> },
  { id: "destinations", label: "Destinos", icon: <IconDestinations /> },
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
