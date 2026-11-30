use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use chrono::Datelike;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message};
use ureq::Agent;

use crate::api::Api;
use crate::config::{self, Config};
use crate::dates;
use crate::ui::{self, AppError, Result};

const CFT_VERSION: &str = "158.0.8127.36";
const CFT_URL: &str = "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.36/linux64/chrome-linux64.zip";
const CFT_SHA256: &str = "dba9cc838e1ce269c33ea68170881127bd15d078fc3ca5891c90802819a4d7c7";

fn err(message: impl Into<String>) -> AppError {
    AppError::general(message)
}

pub fn login(config: &Config) -> Result<()> {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err(err(
            "No graphical session detected. Use `timesheet login --cookie-file FILE` instead.",
        ));
    }

    let browser = resolve_browser()?;
    let mut session = ui::run_stage("Opening the browser…", |_| Session::launch(&browser))?;
    ui::hint("Sign in with 2FA; the window closes itself");

    let deadline = Instant::now() + Duration::from_secs(10 * 60);
    let year = dates::today().year();
    loop {
        if let Ok(header) = session.cookies() {
            if !header.is_empty() && Api::new(config, header.clone()).periods(year).is_ok_and(|p| !p.is_empty()) {
                config::save_cookie(&header)?;
                return Ok(());
            }
        }
        if session.exited() {
            return Err(err("The browser was closed before the session was ready."));
        }
        if Instant::now() >= deadline {
            return Err(err("No valid session was detected within 10 minutes."));
        }
        sleep(Duration::from_secs(2));
    }
}

fn resolve_browser() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("TIMESHEET_BROWSER") {
        let path = PathBuf::from(path);
        if is_executable(&path) {
            return Ok(path);
        }
        return Err(err(format!("Not an executable: {}", path.display())));
    }
    if let Some(path) = find_system_browser() {
        return Ok(path);
    }
    if let Some(path) = cached_cft() {
        return Ok(path);
    }
    ui::run_stage("Downloading the browser…", |p| download_cft(p))?;
    cached_cft().ok_or_else(|| err("The download finished but the browser was not found."))
}

fn find_system_browser() -> Option<PathBuf> {
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
        "microsoft-edge",
    ];
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in names {
                let candidate = dir.join(name);
                if is_executable(&candidate) && !is_sandboxed(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    [
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/opt/google/chrome/chrome",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| is_executable(path) && !is_sandboxed(path))
}

fn is_sandboxed(path: &Path) -> bool {
    let path = path.to_string_lossy();
    path.contains("/snap/") || path.contains("/flatpak/") || path.contains("/var/lib/flatpak/")
}

fn is_executable(path: &Path) -> bool {
    path.is_file()
        && path
            .metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| err("HOME is not set"))
}

fn data_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("TIMESHEET_DATA_DIR") {
        return Ok(PathBuf::from(path));
    }
    Ok(home()?.join(".local").join("share").join("timesheet"))
}

fn cft_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("chrome").join(CFT_VERSION))
}

fn cached_cft() -> Option<PathBuf> {
    let path = cft_dir().ok()?.join("chrome-linux64").join("chrome");
    is_executable(&path).then_some(path)
}

