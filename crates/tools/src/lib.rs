//! Downloading and pinning tools: GitHub releases or plain URLs, verified
//! by SHA-256, recorded in `tools.lock`, kept per version in
//! `home\.cache\tools\<name>\<version>\` so rollback is instant.

use globset::GlobBuilder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use invoke_core::Home;
use invoke_core::tools::{Lock, LockEntry, Source, Tool, resolve, version_dir};

pub struct ToolStatus {
    pub name: String,
    pub source: String,
    pub version: Option<String>,
    pub path: Result<PathBuf, String>,
}

pub fn list(home: &Home) -> Vec<ToolStatus> {
    home.tools
        .values()
        .map(|t| ToolStatus {
            name: t.name.clone(),
            source: match &t.source {
                Source::System => "system".into(),
                Source::GitHub { repo, .. } => format!("github {repo}"),
                Source::Url { .. } => "url".into(),
            },
            version: home.lock.tools.get(&t.name).map(|e| e.version.clone()),
            path: resolve(t, &home.lock, &home.root, &home.vars),
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

#[derive(Debug, Deserialize, Clone)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    size: u64,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .user_agent("invoke-tools")
        .build()
        .into()
}

fn get_release(repo: &str, tag: Option<&str>) -> Result<Release, String> {
    let url = match tag {
        Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };
    let mut req = agent().get(&url).header("Accept", "application/vnd.github+json");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        req = req.header("Authorization", &format!("Bearer {token}"));
    }
    let mut resp = req.call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => format!("{repo}: no such release"),
        ureq::Error::StatusCode(403) => "GitHub's rate limit was hit; try again later or set GITHUB_TOKEN".to_string(),
        other => format!("{repo}: {other}"),
    })?;
    resp.body_mut().read_json::<Release>().map_err(|e| format!("{repo}: unexpected reply from GitHub: {e}"))
}

/// The newest release, or with `tag_pattern` the newest whose tag matches.
fn newest_release(repo: &str, tag_pattern: Option<&str>) -> Result<Release, String> {
    let Some(pattern) = tag_pattern else { return get_release(repo, None) };
    let glob = GlobBuilder::new(pattern).build().map_err(|e| e.to_string())?.compile_matcher();
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    let mut req = agent().get(&url).header("Accept", "application/vnd.github+json");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        req = req.header("Authorization", &format!("Bearer {token}"));
    }
    let mut resp = req.call().map_err(|e| format!("{repo}: {e}"))?;
    let releases: Vec<Release> = resp.body_mut().read_json().map_err(|e| format!("{repo}: unexpected reply from GitHub: {e}"))?;
    releases
        .into_iter()
        .find(|r| !r.draft && !r.prerelease && glob.is_match(&r.tag_name))
        .ok_or_else(|| format!("{repo}: no release with a tag matching “{pattern}”"))
}

