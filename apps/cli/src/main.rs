use olyvo_catalog::{
    Catalog, CatalogError, CatalogErrorKind, CatalogReader, CatalogStatus, STALE_ACCOUNT_AGE_SECS,
    SearchHit, SearchOptions,
};
use olyvo_domain::{
    CloudPath, CopyPlan, CopyPreview, CopyPreviewItem, CopyRecordState, DomainError,
    format_bytes_human_up_to_gb, format_unix_utc_minute, now_unix_secs,
};
use olyvo_journal::{TransferJournal, elapsed_label};
use olyvo_rclone::{
    AboutProbeError, RcloneClient, RcloneError, RcloneFailure, RcloneProbe, RcloneStatus,
    StorageAboutOutcome,
};
mod folder_diff;

use std::{process::ExitCode, sync::atomic::AtomicBool, time::Duration};

/// Minimum rclone version for managed use (`docs/SECURITY.md`).
const MIN_RCLONE: (u64, u64, u64) = (1, 76, 0);
/// Untrusted names (remotes, entries, argv) are truncated before printing.
const DISPLAY_CHAR_LIMIT: usize = 200;
/// Preview listings stay readable in a terminal and in test snapshots.
const PREVIEW_ITEM_LIMIT: usize = 20;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    run(&args)
}

fn run(args: &[String]) -> ExitCode {
    let client = RcloneClient::new();
    match args.first().map(String::as_str) {
        Some("doctor") => run_doctor(&client, &args[1..]),
        Some("remotes") => run_remotes(&client, &args[1..]),
        Some("ls") => run_ls(&client, &args[1..]),
        Some("plan-copy") => run_plan_copy(&client, &args[1..]),
        Some("folder-diff") => folder_diff::run(&client, &args[1..]),
        Some("hash") => run_hash(&client, &args[1..]),
        Some("about") => run_about(&client, &args[1..]),
        Some("catalog") => run_catalog(&args[1..]),
        Some("transfers") => run_transfers(&args[1..]),
        Some("help" | "--help" | "-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(command) => {
            print_help();
            eprintln!("Olyvo: 不支持的命令 `{}`。", display_text(command));
            eprintln!("next: 运行 `olyvo-cli help` 查看可用命令;所有命令都是只读的。");
            ExitCode::FAILURE
        }
    }
}

fn run_doctor(client: &RcloneClient, args: &[String]) -> ExitCode {
    if !expect_no_args("doctor", args) {
        return ExitCode::FAILURE;
    }
    println!("Olyvo 只读环境检测");
    let probe = client.probe();
    match &probe.status {
        RcloneStatus::Ready => run_doctor_ready(&probe),
        RcloneStatus::ExecutableMissing => run_doctor_missing(),
        other => run_doctor_failed(&probe, other),
    }
}

fn run_doctor_ready(probe: &RcloneProbe) -> ExitCode {
    let Some(version) = probe.version.as_deref() else {
        println!("rclone: 版本未知(version 命令没有返回版本行)");
        println!("status: 无法确认 rclone 版本");
        println!("next: 运行 `rclone version` 检查安装后重试。");
        return ExitCode::FAILURE;
    };
    println!("rclone: {}", display_text(version));
    if !report_version_check(version) {
        println!("status: rclone 版本不满足要求,升级后重试。");
        return ExitCode::FAILURE;
    }
    println!("已配置云盘: {}", probe.remotes.len());
    for remote in &probe.remotes {
        if needs_remote_name_note(remote) {
            println!(
                "提示(远程名): 远程「{}」包含空格、+、@ 或非 ASCII 字符;rclone 允许这类名称,当前版本可正常读取、索引与定位,无需重命名。仅旧版 Olyvo 解析不了该名称。",
                display_text(remote)
            );
        }
    }
    println!("状态: 正常(未读取或打印 rclone 配置内容,未修改任何云盘文件)");
    if probe.remotes.is_empty() {
        println!("next: 尚未配置云盘,可在终端运行 rclone config 添加账号后重试。");
    }
    ExitCode::SUCCESS
}

fn run_doctor_missing() -> ExitCode {
    println!("rclone: 未找到可执行文件");
    println!("status: 未找到 rclone 可执行文件");
    println!(
        "next: 安装 rclone >= 1.76.0(例如 `brew install rclone`,或参考 https://rclone.org/install/ ),确认它在 PATH 中后重试。"
    );
    ExitCode::FAILURE
}

fn run_doctor_failed(probe: &RcloneProbe, status: &RcloneStatus) -> ExitCode {
    let exit_code = match status {
        RcloneStatus::CommandFailed(Some(code)) => Some(*code),
        _ => None,
    };
    if let Some(version) = probe.version.as_deref() {
        println!("rclone: {}", display_text(version));
        report_version_check(version);
        match exit_code {
            Some(code) => {
                println!("status: rclone 命令执行失败(退出码 {code});未显示 rclone 的 stderr。");
                println!(
                    "可能原因: rclone 配置损坏或无法读取(远程名含空格/+/@ 在当前离线版本中已是合法输入)。"
                );
                println!("next: 运行 `rclone listremotes` 确认远程名与配置可读;修正后重试。");
            }
            None => {
                println!("status: rclone 能报告版本,但 `listremotes` 的输出无法解析。");
                println!(
                    "可能原因: `rclone listremotes` 输出格式异常,或某个远程行不符合 `<name>:` 结构。"
                );
                println!("next: 运行 `rclone listremotes` 逐行确认远程名;修正后重试。");
            }
        }
    } else {
        println!("rclone: 无法读取版本");
        match exit_code {
            Some(code) => {
                println!("status: rclone 命令执行失败(退出码 {code});未显示 rclone 的 stderr。");
                println!(
                    "next: 运行 `rclone version` 检查安装与执行权限;必要时重新安装 rclone >= 1.76.0。"
                );
            }
            None => {
                println!("status: rclone 命令失败且没有退出码;未显示 rclone 的 stderr。");
                println!("next: 运行 `rclone version` 检查安装;确认可执行文件不是损坏的包装脚本。");
            }
        }
    }
    println!("提示: Olyvo 不会打印 rclone 配置内容或 stderr。");
    ExitCode::FAILURE
}

