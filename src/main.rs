#![recursion_limit = "512"]
mod client;
mod files;
mod mcp;
mod terminal;
mod tools;

use anyhow::{Result, bail};
use client::Client;
use std::{env, sync::Arc};

fn main() -> Result<()> {
    // Match the official arg0 main/worker stack sizes without installing CLI aliases.
    const STACK: usize = 16 * 1024 * 1024;
    std::thread::Builder::new()
        .name("dot-main".into())
        .stack_size(STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .thread_stack_size(STACK)
                .enable_all()
                .build()?
                .block_on(run())
        })?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

async fn run() -> Result<()> {
    codex_build_info::initialize!();
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => terminal::run(None).await,
        [flag, id] if flag == "--id" => {
            client::opaque(id, "Dot ID")?;
            terminal::run(Some(id.clone())).await
        }
        [cmd] if cmd == "dot-server" => {
            let port = env::var("DOT_PORT")
                .unwrap_or_else(|_| "8787".into())
                .parse()?;
            let client = Arc::new(Client::new()?);
            if client.logged_out() {
                eprintln!("No Dot login. MCP discovery is available, messaging disabled.");
            }
            mcp::serve(client, port).await
        }
        [cmd] if cmd == "--version" => {
            println!("dot {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [flag] if flag == "-h" || flag == "--help" => help(true),
        [cmd, flag] if cmd == "dot-server" && (flag == "-h" || flag == "--help") => help(false),
        _ => bail!("Usage: dot [--id ID | dot-server] [-h | --help]"),
    }
}

fn help(full: bool) -> Result<()> {
    use std::io::{self, Write};
    let mut out = io::stdout().lock();
    let title = if full { "dot" } else { "dot dot-server" };
    let mut print = || -> io::Result<()> {
        writeln!(out, "{title} {}\n", env!("CARGO_PKG_VERSION"))?;
        if full {
            out.write_all(include_bytes!("../docs/dot.txt"))?;
            writeln!(out)?;
        }
        out.write_all(include_bytes!("../docs/dot-server.txt"))
    };
    if let Err(e) = print()
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(e.into());
    }
    Ok(())
}
