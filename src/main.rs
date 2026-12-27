#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> eframe::Result<()> {
    // T17: the default panic hook prints raw payload/backtrace text. Install
    // the shared crash-safe formatter before any application code can panic.
    termpier::m1::secret_audit::install_secret_safe_panic_hook();
    termpier::app::run()
}
