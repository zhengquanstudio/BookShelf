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
//! bookshelf-cli cover <file> [--cache <dir>] [--out <file.jpg>]
//! bookshelf-cli cat   <file> <href> [--chars N]
//! bookshelf-cli res   <file> <href> [--out <file>]
//! bookshelf-cli render <file> <href> [--prefix P] [--out <file>]
//! bookshelf-cli renderall <file> [--limit N]
//! ```

use anyhow::{anyhow, bail, Result};
use bookshelf_core::book::image_ext;
use bookshelf_core::{
    batch, book::EpubBook, db, hash, parser, scan, thumb as thumb_mod, CoverCache, ThumbCache,
    DEFAULT_THUMB_H, DEFAULT_THUMB_W,
};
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
        "cover" => cmd_cover(&args[1..]),
        "cat" => cmd_cat(&args[1..]),
        "res" => cmd_res(&args[1..]),
        "render" => cmd_render(&args[1..]),
        "renderall" => cmd_renderall(&args[1..]),
        "cfi" => cmd_cfi(&args[1..]),
        "thumb" => cmd_thumb(&args[1..]),
        "thumbs" => cmd_thumbs(&args[1..]),
        "facets" => cmd_facets(&args[1..]),
        "query" => cmd_query(&args[1..]),
        "detail" => cmd_detail(&args[1..]),
        "batch" => cmd_batch(&args[1..]),
        "preview" => cmd_preview(&args[1..]),
        "import" => cmd_import(&args[1..]),
        "rescan" => cmd_rescan(&args[1..]),
        "normalize" => cmd_normalize(&args[1..]),
        "clean" => cmd_clean(&args[1..]),
        "fetch" => cmd_fetch(&args[1..]),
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
    println!(
        "  bookshelf-cli cover <file> [--cache D] [--out F]  取封面字节（可落缓存/落指定文件）"
    );
    println!("  bookshelf-cli cat <file> <href> [--chars N]       取章节正文，输出摘要与前 N 字");
    println!("  bookshelf-cli res <file> <href> [--out F]         取任意资源字节");
    println!("  bookshelf-cli render <file> <href> [--prefix P] [--out F]  取已改写引用的章节正文");
    println!("  bookshelf-cli renderall <file> [--limit N]          渲染全书章节并计时");
    println!("  bookshelf-cli cfi parse|gen|index ...              CFI 解析 / 生成 / 章节对齐");
    println!("  bookshelf-cli thumb <file> [--dir D] [--size 256x384]  单本封面缩略图");
    println!("  bookshelf-cli thumbs <dir> [--out-dir D] [--limit N]    批量缩略图");
    println!(
        "  bookshelf-cli detail <library.db> [--key H]             单本完整元数据（详情面板同源）"
    );
    println!("  bookshelf-cli facets <library.db> [--root DIR]          左栏分类聚合（作者/系列/标签/文件夹）");
    println!("  bookshelf-cli query <library.db> [--root DIR] [--author A] [--folder D] [--series S] [--tag T] [--limit N]  按分类筛书");
    println!(
        "  bookshelf-cli rescan <library.db> <dir> [--apply]        增量重扫（未变的书不重读）"
    );
    println!(
        "  bookshelf-cli normalize <library.db> [--apply]           作者/系列归一（默认只出报告）"
    );
    println!("  bookshelf-cli clean <library.db> [--apply]               ISBN 归一 + 文件名补字段（默认只出报告）");
    println!("  bookshelf-cli fetch <title> [--author A] [--isbn X] [--sources douban,crossref] [--apply DB --key H]  在线元数据检索");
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
            "--keep-temp" => opts.skip_temp = false,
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
        None => bail!("用法: bookshelf-cli parse <file> [--all]"),
    };
    let show_all = args.iter().any(|a| a == "--all");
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
    let mut summary = summary;
    if show_all {
        summary["chapters_list"] = serde_json::json!(manifest.chapters);
        summary["resources_list"] = serde_json::json!(manifest.resources);
    }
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

// ---------------------------------------------------------------- 分类导航（左栏数据）

fn cmd_facets(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli facets <library.db> [--root DIR]"),
    };
    let root = arg_value(args, "--root");
    let conn = db::open_readonly(path)?;
    let fs = db::facets(&conn, root.as_deref())?;
    println!("{}", serde_json::to_string_pretty(&fs)?);
    Ok(())
}

fn cmd_query(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli query <library.db> [--root DIR] [--author 名字] [--folder DIR] [--series 名] [--tag 名] [--limit N]"),
    };
    let f = db::BookFilter {
        root: arg_value(args, "--root"),
        author: arg_value(args, "--author"),
        folder: arg_value(args, "--folder"),
        series: arg_value(args, "--series"),
        tag: arg_value(args, "--tag"),
        q: arg_value(args, "--q"),
        ..Default::default()
    };
    let limit = arg_value(args, "--limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(-1);
    let conn = db::open_readonly(path)?;
    let rows = db::query_books(&conn, &f, limit)?;
    println!("命中 {} 本", rows.len());
    for r in rows.iter().take(20) {
        println!(
            "  {} | {} | {} | {}",
            r.title.as_deref().unwrap_or("(无标题)"),
            r.author_raw.as_deref().unwrap_or(""),
            r.format,
            r.file_path
        );
    }
    Ok(())
}

