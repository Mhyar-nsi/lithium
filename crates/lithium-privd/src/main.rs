//! Privileged helper daemon.
//!
//! Usage: `lithium-privd --socket /run/lithium/privd.sock --allow-uid <uid>`
//!
//! Must run as root. It accepts connections only from the configured uid and
//! from root, and it performs only the operations defined in `lithium-privd`.

use std::sync::Arc;

#[cfg(unix)]
mod server;

fn main() {
    #[cfg(unix)]
    {
        if let Err(err) = server::run_from_args(std::env::args().skip(1)) {
            eprintln!("lithium-privd: {err}");
            std::process::exit(1);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = Arc::new(());
        eprintln!("lithium-privd: this helper is supported on Linux and other Unix systems only");
        std::process::exit(2);
    }
}
