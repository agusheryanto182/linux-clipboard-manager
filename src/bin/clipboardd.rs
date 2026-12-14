use std::process::ExitCode;

fn main() -> ExitCode {
    match linux_clipboard_manager::daemon::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clipboardd: {error}");
            ExitCode::FAILURE
        }
    }
}
