use olyvo_domain::{CloudPath, CopyPlan};
use olyvo_rclone::{RcloneClient, RcloneStatus};
use std::error::Error;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Olyvo: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let client = RcloneClient::new();
    match args.next().as_deref() {
        Some("doctor") => return Ok(run_doctor(&client)),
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
    Ok(ExitCode::SUCCESS)
}

fn run_doctor(client: &RcloneClient) -> ExitCode {
    println!("Olyvo 只读环境检测");
    let probe = client.probe();
    match probe.status {
        RcloneStatus::Ready => {
            println!("rclone: {}", probe.version.as_deref().unwrap_or("未知版本"));
            println!("已配置云盘: {}", probe.remotes.len());
            println!("状态: 正常（未打印凭据，未修改任何文件）");
            if probe.remotes.is_empty() {
                println!("next: 尚未配置云盘，可在终端运行 rclone config 添加账号后重试。");
            }
            ExitCode::SUCCESS
        }
        RcloneStatus::ExecutableMissing => {
            println!("rclone: 未找到可执行文件");
            println!("status: 未找到 rclone 可执行文件");
            println!(
                "next: 安装 rclone >= 1.76.0(例如 `brew install rclone`,或参考 https://rclone.org/install/ )后重试。"
            );
            ExitCode::FAILURE
        }
        RcloneStatus::CommandFailed(code) => {
            let code = match code {
                Some(code) => code.to_string(),
                None => "未知".to_owned(),
            };
            if let Some(version) = probe.version.as_deref() {
                println!("rclone: {version}");
            }
            println!("status: rclone 命令执行失败(退出码 {code})");
            println!("next: 运行 `rclone version` 与 `rclone config` 检查安装与凭据后重试。");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!("Olyvo — One space for every cloud\n");
    println!("  olyvo-cli doctor          检测 rclone 环境(只读)");
    println!("  olyvo-cli remotes         列出已配置的云盘");
    println!("  olyvo-cli ls drive:folder 列出目录内容(只读)");
    println!("  olyvo-cli plan-copy drive:foo s3:foo  预览复制计划");
    println!("\n所有命令在 v0.1 中均为只读。");
}