fn run_remotes(client: &RcloneClient, args: &[String]) -> ExitCode {
    if !expect_no_args("remotes", args) {
        return ExitCode::FAILURE;
    }
    match client.list_remotes() {
        Ok(remotes) if remotes.is_empty() => {
            println!("(没有已配置的远程)");
            println!("next: 在终端运行 `rclone config` 添加云盘后重试。");
            ExitCode::SUCCESS
        }
        Ok(remotes) => {
            for remote in &remotes {
                println!("{}:", display_text(remote));
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "status: 无法列出已配置的云盘({})。",
                rclone_error_label(&error)
            );
            if matches!(error, RcloneError::NotFound) {
                println!(
                    "next: 安装 rclone >= 1.76.0(例如 `brew install rclone`),确认它在 PATH 中后重试。"
                );
            } else {
                println!("可能原因: rclone 配置不可读,或 `listremotes` 输出格式异常。");
                println!(
                    "next: 运行 `rclone listremotes` 确认;修正后重试。Olyvo 未打印配置内容或 stderr。"
                );
            }
            ExitCode::FAILURE
        }
    }
}

fn run_ls(client: &RcloneClient, args: &[String]) -> ExitCode {
    let [raw] = args else {
        return usage_error("ls", "<远程名:路径>", "ls drive:docs");
    };
    let path = match parse_path("路径", raw) {
        Ok(path) => path,
        Err(code) => return code,
    };
    match client.list_directory(&path) {
        Ok(entries) if entries.is_empty() => {
            println!("`{}` 为空(0 项)。", display_text(&path.to_string()));
            ExitCode::SUCCESS
        }
        Ok(entries) => {
            for item in &entries {
                println!(
                    "{}  {:>12}  {}",
                    if item.is_dir { "DIR " } else { "FILE" },
                    item.bytes
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".into()),
                    display_text(&item.name)
                );
            }
            println!("共 {} 项。", entries.len());
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "status: 无法读取目录 `{}`({})。",
                display_text(&path.to_string()),
                rclone_error_label(&error)
            );
            println!(
                "可能原因: 目录不存在、远程未授权、网络不可用,或远程名含有旧版无法解析的字符。"
            );
            println!("{}", rclone_failure_hint(&error));
            ExitCode::FAILURE
        }
    }
}

/// Read-only copy preview: lists source and destination, then reuses the same
/// `CopyPreview` invariants as the desktop. No copy command is ever invoked.
fn run_plan_copy(client: &RcloneClient, args: &[String]) -> ExitCode {
    let [source_arg, destination_arg] = args else {
        return usage_error(
            "plan-copy",
            "<源目录> <目标目录>",
            "plan-copy drive:docs s3:backup",
        );
    };
    let source = match parse_path("源", source_arg) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let destination = match parse_path("目标", destination_arg) {
        Ok(path) => path,
        Err(code) => return code,
    };
    if let Err(error) = CopyPlan::new(source.clone(), destination.clone()) {
        return report_plan_error(&error);
    }
    let source_entries = match client.list_directory(&source) {
        Ok(entries) => entries,
        Err(error) => {
            println!(
                "status: 无法读取源目录 `{}`({})。",
                display_text(&source.to_string()),
                rclone_error_label(&error)
            );
            println!("提示: CLI 预览只支持目录;如果这是单个文件,请在桌面端选择该文件后复制。");
            println!("{}", rclone_failure_hint(&error));
            return ExitCode::FAILURE;
        }
    };
    let destination_entries = match client.list_directory(&destination) {
        Ok(entries) => entries,
        Err(error) => {
            println!(
                "status: 无法读取目标目录 `{}`({})。",
                display_text(&destination.to_string()),
                rclone_error_label(&error)
            );
            println!("原因: 无法确认目标目录中的同名条目,因此不生成可能误导的预览。");
            println!(
                "next: 运行 `olyvo-cli ls {}` 检查目标目录后重试;未复制任何文件。",
                display_text(&destination.to_string())
            );
            return ExitCode::FAILURE;
        }
    };
    let items: Vec<CopyPreviewItem> = source_entries
        .iter()
        .map(|entry| CopyPreviewItem {
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            bytes: entry.bytes,
        })
        .collect();
    let existing_names: Vec<String> = destination_entries
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let preview = match CopyPreview::new(source, destination, items, &existing_names) {
        Ok(preview) => preview,
        Err(error) => return report_preview_error(&error),
    };
    print_preview(&preview);
    ExitCode::SUCCESS
}