/// 批量操作验证：`batch <db> --action state --value finished --first N`。
fn cmd_batch(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli batch <library.db> --action state|fav|tag --value X [--first N | --keys a,b]"),
    };
    let action = arg_value(args, "--action").unwrap_or_else(|| "state".into());
    let value = arg_value(args, "--value").unwrap_or_default();
    let first = arg_value(args, "--first").and_then(|v| v.parse::<i64>().ok());
    let keys: Vec<String> = match arg_value(args, "--keys") {
        Some(list) => list.split(',').map(|s| s.trim().to_string()).collect(),
        None => {
            let probe = db::open_readonly(path)?;
            let rows = db::query_books(&probe, &db::BookFilter::default(), first.unwrap_or(50))?;
            rows.into_iter().map(|r| r.quick_hash).collect()
        }
    };

    let mut conn = db::open_readwrite(path)?;
    let t = std::time::Instant::now();
    match action.as_str() {
        "state" => {
            let snaps = batch::snapshot(&conn, &keys)?;
            let out = batch::set_read_state(&mut conn, &keys, &value)?;
            println!(
                "{}（{} ms，快照 {} 本）",
                out.message,
                t.elapsed().as_millis(),
                snaps.len()
            );
            let undo = batch::restore(&mut conn, &snaps)?;
            println!("撤销：{}", undo.message);
        }
        "fav" => {
            let v = value != "0" && value != "false";
            let snaps = batch::snapshot(&conn, &keys)?;
            let out = batch::set_favorite(&mut conn, &keys, v)?;
            println!("{}（{} ms）", out.message, t.elapsed().as_millis());
            let undo = batch::restore(&mut conn, &snaps)?;
            println!("撤销：{}", undo.message);
        }
        "tag" => {
            let snaps = batch::snapshot(&conn, &keys)?;
            let out = batch::add_tags(&mut conn, &keys, &value)?;
            println!("{}（{} ms）", out.message, t.elapsed().as_millis());
            let undo = batch::restore(&mut conn, &snaps)?;
            println!("撤销：{}", undo.message);
        }
        other => bail!("未知批量动作: {other}"),
    }
    Ok(())
}

/// 详情面板取数：`detail <db> --key <quick_hash>`，不带 key 就取库里第一本。
fn cmd_detail(args: &[String]) -> Result<()> {
    let path = match args.first() {
        Some(p) => Path::new(p),
        None => bail!("用法: bookshelf-cli detail <library.db> [--key <quick_hash>]"),
    };
    let conn = db::open_readonly(path)?;
    let key = match arg_value(args, "--key") {
        Some(k) => k,
        None => {
            let rows = db::query_books(&conn, &db::BookFilter::default(), 1)?;
            match rows.first() {
                Some(r) => r.quick_hash.clone(),
                None => bail!("库里没有书"),
            }
        }
    };
    let t = std::time::Instant::now();
    match db::book_detail(&conn, &key)? {
        Some(d) => {
            println!("详情读取 {} ms", t.elapsed().as_millis());
            println!("  标题      {}", d.title.as_deref().unwrap_or("(无标题)"));
            println!("  副标题    {}", d.subtitle.as_deref().unwrap_or(""));
            println!("  作者      {}", d.author.as_deref().unwrap_or(""));
            println!(
                "  系列/卷  {} / {}",
                d.series.as_deref().unwrap_or("-"),
                d.volume.as_deref().unwrap_or("-")
            );
            println!(
                "  出版      {} {}",
                d.publisher.as_deref().unwrap_or("-"),
                d.publish_date.as_deref().unwrap_or("")
            );
            println!("  ISBN      {}", d.isbn.as_deref().unwrap_or("-"));
            println!(
                "  语言/页数 {} / {:?}",
                d.language.as_deref().unwrap_or("-"),
                d.page_count
            );
            println!("  格式/大小 {} / {} KB", d.format, d.file_size / 1024);
            println!("  状态      {} / 收藏 {}", d.read_state, d.favorite);
            println!("  标签      {:?}", d.tags);
            println!("  简介      {}", d.description.as_deref().unwrap_or("(空)"));
            println!("  路径      {}", d.file_path);
        }
        None => println!("库里没有 key = {key} 的书"),
    }
    Ok(())
}

/// 取 `--key value` 形式的参数值。
fn arg_value(args: &[String], key: &str) -> Option<String> {
    let pos = args.iter().position(|a| a == key)?;
    args.get(pos + 1).cloned()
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

/// 取封面：只报信息、或落缓存、或落指定文件。
fn cmd_cover(args: &[String]) -> Result<()> {
    let file = match args.first() {
        Some(f) => f.clone(),
        None => bail!("用法: bookshelf-cli cover <file> [--cache <dir>] [--out <file>]"),
    };
    let mut cache_dir: Option<String> = None;
    let mut out: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--cache" => {
                i += 1;
                cache_dir = args.get(i).cloned();
            }
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let path = Path::new(&file);
    let mut book = EpubBook::open(path)?;
    let cover_href = book.cover_href().map(|s| s.to_string());

    let Some(res) = book.read_cover()? else {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": file,
                "cover_href": cover_href,
                "has_cover": false,
            }))?
        );
        return Ok(());
    };

    let ext = image_ext(&res.media_type, &res.href);
    let mut report = serde_json::json!({
        "path": file,
        "cover_href": res.href,
        "media_type": res.media_type,
        "ext": ext,
        "bytes": res.bytes.len(),
        "has_cover": true,
    });

    if let Some(dir) = cache_dir {
        let key = hash::quick_hash(path)?;
        let (cache_path, hit) = CoverCache::new(&dir).store(&key, &ext, &res.bytes)?;
        report["cache"] = serde_json::json!({
            "dir": dir,
            "file": cache_path.display().to_string(),
            "hit": hit,
        });
    }
    if let Some(target) = out {
        std::fs::write(&target, &res.bytes)?;
        report["written"] = serde_json::json!(target);
    }

    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// 取一章正文：报长度与前若干字，不整本输出。
