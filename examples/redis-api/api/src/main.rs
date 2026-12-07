//! A small HTTP API whose /ping endpoint checks the Redis connection.

use std::{env, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{extract::State, http::StatusCode, routing::get, Router};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn redis_ping(address: &str) -> Result<()> {
    timeout(Duration::from_secs(2), async {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(b"*1\r\n$4\r\nPING\r\n").await?;
        let mut reply = [0; 7];
        stream.read_exact(&mut reply).await?;
        ensure!(&reply == b"+PONG\r\n", "unexpected Redis PING response");
        Ok(())
    })
    .await
    .context("Redis PING timed out")?
}

async fn ping(State(address): State<String>) -> (StatusCode, &'static str) {
    match redis_ping(&address).await {
        Ok(()) => (StatusCode::OK, "PONG\n"),
        Err(error) => {
            eprintln!("Redis PING failed: {error:#}");
            (StatusCode::SERVICE_UNAVAILABLE, "Redis unavailable\n")
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let address = env::var("REDIS_ADDR").context("AppHost must set REDIS_ADDR")?;
    redis_ping(&address).await.context("initial Redis PING")?;
    let port: u16 = env::var("PORT").context("AppHost must set PORT")?.parse()?;
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!(
        "Redis PONG via {address}; GET http://{}/ping",
        listener.local_addr()?
    );
    let app = Router::new().route("/ping", get(ping)).with_state(address);
    axum::serve(listener, app).await?;
    Ok(())
}
