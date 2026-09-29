use chrono::NaiveDate;
use serde_json::{json, Value};

use crate::api::{Api, Period};
use crate::config::Config;
use crate::dates;
use crate::ui::{AppError, Result};

#[derive(Clone)]
pub struct Info {
    pub api: String,
    pub date: NaiveDate,
    pub day_id: i64,
    pub nonwrk: bool,
}

/// iEngage alternates between numbers and strings for these fields.
fn as_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .unwrap_or_else(|_| s.trim().parse::<f64>().unwrap_or(0.0) as i64),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn as_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "y" | "si" | "sí"
        ),
        _ => false,
    }
}

fn normalize_days(days: &[Value]) -> Vec<Info> {
    let mut info: Vec<Info> = days
        .iter()
        .filter_map(|d| {
            let api = d.get("StartDate")?.as_str()?.to_string();
            Some(Info {
                date: dates::from_api(&api).ok()?,
                api,
                day_id: as_int(d.get("DayID")),
                nonwrk: as_flag(d.get("EnblNonWRKDay")),
            })
        })
        .collect();
    info.sort_by_key(|d| d.date);
    info
}

pub(crate) fn ensure_days(days: &[Value], period: &Period) -> Result<()> {
    if days.is_empty() {
        return Err(AppError::general(format!(
            "iEngage returned no days for {} - {} · open the period in the web app or run timesheet login",
            period.start_api, period.end_api
        )));
    }
    Ok(())
}

fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn column<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row.get("lstColumns")?
        .as_array()?
        .iter()
        .find(|col| col.get("Key").and_then(Value::as_str) == Some(key))
}

/// The three reads for a period are independent: fetching them in parallel
/// reduces the query to a single round trip.
pub fn fetch_all(
    api: &Api,
    period: &Period,
    mut step: impl FnMut(&str),
) -> Result<(Value, Vec<Value>, Vec<Value>)> {
    step("Fetching period data (employee, days, grid)…");
    let (emp, days, grid) = std::thread::scope(|scope| {
        let e = scope.spawn(|| api.employee(period));
        let d = scope.spawn(|| api.days(period));
        let g = scope.spawn(|| api.grid(period));
        (e.join(), d.join(), g.join())
    });
    let emp = emp.map_err(|_| AppError::general("failed to read employee data"))??;
    let days = days.map_err(|_| AppError::general("failed to read days"))??;
    let grid = grid.map_err(|_| AppError::general("failed to read the timesheet grid"))??;
    Ok((emp, days, grid))
}

/// A period with its data already downloaded.
pub struct Ctx {
    pub config: Config,
    pub api: Api,
    pub today: NaiveDate,
    pub period: Period,
    pub emp: Value,
    pub days: Vec<Value>,
    pub grid: Vec<Value>,
}

impl Ctx {
    pub fn load(
        config: Config,
        api: Api,
        period: Option<&str>,
        mut step: impl FnMut(&str),
    ) -> Result<Self> {
        let today = dates::today();
        step("Resolving period…");
        let period = match period {
            Some(value) => api.resolve(value, today)?,
            None => api.current_period(today)?,
        };
        let (emp, days, grid) = fetch_all(&api, &period, &mut step)?;
        Ok(Self {
            config,
            api,
            today,
            period,
            emp,
            days,
            grid,
        })
    }

    /// Only writes require days: `status` marks them as "no data".
    pub fn require_days(&self) -> Result<()> {
        ensure_days(&self.days, &self.period)
    }

    pub fn from_summary(s: Summary, config: Config, api: Api) -> Self {
        Self {
            config,
            api,
            today: s.today,
            period: s.period,
            emp: s.emp,
            days: s.days,
            grid: s.grid,
        }
    }

