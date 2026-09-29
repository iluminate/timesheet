use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use ureq::Agent;

use crate::config::Config;
use crate::dates;
use crate::ui::{warn, AppError, Result};

const ORIGIN: &str = "https://iengage.coforge.com";
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const RETRIES: [u64; 2] = [3, 12];

#[derive(Clone, Debug)]
pub struct Period {
    pub start_api: String,
    pub end_api: String,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

#[derive(Clone)]
pub struct Api {
    agent: Agent,
    base: String,
    cookie: String,
    emp: String,
    catalog: Arc<Mutex<HashMap<i32, Vec<Period>>>>,
}

impl Api {
    pub fn new(config: &Config, cookie: String) -> Self {
        let agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(UA)
            .build()
            .new_agent();
        Self {
            agent,
            base: config.base_url.trim_end_matches('/').to_string(),
            cookie,
            emp: config.emp_code.clone(),
            catalog: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn request(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}/{}", self.base, path);
        let payload = body.to_string();
        let mut response = self
            .agent
            .post(&url)
            .header("accept", "application/json, text/javascript, */*; q=0.01")
            .header("accept-language", "es-419,es;q=0.9")
            .header("content-type", "application/json; charset=UTF-8")
            .header("cookie", &self.cookie)
            .header("origin", ORIGIN)
            .header("referer", format!("{ORIGIN}/"))
            .header("x-requested-with", "XMLHttpRequest")
            .send(&payload)
            .map_err(|e| AppError::Network(e.to_string()))?;

        let status = response.status().as_u16();
        let header = |name: &str| -> String {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        };
        let content_type = header("content-type");
        if (300..400).contains(&status) {
            return Err(AppError::Session(format!(
                "redirect {status} {}",
                header("location")
            )));
        }
        if !content_type.contains("application/json") {
            return Err(AppError::Session(format!(
                "non-JSON response (HTTP {status})"
            )));
        }
        if status >= 400 {
            return Err(AppError::general(format!("{path}: HTTP {status}")));
        }
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| AppError::Network(e.to_string()))?;
        let json: Value = serde_json::from_str(&text)
            .map_err(|_| AppError::Session(format!("{path}: unreadable response")))?;
        let code = json.get("StatusCode").and_then(|v| v.as_i64()).unwrap_or(0);
        if code >= 400 {
            let detail = ["Exception", "ErrorMsg"]
                .iter()
                .find_map(|k| json.get(*k).and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_string();
            return Err(AppError::Session(detail));
        }
        if json.get("Result").is_none() {
            let detail = json
                .get("Exception")
                .and_then(Value::as_str)
                .unwrap_or("response without Result");
            return Err(AppError::Session(detail.trim().to_string()));
        }
        Ok(json)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let mut attempt = 0;
        loop {
            match self.request(path, body) {
                Err(AppError::Network(detail)) if attempt < RETRIES.len() => {
                    let wait = RETRIES[attempt];
                    warn(&format!(
                        "connection lost ({detail}); retry {} in {wait}s",
                        attempt + 1
                    ));
                    sleep(Duration::from_secs(wait));
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    pub fn periods(&self, year: i32) -> Result<Vec<Period>> {
        {
            let cache = self
                .catalog
                .lock()
                .map_err(|_| AppError::general("period cache unavailable"))?;
            if let Some(found) = cache.get(&year) {
                return Ok(found.clone());
            }
        }
        let out = self.post(
            "BindControls",
            &json!({
                "_InputData": { "Type": 1, "Year": year.to_string() }
            }),
        )?;
        let rows = out
            .get("Result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut result = Vec::new();
        for row in rows {
            if !row
                .get("SearchText")
                .and_then(Value::as_str)
                .map(|v| v.trim().eq_ignore_ascii_case("WEEKS"))
                .unwrap_or(false)
            {
                continue;
            }
            let value = row.get("Value").and_then(Value::as_str).unwrap_or("");
            let parts: Vec<&str> = value.split(" - ").map(str::trim).collect();
            if parts.len() != 2 {
                continue;
            }
            if let (Ok(start), Ok(end)) = (dates::from_api(parts[0]), dates::from_api(parts[1])) {
                result.push(Period {
                    start_api: parts[0].to_string(),
                    end_api: parts[1].to_string(),
                    start,
                    end,
                });
            }
        }
        let mut cache = self
            .catalog
            .lock()
            .map_err(|_| AppError::general("period cache unavailable"))?;
        cache.insert(year, result.clone());
        Ok(result)
    }

    pub fn current_period(&self, date: NaiveDate) -> Result<Period> {
        for year in [date.year(), date.year() - 1, date.year() + 1] {
            for period in self.periods(year)? {
                if date >= period.start && date <= period.end {
                    return Ok(period);
                }
            }
        }
        Err(AppError::general(format!(
            "no period found for {}",
            dates::ymd(date)
        )))
    }

    /// `current`, ISO or iEngage date -> period containing it.
    pub fn resolve(&self, value: &str, today: NaiveDate) -> Result<Period> {
        let value = value.trim();
        if ["current", "now", "today", ".", "-0"].contains(&value.to_lowercase().as_str()) {
            return self.current_period(today);
        }
        let date = dates::parse_any(value).map_err(|_| {
            AppError::usage(
                format!("invalid period: {value:?}"),
                "Use an ISO date or the iEngage form date.",
                "Example: timesheet status 2026-11-01",
            )
        })?;
        self.current_period(date)
    }

    pub fn employee(&self, period: &Period) -> Result<Value> {
        let out = self.post(
            "GetEmpDetails",
            &json!({
                "_InputData": {
                    "Type": 2, "StartDate": period.start_api,
                    "EndDate": period.end_api, "EmpCode": self.emp
                }
            }),
        )?;
        out.get("Result")
            .and_then(Value::as_array)
            .and_then(|rows| rows.first())
            .cloned()
            .ok_or_else(|| AppError::general("the server returned no employee data"))
    }

    pub fn days(&self, period: &Period) -> Result<Vec<Value>> {
        let out = self.post("GetMyTimesheetList", &json!({
            "_InputData": { "Type": 3, "StartDate": period.start_api, "EndDate": period.end_api }
        }))?;
        Ok(out
            .get("Result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn grid(&self, period: &Period) -> Result<Vec<Value>> {
        let out = self.post("GetEmployeeTimesheetData", &json!({
            "_InputData": { "Type": 4, "StartDate": period.start_api, "EndDate": period.end_api }
        }))?;
        Ok(out
            .get("Result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn persist(&self, entries: &[Value], action: &str) -> Result<()> {
        let out = self.post(
            "SubmitTimesheetDetails",
            &json!({
                "_submitData": entries,
                "_actionType": action,
                "_actionTakenBy": "User",
                "_actionTakenFrom": "Web"
            }),
        )?;
        let output = out
            .get("Result")
            .and_then(Value::as_array)
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("OUTPUT"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_uppercase();
        if output != "SUCCESS" {
            return Err(AppError::general(format!(
                "{action} was not confirmed by the server (OUTPUT={}).",
                if output.is_empty() { "empty" } else { &output }
            )));
        }
        Ok(())
    }
}

/// Periods before the given one, newest first.
pub fn previous(
    api: &Api,
    current: &Period,
    today: NaiveDate,
    count: usize,
) -> Result<Vec<Period>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut all = Vec::new();
    for year in [today.year() - 1, today.year()] {
        for period in api.periods(year)? {
            if !all.iter().any(|p: &Period| p.start_api == period.start_api) {
                all.push(period);
            }
        }
    }
    all.sort_by_key(|p| p.start);
    let Some(index) = all.iter().position(|p| p.start_api == current.start_api) else {
        return Ok(Vec::new());
    };
    let start = index.saturating_sub(count);
    Ok(all[start..index].iter().rev().cloned().collect())
}