fn print_preview(preview: &CopyPreview) {
    println!(
        "只读预览: {} -> {}",
        display_text(&preview.source.to_string()),
        display_text(&preview.destination.to_string())
    );
    println!("说明: 将源目录内容复制到目标目录(等价于 rclone copy 的只读预览);CLI 不执行复制。");
    if preview.items.is_empty() {
        println!("源目录为空,没有可复制的条目。");
        println!("未复制、覆盖、删除或移动任何文件。");
        return;
    }
    println!(
        "源目录: {} 个文件 · {} 个文件夹",
        preview.file_count(),
        preview.folder_count()
    );
    match preview.total_bytes {
        Some(bytes) => println!("已知总大小: {bytes} 字节"),
        None => println!("已知总大小: 未知(含文件夹或存在未知大小的文件)"),
    }
    println!("策略: 同名条目跳过(等价于 --ignore-existing);不覆盖、不删除、不移动。");
    if preview.has_conflicts() {
        println!("冲突: {} 项(执行时将跳过)", preview.conflicts.len());
        for name in preview.conflicts.iter().take(PREVIEW_ITEM_LIMIT) {
            println!("  跳过  {}", display_text(name));
        }
        if preview.conflicts.len() > PREVIEW_ITEM_LIMIT {
            println!(
                "  … 其余 {} 项冲突未显示",
                preview.conflicts.len() - PREVIEW_ITEM_LIMIT
            );
        }
    } else {
        println!("冲突: 0 项(目标目录中没有同名条目)");
    }
    println!("条目:");
    for item in preview.items.iter().take(PREVIEW_ITEM_LIMIT) {
        println!(
            "  {}  {:>12}  {}{}",
            if item.is_dir { "DIR " } else { "FILE" },
            item.bytes
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            display_text(&item.name),
            if preview.conflicts.binary_search(&item.name).is_ok() {
                "  [同名,跳过]"
            } else {
                ""
            }
        );
    }
    if preview.items.len() > PREVIEW_ITEM_LIMIT {
        println!(
            "  … 其余 {} 项未显示",
            preview.items.len() - PREVIEW_ITEM_LIMIT
        );
    }
    println!("提示: 实际复制需在桌面端确认后执行;CLI 没有复制、删除或移动命令。");
    println!("重试会重新确认,并继续跳过同名文件,不会覆盖。");
}

/// Rejections found before any listing: identical paths and a destination
/// inside the source directory.
fn report_plan_error(error: &DomainError) -> ExitCode {
    let reason = match error {
        DomainError::SameSourceAndDestination => "源和目标相同",
        DomainError::RecursiveCopy => "目标位于源目录内部,递归复制不安全",
        _ => "复制计划无效",
    };
    println!("status: 拒绝生成预览({reason})。");
    println!("next: 选择源目录之外的另一个目标目录后重试;未复制、覆盖、删除或移动任何文件。");
    ExitCode::FAILURE
}

/// Rejections found by `CopyPreview`: a destination that overlaps one of the
/// selected folders would copy a directory into itself.
fn report_preview_error(error: &DomainError) -> ExitCode {
    let reason = match error {
        DomainError::SameSourceAndDestination | DomainError::RecursiveCopy => {
            "目标与源目录中的子目录重叠,会把目录复制到自身"
        }
        DomainError::InvalidPath => "条目名称无效,无法安全预览",
        _ => "复制计划无效",
    };
    println!("status: 拒绝生成预览({reason})。");
    println!("next: 选择源目录之外的另一个目标目录后重试;未复制、覆盖、删除或移动任何文件。");
    ExitCode::FAILURE
}

/// Read-only view of the local catalog index. This path never opens the
/// catalog for writing, never migrates, never creates the database and never
/// invokes rclone or the network.
fn run_catalog(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("status") => run_catalog_status(&args[1..]),
        Some("search") => run_catalog_search(&args[1..]),
        None => usage_error("catalog", "status|search", "catalog status"),
        Some(subcommand) => {
            eprintln!(
                "Olyvo: 不支持的 catalog 子命令 `{}`。",
                display_text(subcommand)
            );
            eprintln!(
                "next: 运行 `olyvo-cli catalog status` 查看本地索引状态,或 `olyvo-cli catalog search <关键词>` 搜索(均为只读)。"
            );
            ExitCode::FAILURE
        }
    }
}

