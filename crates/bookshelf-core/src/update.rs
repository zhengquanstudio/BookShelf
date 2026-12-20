//! 检查 GitHub 最新正式 Release。
//!
//! 约束（0.1.81 S3）：
//! - 不依赖 PAT，只用公开 API；设置 User-Agent 与超时；
//! - tag 兼容历史中文命名（`书格-BookShelf-v0.1.80`）与 `v0.1.81`；
//! - 只做检查与展示，不自动下载、不自动安装；
//! - 网络失败 / 限流 / 没有正式 Release 都返回可读的真实原因。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::io::Read;
use std::time::Duration;

/// GitHub 仓库（与安装包发布页一致）。
pub const REPO: &str = "zhengquanstudio/BookShelf";
/// 发布页主页，供「打开发布页」使用。
pub const RELEASES_PAGE: &str = "https://github.com/zhengquanstudio/BookShelf/releases";

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: i64,
    pub download_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReleaseInfo {
    pub tag: String,
    /// 归一化后的版本号，如 `0.1.81`
    pub version: String,
    pub name: String,
    pub html_url: String,
    pub notes: String,
    pub published_at: String,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateStatus {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    /// 最新 Release 页面地址（扁平字段，供关于页直接使用）
    pub url: String,
    /// 最新 Release 更新说明摘要（已截断）
    pub notes: String,
    pub release: ReleaseInfo,
    /// 从 assets 里挑出的 Windows 安装包（没有则为 None）
    pub asset: Option<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct RawAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    download_count: i64,
}

#[derive(Debug, Deserialize)]
struct RawRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

/// 从 tag 提取版本号；兼容 `v0.1.81`、`书格-BookShelf-v0.1.80`、`0.1.81`。
pub fn version_from_tag(tag: &str) -> Option<String> {
    let trimmed = tag.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    // 优先取最后一个「v 后紧跟数字」的位置，避免前缀里的字母干扰
    let start = (0..bytes.len())
        .rev()
        .find(|&i| {
            (bytes[i] == b'v' || bytes[i] == b'V')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
        })
        .map(|i| i + 1)
        .or_else(|| {
            trimmed
                .char_indices()
                .find(|(_, c)| c.is_ascii_digit())
                .map(|(i, _)| i)
        })?;
    let mut out = String::new();
    for c in trimmed[start..].chars() {
        if c.is_ascii_digit() {
            out.push(c);
        } else if c == '.' {
            out.push('.');
        } else {
            break;
        }
    }
    let out = out.trim_matches('.').to_string();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 解析成三段数字；缺的后缀按 0 补，非数字返回 None。
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next().unwrap_or(core);
    let mut it = core.split('.');
    let major: u64 = it.next()?.trim().parse().ok()?;
    let minor: u64 = it.next().unwrap_or("0").trim().parse().ok()?;
    let patch: u64 = it.next().unwrap_or("0").trim().parse().ok()?;
    Some((major, minor, patch))
}

pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_version(a)?.cmp(&parse_version(b)?))
}

/// 只认 Windows 安装包：`.exe` 且名字里带 setup / installer / nsis。
pub fn is_windows_installer(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.ends_with(".exe") && (n.contains("setup") || n.contains("installer") || n.contains("nsis"))
}

/// 从资产里挑 Windows 安装包；优先 x64 / amd64，其次按文件名稳定排序。
pub fn pick_windows_asset(assets: &[ReleaseAsset]) -> Option<ReleaseAsset> {
    let mut list: Vec<&ReleaseAsset> = assets
        .iter()
        .filter(|a| is_windows_installer(&a.name))
        .collect();
    list.sort_by(|a, b| {
        let an = a.name.to_ascii_lowercase();
        let bn = b.name.to_ascii_lowercase();
        fn rank(n: &str) -> u8 {
            if n.contains("x64") || n.contains("amd64") || n.contains("x86_64") {
                0
            } else if n.contains("arm64") || n.contains("aarch64") {
                2
            } else {
                1
            }
        }
        rank(&an).cmp(&rank(&bn)).then_with(|| an.cmp(&bn))
    });
    list.first().map(|a| (*a).clone())
}

/// 纯函数：把 GitHub 的 release JSON 解析成 ReleaseInfo。
pub fn parse_release_json(text: &str) -> Result<ReleaseInfo> {
    let raw: RawRelease = serde_json::from_str(text).context("GitHub 返回的 Release 格式不认识")?;
    if raw.draft {
        bail!("最新 Release 还是草稿，尚未公开");
    }
    let version = version_from_tag(&raw.tag_name)
        .with_context(|| format!("无法从 tag 解析版本号：{}", raw.tag_name))?;
    let notes = if raw.body.chars().count() > 4000 {
        format!("{}…", raw.body.chars().take(4000).collect::<String>())
    } else {
        raw.body
    };
    Ok(ReleaseInfo {
        tag: raw.tag_name,
        version,
        name: raw.name,
        html_url: raw.html_url,
        notes,
        published_at: raw.published_at,
        prerelease: raw.prerelease,
        assets: raw
            .assets
            .into_iter()
            .map(|a| ReleaseAsset {
                name: a.name,
                url: a.browser_download_url,
                size: a.size,
                download_count: a.download_count,
            })
            .collect(),
    })
}