/// The asset matching `pattern`; when several match, the highest name wins.
fn pick_asset(release: &Release, pattern: &str) -> Result<Asset, String> {
    let glob = GlobBuilder::new(pattern).case_insensitive(true).build().map_err(|e| e.to_string())?.compile_matcher();
    let mut matches: Vec<&Asset> = release.assets.iter().filter(|a| glob.is_match(&a.name)).collect();
    matches.sort_by(|a, b| b.name.cmp(&a.name));
    matches.first().map(|a| (*a).clone()).ok_or_else(|| {
        let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).take(12).collect();
        format!("no asset matching “{pattern}” in {}. Assets: {}", release.tag_name, names.join(", "))
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Stream `url` into `dest`, returning its SHA-256.
fn download(url: &str, dest: &Path, size: u64, log: &mut dyn FnMut(&str)) -> Result<String, String> {
    let mut resp = agent().get(url).call().map_err(|e| format!("download failed: {e}"))?;
    let mut reader = resp.body_mut().as_reader();
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0u64;
    let mut next_report = 0.25f64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("download failed: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        total += n as u64;
        if size > 0 && total as f64 / size as f64 >= next_report {
            log(&format!("    {:.0}% of {:.1} MB", next_report * 100.0, size as f64 / 1e6));
            next_report += 0.25;
        }
    }
    Ok(hex(&hasher.finalize()))
}

fn extract_zip(archive: &Path, into: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("not a valid zip: {e}"))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = into.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn files_under(dir: &Path, base: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            files_under(&p, base, out);
        } else if let Ok(rel) = p.strip_prefix(base) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Find the program inside an extracted download.
fn find_exe(dir: &Path, exe: &str) -> Result<String, String> {
    let pattern = exe.replace('\\', "/");
    let glob =
        GlobBuilder::new(&pattern).case_insensitive(true).literal_separator(false).build().map_err(|e| e.to_string())?.compile_matcher();
    let mut files = Vec::new();
    files_under(dir, dir, &mut files);
    files.sort();
    // An exact relative path, a glob, or just a file name anywhere inside.
    let file_name = Path::new(&pattern).file_name().map(|n| n.to_string_lossy().to_lowercase());
    files
        .iter()
        .find(|f| glob.is_match(f.as_str()))
        .or_else(|| files.iter().find(|f| Some(Path::new(f).file_name().unwrap().to_string_lossy().to_lowercase()) == file_name))
        .map(|f| f.replace('/', "\\"))
        .ok_or_else(|| format!("{exe} isn't in the download"))
}

fn sanitize_version(v: &str) -> String {
    v.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
}

/// Download `asset` as `version` of `tool` and return its lock entry.
#[allow(clippy::too_many_arguments)]
fn install(
    home: &Home,
    tool: &Tool,
    version: &str,
    url: &str,
    asset_name: &str,
    size: u64,
    expected: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<LockEntry, String> {
    let version = sanitize_version(version);
    let dir = version_dir(&home.root, &tool.name, &version);
    let staging = dir.with_extension("part");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    log(&format!("  {} {version}: downloading {asset_name}", tool.name));
    let download_path = staging.join(asset_name);
    let sha = download(url, &download_path, size, log)?;
    if let Some(expected) = expected
        && !expected.eq_ignore_ascii_case(&sha)
    {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{} {version}: SHA-256 mismatch (expected {expected}, got {sha}); nothing was installed", tool.name));
    }
    let exe = if asset_name.to_lowercase().ends_with(".zip") {
        extract_zip(&download_path, &staging)?;
        let _ = std::fs::remove_file(&download_path);
        find_exe(&staging, &tool.exe)?
    } else {
        let name = Path::new(&tool.exe.replace('/', "\\"))
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| asset_name.to_string());
        if name != asset_name {
            std::fs::rename(&download_path, staging.join(&name)).map_err(|e| e.to_string())?;
        }
        name
    };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&staging, &dir).map_err(|e| format!("couldn't move the download into place: {e}"))?;
    log(&format!("  ✓ {} {version} → {}", tool.name, invoke_core::paths::tilde(&dir.join(&exe).to_string_lossy())));
    Ok(LockEntry { version, asset: asset_name.to_string(), sha256: sha, exe, previous: None, checked: Some(invoke_core::history::now()) })
}

fn managed<'a>(home: &'a Home, only: Option<&str>) -> Result<Vec<&'a Tool>, String> {
    let tools: Vec<&Tool> =
        home.tools.values().filter(|t| t.source.managed()).filter(|t| only.is_none_or(|o| t.name.eq_ignore_ascii_case(o))).collect();
    if let Some(o) = only
        && tools.is_empty()
    {
        return Err(match home.tools.get(o) {
            Some(_) => format!("{o} has source = \"system\"; Invoke doesn't download it"),
            None => format!("there's no tools\\{o}.toml"),
        });
    }
    Ok(tools)
}

fn write_lock(home: &Home, lock: &Lock) -> Result<(), String> {
    lock.write(&home.root.join("tools.lock")).map_err(|e| format!("couldn't write tools.lock: {e}"))
}