fn run_catalog_status(args: &[String]) -> ExitCode {
    if !expect_no_args("catalog status", args) {
        return ExitCode::FAILURE;
    }
    println!("Olyvo 本地索引状态(只读;不访问网络或 rclone)");
    let Some(data_dir) = olyvo_journal::default_data_dir() else {
        println!("status: 无法定位本地数据目录(HOME / XDG_DATA_HOME / APPDATA 均未设置)。");
        println!("next: 设置 HOME 后重试;本命令不会创建索引。");
        return ExitCode::FAILURE;
    };
    match Catalog::read_status(&data_dir) {
        Ok(status) => {
            print_catalog_status(&status);
            ExitCode::SUCCESS
        }
        Err(error) if error.kind() == CatalogErrorKind::Missing => {
            println!("数据库: 不存在(0 字节;尚未创建)");
            println!("全局索引: 未启用(默认关闭)");
            println!("账号: 0 个");
            println!("已索引文件: 0 个 · 刷新队列目录: 0 个");
            println!(
                "next: 本地索引默认关闭且尚未创建;在 Olyvo 中启用索引后重试。本命令不会创建或迁移索引。"
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            print_catalog_error(&error);
            ExitCode::FAILURE
        }
    }
}

/// Read-only local search (V2-B3, multi-dimensional filters in V3-5A). Uses
/// [`CatalogReader::snapshot`], which opens the existing database read-only: it
/// never creates, migrates or repairs the index, and never calls rclone or the
/// network.
///
/// Every filter is handed to [`SearchOptions`], so it is applied inside the
/// candidate SQL: a narrow filter can never hide matches behind the row cap.
fn run_catalog_search(args: &[String]) -> ExitCode {
    const DEFAULT_LIMIT: usize = 50;
    const MAX_LIMIT: usize = 200;
    const USAGE: &str =
        "<关键词> [--account <云盘>] [--ext pdf,png] [--min-size 10mb] [--days 30] [--limit <N>]";
    const EXAMPLE: &str = "catalog search 图片 --ext jpg,png --min-size 10mb --days 30 --limit 20";

    let mut query: Option<String> = None;
    let mut options = SearchOptions {
        limit: DEFAULT_LIMIT,
        ..SearchOptions::default()
    };
    let mut days: Option<i64> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--account" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error("catalog search", USAGE, EXAMPLE);
                };
                if value.trim().is_empty() {
                    eprintln!("Olyvo: `--account` 需要一个云盘名称。");
                    eprintln!("next: 用法 `olyvo-cli catalog search {USAGE}`。");
                    return ExitCode::FAILURE;
                }
                options.account = Some(value.clone());
                index += 2;
            }
            "--ext" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error("catalog search", USAGE, EXAMPLE);
                };
                let extensions: Vec<String> = value
                    .split(',')
                    .map(str::trim)
                    .filter(|extension| !extension.is_empty())
                    .map(|extension| {
                        extension
                            .trim_start_matches('.')
                            .trim()
                            .to_ascii_lowercase()
                    })
                    .filter(|extension| !extension.is_empty())
                    .collect();
                if extensions.is_empty() {
                    eprintln!(
                        "Olyvo: `--ext` 需要至少一个扩展名(如 `pdf,png`,收到 `{}`)。",
                        display_text(value)
                    );
                    eprintln!("next: 用法 `olyvo-cli catalog search {USAGE}`。");
                    return ExitCode::FAILURE;
                }
                options.extensions = extensions;
                index += 2;
            }
            "--min-size" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error("catalog search", USAGE, EXAMPLE);
                };
                let Some(bytes) = olyvo_catalog::parse_size(value) else {
                    eprintln!(
                        "Olyvo: `--min-size` 需要带单位的大小(如 `10mb`、`512kb`),收到 `{}`。",
                        display_text(value)
                    );
                    eprintln!("next: 用法 `olyvo-cli catalog search {USAGE}`。");
                    return ExitCode::FAILURE;
                };
                options.min_bytes = Some(bytes);
                index += 2;
            }
            "--days" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error("catalog search", USAGE, EXAMPLE);
                };
                match value.parse::<i64>() {
                    Ok(parsed) if parsed > 0 => days = Some(parsed),
                    _ => {
                        eprintln!(
                            "Olyvo: `--days` 需要正整数天数(如 `30`),收到 `{}`。",
                            display_text(value)
                        );
                        eprintln!("next: 用法 `olyvo-cli catalog search {USAGE}`。");
                        return ExitCode::FAILURE;
                    }
                }
                index += 2;
            }
            "--limit" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error("catalog search", USAGE, EXAMPLE);
                };
                match value.parse::<usize>() {
                    Ok(parsed) if parsed > 0 => options.limit = parsed.min(MAX_LIMIT),
                    _ => {
                        eprintln!(
                            "Olyvo: `--limit` 需要正整数(收到 `{}`)。",
                            display_text(value)
                        );
                        return ExitCode::FAILURE;
                    }
                }
                index += 2;
            }
            other if other.starts_with("--") => {
                eprintln!("Olyvo: 未知选项 `{}`。", display_text(other));
                eprintln!("next: 用法 `olyvo-cli catalog search {USAGE}`。");
                return ExitCode::FAILURE;
            }
            other => {
                if query.is_some() {
                    eprintln!("Olyvo: 一次只能搜索一个关键词。");
                    return ExitCode::FAILURE;
                }
                query = Some(other.to_owned());
                index += 1;
            }
        }
    }

    let Some(query) = query else {
        return usage_error("catalog search", USAGE, EXAMPLE);
    };

    if let Some(days) = days {
        // Inclusive lower bound: `--days 30` keeps everything modified in the
        // last 30 days, matching the palette's `after:30d`.
        let now = i64::try_from(now_unix_secs()).unwrap_or(i64::MAX);
        options.modified_after = Some(now.saturating_sub(days.saturating_mul(86_400)));
    }
    let limit = options.limit;

    println!("Olyvo 本地索引搜索(只读;不访问网络或 rclone)");
    println!(
        "查询: {} · 账号: {} · 上限: {}",
        display_text(&query),
        options
            .account
            .as_deref()
            .map_or_else(|| "全部".to_owned(), display_text),
        limit
    );
    println!("筛选: {}", filters_label(&options, days));

    let Some(data_dir) = olyvo_journal::default_data_dir() else {
        println!("status: 无法定位本地数据目录(HOME / XDG_DATA_HOME / APPDATA 均未设置)。");
        println!("next: 设置 HOME 后重试;本命令不会创建索引。");
        return ExitCode::FAILURE;
    };

    let reader = match CatalogReader::snapshot(&data_dir) {
        Ok(reader) => reader,
        Err(error) if error.kind() == CatalogErrorKind::Missing => {
            println!("status: 数据库不存在(尚未创建)。");
            println!("next: 先在 Olyvo 中启用本地索引并完成一次扫描;本命令不会创建或迁移索引。");
            return ExitCode::FAILURE;
        }
        Err(error) if error.kind() == CatalogErrorKind::NotOptedIn => {
            println!("status: 本地索引未启用(默认关闭)。");
            println!("next: 在 Olyvo 设置里开启「本地索引」后重试;本命令不会修改配置。");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            print_catalog_error(&error);
            return ExitCode::FAILURE;
        }
    };

    // Every filter rides on `SearchOptions`, so the catalog applies it before
    // the row cap: the page is filled with matches, never with rows a later
    // filter would drop.
    let response = match reader.search(&query, &options) {
        Ok(response) => response,
        Err(error) => {
            print_catalog_error(&error);
            return ExitCode::FAILURE;
        }
    };

    let mut hits: Vec<SearchHit> = response.hits;
    hits.truncate(limit);

    if hits.is_empty() {
        println!("命中: 0 个");
        if response.partial || response.stale {
            print_search_warnings(true, response.stale, false);
        }
        return ExitCode::SUCCESS;
    }

    let mut order: Vec<&str> = Vec::new();
    for hit in &hits {
        if !order.contains(&hit.account.as_str()) {
            order.push(&hit.account);
        }
    }
    let accounts = order.len();
    println!("命中: {} 个 · 账号: {} 个", hits.len(), accounts);
    println!();
    for account_name in order {
        let group: Vec<&SearchHit> = hits
            .iter()
            .filter(|hit| hit.account == account_name)
            .collect();
        println!("[{}] {} 个", display_text(account_name), group.len());
        for hit in group {
            println!(
                "  {} · {} · {}",
                display_text(&hit.path),
                bytes_label(hit.size_bytes),
                timestamp_label(hit.modified_at)
            );
        }
    }

    print_search_warnings(response.partial, response.stale, response.truncated);
    ExitCode::SUCCESS
}