fn download_cft(stage: &ui::Stage) -> Result<()> {
    let dir = cft_dir()?;
    if cached_cft().is_some() {
        return Ok(());
    }
    fs::create_dir_all(&dir).map_err(|e| err(e.to_string()))?;

    let zip_path = dir.join("chrome-linux64.zip.part");
    download(CFT_URL, &zip_path, stage)?;

    let actual = sha256_file(&zip_path)?;
    if actual != CFT_SHA256 {
        let _ = fs::remove_file(&zip_path);
        return Err(err(format!(
            "Invalid browser checksum (expected {CFT_SHA256}, got {actual})"
        )));
    }

    let file = File::open(&zip_path).map_err(|e| err(e.to_string()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| err(format!("Invalid zip: {e}")))?;
    archive
        .extract(&dir)
        .map_err(|e| err(format!("Could not extract the browser: {e}")))?;
    let _ = fs::remove_file(&zip_path);

    let chrome = dir.join("chrome-linux64").join("chrome");
    if !chrome.is_file() {
        return Err(err("The extraction did not produce a browser binary."));
    }
    for name in [
        "chrome",
        "chrome_crashpad_handler",
        "chrome_sandbox",
        "chrome-wrapper",
    ] {
        let path = dir.join("chrome-linux64").join(name);
        if path.is_file() {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .map_err(|e| err(e.to_string()))?;
        }
    }
    Ok(())
}

fn download(url: &str, path: &Path, stage: &ui::Stage) -> Result<()> {
    let agent = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(900)))
        .build()
        .new_agent();
    let response = agent
        .get(url)
        .call()
        .map_err(|e| AppError::Network(e.to_string()))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);

    let mut body = response.into_body().into_reader();
    let mut file = File::create(path).map_err(|e| err(e.to_string()))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut written = 0u64;
    let mut last_report = Instant::now();
    loop {
        let read = body.read(&mut buffer).map_err(|e| AppError::Network(e.to_string()))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| err(e.to_string()))?;
        written += read as u64;
        if last_report.elapsed() >= Duration::from_millis(200) {
            progress(stage, written, total);
            last_report = Instant::now();
        }
    }
    progress(stage, written, total);
    Ok(())
}

