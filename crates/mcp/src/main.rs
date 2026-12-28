use clap::Parser;
use std::{
    io::{self, BufReader, Write},
    path::PathBuf,
};
#[derive(Parser)]
#[command(name = "pbrt-ui-mcp", version)]
struct Args {
    #[arg(long)]
    endpoint: PathBuf,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let client = cli::Client::connect(&Args::parse().endpoint)?;
    let mut bridge = mcp::Bridge::new(client);
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = io::stdout().lock();
    loop {
        let message = match protocol::ndjson::read_message::<serde_json::Value>(&mut input) {
            Ok(Some(value)) => value,
            Ok(None) => break,
            Err(error) => {
                let value = serde_json::json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":error.to_string()}});
                protocol::ndjson::write_message(&mut output, &value)?;
                output.flush()?;
                continue;
            }
        };
        if let Some(response) = bridge.handle(message) {
            match protocol::ndjson::write_message(&mut output, &response) {
                Err(protocol::ndjson::WireError::LineTooLong) => {
                    let value = serde_json::json!({"jsonrpc":"2.0","id":response["id"],"error":{"code":-32603,"message":"the call ran, but its result is too large to return; ask for a smaller page"}});
                    protocol::ndjson::write_message(&mut output, &value)?;
                }
                result => result?,
            }
            output.flush()?;
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("pbrt-ui-mcp: {error}");
        std::process::exit(1);
    }
}
