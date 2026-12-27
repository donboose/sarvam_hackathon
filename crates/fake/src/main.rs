use std::sync::Arc;

use clap::Parser;

#[derive(Parser)]
#[command(about = "Run the fake Sarvam server on this computer")]
struct Args {
    #[arg(long, default_value_t = 9100)]
    port: u16,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
    println!("Fake Sarvam server on http://{}", listener.local_addr()?);
    dobara_fake::serve(listener, Arc::default()).await?;
    Ok(())
}