fn progress(stage: &ui::Stage, done: u64, total: u64) {
    let text = if total > 0 {
        format!("{}%", done.saturating_mul(100) / total)
    } else {
        format!("{} MB", done / 1_000_000)
    };
    stage.label(&format!("Downloading the browser… ({text})"));
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|e| err(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| err(e.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn parse_active_port(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse().ok()?;
    let path = lines.next()?.trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some((port, path))
    }
}

struct Session {
    child: Child,
    profile: PathBuf,
    port: u16,
    ws_path: String,
    log: PathBuf,
}

impl Session {
    fn launch(browser: &Path) -> Result<Self> {
        let profile = profile()?;
        fs::create_dir_all(&profile).map_err(|e| err(e.to_string()))?;
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o700))
            .map_err(|e| err(e.to_string()))?;
        let crash_dir = profile.join("crash");
        fs::create_dir_all(&crash_dir).map_err(|e| err(e.to_string()))?;

        let log_path = profile.join("chrome.log");
        let log = File::create(&log_path).map_err(|e| err(e.to_string()))?;
        let child = Command::new(browser)
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--remote-debugging-port=0")
            .arg("--restore-last-session")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-component-update")
            .arg("--disable-sync")
            .arg("--disable-default-apps")
            .arg("--disable-breakpad")
            .arg("--disable-crash-reporter")
            .arg(format!("--crash-dumps-dir={}", crash_dir.display()))
            .arg("--disable-features=Translate,MediaRouter")
            .arg("--disable-search-engine-choice-screen")
            .arg("--password-store=basic")
            .arg("--start-maximized")
            .arg(config::LOGIN_URL)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()
            .map_err(|e| err(format!("Could not open the browser: {e}")))?;

        let mut session = Self {
            child,
            profile,
            port: 0,
            ws_path: String::new(),
            log: log_path,
        };
        session.wait_devtools()?;
        Ok(session)
    }

    fn wait_devtools(&mut self) -> Result<()> {
        let port_file = self.profile.join("DevToolsActivePort");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(text) = fs::read_to_string(&port_file) {
                if let Some((port, path)) = parse_active_port(&text) {
                    self.port = port;
                    self.ws_path = path;
                    return Ok(());
                }
            }
            if let Some(status) = self.child.try_wait().map_err(|e| err(e.to_string()))? {
                return Err(self.launch_error(format!("The browser exited during startup ({status})")));
            }
            if Instant::now() >= deadline {
                return Err(self.launch_error("The browser did not expose DevTools in time".into()));
            }
            sleep(Duration::from_millis(150));
        }
    }

    fn launch_error(&self, message: String) -> AppError {
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let detail: Vec<&str> = log
            .lines()
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(2)
            .collect();
        if detail.is_empty() {
            err(message)
        } else {
            err(format!(
                "{message} · {}",
                detail.into_iter().rev().collect::<Vec<_>>().join(" ")
            ))
        }
    }

    fn cookies(&self) -> Result<String> {
        let value = self.cdp("Storage.getCookies", json!({}))?;
        let cookies = value
            .get("result")
            .and_then(|result| result.get("cookies"))
            .and_then(|cookies| cookies.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(cookie_header(&cookies))
    }

    fn cdp(&self, method: &str, params: Value) -> Result<Value> {
        let url = format!("ws://127.0.0.1:{}{}", self.port, self.ws_path);
        let (mut socket, _) =
            connect(url).map_err(|e| err(format!("Could not connect to the browser: {e}")))?;
        if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
        }
        let request = json!({ "id": 1, "method": method, "params": params });
        socket
            .send(Message::text(request.to_string()))
            .map_err(|e| err(format!("Could not query the browser: {e}")))?;

        loop {
            match socket.read() {
                Ok(Message::Text(text)) => {
                    let value: Value = serde_json::from_str(text.as_str())
                        .map_err(|_| err("Unreadable browser response"))?;
                    if value.get("id").and_then(|id| id.as_i64()) != Some(1) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        return Err(err(format!("The browser rejected the query: {error}")));
                    }
                    return Ok(value);
                }
                Ok(Message::Close(_)) => return Err(err("The browser closed the connection")),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(Value::Null);
                }
                Err(e) => return Err(err(format!("Browser connection: {e}"))),
            }
        }
    }

    fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    fn close(&mut self) {
        if self.port > 0 {
            let url = format!("ws://127.0.0.1:{}{}", self.port, self.ws_path);
            if let Ok((mut socket, _)) = connect(url) {
                let _ = socket.send(Message::text(r#"{"id":99,"method":"Browser.close"}"#));
                let _ = socket.flush();
            }
        }
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

fn profile() -> Result<PathBuf> {
    let dir = config::dir()?.join("browser");
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| err(e.to_string()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| err(e.to_string()))?;
    }
    for name in [
        "SingletonLock",
        "SingletonSocket",
        "SingletonCookie",
        "DevToolsActivePort",
    ] {
        let path = dir.join(name);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(dir)
}

fn relevant_domain(domain: &str) -> bool {
    let host = "iengage.coforge.com";
    let domain = domain.trim_start_matches('.');
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

fn cookie_header(cookies: &[Value]) -> String {
    cookies
        .iter()
        .filter_map(|cookie| {
            let name = cookie.get("name")?.as_str()?;
            let value = cookie.get("value")?.as_str()?;
            let domain = cookie.get("domain")?.as_str()?;
            if value.is_empty() || !relevant_domain(domain) {
                return None;
            }
            Some(format!("{name}={value}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devtools_active_port() {
        assert_eq!(
            parse_active_port("39415\n/devtools/browser/abc-123\n"),
            Some((39415, "/devtools/browser/abc-123".to_string()))
        );
        assert_eq!(parse_active_port("nope"), None);
    }

    #[test]
    fn filters_cookie_domains() {
        assert!(relevant_domain("iengage.coforge.com"));
        assert!(relevant_domain(".coforge.com"));
        assert!(!relevant_domain(".google.com"));
        assert!(!relevant_domain("iengageauth.coforge.com"));
    }

    #[test]
    fn builds_cookie_header() {
        let cookies = vec![
            json!({"name": "a", "value": "1", "domain": ".iengage.coforge.com"}),
            json!({"name": "b", "value": "2", "domain": ".coforge.com"}),
            json!({"name": "c", "value": "3", "domain": ".google.com"}),
        ];
        assert_eq!(cookie_header(&cookies), "a=1; b=2");
    }
}
