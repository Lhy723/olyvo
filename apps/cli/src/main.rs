use olyvo_domain::{CloudPath, CopyPlan, CopyRecordState};
use olyvo_journal::{TransferJournal, elapsed_label};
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
        Some("transfers") => return Ok(run_transfers()),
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

/// Read-only view of the local copy journal, including interrupted runs.
fn run_transfers() -> ExitCode {
    println!("Olyvo 本地复制记录（只读）");
    let Some(journal) = TransferJournal::open_default() else {
        println!("status: 无法定位本地数据目录(HOME / XDG_DATA_HOME / APPDATA 均未设置)");
        println!("next: 设置 HOME 后重试,或在桌面端查看传输记录。");
        return ExitCode::FAILURE;
    };
    println!("日志文件: {}", journal.path().display());
    let loaded = match journal.load() {
        Ok(loaded) => loaded,
        Err(error) => {
            println!("status: 无法读取本地日志({error})");
            println!("next: 检查该文件的读取权限后重试。");
            return ExitCode::FAILURE;
        }
    };
    let stats = loaded.stats;
    let ignored = loaded.ignored_events();
    let records = loaded.records();
    if stats.skipped_lines > 0 {
        println!(
            "提示: 有 {} 行记录无法解析,已跳过;其余记录仍然可用。",
            stats.skipped_lines
        );
    }
    if ignored > 0 {
        println!("提示: 有 {ignored} 条记录内容不可信(例如路径无效),已忽略。");
    }
    if records.is_empty() {
        println!("记录: 0 条(还没有复制记录)。");
        return ExitCode::SUCCESS;
    }

    let interrupted = records
        .iter()
        .filter(|record| record.is_interrupted())
        .count();
    let resumable = records
        .iter()
        .filter(|record| record.is_resumable())
        .count();
    println!("记录: {} 条(其中 {interrupted} 条中断)", records.len());

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    for record in records.iter().rev().take(20) {
        let (copied, skipped, failed, pending) = record.counts();
        println!(
            " [{}] {}  {} -> {}",
            record_state_label(record.state),
            elapsed_label(record.started_at, now),
            record.source,
            record.destination
        );
        println!(
            "         已复制 {copied} · 跳过 {skipped} · 失败 {failed} · 待处理 {pending}{}",
            if record.is_resumable() {
                " · 可重试"
            } else {
                ""
            }
        );
    }
    if records.len() > 20 {
        println!("(仅显示最近 20 条,共 {} 条)", records.len());
    }
    if resumable > 0 {
        println!(
            "next: {resumable} 条记录可以在桌面端「传输记录」中重试;重试会跳过同名文件,不会覆盖。"
        );
    }
    ExitCode::SUCCESS
}

fn record_state_label(state: CopyRecordState) -> &'static str {
    match state {
        CopyRecordState::Completed => "已完成",
        CopyRecordState::Failed => "未完成",
        CopyRecordState::Cancelled => "已取消",
        CopyRecordState::Interrupted => "已中断",
    }
}

fn print_help() {
    println!("Olyvo — One space for every cloud\n");
    println!("  olyvo-cli doctor          检测 rclone 环境(只读)");
    println!("  olyvo-cli remotes         列出已配置的云盘");
    println!("  olyvo-cli ls drive:folder 列出目录内容(只读)");
    println!("  olyvo-cli plan-copy drive:foo s3:foo  预览复制计划");
    println!("  olyvo-cli transfers       查看本地复制记录与中断任务(只读)");
    println!("\n所有命令在 v0.1 中均只读:它们不写入云盘文件。");
    println!(
        "transfer records 读取的是本地日志(~/.local/share 或 Application Support 下的 Olyvo 目录)。"
    );
}
