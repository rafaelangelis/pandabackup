//! Ícone da bandeja do PANDA BACKUP (fase Agente B, ADR-026).
//!
//! Abre no login de cada usuário (registrado pela instalação do serviço).
//! A cada minuto pede ao serviço o resumo (`agente resumo`, pelo pipe, com
//! a mesma conferência de identidade do serviço que a CLI faz), mostra o
//! estado no ícone e avisa, uma vez, cada situação nova (notificação do
//! Windows). Nenhuma ação que reduz proteção fica aqui: o menu só tem
//! "Status" e "Sair".
//!
//! Os pedidos da bandeja também deixam o serviço com o token do dono por
//! alguns minutos: é assim que as tarefas automáticas gravam nas cópias em
//! pasta **como ele** (nunca como o serviço).
//!
//! Fecha sozinha se este usuário não é o dono do serviço ou se o serviço
//! não está instalado.
#![windows_subsystem = "windows"]

mod logic;
mod ui;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut service = panda_agent::DEFAULT_SERVICE.to_owned();
    while let Some(a) = args.next() {
        if a == "--servico"
            && let Some(n) = args.next()
        {
            service = n;
        }
    }
    if !panda_agent::install::valid_name(&service) {
        return;
    }
    ui::run(&service);
}
