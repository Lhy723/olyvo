use std::process::ExitCode;

mod keychain_step;
mod rclone_probe;
mod report;
mod signing;
mod timefmt;

use report::Report;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("all");

    let report = match mode {
        "all" => {
            let mut report = Report::new();
            report.push(signing::run());
            report.push(keychain_step::run());
            report.push(rclone_probe::run());
            report
        }
        "signing" => Report::from_step(signing::run()),
        "keychain" => Report::from_step(keychain_step::run()),
        "rclone" => Report::from_step(rclone_probe::run()),
        "help" | "--help" | "-h" => {
            print_help();
            return ExitCode::SUCCESS;
        }
        other => {
            eprintln!("unknown step '{other}': expected all, signing, keychain, or rclone");
            return ExitCode::from(1);
        }
    };

    print!("{}", report.render());
    ExitCode::from(report.exit_code())
}

fn print_help() {
    println!("olyvo-oauth-spike [all|signing|keychain|rclone]");
    println!();
    println!("all       run signing, Keychain and rclone checks (default)");
    println!("signing   verify the .app signature and data-protection entitlement");
    println!("keychain  exercise the real data-protection Keychain or report blocked");
    println!("rclone    run a disposable alias-remote probe with a short-lived token");
    println!();
    println!("Keychain checks require the bundle built by scripts/build-app.sh.");
    println!("See apps/oauth-spike/RUNBOOK.md for evidence and unblock steps.");
}
