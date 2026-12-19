// Windows のリリースビルド時に不要なコンソールウィンドウを出さない設定
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    smallm_lib::run();
}