fn cmd_cat(args: &[String]) -> Result<()> {
    let (file, href) = match (args.first(), args.get(1)) {
        (Some(f), Some(h)) => (f.clone(), h.clone()),
        _ => bail!("用法: bookshelf-cli cat <file> <href> [--chars N]"),
    };
    let mut chars = 400usize;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--chars" => {
                i += 1;
                chars = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(400);
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let mut book = EpubBook::open(Path::new(&file))?;
    let source = book.read_chapter(&href)?;
    let preview: String = source
        .text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(chars)
        .collect();

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "request": href,
            "href": source.href,
            "fragment": source.fragment,
            "media_type": source.media_type,
            "chars": source.text.chars().count(),
            "bytes": source.text.len(),
            "preview": preview,
        }))?
    );
    Ok(())
}

/// 取任意资源字节（图片 / 字体 / CSS）。
fn cmd_res(args: &[String]) -> Result<()> {
    let (file, href) = match (args.first(), args.get(1)) {
        (Some(f), Some(h)) => (f.clone(), h.clone()),
        _ => bail!("用法: bookshelf-cli res <file> <href> [--out <file>]"),
    };
    let mut out: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let mut book = EpubBook::open(Path::new(&file))?;
    let res = book.read_resource(&href)?;
    let mut report = serde_json::json!({
        "request": href,
        "href": res.href,
        "media_type": res.media_type,
        "bytes": res.bytes.len(),
    });
    if let Some(target) = out {
        std::fs::write(&target, &res.bytes)?;
        report["written"] = serde_json::json!(target);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// 单本缩略图。
fn cmd_thumb(args: &[String]) -> Result<()> {
    let file = match args.first() {
        Some(f) => Path::new(f),
        None => bail!("用法: bookshelf-cli thumb <file> [--dir D] [--size 256x384] [--out F]"),
    };
    let mut dir: Option<String> = None;
    let mut size = (DEFAULT_THUMB_W, DEFAULT_THUMB_H);
    let mut out: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                i += 1;
                dir = args.get(i).cloned();
            }
            "--size" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    size = parse_size(v)?;
                }
            }
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let key = hash::quick_hash(file)?;
    let mut book = EpubBook::open(file)?;
    let started = std::time::Instant::now();
    let thumb = thumb_mod::thumb_for_book(&mut book, size.0, size.1)?;
    let Some((cover_href, bytes)) = thumb else {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "file": file.display().to_string(),
                "key": key,
                "cover": null,
                "note": "这本书没有封面（四级兜底都没找到）",
            }))?
        );
        return Ok(());
    };

    let mut report = serde_json::json!({
        "file": file.display().to_string(),
        "key": key,
        "cover_href": cover_href,
        "size": format!("{}x{}", size.0, size.1),
        "bytes": bytes.len(),
        "elapsed_ms": started.elapsed().as_millis(),
    });
    if let Some(d) = &dir {
        let cache = ThumbCache::new(d, size.0, size.1)?;
        let (path, fresh) = cache.ensure(
            &key,
            &book.read_cover()?.map(|c| c.bytes).unwrap_or_default(),
        )?;
        report["written"] = serde_json::json!(path.display().to_string());
        report["fresh"] = serde_json::json!(fresh);
    }
    if let Some(target) = out {
        std::fs::write(&target, &bytes)?;
        report["out"] = serde_json::json!(target);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// 批量：扫目录里所有受支持格式，逐本产出缩略图。
fn cmd_thumbs(args: &[String]) -> Result<()> {
    let root = match args.first() {
        Some(d) => Path::new(d),
        None => {
            bail!("用法: bookshelf-cli thumbs <dir> [--out-dir D] [--size 256x384] [--limit N]")
        }
    };
    let mut out_dir: Option<String> = None;
    let mut size = (DEFAULT_THUMB_W, DEFAULT_THUMB_H);
    let mut limit = usize::MAX;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" => {
                i += 1;
                out_dir = args.get(i).cloned();
            }
            "--size" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    size = parse_size(v)?;
                }
            }
            "--limit" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    limit = v.parse().unwrap_or(usize::MAX);
                }
            }
            "--verbose" => {}
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }
    let verbose = args.iter().any(|a| a == "--verbose");
    let dir = out_dir.unwrap_or_else(|| "_thumbs".to_string());
    let cache = ThumbCache::new(&dir, size.0, size.1)?;

    let started = std::time::Instant::now();
    let mut seen = 0usize;
    let mut made = 0usize;
    let mut cached = 0usize;
    let mut no_cover = 0usize;
    let mut failed = 0usize;
    let mut non_epub = 0usize;
    let mut bytes_out = 0usize;

    for entry in walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !bookshelf_core::SUPPORTED_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        if ext != "epub" {
            non_epub += 1;
            continue;
        }
        if seen >= limit {
            break;
        }
        seen += 1;
        let book_started = std::time::Instant::now();

        let key = match hash::quick_hash(path) {
            Ok(k) => k,
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        if cache.has(&key) {
            cached += 1;
            continue;
        }
        let mut book = match EpubBook::open(path) {
            Ok(b) => b,
            Err(_) => {
                failed += 1;
                if verbose {
                    eprintln!("[skip {seen}] 不是可读的 EPUB -> {}", path.display());
                }
                continue;
            }
        };
        let outcome = match thumb_mod::thumb_for_book(&mut book, size.0, size.1) {
            Ok(Some((_, bytes))) => match cache.store(&key, &bytes) {
                Ok(_) => {
                    made += 1;
                    bytes_out += bytes.len();
                    "made"
                }
                Err(_) => {
                    failed += 1;
                    "store_failed"
                }
            },
            Ok(None) => {
                no_cover += 1;
                "no_cover"
            }
            Err(_) => {
                failed += 1;
                "decode_failed"
            }
        };
        if verbose {
            eprintln!(
                "[{seen}] {} ms {} -> {}",
                book_started.elapsed().as_millis(),
                outcome,
                path.display()
            );
        }
    }

    let elapsed = started.elapsed();
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "root": root.display().to_string(),
            "out_dir": dir,
            "size": format!("{}x{}", size.0, size.1),
            "seen": seen,
            "made": made,
            "cached": cached,
            "no_cover": no_cover,
            "failed": failed,
            "skipped_non_epub": non_epub,
            "bytes_written": bytes_out,
            "elapsed_ms": elapsed.as_millis(),
            "ms_per_book": if seen > 0 { (elapsed.as_secs_f64() * 1000.0 / seen as f64 * 100.0).round() / 100.0 } else { 0.0 },
        }))?
    );
    Ok(())
}

