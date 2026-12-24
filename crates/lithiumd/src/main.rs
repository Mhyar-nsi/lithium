use std::path::PathBuf;

enum Action {
    Run(Option<PathBuf>),
    Version,
    Help,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Action, String> {
    let mut config: Option<PathBuf> = None;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                let value = args.next().ok_or("--config requires a path")?;
                config = Some(PathBuf::from(value));
            }
            "--version" | "-V" => return Ok(Action::Version),
            "--help" | "-h" => return Ok(Action::Help),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Action::Run(config))
}

fn usage() -> String {
    format!(
        "lithiumd {}\n\nUSAGE:\n    lithiumd [--config <path>]\n\nOPTIONS:\n    -c, --config <path>    Path to the TOML configuration file\n    -V, --version          Print the version\n    -h, --help             Show this help\n\nENVIRONMENT:\n    LITHIUM_BIND, LITHIUM_DATA_DIR, LITHIUM_ETC_DIR, LITHIUM_RUN_DIR,\n    LITHIUM_DB_PATH, LITHIUM_WORKER_THREADS, LITHIUM_BUILD_CONCURRENCY,\n    LITHIUM_ALLOW_PUBLIC_BIND, LITHIUM_COOKIE_SECURE, LITHIUM_LOG",
        env!("CARGO_PKG_VERSION")
    )
}

fn main() {
    match parse_args(std::env::args().skip(1)) {
        Ok(Action::Version) => println!("lithiumd {}", env!("CARGO_PKG_VERSION")),
        Ok(Action::Help) => println!("{}", usage()),
        Ok(Action::Run(config)) => {
            if let Err(error) = lithiumd::run(config) {
                eprintln!("lithiumd: {error}");
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("lithiumd: {error}\n\n{}", usage());
            std::process::exit(2);
        }
    }
}