/// Install what tools.lock lists; lock and install tools that aren't locked.
pub fn sync(home: &Home, only: Option<&str>, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut lock = home.lock.clone();
    let mut errors = Vec::new();
    for tool in managed(home, only)? {
        let result = (|| -> Result<(), String> {
            match (lock.tools.get(&tool.name).cloned(), &tool.source) {
                (Some(entry), _) if version_dir(&home.root, &tool.name, &entry.version).join(&entry.exe).is_file() => {
                    log(&format!("  ✓ {} {} is installed", tool.name, entry.version));
                    Ok(())
                }
                (Some(entry), Source::GitHub { repo, .. }) => {
                    let release = get_release(repo, Some(&entry.version))?;
                    let asset = release
                        .assets
                        .iter()
                        .find(|a| a.name == entry.asset)
                        .cloned()
                        .ok_or_else(|| format!("{} {} no longer has {}", repo, entry.version, entry.asset))?;
                    let mut fresh = install(
                        home,
                        tool,
                        &entry.version,
                        &asset.browser_download_url,
                        &asset.name,
                        asset.size,
                        Some(&entry.sha256),
                        log,
                    )?;
                    fresh.previous = entry.previous;
                    lock.tools.insert(tool.name.clone(), fresh);
                    Ok(())
                }
                (entry, Source::Url { url, sha256 }) => {
                    let version = sha256.chars().take(12).collect::<String>();
                    let name = url.rsplit('/').next().unwrap_or("download").split('?').next().unwrap_or("download").to_string();
                    let mut fresh = install(home, tool, &version, url, &name, 0, Some(sha256), log)?;
                    fresh.previous = entry.and_then(|e| e.previous);
                    lock.tools.insert(tool.name.clone(), fresh);
                    Ok(())
                }
                (None, Source::GitHub { repo, asset, tag }) => {
                    let release = newest_release(repo, tag.as_deref())?;
                    let a = pick_asset(&release, asset)?;
                    let expected = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_string);
                    let fresh = install(home, tool, &release.tag_name, &a.browser_download_url, &a.name, a.size, expected.as_deref(), log)?;
                    lock.tools.insert(tool.name.clone(), fresh);
                    Ok(())
                }
                (_, Source::System) => Ok(()),
            }
        })();
        if let Err(e) = result {
            log(&format!("  ✗ {}: {e}", tool.name));
            errors.push(tool.name.clone());
        }
        write_lock(home, &lock)?;
    }
    if errors.is_empty() { Ok(()) } else { Err(format!("couldn't sync {}", errors.join(", "))) }
}

/// Move tools to their newest release.
pub fn update(home: &Home, only: Option<&str>, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut lock = home.lock.clone();
    let mut errors = Vec::new();
    for tool in managed(home, only)? {
        let Source::GitHub { repo, asset, tag } = &tool.source else {
            log(&format!("  {} comes from a fixed URL; change it in tools\\{}.toml", tool.name, tool.name));
            continue;
        };
        let result = (|| -> Result<(), String> {
            let release = newest_release(repo, tag.as_deref())?;
            let current = lock.tools.get(&tool.name).cloned();
            if let Some(c) = &current
                && c.version == sanitize_version(&release.tag_name)
                && version_dir(&home.root, &tool.name, &c.version).join(&c.exe).is_file()
            {
                log(&format!("  ✓ {} {} is the newest", tool.name, c.version));
                if let Some(e) = lock.tools.get_mut(&tool.name) {
                    e.checked = Some(invoke_core::history::now());
                }
                return Ok(());
            }
            let a = pick_asset(&release, asset)?;
            let expected = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_string);
            let mut fresh = install(home, tool, &release.tag_name, &a.browser_download_url, &a.name, a.size, expected.as_deref(), log)?;
            if let Some(mut old) = current {
                log(&format!("    {} → {}", old.version, fresh.version));
                old.previous = None;
                fresh.previous = Some(Box::new(old));
            }
            lock.tools.insert(tool.name.clone(), fresh);
            Ok(())
        })();
        if let Err(e) = result {
            log(&format!("  ✗ {}: {e}", tool.name));
            errors.push(tool.name.clone());
        }
        write_lock(home, &lock)?;
    }
    if errors.is_empty() { Ok(()) } else { Err(format!("couldn't update {}", errors.join(", "))) }
}

