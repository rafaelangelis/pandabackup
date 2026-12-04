// Sem janela de console em builds release no Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    panda_desktop_lib::run();
}
