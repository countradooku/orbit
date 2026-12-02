//! `orbit-relay`: serve, or issue a host token.
//!
//! ```text
//! orbit-relay [serve] [--config relay.toml]
//! orbit-relay new-token [--name "studio mac"]
//! ```

use std::path::PathBuf;

use orbit_relay::server::{Config, Relay, new_token};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut args = std::env::args().skip(1).peekable();
    let command = match args.peek().map(String::as_str) {
        Some("serve" | "new-token" | "help" | "--help" | "-h") => args.next().unwrap_or_default(),
        _ => "serve".to_owned(),
    };
    // The variable's file may be absent (a container configured only with
    // variables); a path given with --config must exist.
    let mut config_path: Option<PathBuf> = std::env::var_os("ORBIT_RELAY_CONFIG").map(PathBuf::from).filter(|p| p.exists());
    let mut name = "host".to_owned();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => config_path = args.next().map(PathBuf::from),
            "--name" => name = args.next().unwrap_or_default(),
            other => fail(&format!("unknown argument “{other}”")),
        }
    }
    match command.as_str() {
        "new-token" => match new_token(&name) {
            Ok((token, entry)) => {
                println!("Token for the host (Settings › Hosts › Push relay on that computer):\n\n  {token}\n");
                println!("Add this to relay.toml (the relay keeps only the digest):\n\n{entry}");
            }
            Err(err) => fail(&err),
        },
        "serve" => serve(config_path),
        _ => {
            println!("orbit-relay [serve] [--config relay.toml]\norbit-relay new-token [--name NAME]\n\nSee docs/RELAY.md.");
        }
    }
}

fn serve(config_path: Option<PathBuf>) {
    let config = Config::load(config_path.as_deref()).unwrap_or_else(|e| fail(&e));
    if config.hosts.is_empty() {
        log::warn!("no [[hosts]] in the configuration: nothing can publish yet (orbit-relay new-token)");
    }
    let relay = Relay::new(&config).unwrap_or_else(|e| fail(&e));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap_or_else(|e| fail(&e.to_string()));
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&config.listen).await.unwrap_or_else(|e| fail(&format!("can't listen on {}: {e}", config.listen)));
        log::info!("orbit-relay listening on {}", config.listen);
        let stop = async {
            let _ = tokio::signal::ctrl_c().await;
            log::info!("stopping");
        };
        relay.serve(listener, stop).await;
    });
}

fn fail(message: &str) -> ! {
    eprintln!("orbit-relay: {message}");
    std::process::exit(2)
}
