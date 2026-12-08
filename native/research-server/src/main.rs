use quantstone_research_server::{router, Config, Service};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: quantstone-research-server config.json")?;
    let mut config: Config = serde_json::from_slice(&std::fs::read(path)?)?;
    if let Some(binary) = std::env::var_os("QUANTSTONE_FACTOR_DETECTION") {
        config.programs.insert(
            "factor-detection".into(),
            quantstone_research_server::Program {
                executable: std::fs::canonicalize(binary)?,
                args: vec![],
                revision: env!("CARGO_PKG_VERSION").into(),
                sha256: None,
                resumable: false,
                readiness: false,
                source: None,
                report: None,
            },
        );
    }
    let service = Service::open(config).map_err(|e| format!("{e:?}"))?;
    // LAN deployments explicitly configure Host allowlisting; local defaults stay loopback.
    let port = std::env::var("QS_NATIVE_PORT")
        .unwrap_or_else(|_| "8011".into())
        .parse::<u16>()?;
    let host = std::env::var("QS_NATIVE_HOST")
        .unwrap_or("127.0.0.1".into())
        .parse::<std::net::IpAddr>()?;
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    eprintln!("Rust task API listening on {}", listener.local_addr()?);
    let scheduler = service.start_scheduler();
    let outcome = axum::serve(
        listener,
        router(service).layer(axum::middleware::from_fn(
            quantstone_research_server::access::guard,
        )),
    )
    .with_graceful_shutdown(async {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! { _=tokio::signal::ctrl_c()=>{}, _=term.recv()=>{} }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    })
    .await;
    scheduler.abort();
    outcome?;
    Ok(())
}