    pub fn summary(&self) -> Summary {
        Summary {
            period: self.period.clone(),
            emp: self.emp.clone(),
            days: self.days.clone(),
            grid: self.grid.clone(),
            info: normalize_days(&self.days),
            today: self.today,
        }
    }
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct DayView {
    pub _api: String,
    pub date: NaiveDate,
    pub hours: f64,
    pub workday: bool,
    pub day_id: i64,
    pub nonwrk: bool,
    pub _pending: bool,
}

#[derive(Clone)]
pub struct Summary {
    pub period: Period,
    pub emp: Value,
    pub days: Vec<Value>,
    pub grid: Vec<Value>,
    pub info: Vec<Info>,
    pub today: NaiveDate,
}

impl Summary {
    pub fn hours_on(&self, api: &str) -> f64 {
        self.grid
            .iter()
            .map(|row| number(column(row, api).and_then(|c| c.get("Value"))))
            .sum()
    }

    /// `GetEmpDetails` carries the readable project name; otherwise use the code.
    pub fn project_name(&self, fallback: &str) -> String {
        self.emp
            .get("ProjectName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(fallback)
            .to_string()
    }
    pub fn workdays(&self) -> Vec<&Info> {
        self.info
            .iter()
            .filter(|d| d.day_id == 1 && !d.nonwrk)
            .collect()
    }
    pub fn filled(&self) -> usize {
        self.workdays()
            .iter()
            .filter(|d| self.hours_on(&d.api) > 0.0)
            .count()
    }
    pub fn total(&self) -> usize {
        self.workdays().len()
    }
    pub fn complete(&self) -> bool {
        self.total() > 0 && self.filled() == self.total()
    }
    pub fn recorded_hours(&self) -> f64 {
        self.workdays().iter().map(|d| self.hours_on(&d.api)).sum()
    }
    pub fn target_hours(&self, hours_per_day: f64) -> f64 {
        self.total() as f64 * hours_per_day
    }
    pub fn last_workday(&self) -> Option<NaiveDate> {
        self.workdays().last().map(|d| d.date)
    }
    pub fn missing_now(&self) -> Vec<&Info> {
        self.workdays()
            .into_iter()
            .filter(|d| d.date <= self.today && self.hours_on(&d.api) == 0.0)
            .collect()
    }

    pub fn day_views(&self) -> Vec<DayView> {
        self.info
            .iter()
            .map(|d| {
                let workday = d.day_id == 1 && !d.nonwrk;
                let hours = self.hours_on(&d.api);
                DayView {
                    _api: d.api.clone(),
                    date: d.date,
                    hours,
                    workday,
                    day_id: d.day_id,
                    nonwrk: d.nonwrk,
                    _pending: workday && hours <= 0.0,
                }
            })
            .collect()
    }
    pub fn editable(&self) -> bool {
        ["0", "1"].contains(&self.emp.get("Status").and_then(Value::as_str).unwrap_or(""))
            || [Some(0), Some(1)].contains(&self.emp.get("Status").and_then(Value::as_i64))
    }
    pub fn is_past(&self) -> bool {
        self.period.end < self.today
    }
    pub fn is_future(&self) -> bool {
        self.period.start > self.today
    }

    /// (code, label, suggested action)
    pub fn state(&self) -> (&'static str, &'static str, Option<&'static str>) {
        if self.info.is_empty() {
            return ("no_data", "no data", None);
        }
        if self.is_future() {
            return ("future", "future", None);
        }
        if !self.editable() {
            let done = self
                .emp
                .get("StatusDesc")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase()
                .contains("complet");
            return if done {
                ("approved", "approved", None)
            } else {
                ("submitted", "submitted", None)
            };
        }
        if self.is_past() {
            return if self.complete() {
                ("needs_submit", "submit pending", Some("submit"))
            } else {
                ("overdue", "overdue", Some("fill"))
            };
        }
        if self.complete()
            && self
                .last_workday()
                .map(|d| self.today >= d)
                .unwrap_or(false)
        {
            return ("needs_submit", "submit pending", Some("submit"));
        }
        (
            "in_progress",
            "in progress",
            if self.missing_now().is_empty() {
                None
            } else {
                Some("fill")
            },
        )
    }

    pub fn submit_due(&self) -> bool {
        self.complete()
            && self
                .last_workday()
                .map(|d| self.is_past() || self.today == d)
                .unwrap_or(false)
    }

    pub fn json(&self) -> Value {
        let (code, label, action) = self.state();
        let day_details: Vec<Value> = self
            .day_views()
            .iter()
            .map(|d| {
                let status = if !d.workday {
                    "non_workday"
                } else if d.hours > 0.0 {
                    "recorded"
                } else {
                    "pending"
                };
                json!({
                    "date": dates::ymd(d.date),
                    "label": dates::short_day_label(d.date),
                    "hours": d.hours,
                    "workday": d.workday,
                    "dayId": d.day_id,
                    "nonWorkday": d.nonwrk,
                    "status": status,
                })
            })
            .collect();
        json!({
            "period": {
                "start": dates::ymd(self.period.start),
                "end": dates::ymd(self.period.end),
                "label": dates::range_with_year(self.period.start, self.period.end),
            },
            "days": {
                "filled": self.filled(), "total": self.total(), "unit": "days",
                "dates": self.missing_now().iter().map(|d| dates::ymd(d.date)).collect::<Vec<_>>()
            },
            "dayDetails": day_details,
            "status": { "code": code, "label": label },
            "action": action,
            "employeeStatus": self.emp.get("StatusDesc").and_then(Value::as_str).unwrap_or(""),
        })
    }
}

pub fn fetch(
    api: &Api,
    period: Period,
    today: NaiveDate,
    mut step: impl FnMut(&str),
) -> Result<Summary> {
    let (emp, days, grid) = fetch_all(api, &period, &mut step)?;
    Ok(Summary {
        period,
        emp,
        days: days.clone(),
        grid,
        info: normalize_days(&days),
        today,
    })
}

pub struct Plan {
    pub targets: Vec<Info>,
    pub entries: Vec<Value>,
}

/// Which days are missing and the exact payload iEngage accepts.
pub fn build(ctx: &Ctx, only_date: Option<&str>, force: bool, allow_new: bool) -> Result<Plan> {
    let s = ctx.summary();
    let all: Vec<&Value> = ctx.grid.iter().filter(|r| r.is_object()).collect();
    if all.is_empty() {
        return Err(AppError::general(
            "The period has no project rows. Open it once in the web app and retry.",
        ));
    }
    let pending: Vec<&Value> = all
        .iter()
        .copied()
        .filter(|r| number(r.get("TID")) <= 0.0)
        .collect();
    let saved: Vec<&Value> = all
        .iter()
        .copied()
        .filter(|r| number(r.get("TID")) > 0.0)
        .collect();
    let mut rows = saved.clone();
    if rows.is_empty() {
        let primary_pending = pending.iter().copied().find(|r| {
            r.get("ProjectCode").and_then(Value::as_str) == Some(ctx.config.project_code.as_str())
        });
        match (allow_new, primary_pending) {
            (true, Some(row)) => rows = vec![row],
            _ => {
                let found = pending
                    .iter()
                    .filter_map(|r| r.get("ProjectCode").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(AppError::general(format!(
                    "The period is not initialized (TID=0: {}). Open the timesheet in the web app.",
                    if found.is_empty() {
                        "no project"
                    } else {
                        &found
                    }
                )));
            }
        }
    }
    let primary = rows.iter().copied().find(|r| {
        r.get("ProjectCode").and_then(Value::as_str) == Some(ctx.config.project_code.as_str())
    });
    let Some(primary) = primary else {
        let pending_primary = pending.iter().copied().find(|r| {
            r.get("ProjectCode").and_then(Value::as_str) == Some(ctx.config.project_code.as_str())
        });
        let found = rows
            .iter()
            .filter_map(|r| r.get("ProjectCode").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(AppError::general(if pending_primary.is_some() {
            format!(
                "The row for project {} is not initialized (TID=0).",
                ctx.config.project_code
            )
        } else {
            format!(
                "No row for project {}. Rows: {}",
                ctx.config.project_code, found
            )
        }));
    };

    let mut targets: Vec<Info> = s
        .workdays()
        .into_iter()
        .filter(|d| s.is_past() || d.date <= ctx.today)
        .cloned()
        .collect();
    if let Some(date) = only_date {
        targets.retain(|d| dates::ymd(d.date) == date || d.api == date);
        if targets.is_empty() {
            return Err(AppError::general(format!(
                "{date} is not a pending workday in this period."
            )));
        }
    }
    if !force {
        targets.retain(|d| s.hours_on(&d.api) == 0.0);
    }
    let target_apis: Vec<&str> = targets.iter().map(|d| d.api.as_str()).collect();

    let mut entries = Vec::new();
    for row in &rows {
        for day in &s.info {
            let col = column(row, &day.api);
            let target = std::ptr::eq(*row, primary) && target_apis.contains(&day.api.as_str());
            entries.push(json!({
                "TID": row.get("TID").cloned().unwrap_or(json!(0)),
                "EmpCode": ctx.emp.get("EmpCode").and_then(Value::as_str).unwrap_or(""),
                "TimesheetFromDate": ctx.period.start_api,
                "TimesheetToDate": ctx.period.end_api,
                "ProjectCode": if target { &ctx.config.project_code } else { row.get("ProjectCode").and_then(Value::as_str).unwrap_or("") },
                "ActivityCode": if target { &ctx.config.activity_code } else { row.get("ActivityCode").and_then(Value::as_str).unwrap_or("") },
                "CategoryCode": if target { &ctx.config.category_code } else { row.get("CategoryCode").and_then(Value::as_str).unwrap_or("") },
                "ShiftCode": if target { &ctx.config.shift_code } else { row.get("ShiftCode").and_then(Value::as_str).unwrap_or("") },
                "SupervisorCode": ctx.emp.get("SupervisorCode").and_then(Value::as_str).unwrap_or(""),
                "IsMultipleSupv": ctx.emp.get("IsMultipleSupv").map(|v| v.to_string()).unwrap_or_else(|| "false".into()),
                "TimesheetDate": day.api,
                "EffortHrs": if target {
                    format!("{:.2}", ctx.config.hours_per_day)
                } else {
                    col.and_then(|c| c.get("Value")).and_then(|v| v.as_str()).unwrap_or("").to_string()
                },
                "DayID": day.day_id,
                "DID": col.and_then(|c| c.get("DID")).cloned().unwrap_or(json!(0)),
                "Remarks1": col.and_then(|c| c.get("Remarks1")).and_then(Value::as_str).unwrap_or(""),
            }));
        }
    }
    Ok(Plan { targets, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_sums_hours() {
        let days = json!([{
            "StartDate": "02-Nov-2026", "DayID": 1, "EnblNonWRKDay": "0"
        }]);
        let info = normalize_days(days.as_array().unwrap());
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].day_id, 1);
    }

    #[test]
    fn decimal_day_ids_are_not_lost() {
        // iEngage serializes DayID as a decimal (1.0); `as_i64()` drops it.
        let days = json!([{
            "StartDate": "16-Nov-2026", "DayID": 1.0, "EnblNonWRKDay": "0"
        }]);
        let info = normalize_days(days.as_array().unwrap());
        assert_eq!(info[0].day_id, 1);
    }

    #[test]
    fn accepts_string_numbers_and_boolean_flags() {
        let days = json!([
            { "StartDate": "16-Nov-2026", "DayID": "1", "EnblNonWRKDay": "0" },
            { "StartDate": "21-Nov-2026", "DayID": "0", "EnblNonWRKDay": "1" },
            { "StartDate": "22-Nov-2026", "DayID": 1, "EnblNonWRKDay": 1 },
            { "StartDate": "23-Nov-2026", "DayID": "1", "EnblNonWRKDay": true }
        ]);
        let info = normalize_days(days.as_array().unwrap());
        assert_eq!(info.len(), 4);
        assert_eq!(info[0].day_id, 1);
        assert!(!info[0].nonwrk);
        assert_eq!(info[1].day_id, 0);
        assert!(info[1].nonwrk);
        assert_eq!(info[2].day_id, 1);
        assert!(info[2].nonwrk);
        assert_eq!(info[3].day_id, 1);
        assert!(info[3].nonwrk);
    }
}
