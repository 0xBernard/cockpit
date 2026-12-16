use cockpit_core::{config::Config, default_data_dir};
use cockpitd::{default_home_dir, resolve_token_status, DaemonOptions, RunningDaemon};
use std::path::PathBuf;

struct CliArgs {
    bind: Option<String>,
    data_dir: Option<PathBuf>,
    config: Option<PathBuf>,
    print_token: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut parsed = CliArgs {
        bind: None,
        data_dir: None,
        config: None,
        print_token: false,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" => {
                let val = args.next().ok_or_else(|| {
                    "--bind requires an address (e.g. 127.0.0.1:7420)".to_string()
                })?;
                parsed.bind = Some(val);
            }
            "--data-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_string())?;
                parsed.data_dir = Some(PathBuf::from(val));
            }
            "--config" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--config requires a file path".to_string())?;
                parsed.config = Some(PathBuf::from(val));
            }
            "--print-token" => {
                parsed.print_token = true;
            }
            "--help" | "-h" => {
                println!(
                    "cockpitd - Cockpit headless runtime daemon\n\n\
                     USAGE:\n  cockpitd [OPTIONS]\n\n\
                     OPTIONS:\n  --bind <ADDR>       Bind address override (default: config.daemon.bind or 127.0.0.1:7420)\n  \
                     --data-dir <DIR>    Data directory override (default: COCKPIT_DATA_DIR or app data dir)\n  \
                     --config <FILE>     Config file override (default: ~/.config/cockpit/config.toml)\n  \
                     --print-token       Print auth token source/path status and exit\n  \
                     -h, --help          Show this help"
                );
                std::process::exit(0);
            }
            other => {
                return Err(format!(
                    "Unknown argument: '{other}'. Run with --help for usage."
                ));
            }
        }
    }

    Ok(parsed)
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--role-mcp") {
        std::process::exit(if cockpit_core::role_bridge::relay().await.is_ok() {
            0
        } else {
            1
        });
    }
    let cli = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cockpitd: {e}");
            std::process::exit(2);
        }
    };

    let home_dir = default_home_dir();
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    let config_path = cli
        .config
        .unwrap_or_else(|| Config::default_path(&home_dir));

    if cli.print_token {
        match resolve_token_status(&data_dir, &config_path) {
            Ok(status) => {
                println!("{status}");
                return;
            }
            Err(e) => {
                eprintln!("cockpitd: {e}");
                std::process::exit(1);
            }
        }
    }

    let running = match RunningDaemon::start(DaemonOptions {
        bind_addr: cli.bind,
        data_dir: data_dir.clone(),
        config_path,
        home_dir,
        workflows_dir: None,
    })
    .await
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cockpitd: {e}");
            std::process::exit(1);
        }
    };

    eprintln!(
        "cockpitd listening on {} (pid={}, data_dir={}, auth={})",
        running.base_url,
        std::process::id(),
        data_dir.display(),
        running.token_source.describe()
    );

    wait_for_shutdown_signal().await;
    eprintln!("cockpitd shutting down...");
    if let Err(e) = running.shutdown().await {
        eprintln!("cockpitd shutdown error: {e}");
        std::process::exit(1);
    }
}
