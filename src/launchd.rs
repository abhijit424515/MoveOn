use crate::util;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const LABEL: &str = "local.moveon";
const SKILL_MD: &str = include_str!("../plugin/skills/move-on/SKILL.md");

fn plist_path() -> PathBuf {
    util::home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn env_entries(port: u16) -> String {
    let mut vars = vec![("MOVEON_PORT".to_string(), port.to_string())];
    for name in ["MOVEON_DB", "MOVEON_KEEP_HOURS"] {
        if let Some(v) = util::env_nonempty(name) {
            vars.push((name.to_string(), v));
        }
    }
    vars.iter()
        .map(|(k, v)| {
            format!(
                "    <key>{}</key><string>{}</string>\n",
                xml_escape(k),
                xml_escape(v)
            )
        })
        .collect()
}

fn plist(exe: &Path, port: u16, log: &Path) -> String {
    let exe = xml_escape(&exe.to_string_lossy());
    let log = xml_escape(&log.to_string_lossy());
    let env = env_entries(port);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>serve</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

fn launchctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("launchctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
}

fn bootout() {
    let _ = launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
}

pub fn port() -> u16 {
    util::env_nonempty("MOVEON_PORT")
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(7777)
}

fn install_server() -> Result<(), Box<dyn Error>> {
    let exe = std::env::current_exe()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let data_dir = util::home().join(".local/share/moveon");
    std::fs::create_dir_all(&data_dir)?;
    let path = plist_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, plist(&exe, port(), &data_dir.join("server.log")))?;
    bootout();
    let plist_arg = path.to_string_lossy().into_owned();
    let mut last_err = String::new();
    for _ in 0..10 {
        let out = launchctl(&["bootstrap", &domain(), &plist_arg])?;
        if out.status.success() {
            println!(
                "server: {} (launchd {LABEL}) on http://127.0.0.1:{}",
                path.display(),
                port()
            );
            return Ok(());
        }
        last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        thread::sleep(Duration::from_millis(500));
    }
    Err(format!("launchctl bootstrap failed: {last_err}").into())
}

fn install_skill(skills_dir: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let dir = skills_dir
        .or_else(|| {
            util::env_nonempty("CLAUDE_CONFIG_DIR").map(|d| PathBuf::from(d).join("skills"))
        })
        .unwrap_or_else(|| util::home().join(".claude/skills"))
        .join("move-on");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("SKILL.md");
    std::fs::write(&file, SKILL_MD)?;
    println!("skill: {}", file.display());
    Ok(())
}

pub fn install(skills_dir: Option<PathBuf>, skill_only: bool) -> Result<(), Box<dyn Error>> {
    if !skill_only {
        install_server()?;
    }
    if skill_only || skills_dir.is_some() {
        install_skill(skills_dir)?;
    }
    Ok(())
}

pub fn uninstall() -> Result<(), Box<dyn Error>> {
    bootout();
    let path = plist_path();
    match std::fs::remove_file(&path) {
        Ok(()) => println!("removed {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("no launchd agent installed")
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn open(profile: &str) -> Result<(), Box<dyn Error>> {
    let url = format!("http://127.0.0.1:{}/{profile}", port());
    let status = Command::new("open").arg(&url).status()?;
    if !status.success() {
        return Err(format!("open {url} failed").into());
    }
    Ok(())
}
