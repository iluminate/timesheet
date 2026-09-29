use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ui::{AppError, Result};

pub const DEFAULT_BASE: &str = "https://iengage.coforge.com/ess2/Timesheet/TimesheetHandler";
pub const LOGIN_URL: &str = "https://iengage.coforge.com/ess2/login";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub emp_code: String,
    pub project_code: String,
    pub hours_per_day: f64,
    pub activity_code: String,
    pub category_code: String,
    pub shift_code: String,
    pub base_url: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            emp_code: String::new(),
            project_code: String::new(),
            hours_per_day: 8.0,
            activity_code: "1".into(),
            category_code: "1".into(),
            shift_code: "0".into(),
            base_url: DEFAULT_BASE.into(),
        }
    }
}

pub fn dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("TIMESHEET_HOME") {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").ok_or_else(|| AppError::general("HOME is not set"))?;
    Ok(PathBuf::from(home).join(".config").join("timesheet"))
}

fn path(name: &str) -> Result<PathBuf> {
    Ok(dir()?.join(name))
}

pub fn ensure_dir() -> Result<()> {
    let dir = dir()?;
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| AppError::general(e.to_string()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| AppError::general(e.to_string()))?;
    }
    Ok(())
}

fn write_private(file: &Path, data: &str) -> Result<()> {
    ensure_dir()?;
    fs::write(file, data).map_err(|e| AppError::general(e.to_string()))?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o600))
        .map_err(|e| AppError::general(e.to_string()))?;
    Ok(())
}

impl Config {
    pub fn exists() -> bool {
        path("config.json").map(|p| p.exists()).unwrap_or(false)
    }

    pub fn load() -> Result<Self> {
        let file = path("config.json")?;
        let raw = fs::read_to_string(&file).map_err(|_| {
            AppError::usage(
                "missing configuration",
                "config.json was not found.",
                "timesheet init",
            )
        })?;
        serde_json::from_str(&raw)
            .map_err(|e| AppError::general(format!("invalid config.json: {e}")))
    }

    pub fn save(&self) -> Result<PathBuf> {
        let file = path("config.json")?;
        write_private(
            &file,
            &format!("{}\n", serde_json::to_string_pretty(self).unwrap()),
        )?;
        Ok(file)
    }
}

/// First useful line of cookie.txt, without the "Cookie:" prefix.
pub fn load_cookie() -> Result<String> {
    let file = path("cookie.txt")?;
    let raw = fs::read_to_string(&file).map_err(|_| {
        AppError::usage(
            "session not found",
            "cookie.txt was not found.",
            "timesheet login",
        )
    })?;
    let line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or_else(|| {
            AppError::usage(
                "cookie.txt is empty",
                "No session is saved.",
                "timesheet login",
            )
        })?;
    let cookie = line
        .strip_prefix("Cookie:")
        .or_else(|| line.strip_prefix("cookie:"))
        .unwrap_or(line)
        .trim()
        .to_string();
    if cookie.is_empty() {
        return Err(AppError::usage(
            "cookie.txt is empty",
            "No session is saved.",
            "timesheet login",
        ));
    }
    Ok(cookie)
}

pub fn save_cookie(cookie: &str) -> Result<()> {
    let file = path("cookie.txt")?;
    let tmp = file.with_extension("txt.tmp");
    write_private(&tmp, &format!("{cookie}\n"))?;
    fs::rename(&tmp, &file).map_err(|e| AppError::general(e.to_string()))
}

/// Write history; never breaks the command if it cannot be written.
pub fn record(entry: Value) {
    if let Ok(file) = path("state.json") {
        let mut state: Vec<Value> = fs::read_to_string(&file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut item = json!({ "ts": chrono::Local::now().to_rfc3339() });
        if let (Some(object), Some(entry)) = (item.as_object_mut(), entry.as_object()) {
            for (key, value) in entry {
                object.insert(key.clone(), value.clone());
            }
        }
        state.push(item);
        let _ = write_private(
            &file,
            &format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
        );
    }
}

pub fn pretty(file: &Path) -> String {
    let text = file.display().to_string();
    std::env::var("HOME")
        .ok()
        .map(|home| text.replace(&home, "~"))
        .unwrap_or(text)
}
