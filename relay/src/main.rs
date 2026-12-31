use std::io::Write;
use std::path::PathBuf;
use wb_relay::{serve, Config};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("local-mcp") => {
            return wb_relay::bridge::local_mcp(args.collect())
                .await
                .map_err(|e| {
                    eprintln!("wb-relay local-mcp: {e}");
                    std::io::Error::other(e)
                })
        }
        Some("local-serve") => {
            let rest: Vec<String> = args.collect();
            let dir = match rest.as_slice() {
                [f, d] if f == "--data" => PathBuf::from(d),
                [] => PathBuf::from(".whiteboard"),
                _ => {
                    eprintln!("usage: wb-relay local-serve [--data DIR]");
                    std::process::exit(2);
                }
            };
            return wb_relay::bridge::serve_local(&dir).await;
        }
        Some("--version") => {
            println!("wb-relay {}", wb_relay::RELEASE);
            return Ok(());
        }
        Some("--licenses") => {
            let mut out = std::io::stdout().lock();
            for (file, text) in wb_relay::LICENCES {
                // A closed pipe (`| head`) ends the listing; it is not a failure.
                if writeln!(out, "===== {file} =====\n\n{text}").is_err() {
                    break;
                }
            }
            return Ok(());
        }
        Some(other) => {
            eprintln!("wb-relay: unknown argument {other:?}");
            eprintln!("usage: wb-relay [--version | --licenses | local-mcp ... | local-serve [--data DIR]]");
            std::process::exit(2);
        }
        None => {}
    }
    let addr = env("WB_ADDR").unwrap_or_else(|| "127.0.0.1:8787".into());
    let trust_proxy = env("WB_TRUST_PROXY").is_some_and(|v| v == "1");
    let allow_any = env("WB_TRUSTED_PROXIES_ALLOW_ANY").is_some_and(|v| v == "1");
    let trusted_proxies =
        match env("WB_TRUSTED_PROXIES").map(|v| wb_relay::parse_cidrs_with(&v, allow_any)) {
            None => Vec::new(),
            Some(Ok(v)) => v,
            Some(Err(e)) => {
                eprintln!("wb-relay: WB_TRUSTED_PROXIES: {e}");
                std::process::exit(2);
            }
        };
    // Fail closed: on a port other than the loopback, trusting forwarded headers from any
    // peer would let anyone who can reach the port claim https and any client address.
    let loopback = addr
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback());
    if trust_proxy && !loopback && trusted_proxies.is_empty() {
        eprintln!("wb-relay: WB_TRUST_PROXY=1 on a non-loopback WB_ADDR needs WB_TRUSTED_PROXIES (the gateway's networks)");
        std::process::exit(2);
    }
    let cfg = Config {
        db_path: env("WB_DB").unwrap_or_else(|| "whiteboard.db".into()),
        ttl_days: env("WB_TTL_DAYS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(90),
        trust_proxy,
        trusted_proxies,
        web_dir: env("WB_WEB_DIR").map(PathBuf::from),
        unload_grace: wb_relay::rooms::UNLOAD_GRACE,
        max_loaded: env("WB_MAX_LOADED_MB")
            .and_then(|v| v.parse::<usize>().ok())
            .map_or(wb_relay::memory::MAX_LOADED, |mb| mb * 1024 * 1024),
        max_db: env("WB_MAX_DB_MB")
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(wb_relay::db::MAX_DB, |mb| mb * 1024 * 1024),
        max_rooms: env("WB_MAX_ROOMS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(wb_relay::memory::MAX_ROOMS),
        catch_up_min: wb_relay::CATCH_UP_MIN,
        catch_up_rate: wb_relay::CATCH_UP_RATE,
        local_key: None,
        data_dir: None,
        idle_exit: None,
    };
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!(
        "wb-relay: listening on http://{addr}, database {}, boards kept {} days after last use",
        cfg.db_path,
        if cfg.ttl_days == 0 {
            "for ever".to_string()
        } else {
            cfg.ttl_days.to_string()
        }
    );
    let stop = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    };
    serve(listener, cfg, stop).await
}