fn http_get(url: &str, timeout_secs: u64) -> Result<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(timeout_secs.clamp(3, 60)))
        .user_agent(concat!(
            "BookShelf/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/zhengquanstudio/BookShelf)"
        ))
        .build();
    let resp = match agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => bail!("GitHub 上还没有正式 Release"),
        Err(ureq::Error::Status(403, _)) | Err(ureq::Error::Status(429, _)) => {
            bail!("GitHub 接口限流或拒绝访问，请稍后再试")
        }
        Err(ureq::Error::Status(code, _)) => bail!("GitHub 返回 HTTP {code}"),
        Err(e) => bail!("连不上 GitHub：{e}"),
    };
    let max = crate::limits::MAX_HTTP_BODY_BYTES;
    if let Some(len) = resp
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok())
    {
        if len > max {
            bail!("Release 响应体过大（{len} 字节）");
        }
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take(max + 1)
        .read_to_end(&mut buf)
        .context("读 GitHub 响应失败")?;
    if buf.len() as u64 > max {
        bail!("Release 响应体超过上限");
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// 请求最新正式 Release（`/releases/latest` 本身不含 draft / prerelease）。
pub fn latest_release(repo: &str, timeout_secs: u64) -> Result<ReleaseInfo> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let text = http_get(&url, timeout_secs)?;
    parse_release_json(&text)
}

/// 结合当前版本给出检查结果。
pub fn check(current: &str, repo: &str, timeout_secs: u64) -> Result<UpdateStatus> {
    let release = latest_release(repo, timeout_secs)?;
    let has_update = match (parse_version(&release.version), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    };
    let asset = pick_windows_asset(&release.assets);
    Ok(UpdateStatus {
        current: current.to_string(),
        latest: release.version.clone(),
        has_update,
        url: release.html_url.clone(),
        notes: release.notes.clone(),
        release,
        asset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            url: format!("https://github.com/x/{name}"),
            size: 1,
            download_count: 0,
        }
    }

    #[test]
    fn version_from_historical_and_plain_tags() {
        assert_eq!(
            version_from_tag("书格-BookShelf-v0.1.80").as_deref(),
            Some("0.1.80")
        );
        assert_eq!(version_from_tag("v0.1.81").as_deref(), Some("0.1.81"));
        assert_eq!(version_from_tag("0.1.81").as_deref(), Some("0.1.81"));
        assert_eq!(
            version_from_tag("BookShelf-v0.2.0-beta.1").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(version_from_tag("no-version"), None);
    }

    #[test]
    fn compare_handles_missing_segments_and_ordering() {
        assert_eq!(compare("0.1.9", "0.1.10"), Some(Ordering::Less));
        assert_eq!(compare("v0.1.81", "0.1.80"), Some(Ordering::Greater));
        assert_eq!(compare("0.1", "0.1.0"), Some(Ordering::Equal));
        assert_eq!(compare("bad", "0.1.0"), None);
    }

    #[test]
    fn windows_installer_filter_prefers_x64() {
        let assets = vec![
            asset("BookShelf_0.1.81_arm64-setup.exe"),
            asset("BookShelf_0.1.81_x64-setup.exe"),
            asset("BookShelf_0.1.81_x64.msi"),
            asset("source.tar.gz"),
        ];
        let picked = pick_windows_asset(&assets).unwrap();
        assert_eq!(picked.name, "BookShelf_0.1.81_x64-setup.exe");
        assert!(is_windows_installer("BookShelf_0.1.81_x64-setup.exe"));
        assert!(!is_windows_installer("BookShelf_0.1.81_x64.zip"));
        assert!(pick_windows_asset(&[asset("readme.txt")]).is_none());
    }

    #[test]
    fn parse_release_json_maps_assets_and_truncates_notes() {
        let body = "x".repeat(4100);
        let text = serde_json::json!({
            "tag_name": "书格-BookShelf-v0.1.81",
            "name": "书格 BookShelf v0.1.81",
            "html_url": "https://github.com/zhengquanstudio/BookShelf/releases/tag/x",
            "body": body,
            "published_at": "2026-12-09T00:00:00Z",
            "prerelease": false,
            "draft": false,
            "assets": [{
                "name": "BookShelf_0.1.81_x64-setup.exe",
                "browser_download_url": "https://github.com/zhengquanstudio/BookShelf/releases/download/x/setup.exe",
                "size": 123,
                "download_count": 7
            }]
        })
        .to_string();
        let info = parse_release_json(&text).unwrap();
        assert_eq!(info.version, "0.1.81");
        assert_eq!(info.assets.len(), 1);
        assert!(info.assets[0].url.ends_with("setup.exe"));
        assert!(info.notes.chars().count() <= 4001);
        assert!(pick_windows_asset(&info.assets).is_some());
    }

    #[test]
    fn draft_release_and_bad_tag_are_rejected() {
        let draft = serde_json::json!({"tag_name":"v0.1.81","draft":true}).to_string();
        assert!(parse_release_json(&draft).is_err());
        let bad = serde_json::json!({"tag_name":"latest"}).to_string();
        assert!(parse_release_json(&bad).is_err());
    }
}
