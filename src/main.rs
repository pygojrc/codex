mod client;
mod files;
mod mcp;
mod tools;
mod tui;

use anyhow::{Result, bail};
use client::Client;
use std::{env, sync::Arc};

#[tokio::main]
async fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => tui::run(Arc::new(Client::new()?)).await,
        [cmd] if cmd == "dot-server" => {
            let port = env::var("DOT_PORT")
                .unwrap_or_else(|_| "8787".into())
                .parse()?;
            if env::var_os("DOT_MOCK_PORT").is_none() && env::var_os("DOT_ACCESS_TOKEN").is_none() {
                eprintln!("No Dot login. MCP discovery is available, messaging disabled.");
            }
            mcp::serve(Arc::new(Client::new()?), port).await
        }
        [cmd] if cmd == "--version" => {
            println!("dot {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [cmd] if cmd == "--help" || cmd == "-h" => {
            println!(
                "dot             Open Dot TUI\ndot dot-server  Streamable HTTP MCP on 127.0.0.1:$DOT_PORT/mcp (default 8787)\nDOT_ACCESS_TOKEN: authorized upstream login. DOT_UPLOAD_DIR: optional dedicated file inbox."
            );
            Ok(())
        }
        _ => bail!("Usage: dot [dot-server | --help | --version]"),
    }
}
