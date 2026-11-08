use olyvo_domain::{CloudPath, CopyPlan};
use olyvo_rclone::RcloneClient;
use std::error::Error;

fn main() {
    if let Err(err) = run() {
        eprintln!("Olyvo: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let client = RcloneClient::new();
    match args.next().as_deref() {
        Some("doctor") => {
            println!("Olyvo read-only diagnostic");
            println!("rclone: {}", client.version()?);
            println!("configured remotes: {}", client.list_remotes()?.len());
            println!("status: OK (no credentials printed, no files modified)");
        }
        Some("remotes") => {
            for remote in client.list_remotes()? {
                println!("{remote}:");
            }
        }
        Some("ls") => {
            let path = CloudPath::parse(&args.next().ok_or("usage: olyvo-cli ls remote:path")?)?;
            for item in client.list_directory(&path)? {
                println!(
                    "{}  {:>12}  {}",
                    if item.is_dir { "DIR " } else { "FILE" },
                    item.bytes
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".into()),
                    item.name
                );
            }
        }
        Some("plan-copy") => {
            let source = CloudPath::parse(&args.next().ok_or("missing source")?)?;
            let destination = CloudPath::parse(&args.next().ok_or("missing destination")?)?;
            let plan = CopyPlan::new(source, destination)?;
            println!("PREVIEW ONLY: {} -> {}", plan.source, plan.destination);
            println!("No network transfer, file write, overwrite, or deletion has occurred.");
            println!("Approval and transfer execution are intentionally not implemented in v0.1.");
        }
        Some("help") | Some("--help") | None => print_help(),
        _ => {
            print_help();
            return Err("unsupported command".into());
        }
    }
    Ok(())
}

fn print_help() {
    println!("Olyvo — One space for every cloud\n");
    println!("  olyvo-cli doctor");
    println!("  olyvo-cli remotes");
    println!("  olyvo-cli ls drive:folder");
    println!("  olyvo-cli plan-copy drive:foo s3:foo");
    println!("\nAll commands are read-only in v0.1.");
}