/// Swap a tool's current and previous versions.
pub fn rollback(home: &Home, name: &str, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut lock = home.lock.clone();
    let current = lock.tools.get(name).cloned().ok_or_else(|| format!("{name} isn't in tools.lock"))?;
    let Some(previous) = current.previous.clone() else {
        return Err(format!("{name} has no previous version to go back to"));
    };
    let mut previous = *previous;
    if !version_dir(&home.root, name, &previous.version).join(&previous.exe).is_file() {
        return Err(format!("{name} {} is no longer on disk", previous.version));
    }
    let mut now_previous = current;
    now_previous.previous = None;
    log(&format!("  {name}: {} → {}", now_previous.version, previous.version));
    previous.previous = Some(Box::new(now_previous));
    lock.tools.insert(name.to_string(), previous);
    write_lock(home, &lock)
}

/// Write `tools\<name>.toml` for a GitHub-released tool.
pub fn add(root: &Path, name: &str, github: &str, asset: &str, exe: Option<&str>) -> Result<(), String> {
    let path = root.join("tools").join(format!("{name}.toml"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let exe = exe.unwrap_or(asset);
    let text = format!("exe    = '{exe}'\nsource = {{ github = \"{github}\", asset = \"{asset}\" }}\nupdate = \"weekly\"\n");
    std::fs::write(&path, text).map_err(|e| e.to_string())
}

pub struct DoctorResult {
    pub name: String,
    pub result: Result<String, String>,
}

/// Run each tool's version check (10 seconds at most).
pub fn doctor(home: &Home) -> Vec<DoctorResult> {
    use std::os::windows::process::CommandExt;
    home.tools
        .values()
        .map(|t| {
            let result = resolve(t, &home.lock, &home.root, &home.vars).and_then(|exe| {
                if t.version_args.is_empty() {
                    return Ok(invoke_core::paths::tilde(&exe.to_string_lossy()));
                }
                let mut child = std::process::Command::new(&exe)
                    .args(&t.version_args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .creation_flags(0x0800_0000)
                    .spawn()
                    .map_err(|e| format!("{}: {e}", exe.display()))?;
                let start = std::time::Instant::now();
                loop {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    if start.elapsed() > Duration::from_secs(10) {
                        let _ = child.kill();
                        return Err("didn't answer within 10 seconds".into());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                let out = child.wait_with_output().map_err(|e| e.to_string())?;
                let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
                let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
                Ok(format!("{}  ({})", invoke_core::text::truncate(&first, 60), invoke_core::paths::tilde(&exe.to_string_lossy())))
            });
            DoctorResult { name: t.name.clone(), result }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(names: &[&str]) -> Release {
        Release {
            draft: false,
            prerelease: false,
            tag_name: "v1".into(),
            assets: names
                .iter()
                .map(|n| Asset { name: n.to_string(), browser_download_url: String::new(), digest: None, size: 0 })
                .collect(),
        }
    }

    #[test]
    fn picks_highest_matching_asset() {
        let r = release(&[
            "ffmpeg-n7.1-latest-win64-gpl-7.1.zip",
            "ffmpeg-n8.0-latest-win64-gpl-8.0.zip",
            "ffmpeg-n8.0-latest-win64-gpl-shared-8.0.zip",
            "ffmpeg-n8.0-latest-linux64-gpl-8.0.tar.xz",
        ]);
        assert_eq!(pick_asset(&r, "ffmpeg-n*-win64-gpl-[0-9]*.zip").unwrap().name, "ffmpeg-n8.0-latest-win64-gpl-8.0.zip");
        assert!(pick_asset(&r, "nothing*").is_err());
    }

    #[test]
    fn finds_exe_in_extracted_folder() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("ffmpeg-n8.0").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("ffmpeg.exe"), b"x").unwrap();
        std::fs::write(bin.join("ffprobe.exe"), b"x").unwrap();
        assert_eq!(find_exe(dir.path(), r"*\bin\ffmpeg.exe").unwrap(), r"ffmpeg-n8.0\bin\ffmpeg.exe");
        assert_eq!(find_exe(dir.path(), "ffprobe.exe").unwrap(), r"ffmpeg-n8.0\bin\ffprobe.exe");
    }

    #[test]
    fn sha256_hex() {
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(hex(&h.finalize()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