/// One line naming every active filter, so a narrowed result set is never
/// mistaken for a short index. `无(全部结果)` when nothing narrows the search.
fn filters_label(options: &SearchOptions, days: Option<i64>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(account) = &options.account {
        parts.push(format!("账号 {}", display_text(account)));
    }
    if !options.extensions.is_empty() {
        parts.push(format!("扩展名 {}", options.extensions.join(",")));
    }
    if let Some(min) = options.min_bytes {
        parts.push(format!("大小 ≥ {}", bytes_label(Some(min))));
    }
    if let Some(max) = options.max_bytes {
        parts.push(format!("大小 ≤ {}", bytes_label(Some(max))));
    }
    if let (Some(days), Some(after)) = (days, options.modified_after) {
        parts.push(format!(
            "{days} 天内(修改时间 ≥ {})",
            timestamp_label(Some(after))
        ));
    }
    if parts.is_empty() {
        "无(全部结果)".to_owned()
    } else {
        parts.join(" · ")
    }
}

fn print_search_warnings(partial: bool, stale: bool, truncated: bool) {
    println!();
    if partial {
        println!("警告: 有账号的扫描未完成(partial),结果可能不完整。");
    }
    if stale {
        println!("警告: 索引已过期(stale),建议在 Olyvo 中重新扫描。");
    }
    if truncated {
        println!("警告: 结果被截断(truncated),请缩小关键词范围或提高 `--limit`(上限 200)。");
    }
    println!("提示: 结果来自本地索引快照;文件名、路径与查询内容只在本机打印。");
}

fn bytes_label(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "大小未知".to_owned(), format_bytes_human_up_to_gb)
}

/// Absolute timestamp in UTC (no local-time dependency, no locale surprises).
fn timestamp_label(at: Option<i64>) -> String {
    let Some(seconds) = at.filter(|value| *value > 0) else {
        return "时间未知".to_owned();
    };
    format_unix_utc_minute(seconds)
}

fn print_catalog_status(status: &CatalogStatus) {
    println!("数据库: 存在({} 字节)", status.database_bytes);
    println!(
        "全局索引: {}",
        if status.indexing_enabled {
            "已启用"
        } else {
            "未启用(默认关闭)"
        }
    );
    println!(
        "账号: {} 个(已启用 {})",
        status.accounts, status.enabled_accounts
    );
    let counts = status.status_counts;
    println!(
        "扫描状态: 未扫描 {} · 扫描中 {} · 已完成 {} · 部分 {} · 已取消 {} · 错误 {}",
        counts.never,
        counts.running,
        counts.complete,
        counts.partial,
        counts.cancelled,
        counts.error
    );
    println!(
        "已索引文件: {} 个 · 刷新队列目录: {} 个",
        status.entries, status.dirs
    );
    let now = now_unix_secs();
    println!(
        "最近扫描开始: {}",
        scan_time_label(status.last_scan_started_at, now)
    );
    println!(
        "最近成功完成: {}",
        scan_time_label(status.last_scan_finished_at, now)
    );
    let stale_days = STALE_ACCOUNT_AGE_SECS / 86_400;
    println!(
        "陈旧: {}",
        if status.is_stale() {
            format!(
                "是({} 个已索引账号超过 {stale_days} 天未成功完成扫描或从未完成)",
                status.stale_accounts
            )
        } else {
            "否".to_owned()
        }
    );
    println!(
        "部分索引: {}",
        if status.is_partial() {
            format!(
                "是({} 个已索引账号最后一次扫描未完成)",
                status.partial_accounts
            )
        } else {
            "否".to_owned()
        }
    );
    println!("提示: 仅显示本地索引的汇总计数;不打印文件名、路径或查询内容。");
}

fn scan_time_label(at: Option<i64>, now: u64) -> String {
    at.and_then(|value| u64::try_from(value).ok())
        .map_or_else(|| "无记录".to_owned(), |value| elapsed_label(value, now))
}

