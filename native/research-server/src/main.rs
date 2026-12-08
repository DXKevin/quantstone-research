use quantstone_research_server::{router, Config, Service};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: quantstone-research-server config.json")?;
    let config: Config = serde_json::from_slice(&std::fs::read(path)?)?;
    let service = Service::open(config).map_err(|e| format!("{e:?}"))?;
    // Loopback until authentication and the existing Web contract are migrated.
    let port = std::env::var("QS_NATIVE_PORT")
        .unwrap_or_else(|_| "8011".into())
        .parse::<u16>()?;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    eprintln!("Rust task API listening on {}", listener.local_addr()?);
    let scheduler = service.start_scheduler();
    let outcome = axum::serve(listener, router(service))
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
