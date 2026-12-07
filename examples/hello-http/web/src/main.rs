use anyhow::{Context, Result};
use axum::{routing::get, Router};
use std::{env, net::Ipv4Addr};
use tokio::net::TcpListener;

async fn hello() -> &'static str {
    println!("GET /");
    "Hello from Tanzanite!\n"
}

#[tokio::main]
async fn main() -> Result<()> {
    let port: u16 = env::var("PORT").context("AppHost must set PORT")?.parse()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    println!("Listening on {}", listener.local_addr()?);
    axum::serve(listener, Router::new().route("/", get(hello))).await?;
    Ok(())
}
