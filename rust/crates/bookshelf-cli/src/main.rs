//! 书格 Rust 命令行验证器（R0）。
//!
//! 存在的意义：在 Tauri 壳还没搭起来之前，用最小成本验证
//! 「扫描 → 指纹 → 解析 → 数据库兼容」这条链路是真的通的。
//!
//! 用法：
//! ```text
//! bookshelf-cli hash  <file>
//! bookshelf-cli scan  <dir> [--json] [--min-size-kb N] [--no-recursive] [--ext epub,txt]
//! bookshelf-cli parse <file>
//! bookshelf-cli db-check <path-to-library.db>
//! bookshelf-cli init-db <path-to-new.db>
//! ```

use anyhow::{bail, Result};
use bookshelf_core::{db, hash, parser, scan};
use std::path::Path;

fn main() {
    if let Err(err) = run() {
        eprintln!("错误: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return Ok(());
    }

    match args[0].as_str() {
        "hash" => cmd_hash(&args[1..]),
        "scan" => cmd_scan(&args[1..]),
        "parse" => cmd_parse(&args[1..]),
        "db-check" => cmd_db_check(&args[1..]),
        "init-db" => cmd_init_db(&args[1..]),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            bail!("未知命令: {other}")
        }
    }
}

fn print_usage() {
    println!("书格 Rust 核心 CLI（R0）");
    println!("  bookshelf-cli hash  <file>                 输出 quick_hash 与 full_md5");
    println!("  bookshelf-cli scan  <dir> [选项]           扫描目录，输出 JSON");
    println!("        --json              只输出 JSON（默认即为 JSON）");
    println!("        --min-size-kb N     最小体积，默认 50");
    println!("        --no-recursive      不递归");
    println!("        --ext epub,txt      限定扩展名");
    println!("  bookshelf-cli parse <file>                 解析单本书，输出归一化清单摘要");
    println!("  bookshelf-cli db-check <db>                只读检查现有库（版本/完整性/书籍数）");
    println!("  bookshelf-cli init-db <db>                 按 v5 结构新建空库");
}

fn cmd_hash(args: &[String]) -> Result<()> {
    let path = args.first().map(Path::new);
    let path = match path {
        Some(p) => p,
        None => bail!("用法: bookshelf-cli hash <file>"),
    };
    let quick = hash::quick_hash(path)?;
    let full = hash::full_md5(path)?;
    let report = serde_json::json!({
        "path": path.display().to_string(),
        "quick_hash": quick,
        "full_md5": full,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn cmd_scan(args: &[String]) -> Result<()> {
    let root = match args.first() {
        Some(r) => r.clone(),
        None => bail!("用法: bookshelf-cli scan <dir> [选项]"),
    };
    let mut opts = scan::ScanOptions::default();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {}
            "--no-recursive" => opts.recursive = false,
            "--min-size-kb" => {
                i += 1;
                opts.min_size_kb = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(50);
            }
            "--max-depth" => {
                i += 1;
                opts.max_depth = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(12);
            }
            "--ext" => {
                i += 1;
                if let Some(list) = args.get(i) {
                    opts.extensions = list
                        .split(',')
                        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let summary = scan::scan_dir(Path::new(&root), &opts)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

fn cmd_parse(args: &[String]) -> Result<()> {
    let file = match args.first() {
        Some(f) => Path::new(f),
        None => bail!("用法: bookshelf-cli parse <file>"),
    };
    let registry = parser::default_registry();
    let manifest = registry.parse(file)?;

    let summary = serde_json::json!({
        "format": manifest.format.as_str(),
        "path": manifest.path,
        "title": manifest.metadata.title,
        "author": manifest.metadata.author_raw,
        "isbn": manifest.metadata.isbn,
        "language": manifest.metadata.language,
        "publisher": manifest.metadata.publisher,
        "chapters": manifest.chapters.len(),
        "titled_chapters": manifest.chapters.iter().filter(|c| c.title.is_some()).count(),
        "toc_entries": manifest.toc.len(),
        "toc_kind": manifest.extra.get("toc_kind"),
        "resources": manifest.resources.len(),
        "cover": manifest.cover_href,
        "locator": format!("{:?}", manifest.locator_scheme),
        "warnings": manifest.warnings,
        "first_chapters": manifest.chapters.iter().take(3).collect::<Vec<_>>(),
        "first_toc": manifest.toc.iter().take(5).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

fn cmd_db_check(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli db-check <path-to-library.db>"),
    };
    let report = db::inspect(path)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.exists {
        bail!("数据库不存在: {}", path.display());
    }
    if report.schema_version != report.expected_version {
        eprintln!(
            "注意: schema 版本 {} 与期望 {} 不一致",
            report.schema_version, report.expected_version
        );
    }
    Ok(())
}

fn cmd_init_db(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli init-db <path-to-new.db>"),
    };
    if path.exists() {
        bail!("目标已存在，拒绝覆盖: {}", path.display());
    }
    let conn = db::open_readwrite(path)?;
    db::init_schema(&conn)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "created": path.display().to_string(),
            "schema_version": db::schema_version(&conn)?,
        }))?
    );
    Ok(())
}
