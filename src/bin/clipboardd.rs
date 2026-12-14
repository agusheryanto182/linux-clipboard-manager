use std::process::ExitCode;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "clipboardd", version, about = "Clipboard history user daemon")]
struct Args {
    #[arg(long, hide = true)]
    test_selection: Option<String>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let result = match args.test_selection {
        Some(selection) if selection.starts_with("_JUNIE_TEST_") => {
            linux_clipboard_manager::daemon::run_with_selection(&selection)
        }
        Some(_) => Err(std::io::Error::other("test selection must start with _JUNIE_TEST_").into()),
        None => linux_clipboard_manager::daemon::run(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clipboardd: {error}");
            ExitCode::FAILURE
        }
    }
}