fn print_catalog_error(error: &CatalogError) {
    let (reason, next) = match error.kind() {
        CatalogErrorKind::Permission => (
            "本地索引目录或数据库没有读取权限",
            "next: 检查数据目录与索引文件的读取权限后重试;本命令未修改本地索引。",
        ),
        CatalogErrorKind::Schema => (
            "本地索引结构不符或需要升级",
            "next: 打开 Olyvo 让索引完成升级后重试;若仍失败,可在 Olyvo 中清除索引重建(不会影响云盘文件)。本命令未修改本地索引。",
        ),
        CatalogErrorKind::UnsupportedVersion => (
            "本地索引由更新版本的 Olyvo 创建",
            "next: 升级 Olyvo 后重试;不要删除或降级本地索引。本命令未修改本地索引。",
        ),
        CatalogErrorKind::Database => (
            "本地索引数据库无法读取(可能已损坏)",
            "next: 关闭其他 Olyvo 窗口后重试;若仍失败,可在 Olyvo 中清除索引重建(不会影响云盘文件)。本命令未自动删除或重建索引。",
        ),
        _ => (
            "本地索引无法读取",
            "next: 稍后重试;若仍失败,可在 Olyvo 中清除索引重建(不会影响云盘文件)。本命令未修改本地索引。",
        ),
    };
    println!("status: {reason}。");
    println!("{next}");
}

