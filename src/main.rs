//! Binary entry point: bind the Axum app from the library on
//! 0.0.0.0:3000 and serve it with Tokio.

use stablecoin_payouts::{build_app, new_state};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    println!("stablecoin-payouts starting up...");

    let app = build_app(new_state());
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
        .await
        .expect("failed to bind 0.0.0.0:3000");
    tracing::info!(
        "stablecoin-payouts listening on {}",
        listener.local_addr().unwrap()
    );
    axum::serve(listener, app).await.expect("server error");
}