/// 生成静态预览：书库页 + 阅读页，全部是本地文件，双击就能看。
///
/// 目的：在 Tauri 之前先用最便宜的方式验证"Rust 产出的东西在浏览器里长什么样"——
/// 封面网格、目录、正文排版、图片能否显示。同时验证协议 URL → 相对文件路径的映射。
fn cmd_preview(args: &[String]) -> Result<()> {
    let root = match args.first() {
        Some(d) => Path::new(d),
        None => bail!("用法: bookshelf-cli preview <dir> [--out D] [--limit N] [--size 256x384]"),
    };
    let mut out_dir = std::path::PathBuf::from("_preview");
    let mut limit = 24usize;
    let mut size = (DEFAULT_THUMB_W, DEFAULT_THUMB_H);
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    out_dir = std::path::PathBuf::from(v);
                }
            }
            "--limit" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    limit = v.parse().unwrap_or(limit);
                }
            }
            "--size" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    size = parse_size(v)?;
                }
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    std::fs::create_dir_all(&out_dir)?;
    let covers = out_dir.join("covers");
    std::fs::create_dir_all(&covers)?;
    let res_root = out_dir.join("res");
    std::fs::create_dir_all(&res_root)?;

    let mut cards: Vec<(String, String, String, String)> = Vec::new(); // (key, title, author, cover_rel)
                                                                       // (key, 书名, 作者, 封面相对路径) 与「第一本书的章节目录 + 资源」两团数据，
                                                                       // 结构太长，就地起别名，免得 clippy 每处都抱怨复杂类型。
    type ReaderBook = (String, String, Vec<(String, String, String)>);
    let mut reader_book: Option<ReaderBook> = None;

    let mut seen = 0usize;
    let mut failed = 0usize;
    for entry in walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if seen >= limit {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("epub"))
            .unwrap_or(true)
        {
            continue;
        }
        let manifest = match parser::default_registry().parse(path) {
            Ok(m) => m,
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        let key = match hash::quick_hash(path) {
            Ok(k) => k,
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        seen += 1;

        let title = manifest.metadata.title.clone().unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        let author = manifest.metadata.author_raw.clone().unwrap_or_default();

        // 封面
        let mut cover_rel = String::new();
        if let Ok(mut book) = EpubBook::open(path) {
            if let Ok(Some(cover)) = book.read_cover() {
                if let Ok(jpeg) = bookshelf_core::thumb::make_thumb(&cover.bytes, size.0, size.1) {
                    let name = format!("{key}.jpg");
                    let target = covers.join(&name);
                    if std::fs::write(&target, &jpeg).is_ok() {
                        cover_rel = format!("covers/{name}");
                    }
                }
            }
        }

        // 第一本书额外导出正文与资源，做阅读页
        if reader_book.is_none() && !manifest.chapters.is_empty() {
            if let Ok(mut book) = EpubBook::open(path) {
                let mut chapters = Vec::new();
                for (i, ch) in manifest.chapters.iter().enumerate() {
                    if chapters.len() >= 3 {
                        break;
                    }
                    let idx = i + 1;
                    let r = match book.read_chapter_for_render(&ch.href, "bookshelf://res/") {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                    // 跳过纯图片页（封面 / 插图页），只留真有文字的章节
                    if visible_text_len(&r.html) < 120 {
                        continue;
                    }
                    let book_res_dir = res_root.join(&key);
                    let mut exported = 0usize;
                    for rf in &r.refs {
                        if let Ok(res) = book.read_resource(rf) {
                            // refs 里的路径可能是百分号编码（协议回调的真实形态），
                            // 落盘要用解码后的名字，浏览器请求编码路径时才会命中。
                            let rel = url_decode(rf);
                            let target = book_res_dir.join(&rel);
                            if let Some(parent) = target.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if std::fs::write(&target, &res.bytes).is_ok() {
                                exported += 1;
                            }
                        }
                    }
                    // 协议 URL → 相对路径；章节文件放在输出根目录，故相对路径即 res/<key>/...
                    let html = r.html.replace("bookshelf://res/", &format!("res/{key}/"));
                    let chapter_rel = format!("chapter-{}.html", chapters.len() + 1);
                    let _ = std::fs::write(out_dir.join(&chapter_rel), html.as_bytes());
                    let title = ch
                        .title
                        .clone()
                        .unwrap_or_else(|| format!("未命名章节 #{idx}"));
                    chapters.push((
                        title,
                        chapter_rel,
                        format!("{} 个资源 / {} 字", exported, visible_text_len(&r.html)),
                    ));
                }
                if !chapters.is_empty() {
                    reader_book = Some((title.clone(), author.clone(), chapters));
                }
            }
        }

        cards.push((key, title, author, cover_rel));
    }

    // 书库页
    let mut grid = String::new();
    for (key, title, author, cover) in &cards {
        let img = if cover.is_empty() {
            "<div class=\"no-cover\">无封面</div>".to_string()
        } else {
            format!("<img src=\"{cover}\" alt=\"\" loading=\"lazy\">")
        };
        grid.push_str(&format!(
            "<a class=\"card\" href=\"{}\">{img}<div class=\"meta\"><div class=\"t\">{}</div><div class=\"a\">{}</div></div><div class=\"k\">{}</div></a>\n",
            if reader_book.is_some() { "reader.html" } else { "#" },
            html_escape(title),
            html_escape(author),
            &key[..8.min(key.len())],
        ));
    }
    let library_html = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<title>书格 · 预览</title>
<style>
body{{margin:0;background:#f4f2ee;font:14px/1.5 system-ui,"Microsoft YaHei",sans-serif;color:#2a2620}}
header{{padding:22px 32px 10px;display:flex;align-items:baseline;gap:12px}}
h1{{font-size:20px;margin:0;letter-spacing:.08em}}
.sub{{color:#8a8275;font-size:12px}}
.grid{{display:grid;grid-template-columns:repeat(auto-fill,minmax(180px,1fr));gap:22px;padding:18px 32px 48px}}
.card{{text-decoration:none;color:inherit;display:block}}
.card img,.no-cover{{width:100%;aspect-ratio:2/3;object-fit:cover;border-radius:6px;box-shadow:0 6px 18px rgba(40,30,10,.13);background:#e7e2d8}}
.no-cover{{display:flex;align-items:center;justify-content:center;color:#a09889}}
.meta{{padding-top:8px}}
.t{{font-size:13px;font-weight:600;line-height:1.35;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}}
.a{{font-size:11px;color:#8a8275;margin-top:3px}}
.k{{font-size:10px;color:#b8b0a2;margin-top:2px;font-family:ui-monospace,monospace}}
</style>
<header><h1>书格</h1><span class="sub">Rust 预览 · {count} 本 · 封面走 thumb，正文走 render</span></header>
<div class="grid">
{grid}</div></html>"#,
        count = cards.len(),
        grid = grid
    );
    std::fs::write(out_dir.join("index.html"), library_html)?;

    // 阅读页
    if let Some((title, author, chapters)) = &reader_book {
        let mut nav = String::new();
        let mut iframe_src = "";
        for (idx, (t, href, note)) in chapters.iter().enumerate() {
            if idx == 0 {
                iframe_src = href;
            }
            nav.push_str(&format!(
                "<li><a href=\"{href}\" target=\"view\">{}</a><span>{note}</span></li>\n",
                html_escape(t)
            ));
        }
        let reader_html = format!(
            r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<title>书格 · {title}</title>
<style>
body{{margin:0;background:#efece5;font:14px/1.6 system-ui,"Microsoft YaHei",sans-serif;color:#2a2620;display:flex;flex-direction:column;height:100vh}}
header{{padding:14px 24px;border-bottom:1px solid #ded8cc;display:flex;gap:14px;align-items:baseline}}
h1{{font-size:16px;margin:0}}
.a{{font-size:12px;color:#8a8275}}
.wrap{{flex:1;display:flex;min-height:0}}
nav{{width:260px;overflow:auto;border-right:1px solid #ded8cc;padding:12px 8px 40px}}
nav a{{display:block;padding:8px 12px;border-radius:6px;color:#403a30;text-decoration:none;font-size:13px}}
nav a:hover{{background:#e5dfd3}}
nav span{{display:block;font-size:10px;color:#a9a193;padding:0 12px 6px}}
iframe{{flex:1;border:0;background:#fff}}
.bar{{padding:6px 24px;font-size:11px;color:#8a8275;border-top:1px solid #ded8cc}}
</style>
<header><h1>{title}</h1><span class="a">{author}</span></header>
<div class="wrap"><nav>{nav}</nav><iframe name="view" src="{iframe_src}"></iframe></div>
<div class="bar">正文由 Rust read_chapter_for_render 产出；图片经 bookshelf://res/ 改写成相对路径后由浏览器直接读取</div>
</html>"#,
            title = html_escape(title),
            author = html_escape(author),
            nav = nav,
            iframe_src = iframe_src
        );
        std::fs::write(out_dir.join("reader.html"), reader_html)?;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "out": out_dir.display().to_string(),
            "library": out_dir.join("index.html").display().to_string(),
            "reader": reader_book.as_ref().map(|_| out_dir.join("reader.html").display().to_string()),
            "books": cards.len(),
            "with_cover": cards.iter().filter(|c| !c.3.is_empty()).count(),
            "failed": failed,
            "chapters_exported": reader_book.as_ref().map(|r| r.2.len()).unwrap_or(0),
        }))?
    );
    Ok(())
}

/// 百分号解码（只处理 %XX，不动 +），用于把协议 URL 还原成磁盘文件名。
fn url_decode(s: &str) -> String {
    let src = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            let hi = (src[i + 1] as char).to_digit(16);
            let lo = (src[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(src[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 粗略统计 HTML 里的可见文字量，用来区分"正文页"和"封面 / 插图页"。
fn visible_text_len(html: &str) -> usize {
    let mut out = 0usize;
    let mut in_tag = false;
    let mut skipping = 0usize; // 0 = 正常，1 = 在 script/style 内
    let mut tag = String::new();
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').to_ascii_lowercase();
                if t.starts_with("script") || t.starts_with("style") {
                    skipping = if tag.starts_with('/') { 0 } else { 1 };
                }
            }
            _ if in_tag => tag.push(ch),
            _ if skipping == 0 && !ch.is_whitespace() => {
                out += 1;
            }
            _ => {}
        }
    }
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 扫描目录并把结果写进 `books` 表（书架落库）。
///
/// 规则见 `db::upsert_books`：新书全量插，老书只更新指纹/大小/时间，
/// 已有元数据（尤其手工改过的书名作者）一律保留。
fn cmd_import(args: &[String]) -> Result<()> {
    let root = match args.first() {
        Some(r) => r.clone(),
        None => bail!(
            "用法: bookshelf-cli import <dir> --db <library.db> [--limit N] [--dry-run] [--min-size-kb N]"
        ),
    };
    let mut db_path: Option<String> = None;
    let mut limit = 0usize;
    let mut dry_run = false;
    let mut opts = scan::ScanOptions {
        min_size_kb: 0,
        ..Default::default()
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                i += 1;
                db_path = args.get(i).cloned();
            }
            "--limit" => {
                i += 1;
                limit = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            "--dry-run" => dry_run = true,
            "--min-size-kb" => {
                i += 1;
                opts.min_size_kb = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }
    let db_path = match db_path {
        Some(p) => p,
        None => bail!("必须用 --db 指定目标数据库（迁移期不要直接写 %APPDATA% 的正式库）"),
    };

    let summary = scan::scan_dir(Path::new(&root), &opts)?;
    let mut inputs = Vec::new();
    for entry in summary.entries.iter() {
        if entry.skip_reason.is_some() {
            continue;
        }
        if limit > 0 && inputs.len() >= limit {
            break;
        }
        let path = Path::new(&entry.path);
        let meta = parser::default_registry()
            .parse(path)
            .map(|m| m.metadata)
            .unwrap_or_default();
        inputs.push(db::BookInput {
            file_path: entry.path.clone(),
            quick_hash: entry.quick_hash.clone(),
            full_hash: None,
            file_size: entry.size as i64,
            file_mtime: Some(entry.mtime),
            format: entry.format.clone(),
            title: meta.title.clone(),
            subtitle: meta.subtitle.clone(),
            author_raw: meta.author_raw.clone(),
            translator: meta.translator.clone(),
            isbn: meta.isbn.clone(),
            publisher: meta.publisher.clone(),
            publish_date: meta.publish_date.clone(),
            language: meta.language.clone(),
            description: meta.description.clone(),
            cover_path: None,
            page_count: meta.page_count,
            meta_source: Some(
                meta.meta_source
                    .clone()
                    .unwrap_or_else(|| "embedded".to_string()),
            ),
            confidence: meta.confidence,
        });
    }

    if dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "dry_run": true,
                "db": db_path,
                "candidates": inputs.len(),
                "sample": inputs.iter().take(3).map(|b| serde_json::json!({
                    "title": b.title, "author": b.author_raw, "format": b.format
                })).collect::<Vec<_>>(),
            }))?
        );
        return Ok(());
    }

    let mut conn = db::open_readwrite(Path::new(&db_path))?;
    let version_before = db::schema_version(&conn)?;
    if version_before == 0 {
        db::init_schema(&conn)?;
    }
    let stats = db::upsert_books(&mut conn, &inputs)?;
    let report = db::inspect(Path::new(&db_path))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "db": db_path,
            "schema_version_before": version_before,
            "candidates": inputs.len(),
            "inserted": stats.inserted,
            "updated": stats.updated,
            "failed": stats.failed,
            "books_in_db": report.books,
            "integrity": report.integrity,
            "schema_version": report.schema_version,
        }))?
    );
    Ok(())
}

/// 增量重扫：库里已有的书只比 mtime + size，没变的不读内容、不算指纹；
/// 文件消失的标记成回收站（不删行）。`--apply` 才会真正写库。
fn cmd_normalize(args: &[String]) -> Result<()> {
    let db_path = match args.first() {
        Some(p) => p.clone(),
        None => bail!("用法: bookshelf-cli normalize <library.db> [--apply]"),
    };
    let apply = args.iter().any(|a| a == "--apply");
    let mut conn = db::open_readwrite(Path::new(&db_path))?;
    let t0 = std::time::Instant::now();
    let rep = bookshelf_core::normalize::normalize(&mut conn, apply)?;
    println!("归一用时 {} ms", t0.elapsed().as_millis());
    println!("{}", serde_json::to_string_pretty(&rep)?);
    Ok(())
}

fn cmd_clean(args: &[String]) -> Result<()> {
    let db_path = match args.first() {
        Some(p) => p.clone(),
        None => bail!("用法: bookshelf-cli clean <library.db> [--apply]"),
    };
    let apply = args.iter().any(|a| a == "--apply");
    let mut conn = db::open_readwrite(Path::new(&db_path))?;
    let t0 = std::time::Instant::now();
    let rep = bookshelf_core::cleanup::clean_library(&mut conn, apply)?;
    println!("清洗用时 {} ms", t0.elapsed().as_millis());
    println!("{}", serde_json::to_string_pretty(&rep)?);
    Ok(())
}

fn cmd_rescan(args: &[String]) -> Result<()> {
    let db_path = match args.first() {
        Some(p) => p.clone(),
        None => bail!("用法: bookshelf-cli rescan <library.db> <dir> [--apply]"),
    };
    let root = match args.get(1) {
        Some(r) => r.clone(),
        None => bail!("用法: bookshelf-cli rescan <library.db> <dir> [--apply]"),
    };
    let mut apply = false;
    for a in args.iter().skip(2) {
        match a.as_str() {
            "--apply" => apply = true,
            other => bail!("未知选项: {other}"),
        }
    }

    let t0 = std::time::Instant::now();
    let mut conn = db::open_readwrite(Path::new(&db_path))?;
    let known_rows = db::known_books(&conn, Some(&root))?;
    let known: std::collections::HashMap<String, scan::KnownEntry> = known_rows
        .into_iter()
        .map(|k| {
            (
                k.file_path,
                scan::KnownEntry {
                    size: k.file_size as u64,
                    mtime: k.file_mtime,
                    quick_hash: k.quick_hash,
                },
            )
        })
        .collect();
    let known_count = known.len();

    let opts = scan::ScanOptions {
        min_size_kb: 0,
        ..Default::default()
    };
    let inc = scan::scan_dir_incremental(Path::new(&root), &opts, &known)?;
    let ms_scan = t0.elapsed().as_millis();

    let mut inserted = 0;
    let mut updated = 0;
    let mut trashed = 0;
    if apply {
        let mut inputs = Vec::with_capacity(inc.added.len() + inc.changed.len());
        let tp = std::time::Instant::now();
        for entry in inc.added.iter().chain(inc.changed.iter()) {
            let meta = parser::default_registry()
                .parse(Path::new(&entry.path))
                .map(|m| m.metadata)
                .unwrap_or_default();
            inputs.push(db::BookInput {
                file_path: entry.path.clone(),
                quick_hash: entry.quick_hash.clone(),
                full_hash: None,
                file_size: entry.size as i64,
                file_mtime: Some(entry.mtime),
                format: entry.format.clone(),
                title: meta.title.clone(),
                subtitle: meta.subtitle.clone(),
                author_raw: meta.author_raw.clone(),
                translator: meta.translator.clone(),
                isbn: meta.isbn.clone(),
                publisher: meta.publisher.clone(),
                publish_date: meta.publish_date.clone(),
                language: meta.language.clone(),
                description: meta.description.clone(),
                cover_path: None,
                page_count: meta.page_count,
                meta_source: Some(
                    meta.meta_source
                        .clone()
                        .unwrap_or_else(|| "embedded".into()),
                ),
                confidence: meta.confidence,
            });
        }
        let stats = db::upsert_books(&mut conn, &inputs)?;
        inserted = stats.inserted;
        updated = stats.updated;
        trashed = db::mark_missing(&mut conn, &inc.removed)?;
        println!("解析 + 写库用时 {} ms", tp.elapsed().as_millis());
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "db": db_path,
            "root": root,
            "known_in_db": known_count,
            "scanned": inc.scanned,
            "hashed": inc.hashed,
            "unchanged": inc.unchanged,
            "added": inc.added.len(),
            "changed": inc.changed.len(),
            "removed": inc.removed.len(),
            "skipped": inc.skipped.len(),
            "skip_total": inc.skip_stats.total(),
            "skip_detail": inc.skip_stats.summary(),
            "scan_ms": ms_scan,
            "total_ms": t0.elapsed().as_millis(),
            "apply": apply,
            "inserted": inserted,
            "updated": updated,
            "trashed": trashed,
        }))?
    );
    Ok(())
}

fn parse_size(v: &str) -> Result<(u32, u32)> {
    let (w, h) = v
        .split_once('x')
        .or_else(|| v.split_once('X'))
        .ok_or_else(|| anyhow!("尺寸写法应为 256x384: {v}"))?;
    let w: u32 = w.trim().parse().map_err(|_| anyhow!("宽度不是数字: {v}"))?;
    let h: u32 = h.trim().parse().map_err(|_| anyhow!("高度不是数字: {v}"))?;
    if w < 16 || h < 16 {
        bail!("尺寸太小（最小 16x16）: {v}");
    }
    Ok((w, h))
}

/// CFI 自检：解析 / 生成 / 与书的章节表对齐。
fn cmd_cfi(args: &[String]) -> Result<()> {
    match args.first().map(|s| s.as_str()) {
        Some("parse") => {
            let raw = args
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("用法: bookshelf-cli cfi parse \"epubcfi(...)\""))?;
            let cfi = bookshelf_core::cfi::Cfi::parse(raw)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "input": raw,
                    "roundtrip": cfi.to_string(),
                    "spine_index": bookshelf_core::cfi::spine_index_of(&cfi),
                    "char_offset": cfi.char_offset(),
                    "element_path": cfi.element_path(),
                    "issues": bookshelf_core::cfi::validate(&cfi),
                }))?
            );
            Ok(())
        }
        Some("gen") => {
            let mut spine: Option<usize> = None;
            let mut steps: Vec<usize> = Vec::new();
            let mut offset: Option<usize> = None;
            let mut idref: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--spine" => {
                        i += 1;
                        spine = args.get(i).and_then(|v| v.parse().ok());
                    }
                    "--steps" => {
                        i += 1;
                        if let Some(v) = args.get(i) {
                            steps = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                        }
                    }
                    "--offset" => {
                        i += 1;
                        offset = args.get(i).and_then(|v| v.parse().ok());
                    }
                    "--idref" => {
                        i += 1;
                        idref = args.get(i).cloned();
                    }
                    other => anyhow::bail!("未知选项: {other}"),
                }
                i += 1;
            }
            let s = spine.ok_or_else(|| {
                anyhow::anyhow!("用法: bookshelf-cli cfi gen --spine N [--steps 2,4] [--offset K]")
            })?;
            let cfi = if steps.is_empty() {
                bookshelf_core::cfi::chapter_cfi(s, idref.as_deref())
            } else if let Some(off) = offset {
                bookshelf_core::cfi::point_cfi(s, &steps, off)
            } else {
                bookshelf_core::cfi::element_cfi(s, &steps)
            };
            println!("{}", cfi);
            Ok(())
        }
        Some("index") => {
            let file = args
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("用法: bookshelf-cli cfi index <file>"))?;
            let manifest = parser::default_registry().parse(Path::new(file))?;
            let rows: Vec<_> = manifest
                .chapters
                .iter()
                .enumerate()
                .map(|(i, ch)| {
                    serde_json::json!({
                        "spine_index": i,
                        "cfi": bookshelf_core::cfi::chapter_cfi(i, None),
                        "href": ch.href,
                        "title": ch.title,
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "path": manifest.path,
                    "chapters": manifest.chapters.len(),
                    "items": rows,
                }))?
            );
            Ok(())
        }
        _ => anyhow::bail!("用法: bookshelf-cli cfi parse|gen|index ..."),
    }
}

/// 一次性渲染全书章节，测真实阅读时的「进程内」开销。
fn cmd_renderall(args: &[String]) -> Result<()> {
    let file = match args.first() {
        Some(f) => Path::new(f),
        None => bail!("用法: bookshelf-cli renderall <file> [--limit N] [--prefix P]"),
    };
    let mut limit = usize::MAX;
    let mut prefix = bookshelf_core::DEFAULT_RES_PREFIX.to_string();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--limit" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    limit = v.parse().unwrap_or(usize::MAX);
                }
            }
            "--prefix" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    prefix = p.clone();
                }
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let manifest = parser::default_registry().parse(file)?;
    let mut book = EpubBook::open(file)?;
    let started = std::time::Instant::now();
    let mut done = 0;
    let mut refs = 0;
    let mut missing = 0;
    let mut bytes = 0;
    let mut fails = 0;
    for ch in manifest.chapters.iter().take(limit) {
        match book.read_chapter_for_render(&ch.href, &prefix) {
            Ok(r) => {
                done += 1;
                refs += r.refs.len();
                missing += r.missing.len();
                bytes += r.html.len();
            }
            Err(_) => fails += 1,
        }
    }
    let elapsed = started.elapsed();
    let per = if done > 0 {
        elapsed.as_secs_f64() * 1000.0 / done as f64
    } else {
        0.0
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "file": manifest.path,
            "chapters_total": manifest.chapters.len(),
            "rendered": done,
            "failed": fails,
            "refs": refs,
            "missing_refs": missing,
            "html_bytes": bytes,
            "elapsed_ms": elapsed.as_millis(),
            "ms_per_chapter": (per * 100.0).round() / 100.0,
        }))?
    );
    Ok(())
}

/// 取已改写引用的章节正文：验证相对路径是否真的变成了协议 URL。
fn cmd_render(args: &[String]) -> Result<()> {
    let (file, href) = match (args.first(), args.get(1)) {
        (Some(f), Some(h)) => (f.clone(), h.clone()),
        _ => bail!("用法: bookshelf-cli render <file> <href> [--prefix P] [--out <file>]"),
    };
    let mut prefix = bookshelf_core::DEFAULT_RES_PREFIX.to_string();
    let mut out: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--prefix" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    prefix = p.clone();
                }
            }
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            other => bail!("未知选项: {other}"),
        }
        i += 1;
    }

    let mut book = EpubBook::open(Path::new(&file))?;
    let ch = book.read_chapter_for_render(&href, &prefix)?;
    let missing = ch.missing.clone();
    let preview: String = ch
        .html
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(600)
        .collect();

    let mut report = serde_json::json!({
        "request": href,
        "href": ch.href,
        "fragment": ch.fragment,
        "prefix": prefix,
        "bytes": ch.html.len(),
        "refs": ch.refs.len(),
        "missing_refs": missing,
        "refs_sample": ch.refs.iter().take(8).collect::<Vec<_>>(),
        "preview": preview,
    });
    if let Some(target) = out {
        std::fs::write(&target, ch.html.as_bytes())?;
        report["written"] = serde_json::json!(target);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn cmd_fetch(args: &[String]) -> Result<()> {
    use bookshelf_core::meta_fetch::{fetch_all, FetchQuery, SourceId};

    let mut title = String::new();
    let mut author = None;
    let mut isbn = None;
    let mut sources: Vec<SourceId> = SourceId::all().to_vec();
    let mut apply_db: Option<String> = None;
    let mut key: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--author" => {
                i += 1;
                author = args.get(i).cloned();
            }
            "--isbn" => {
                i += 1;
                isbn = args.get(i).cloned();
            }
            "--sources" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    sources = v.split(',').filter_map(SourceId::parse).collect();
                }
            }
            "--apply" => {
                i += 1;
                apply_db = args.get(i).cloned();
            }
            "--key" => {
                i += 1;
                key = args.get(i).cloned();
            }
            other if !other.starts_with("--") => title = other.to_string(),
            other => bail!("未知参数: {other}"),
        }
        i += 1;
    }

    let q = FetchQuery {
        title,
        author,
        isbn,
    };
    let report = fetch_all(&q, &sources);
    if let (Some(db), Some(k), Some(best)) = (apply_db, key, report.candidates.first()) {
        let conn = db::open_readwrite(std::path::Path::new(&db))?;
        let n = db::apply_metadata(&conn, &k, best)?;
        eprintln!("已写回 {n} 行（{k}）");
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