/// Read-only view of the local copy journal, including interrupted runs.
fn run_transfers(args: &[String]) -> ExitCode {
    if !expect_no_args("transfers", args) {
        return ExitCode::FAILURE;
    }
    println!("Olyvo 本地复制记录(只读)");
    let Some(journal) = TransferJournal::open_default() else {
        println!("status: 无法定位本地数据目录(HOME / XDG_DATA_HOME / APPDATA 均未设置)");
        println!("next: 设置 HOME 后重试,或在桌面端查看传输记录。");
        return ExitCode::FAILURE;
    };
    println!(
        "日志文件: {}",
        display_text(&journal.path().display().to_string())
    );
    let loaded = match journal.load() {
        Ok(loaded) => loaded,
        Err(error) => {
            let reason = match error.kind() {
                std::io::ErrorKind::PermissionDenied => "权限不足",
                _ => "文件无法读取(可能不是普通文件、被占用或已损坏)",
            };
            println!("status: 无法读取本地日志({reason})。");
            println!(
                "next: 检查该路径是否为普通文件、是否有读取权限;删除本地日志只会清除历史,不会影响云盘文件。"
            );
            return ExitCode::FAILURE;
        }
    };
    let stats = loaded.stats;
    let ignored = loaded.ignored_events();
    let records = loaded.records();
    if stats.skipped_lines > 0 {
        println!(
            "提示: 有 {} 行无法解析为记录(可能是写入中断或文件被修改),已跳过;其余记录仍然可用。",
            stats.skipped_lines
        );
    }
    if ignored > 0 {
        println!(
            "提示: 有 {ignored} 条事件无法归入可信记录(例如运行 ID 未知、路径无效或重复事件),已忽略;不影响其余记录。"
        );
    }
    if records.is_empty() {
        if stats.skipped_lines > 0 || ignored > 0 {
            println!(
                "记录: 0 条可用记录({} 行无法解析,{ignored} 条事件不可信)。",
                stats.skipped_lines
            );
            println!(
                "next: 若预期有复制记录,请检查日志是否被截断、修改或来自旧版本;无法解析的原始内容不会被打印。"
            );
        } else {
            println!("记录: 0 条(还没有复制记录)。");
        }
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

    let now = now_unix_secs();
    for record in records.iter().rev().take(20) {
        let (copied, skipped, failed, pending) = record.counts();
        println!(
            " [{}] {}  {} -> {}",
            record_state_label(record.state),
            elapsed_label(record.started_at, now),
            display_text(&record.source.to_string()),
            display_text(&record.destination.to_string())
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

/// Parses `rclone vX.Y.Z...` without a regex dependency.
fn parse_version(line: &str) -> Option<(u64, u64, u64)> {
    line.split_whitespace().find_map(|token| {
        let token = token.strip_prefix('v').unwrap_or(token);
        let mut parts = token.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch: String = parts
            .next()?
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        if patch.is_empty() {
            return None;
        }
        Some((major, minor, patch.parse::<u64>().ok()?))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VersionCheck {
    Supported,
    TooOld,
    Unparseable,
}

fn check_version(line: &str) -> VersionCheck {
    match parse_version(line) {
        Some(version) if version >= MIN_RCLONE => VersionCheck::Supported,
        Some(_) => VersionCheck::TooOld,
        None => VersionCheck::Unparseable,
    }
}

/// Prints the version verdict and returns whether the version is supported.
fn report_version_check(version_line: &str) -> bool {
    match check_version(version_line) {
        VersionCheck::Supported => {
            println!("版本检查: 正常(要求 >= 1.76.0)");
            true
        }
        VersionCheck::TooOld => {
            println!("版本检查: 版本过低(要求 >= 1.76.0)");
            println!(
                "next: 升级 rclone 后重试(例如 `brew upgrade rclone`,或参考 https://rclone.org/downloads/ )。"
            );
            false
        }
        VersionCheck::Unparseable => {
            println!("版本检查: 无法解析版本号,不能确认 >= 1.76.0");
            println!("next: 运行 `rclone version` 确认版本;若这是包装脚本,请直接使用官方 rclone。");
            false
        }
    }
}

fn needs_remote_name_note(remote: &str) -> bool {
    remote
        .chars()
        .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')))
}

fn rclone_error_label(error: &RcloneError) -> String {
    match error {
        RcloneError::NotFound => "未找到 rclone 可执行文件".to_owned(),
        RcloneError::CommandFailed(Some(code)) => format!("rclone 退出码 {code}"),
        RcloneError::CommandFailed(None) => "rclone 命令失败(无退出码)".to_owned(),
        RcloneError::Io(_) => "无法启动 rclone".to_owned(),
        _ => "rclone 返回了无法使用的数据".to_owned(),
    }
}

fn rclone_failure_hint(error: &RcloneError) -> &'static str {
    match error {
        RcloneError::NotFound => {
            "next: 安装 rclone >= 1.76.0(见 https://rclone.org/install/ ),确认它在 PATH 中后重试。"
        }
        RcloneError::CommandFailed(_) => {
            "next: 运行 `olyvo-cli doctor` 检查环境;确认路径存在、远程已授权且网络可用。"
        }
        RcloneError::Io(_) => "next: 确认 rclone 可执行且有执行权限。",
        _ => "next: 运行 `olyvo-cli doctor` 检查 rclone 版本与远程名兼容性。",
    }
}

fn parse_path(label: &str, raw: &str) -> Result<CloudPath, ExitCode> {
    CloudPath::parse(raw).map_err(|error| {
        let reason = match error {
            DomainError::InvalidRemote => {
                "远程名不能为空,不能含 : / \\ 或控制字符,不能有首尾空白,也不能以 - 开头"
            }
            DomainError::InvalidPath => "路径不能以 / 或反斜杠开头,不能包含 . / .. 段或控制字符",
            _ => "路径格式无效",
        };
        eprintln!(
            "Olyvo: {label} `{}` 不是有效的云端路径({reason})。",
            display_text(raw)
        );
        eprintln!(
            "next: 使用 `远程名:路径` 形式(例如 `drive:docs`);运行 `olyvo-cli remotes` 查看可用远程名。"
        );
        ExitCode::FAILURE
    })
}

fn expect_no_args(command: &str, args: &[String]) -> bool {
    if args.is_empty() {
        return true;
    }
    eprintln!(
        "Olyvo: `{command}` 不接受额外参数(收到 {} 个)。",
        args.len()
    );
    eprintln!("next: 运行 `olyvo-cli help` 查看该命令的用法。");
    false
}

fn usage_error(command: &str, usage: &str, example: &str) -> ExitCode {
    eprintln!("Olyvo: `{command}` 的参数不正确。");
    eprintln!("用法: olyvo-cli {command} {usage}");
    eprintln!("next: 例如 `olyvo-cli {example}`;运行 `olyvo-cli help` 查看全部只读命令。");
    ExitCode::FAILURE
}

/// Escapes control characters and truncates untrusted names so rclone output
/// cannot inject terminal escapes or flood the terminal.
fn display_text(raw: &str) -> String {
    let mut out = String::new();
    for (index, ch) in raw.chars().enumerate() {
        if index >= DISPLAY_CHAR_LIMIT {
            out.push('…');
            break;
        }
        out.push(if ch.is_control() { '?' } else { ch });
    }
    out
}

fn run_hash(client: &RcloneClient, args: &[String]) -> ExitCode {
    let [raw] = args else {
        return usage_error("hash", "<远程名:文件路径>", "hash drive:docs/report.pdf");
    };
    let path = match parse_path("文件路径", raw) {
        Ok(path) => path,
        Err(code) => return code,
    };
    match client.probe_file_hashes(&path, Duration::from_secs(15)) {
        Ok(fingerprint) if fingerprint.hashes.is_empty() => {
            println!(
                "status: `{}` 的云盘未提供可用校验和；无法判断内容是否一致。",
                display_text(&path.to_string())
            );
            ExitCode::FAILURE
        }
        Ok(fingerprint) => {
            println!("只读云端哈希: {}", display_text(&path.to_string()));
            for (algorithm, digest) in fingerprint.hashes {
                println!("{algorithm}: {digest}");
            }
            println!("说明: 校验和由云盘提供商返回；未修改任何文件。");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "status: 无法读取 `{}` 的云端哈希（{}）。",
                display_text(&path.to_string()),
                rclone_failure_label(&error)
            );
            println!("next: 确认路径存在、授权有效且该云盘支持校验和；未读取或修改文件内容。");
            ExitCode::FAILURE
        }
    }
}

fn run_about(client: &RcloneClient, args: &[String]) -> ExitCode {
    let [raw] = args else {
        return usage_error("about", "<远程名>", "about drive");
    };
    let remote = raw.trim_end_matches(':');
    let root = match CloudPath::root(remote) {
        Ok(root) => root,
        Err(_) => {
            eprintln!("Olyvo: 无法使用远端名 `{}`。", display_text(remote));
            eprintln!("next: 输入不含 : / \\ 的已配置远端名，例如 `about drive`。");
            return ExitCode::FAILURE;
        }
    };
    match client.probe_storage_about(
        root.remote(),
        Duration::from_secs(15),
        &AtomicBool::new(false),
    ) {
        Ok(StorageAboutOutcome::Unsupported) => {
            println!(
                "status: 云盘 `{}` 未提供容量接口（rclone Features.About=false）。",
                display_text(root.remote())
            );
            println!("next: 尝试其他支持 about 的云盘；本命令不会猜测容量。");
            ExitCode::FAILURE
        }
        Ok(StorageAboutOutcome::Available(quota)) => {
            println!("只读容量信息: {}", display_text(root.remote()));
            let byte = |value: Option<u64>| {
                value
                    .map(format_bytes_human_up_to_gb)
                    .unwrap_or_else(|| "未知".to_owned())
            };
            println!("已用: {}", byte(quota.used_bytes));
            println!("总容量: {}", byte(quota.total_bytes));
            println!("剩余: {}", byte(quota.free_bytes));
            if let (Some(used), Some(total)) = (quota.used_bytes, quota.total_bytes)
                && total > 0
            {
                println!(
                    "使用率: {:.1}%",
                    (used.min(total) as f64 / total as f64) * 100.0
                );
            } else {
                println!("使用率: 未知（提供商未返回完整 used/total）");
            }
            println!("说明: 仅展示 rclone about 返回的真实数字；未修改任何文件。");
            ExitCode::SUCCESS
        }
        Err(AboutProbeError::InvalidRemoteName) => {
            println!("status: 远端名不合法；未启动 rclone。");
            ExitCode::FAILURE
        }
        Err(AboutProbeError::Rclone(error)) => {
            println!(
                "status: 无法读取 `{}` 的容量（{}）。",
                display_text(root.remote()),
                rclone_failure_label(&error)
            );
            println!("next: 确认授权和网络后重试；本命令不会猜测容量。");
            ExitCode::FAILURE
        }
    }
}

fn rclone_failure_label(error: &RcloneFailure) -> &'static str {
    match error {
        RcloneFailure::NotFound => "未找到 rclone 可执行文件",
        RcloneFailure::CommandFailed(_) | RcloneFailure::Io(_) => "rclone 命令失败",
        RcloneFailure::InvalidResponse
        | RcloneFailure::OutputTooLarge { .. }
        | RcloneFailure::UnsupportedVersion { .. } => "rclone 返回了无法使用的数据",
        RcloneFailure::TimedOut { .. } => "读取超时",
        RcloneFailure::Cancelled => "已取消",
        RcloneFailure::ProxyPolicyConflict => "网盘代理策略冲突，跨云操作的两端需使用相同代理策略",
    }
}

fn print_help() {
    println!("Olyvo — One space for every cloud\n");
    println!("  olyvo-cli doctor                       检测 rclone 环境、版本与远程名兼容性(只读)");
    println!("  olyvo-cli remotes                      列出已配置的云盘(只读)");
    println!("  olyvo-cli ls <远程名:路径>              列出目录内容(只读)");
    println!("  olyvo-cli plan-copy <源目录> <目标目录>  只读预览目录复制(同名跳过)");
    println!(
        "  olyvo-cli folder-diff <左侧目录> <右侧目录> [--format text|csv|markdown]  只读对比目录"
    );
    println!("  olyvo-cli catalog status               查看本地索引状态汇总(只读;不访问云盘)");
    println!(
        "  olyvo-cli catalog search <关键词>       搜索本地索引(只读;--account <云盘> --ext pdf,png --min-size 10mb --days 30 --limit <N>)"
    );
    println!("  olyvo-cli transfers                    查看本地复制记录与中断任务(只读)");
    println!();
    println!(
        "所有命令均只读:不复制、不覆盖、不删除、不移动云盘文件,也不打印 rclone 配置内容或 stderr。"
    );
    println!("实际复制只能在桌面端通过确认对话框执行;重试会跳过同名文件,不会覆盖。");
    println!(
        "复制记录读取本地日志(macOS: ~/Library/Application Support/Olyvo;Linux: $XDG_DATA_HOME/olyvo)。"
    );
    println!(
        "`catalog status` 只读取本地索引的汇总计数,不打印文件名、路径或查询内容;索引不存在时不会创建。"
    );
}

#[cfg(test)]
mod tests {
    use super::{VersionCheck, check_version, display_text, needs_remote_name_note, parse_version};

    #[test]
    fn parses_release_versions() {
        assert_eq!(parse_version("rclone v1.76.0"), Some((1, 76, 0)));
        assert_eq!(parse_version("rclone v1.65.2-DEV"), Some((1, 65, 2)));
        assert_eq!(parse_version("v2.0.1"), Some((2, 0, 1)));
    }

    #[test]
    fn rejects_unparseable_versions() {
        assert_eq!(parse_version("version"), None);
        assert_eq!(parse_version("rclone v1.76"), None);
        assert_eq!(parse_version("rclone v1.76.x"), None);
    }

    #[test]
    fn checks_the_minimum_version() {
        assert_eq!(check_version("rclone v1.76.0"), VersionCheck::Supported);
        assert_eq!(
            check_version("rclone v1.76.0-beta.7"),
            VersionCheck::Supported
        );
        assert_eq!(check_version("rclone v1.75.9"), VersionCheck::TooOld);
        assert_eq!(check_version("unknown"), VersionCheck::Unparseable);
    }

    #[test]
    fn flags_legal_rclone_names_for_a_display_note() {
        assert!(!needs_remote_name_note("drive"));
        assert!(!needs_remote_name_note("my_remote-1.bak"));
        assert!(needs_remote_name_note("my drive"));
        assert!(needs_remote_name_note("share+x"));
        assert!(needs_remote_name_note("mail@host"));
    }

    #[test]
    fn display_text_escapes_controls_and_truncates() {
        assert_eq!(display_text("ok\u{1b}[31mred"), "ok?[31mred");
        assert_eq!(display_text(&"a".repeat(200)).chars().count(), 200);
        let truncated = display_text(&"a".repeat(201));
        assert_eq!(truncated.chars().count(), 201);
        assert!(truncated.ends_with('…'));
    }
}
