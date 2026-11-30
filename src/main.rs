mod api;
mod config;
mod dates;
mod plan;
mod ui;

use std::process;
use std::process::{Command, Stdio};

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};

use api::Api;
use config::Config;
use plan::{Ctx, Summary};
use ui::{AppError, Result};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMANDS: [&str; 5] = ["status", "fill", "submit", "login", "init"];

const HELP: &str = "timesheet — log hours in iEngage from the terminal

Examples:
  timesheet                              # current period status
  timesheet status --all --limit 6       # current + 6 previous periods
  timesheet fill 2026-11-01 --dry-run    # preview, no writes
  timesheet fill 2026-11-01 --confirm=2026-11-01
  timesheet submit 2026-11-18 --dry-run

Usage:
  timesheet [status] [period] [--all] [--limit N]
  timesheet fill [period] [--dry-run] [-f] [--date DATE]
  timesheet submit [period] [--dry-run] [-f]
  timesheet login [--cookie-file FILE]
  timesheet init [--emp CODE] [--project CODE] [--hours N]

Commands:
  status   status of the current period (use --all for previous ones)
  fill     fill pending workdays
  submit   submit for approval
  login    renew the session
  init     configure employee, project and hours

Global options (before or after the command):
      --json           a single JSON document on stdout
      --no-input       never prompt; missing value = usage error
      --no-color       disable ANSI (also with NO_COLOR)
  -q, --quiet          suppress progress and conversation; keep data and errors
  -v, --verbose        hierarchical progress log (default: one line)
      --progress=M     compact (default) | detailed | off
  -h, --help           help, in any position
      --version        installed version

Period: current | 2026-11-01 | 01-Nov-2026
Writes: --dry-run does not write; --confirm=DATE confirms; -f allows overwriting.
Codes: 0 success · 2 usage · 3 network · 4 session · 1 error · 130 cancelled
Run `timesheet <command> -h` for command-specific options.";

const STATUS_HELP: &str = "usage: timesheet [status] [period] [--all] [--limit N]

  Show the status of the given period (current by default).

Examples:
  timesheet
  timesheet status 2026-11-01
  timesheet status --all --limit 10 --json

Options:
  period           current | 2026-11-01 | 01-Nov-2026
  -a, --all        also check the 3 previous periods and show all of them
  -n, --limit N    number of previous periods (requires --all)
  -h, --help       show this help";

const FILL_HELP: &str = "usage: timesheet fill [period] [--dry-run] [-f] [--date DATE]

  Fill pending workdays and submit for approval if the period becomes complete.

Examples:
  timesheet fill                              # selector (TTY only)
  timesheet fill 2026-11-01 --dry-run
  timesheet fill 2026-11-01 --confirm=2026-11-01

Options:
      --dry-run          show the plan, without writing
  -f, --force            overwrite recorded hours (requires --confirm)
      --date DATE        fill only that day
      --confirm=DATE     confirm the write
      --period DATE      alternative to the positional period
  -h, --help             show this help";

const SUBMIT_HELP: &str = "usage: timesheet submit [period] [--dry-run] [-f]

  Submit the period for approval. Without a period, a TTY selector is shown.

Examples:
  timesheet submit 2026-11-18 --dry-run
  timesheet submit 2026-11-18 --confirm=2026-11-18

Options:
      --dry-run          validate and show, without submitting
  -f, --force            submit even if days are missing
      --confirm=DATE     confirm the submission
      --period DATE      alternative to the positional period
  -h, --help             show this help";

const LOGIN_HELP: &str = "usage: timesheet login [--cookie-file FILE]

  Open iEngage in your browser: sign in and paste the cookie.

Examples:
  timesheet login
  timesheet login --cookie-file ./cookie.txt

Options:
      --cookie-file FILE  read the cookie from a file (useful without a TTY)
  -h, --help              show this help";

const INIT_HELP: &str = "usage: timesheet init [--emp CODE] [--project CODE] [--hours N]

  Save the configuration in ~/.config/timesheet/config.json.

Examples:
  timesheet init
  timesheet init --emp 85005860 --project 20788-7 --hours 8

Options:
      --emp CODE         employee code in iEngage
      --project CODE     project code (e.g. 20788-7)
      --hours N          hours per workday (default 8)
  -h, --help             show this help";

fn help_for(command: &str) -> &'static str {
    match command {
        "fill" => FILL_HELP,
        "submit" => SUBMIT_HELP,
        "login" => LOGIN_HELP,
        "init" => INIT_HELP,
        _ => STATUS_HELP,
    }
}

fn extract_global(raw: Vec<String>) -> Vec<String> {
    let mut rest = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let arg = raw[i].clone();
        match arg.as_str() {
            "--json" => ui::set_json(true),
            "-q" | "--quiet" => ui::set_quiet(true),
            "-v" | "--verbose" => ui::set_verbose(true),
            "--no-input" => ui::set_no_input(true),
            "--no-color" => ui::set_no_color(true),
            "--progress" => {
                i += 1;
                let mode = raw.get(i).map(String::as_str).unwrap_or("compact");
                ui::set_progress(mode);
            }
            _ if arg.starts_with("--progress=") => ui::set_progress(&arg["--progress=".len()..]),
            _ => rest.push(arg),
        }
        i += 1;
    }
    rest
}

fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.chars().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(prev + usize::from(ca != cb));
            prev = old;
        }
    }
    *row.last().unwrap()
}

fn unknown(command: &str) -> AppError {
    let suggestion = COMMANDS
        .iter()
        .map(|c| (*c, distance(&command.to_lowercase(), c)))
        .min_by_key(|(_, d)| *d)
        .filter(|(_, d)| *d <= 2)
        .map(|(c, _)| c);
    AppError::usage(
        format!("unknown command: {command}"),
        "No such command.",
        match suggestion {
            Some(c) => format!("did you mean: timesheet {c}"),
            None => "timesheet --help".into(),
        },
    )
}

fn flag_value(args: &[String], i: &mut usize, name: &str) -> Result<Option<String>> {
    let arg = &args[*i];
    if let Some((key, value)) = arg.split_once('=') {
        if key == name {
            return Ok(Some(value.to_string()));
        }
    }
    if arg == name {
        *i += 1;
        let value = args.get(*i).cloned().ok_or_else(|| {
            AppError::usage(
                format!("missing value for {name}"),
                "The option needs a value.",
                "timesheet --help",
            )
        })?;
        return Ok(Some(value));
    }
    Ok(None)
}

fn parse_n(value: &str, option: &str) -> Result<usize> {
    value.parse::<usize>().map_err(|_| {
        AppError::usage(
            format!("{option} must be an integer >= 0"),
            "Check the value.",
            "timesheet --help",
        )
    })
}

fn load_api() -> Result<(Config, Api)> {
    let config = Config::load()?;
    let cookie = config::load_cookie()?;
    Ok((config.clone(), Api::new(&config, cookie)))
}

fn load_ctx(config: Config, api: Api, period: Option<&str>) -> Result<Ctx> {
    ui::run_stage("Resolving period…", |p| {
        let ctx = Ctx::load(config, api, period, |step| {
            if step.starts_with("Fetching") {
                p.detail("Period catalog read");
            }
            p.label(step);
        })?;
        p.detail("Employee, days and grid read");
        p.label(&format!(
            "Period · {}",
            dates::range_with_year(ctx.period.start, ctx.period.end)
        ));
        Ok(ctx)
    })
}

/// Download several periods in small batches; input order is preserved.
fn fetch_periods(
    api: &Api,
    periods: &[api::Period],
    today: NaiveDate,
    mut step: impl FnMut(&str),
) -> Result<Vec<Summary>> {
    let mut out = Vec::with_capacity(periods.len());
    let total = periods.len();
    let mut started = 0usize;
    for chunk in periods.chunks(3) {
        let joined = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for period in chunk {
                step(&format!(
                    "Fetching period {} of {}…",
                    started + handles.len() + 1,
                    total
                ));
                handles.push(scope.spawn(|| plan::fetch(api, period.clone(), today, |_| {})));
            }
            handles
                .into_iter()
                .map(|handle| handle.join())
                .collect::<Vec<_>>()
        });
        started += chunk.len();
        for result in joined {
            out.push(result.map_err(|_| AppError::general("failed to fetch a period"))??);
        }
    }
    Ok(out)
}

fn days_text(n: usize) -> String {
    ui::count(n, "day")
}

/// Overall outcome for the JSON envelope, taken from the first changed item.
fn outcome(items: &[Value]) -> (Value, Value) {
    match items.first().and_then(|i| i.get("result")) {
        Some(r) => (
            r.get("status")
                .cloned()
                .unwrap_or_else(|| json!({ "code": "success", "label": "Success" })),
            r.get("result").cloned().unwrap_or(Value::Null),
        ),
        None => (
            json!({ "code": "success", "label": "Success" }),
            Value::Null,
        ),
    }
}

fn period_label(ctx: &Ctx) -> String {
    dates::range(ctx.period.start, ctx.period.end, ctx.today)
}

#[allow(dead_code)]
fn period_label_from(s: &Summary) -> String {
    dates::range(s.period.start, s.period.end, s.today)
}

fn fmt_hours(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < f64::EPSILON {
        format!("{}", rounded.round() as i64)
    } else {
        let mut s = format!("{rounded:.2}");
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        s
    }
}

fn render_status_detail(s: &Summary, config: &Config) {
    let recorded = s.recorded_hours();
    let target = s.target_hours(config.hours_per_day);
    let (code, _label, action) = s.state();

    ui::say("");
    ui::say(&format!(
        "  {}/{}h logged",
        fmt_hours(recorded),
        fmt_hours(target)
    ));
    ui::say(&format!(
        "  Project: {}",
        s.project_name(&config.project_code)
    ));
    ui::say("");

    if code == "no_data" {
        ui::say("  iEngage returned no days for this period.");
    } else {
        for day in s.day_views() {
            let label_day = dates::short_day_label(day.date);
            let line = if !day.workday {
                format!("  {:<7}  {}  Off", label_day, ui::off_mark())
            } else if day.hours > 0.0 {
                format!(
                    "  {:<7}  {}  {}h",
                    label_day,
                    ui::ok_mark(),
                    fmt_hours(day.hours)
                )
            } else {
                format!(
                    "  {:<7}  {}  Pending",
                    label_day,
                    ui::pending_mark()
                )
            };
            ui::say(line);
        }
    }

    ui::say("");
    let hint = match action {
        Some(act) => format!("timesheet {act} {}", dates::ymd(s.period.start)),
        None if code == "no_data" => "timesheet login".to_string(),
        None => "Nothing due yet".to_string(),
    };
    ui::hint(&hint);
}

fn summary_json(s: &Summary, config: &Config) -> Value {
    let mut v = s.json();
    if let Some(obj) = v.as_object_mut() {
        let (code, label, action) = s.state();
        let target = s.target_hours(config.hours_per_day);
        let recorded = s.recorded_hours();
        let pending_hours = (target - recorded).max(0.0);
        let pending_dates: Vec<String> = s
            .workdays()
            .iter()
            .filter(|d| s.hours_on(&d.api) == 0.0)
            .map(|d| dates::ymd(d.date))
            .collect();
        obj.insert(
            "hours".into(),
            json!({
                "perDay": config.hours_per_day,
                "recorded": recorded,
                "pending": pending_hours,
                "target": target,
                "unit": "hours",
            }),
        );
        obj.insert(
            "days".into(),
            json!({
                "filled": s.filled(),
                "total": s.total(),
                "pending": pending_dates.len(),
                "unit": "days",
                "pendingDates": pending_dates.clone(),
                "dates": pending_dates,
            }),
        );
        obj.insert(
            "project".into(),
            json!({
                "code": config.project_code,
                "name": s.project_name(&config.project_code),
                "hoursPerDay": config.hours_per_day,
            }),
        );
        obj.insert(
            "action".into(),
            action
                .map(|a| {
                    json!({
                        "code": a,
                        "command": format!("timesheet {a} {}", dates::ymd(s.period.start)),
                    })
                })
                .unwrap_or(Value::Null),
        );
        obj.insert("result".into(), Value::Null);
        obj.insert("status".into(), json!({ "code": code, "label": label }));
    }
    v
}

fn run(args: Vec<String>) -> Result<i32> {
    if args.iter().any(|a| a == "--version" || a == "version") {
        ui::set_command("version");
        if ui::json() {
            ui::emit_envelope(
                "version",
                vec![],
                json!({ "code": "success", "label": "Success" }),
                Value::Null,
                json!({ "version": VERSION }),
            );
        } else {
            ui::say(format!("timesheet {VERSION}"));
        }
        return Ok(0);
    }

    if args.first().map(|s| s == "help").unwrap_or(false)
        || args.iter().any(|a| a == "-h" || a == "--help")
    {
        let target = if args.first().map(|s| s == "help").unwrap_or(false) {
            args.get(1).map(String::as_str).unwrap_or("")
        } else {
            args.iter()
                .find(|a| COMMANDS.contains(&a.as_str()))
                .map(String::as_str)
                .unwrap_or("")
        };
        if !target.is_empty() && !COMMANDS.contains(&target) {
            return Err(unknown(target));
        }
        ui::set_command("help");
        if ui::json() {
            ui::emit_envelope(
                "help",
                vec![],
                json!({ "code": "success", "label": "Success" }),
                Value::Null,
                json!({
                    "target": target,
                    "usage": if target.is_empty() { HELP } else { help_for(target) }
                }),
            );
        } else {
            ui::say(if target.is_empty() {
                HELP
            } else {
                help_for(target)
            });
        }
        return Ok(0);
    }

    let (command, rest) = match args.first() {
        Some(c) if COMMANDS.contains(&c.as_str()) => (c.clone(), &args[1..]),
        Some(c) => (c.clone(), &args[..]),
        None => ("status".into(), &args[..]),
    };
    ui::set_command(&command);
    match command.as_str() {
        "status" => cmd_status(rest),
        "fill" => cmd_fill(rest),
        "submit" => cmd_submit(rest),
        "login" => cmd_login(rest),
        "init" => cmd_init(rest),
        other if other.starts_with('-') => Err(AppError::usage(
            format!("unknown option: {other}"),
            "Check the syntax.",
            "timesheet --help",
        )),
        other => Err(unknown(other)),
    }
}

fn cmd_status(args: &[String]) -> Result<i32> {
    let mut limit = 3usize;
    let mut limit_given = false;
    let mut all = false;
    let mut period = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(value) = flag_value(args, &mut i, "--limit")? {
            limit = parse_n(&value, "--limit")?;
            limit_given = true;
        } else if let Some(value) = flag_value(args, &mut i, "-n")? {
            limit = parse_n(&value, "--limit")?;
            limit_given = true;
        } else if arg == "--all" || arg == "-a" {
            all = true;
        } else if arg.starts_with('-') {
            return Err(AppError::usage(
                format!("unknown option: {arg}"),
                "Check the syntax.",
                "timesheet status --help",
            ));
        } else if period.is_none() {
            period = Some(arg.to_string());
        } else {
            return Err(AppError::usage(
                "too many arguments",
                "Only one period is accepted.",
                "timesheet status --help",
            ));
        }
        i += 1;
    }
    if limit_given && !all {
        return Err(AppError::usage(
            "--limit requires --all",
            "By default only the current period is checked; --limit narrows the previous ones.",
            "timesheet status --all --limit 6",
        ));
    }

    let (config, api) = load_api()?;
    let mut summaries = Vec::new();
    let ctx = load_ctx(config.clone(), api.clone(), period.as_deref())?;
    summaries.push(ctx.summary());

    if all {
        let mut reviewed = 0usize;
        ui::run_stage("Checking previous periods…", |p| {
            let previous = api::previous(&ctx.api, &ctx.period, ctx.today, limit)?;
            reviewed = previous.len();
            p.label(&format!("Checking {}…", ui::count(reviewed, "previous period")));
            let fetched = fetch_periods(&ctx.api, &previous, ctx.today, |step| {
                p.detail(step);
                p.label(step);
            })?;
            p.label(&format!("Checking {}…", ui::count(reviewed, "previous period")));
            for s in fetched {
                p.detail(&format!(
                    "{} · {}/{} days",
                    dates::range(s.period.start, s.period.end, s.today),
                    s.filled(),
                    s.total()
                ));
                summaries.push(s);
            }
            Ok(())
        })?;
        if limit == 0 {
            ui::hint("No previous periods: --limit 0.");
        } else if reviewed == 0 {
            ui::hint("No previous periods available for this period.");
        }
    }

    let visible: Vec<&Summary> = summaries
        .iter()
        .enumerate()
        .filter(|(i, s)| all || *i == 0 || s.state().2.is_some())
        .map(|(_, s)| s)
        .collect();

    if let Some(current) = visible.first() {
        render_status_detail(current, &config);

        let others: Vec<&&Summary> = visible.iter().skip(1).collect();
        if !others.is_empty() {
            ui::say("");
            ui::say(if all {
                "Other periods"
            } else {
                "Other periods needing attention"
            });
            for s in others {
                let (_, lbl, act) = s.state();
                let cmd = act
                    .map(|a| format!("timesheet {a} {}", dates::ymd(s.period.start)))
                    .unwrap_or_else(|| "No action".into());
                ui::say(&format!(
                    "  {}  {:<14} {}/{} h  {}",
                    dates::range(s.period.start, s.period.end, s.today),
                    lbl,
                    fmt_hours(s.recorded_hours()),
                    fmt_hours(s.target_hours(config.hours_per_day)),
                    cmd
                ));
            }
        }
    }

    let items: Vec<Value> = visible.iter().map(|s| summary_json(s, &config)).collect();
    let status = items
        .first()
        .and_then(|i| i.get("status").cloned())
        .unwrap_or_else(|| json!({ "code": "success", "label": "Success" }));
    ui::emit_envelope("status", items, status, Value::Null, Value::Null);
    Ok(0)
}

#[derive(Default)]
struct WriteOpts {
    dry_run: bool,
    force: bool,
    date: Option<String>,
    confirm: Option<String>,
    period: Option<String>,
}

fn parse_write_args(args: &[String], allow_date: bool) -> Result<WriteOpts> {
    let mut opts = WriteOpts::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(value) = flag_value(args, &mut i, "--confirm")? {
            opts.confirm = Some(value);
        } else if let Some(value) = flag_value(args, &mut i, "--period")? {
            opts.period = Some(value);
        } else if allow_date {
            if let Some(value) = flag_value(args, &mut i, "--date")? {
                opts.date = Some(value);
            } else if arg == "--dry-run" {
                opts.dry_run = true;
            } else if arg == "-f" || arg == "--force" {
                opts.force = true;
            } else if arg.starts_with('-') {
                return Err(AppError::usage(
                    format!("unknown option: {arg}"),
                    "Check the syntax.",
                    "timesheet fill --help",
                ));
            } else if opts.period.is_none() {
                opts.period = Some(arg.to_string());
            } else {
                return Err(AppError::usage(
                    "too many arguments",
                    "Only one period is accepted.",
                    "timesheet fill --help",
                ));
            }
        } else if arg == "--dry-run" {
            opts.dry_run = true;
        } else if arg == "-f" || arg == "--force" {
            opts.force = true;
        } else if arg.starts_with('-') {
            return Err(AppError::usage(
                format!("unknown option: {arg}"),
                "Check the syntax.",
                "timesheet submit --help",
            ));
        } else if opts.period.is_none() {
            opts.period = Some(arg.to_string());
        } else {
            return Err(AppError::usage(
                "too many arguments",
                "Only one period is accepted.",
                "timesheet submit --help",
            ));
        }
        i += 1;
    }
    Ok(opts)
}

/// Find periods with a pending action (fill or submit).
fn pending(ctx: &Ctx, action: &str) -> Result<Vec<Summary>> {
    ui::run_stage(
        &format!("Looking for periods with {action} pending…"),
        |p| {
            let mut catalog = p.sub("Reading period catalog…");
            let previous = api::previous(&ctx.api, &ctx.period, ctx.today, 6)?;
            catalog.done("Period catalog read");
            p.label(&format!(
                "Looking for periods with {action} pending · {}",
                ui::count(1 + previous.len(), "period")
            ));
            let fetched = fetch_periods(&ctx.api, &previous, ctx.today, |step| {
                p.detail(step);
                p.label(step);
            })?;
            p.label(&format!(
                "Looking for periods with {action} pending · {}",
                ui::count(1 + previous.len(), "period")
            ));
            let mut summaries = vec![ctx.summary()];
            let mut review = p.sub("Reviewing previous periods…");
            for s in fetched {
                p.detail(&format!(
                    "Reviewed {}",
                    dates::range(s.period.start, s.period.end, s.today)
                ));
                summaries.push(s);
            }
            review.done("Previous periods reviewed");
            Ok(summaries
                .into_iter()
                .filter(|s| s.state().2 == Some(action))
                .collect())
        },
    )
}

fn choose_period(periods: &[Summary], action: &str) -> Result<Option<usize>> {
    let mut labels = Vec::new();
    if periods.len() > 1 {
        labels.push(format!("all pending ({})", periods.len()));
    }
    for s in periods {
        labels.push(format!(
            "{}  {}/{}  {}",
            dates::range(s.period.start, s.period.end, s.today),
            s.filled(),
            s.total(),
            s.state().1.to_uppercase()
        ));
    }
    let title = if action == "fill" {
        "Which period to fill?"
    } else {
        "Which period to submit?"
    };
    let index = ui::select(title, &labels)?;
    Ok(if index == 0 && periods.len() > 1 {
        None
    } else {
        Some(index - usize::from(periods.len() > 1))
    })
}

fn result(state: &str, saved: usize, submitted: usize, dates: Vec<String>, hours: f64) -> Value {
    let label = match state {
        "up_to_date" => "Up to date",
        "ready_to_submit" => "Ready to submit",
        "submitted" => "Submitted for approval",
        "already_submitted" => "Already submitted",
        "preview" => "Preview",
        "filled" => "Hours saved",
        "verification_failed" => "Verification failed",
        _ => "Result",
    };
    json!({
        "status": { "code": state, "label": label },
        "result": {
            "code": state,
            "label": label,
            "savedDays": saved,
            "savedHours": hours,
            "submitted": submitted > 0,
            "changedDates": dates,
        },
        "days": { "saved": saved, "dates": dates, "unit": "days" },
        "approved": { "submitted": submitted },
    })
}

fn fill_one(
    ctx: &mut Ctx,
    opts: &WriteOpts,
    confirm_override: Option<&str>,
) -> Result<(i32, Value)> {
    let head = period_label(ctx);
    let resource = dates::ymd(ctx.period.start);
    let confirm = confirm_override.or(opts.confirm.as_deref());
    let s = ctx.summary();
    let base_item = |s: &Summary, cfg: &Config, res: Value| {
        let mut item = summary_json(s, cfg);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("result".into(), res);
        }
        item
    };

    if s.is_future() {
        return Err(AppError::usage(
            format!("This period cannot be recorded yet: {head}"),
            "iEngage only allows the current or past weeks.",
            "Check available periods: timesheet status --all",
        ));
    }
    if !s.editable() {
        ui::result_line(&format!("{head} · already submitted · nothing to do"));
        let res = result("already_submitted", 0, 0, vec![], 0.0);
        return Ok((0, base_item(&s, &ctx.config, res)));
    }
    ctx.require_days()?;

    let built = plan::build(ctx, opts.date.as_deref(), opts.force, true)?;
    let targets = &built.targets;
    let submit_due = s.submit_due();
    let target_dates: Vec<String> = targets.iter().map(|d| dates::ymd(d.date)).collect();
    let target_hours = targets.len() as f64 * ctx.config.hours_per_day;

    if targets.is_empty() {
        if !submit_due {
            ui::result_line(&format!(
                "{head} · {}/{} days · {}/{} h · up to date",
                s.filled(),
                s.total(),
                s.recorded_hours(),
                s.target_hours(ctx.config.hours_per_day)
            ));
            if !s.complete() {
                let missing = s.missing_now();
                if !missing.is_empty() {
                    let names = missing
                        .iter()
                        .take(3)
                        .map(|d| dates::day_label(d.date))
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui::hint(&format!(
                        "Workdays still missing: {names}. Run timesheet fill when due."
                    ));
                }
            } else if let Some(day) = s.last_workday() {
                ui::hint(&format!(
                    "You can submit it on {}: timesheet submit {}",
                    dates::day_label(day),
                    dates::ymd(ctx.period.start)
                ));
            }
            let res = result("up_to_date", 0, 0, vec![], 0.0);
            return Ok((0, base_item(&s, &ctx.config, res)));
        }
        if opts.dry_run {
            ui::ok("Preview · period ready to submit");
            ui::result_line(&format!(
                "Preview · {head} · {}/{} days · {}/{} h",
                s.filled(),
                s.total(),
                s.recorded_hours(),
                s.target_hours(ctx.config.hours_per_day)
            ));
            ui::hint(&format!(
                "To submit for real: timesheet submit {}",
                dates::ymd(ctx.period.start)
            ));
            let res = result("ready_to_submit", 0, 0, vec![], 0.0);
            return Ok((0, base_item(&s, &ctx.config, res)));
        }
        ui::confirm(
            &resource,
            &format!("You are about to submit {head} for approval"),
            confirm,
            false,
        )?;
        ui::run_stage("Submitting for approval…", |_| {
            ctx.api.persist(&built.entries, "Submit")
        })?;
        config::record(
            json!({ "action": "submit", "period": format!("{} - {}", ctx.period.start_api, ctx.period.end_api), "dates": [] }),
        );
        ui::result_line(&format!(
            "Submitted for approval · {head} · {}/{} h",
            s.recorded_hours(),
            s.target_hours(ctx.config.hours_per_day)
        ));
        let res = result("submitted", 0, 1, vec![], 0.0);
        return Ok((0, base_item(&s, &ctx.config, res)));
    }

    let after = s.filled() + targets.len();
    let will_submit = if s.is_past() {
        after == s.total()
    } else {
        after == s.total() && ctx.today == s.last_workday().unwrap_or(ctx.today)
    };
    let hours = target_hours;

    if opts.dry_run {
        ui::ok(&format!(
            "Preview · {} would be saved",
            days_text(targets.len())
        ));
        ui::result_line(&format!(
            "Preview · {head} · {} · {} h · {}/{} → {}/{} days",
            days_text(targets.len()),
            fmt_hours(hours),
            s.filled(),
            s.total(),
            after,
            s.total()
        ));
        ui::hint(&format!(
            "To save for real: timesheet fill {}",
            dates::ymd(ctx.period.start)
        ));
        let res = result("preview", targets.len(), 0, target_dates.clone(), hours);
        return Ok((0, base_item(&s, &ctx.config, res)));
    }

    let mut changes = vec![format!("Save {} to iEngage", days_text(targets.len()))];
    if opts.force {
        changes.push("this will replace already recorded hours".into());
    }
    if will_submit {
        changes.push(format!("and submit {head} for approval"));
    }
    ui::confirm(&resource, &changes.join("; "), confirm, false)?;
    let submit_confirmed = will_submit;

    let checked = ui::run_stage("Saving hours to iEngage…", |p| {
        ctx.api.persist(&built.entries, "Save")?;
        p.label(&format!(
            "Saving {} · {} h",
            days_text(targets.len()),
            hours
        ));
        ctx.grid = ctx.api.grid(&ctx.period)?;
        let current = ctx.summary();
        if !targets.iter().all(|d| current.hours_on(&d.api) > 0.0) {
            return Err(AppError::general(
                "Hours were saved, but iEngage has not confirmed them yet. Check the status before retrying.",
            ));
        }
        Ok(())
    });
    if let Err(error) = checked {
        error.report();
        ui::result_line(&format!("Verification failed · {head} · check before retrying"));
        ui::hint(&format!(
            "Check the status: timesheet status {}",
            dates::ymd(ctx.period.start)
        ));
        let res = result("verification_failed", 0, 0, target_dates.clone(), 0.0);
        return Ok((1, base_item(&s, &ctx.config, res)));
    }
    let s1 = ctx.summary();
    config::record(json!({
        "action": "save", "period": format!("{} - {}", ctx.period.start_api, ctx.period.end_api),
        "dates": targets.iter().map(|d| d.api.clone()).collect::<Vec<_>>(), "verified": true,
    }));
    ui::result_line(&format!(
        "Saved {} · {} h · {head} · {}/{} → {}/{} days",
        days_text(targets.len()),
        fmt_hours(hours),
        s.filled(),
        s.total(),
        s1.filled(),
        s1.total()
    ));

    if s1.submit_due() {
        if !submit_confirmed {
            ui::confirm(
                &resource,
                &format!("You are about to submit {head} for approval"),
                confirm,
                false,
            )?;
        }
        let again = plan::build(ctx, None, false, false)?;
        ui::run_stage("Submitting for approval…", |_| {
            ctx.api.persist(&again.entries, "Submit")
        })?;
        config::record(
            json!({ "action": "submit", "period": format!("{} - {}", ctx.period.start_api, ctx.period.end_api), "dates": [] }),
        );
        ui::result_line(&format!(
            "Submitted for approval · {head} · {}/{} h",
            s1.recorded_hours(),
            fmt_hours(s1.target_hours(ctx.config.hours_per_day))
        ));
        let res = result("submitted", targets.len(), 1, target_dates.clone(), hours);
        return Ok((0, base_item(&s1, &ctx.config, res)));
    }
    if s1.complete() {
        if let Some(day) = s1.last_workday() {
            ui::hint(&format!(
                "Next step: timesheet submit {} (available on {})",
                dates::ymd(ctx.period.start),
                dates::day_label(day)
            ));
        }
    } else if let Some(day) = s1.missing_now().first() {
        ui::hint(&format!(
            "Still missing {} · next step: timesheet fill {}",
            dates::day_label(day.date),
            dates::ymd(ctx.period.start)
        ));
    }
    let res = result("filled", targets.len(), 0, target_dates, hours);
    Ok((0, base_item(&s1, &ctx.config, res)))
}

fn cmd_fill(args: &[String]) -> Result<i32> {
    let opts = parse_write_args(args, true)?;
    let (config, api) = load_api()?;
    let mut ctx = load_ctx(config.clone(), api.clone(), opts.period.as_deref())?;

    let mut items = Vec::new();
    let mut code = 0;
    if opts.period.is_some() {
        let (status, item) = fill_one(&mut ctx, &opts, None)?;
        code = status;
        items.push(item);
    } else {
        if !ui::can_prompt() || ui::json() {
            return Err(AppError::usage(
                "specify the period",
                "Without a TTY (or with --json) the selector cannot be shown.",
                "Example: timesheet fill 2026-11-01 --dry-run",
            ));
        }
        let periods = pending(&ctx, "fill")?;
        if periods.is_empty() {
            ui::result_line("Nothing pending");
        } else {
            let choice = choose_period(&periods, "fill")?;
            match choice {
                None => {
                    ui::confirm(
                        "all",
                        &format!("fill {} pending periods", periods.len()),
                        opts.confirm.as_deref(),
                        opts.dry_run,
                    )?;
                    for s in periods.iter().rev() {
                        let mut one = Ctx::from_summary(s.clone(), config.clone(), api.clone());
                        let (status, item) = fill_one(&mut one, &opts, Some("all"))?;
                        items.push(item);
                        if status != 0 {
                            code = status;
                            ui::fail(&format!("failed {}", dates::ymd(s.period.start)));
                            break;
                        }
                    }
                }
                Some(index) => {
                    let mut one = Ctx::from_summary(periods[index].clone(), config, api);
                    let (status, item) = fill_one(&mut one, &opts, None)?;
                    code = status;
                    items.push(item);
                }
            }
        }
    }
    let (status, result) = outcome(&items);
    ui::emit_envelope(
        "fill",
        items,
        status,
        result,
        json!({ "dryRun": opts.dry_run }),
    );
    Ok(code)
}

fn submit_one(ctx: &Ctx, opts: &WriteOpts, confirm_override: Option<&str>) -> Result<(i32, Value)> {
    let head = period_label(ctx);
    let resource = dates::ymd(ctx.period.start);
    let confirm = confirm_override.or(opts.confirm.as_deref());
    let s = ctx.summary();
    let base_item = |s: &Summary, cfg: &Config, res: Value| {
        let mut item = summary_json(s, cfg);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("result".into(), res);
        }
        item
    };
    if !s.editable() {
        ui::result_line(&format!("{head} · already submitted · nothing to do"));
        let res = result("already_submitted", 0, 0, vec![], 0.0);
        return Ok((0, base_item(&s, &ctx.config, res)));
    }
    ctx.require_days()?;
    if !s.complete() && !opts.force {
        let missing = s.total() - s.filled();
        return Err(AppError::usage(
            format!("{} still missing in {head}", ui::count(missing, "day")),
            "Cannot submit an incomplete period.",
            format!("Fill it first: timesheet fill {resource}"),
        ));
    }
    if opts.dry_run {
        ui::ok("Preview · period would be submitted");
        ui::result_line(&format!(
            "Preview · {head} · {}/{} days · {}/{} h",
            s.filled(),
            s.total(),
            s.recorded_hours(),
            fmt_hours(s.target_hours(ctx.config.hours_per_day))
        ));
        ui::hint(&format!("To submit for real: timesheet submit {resource}"));
        let res = result("ready_to_submit", 0, 0, vec![], 0.0);
        return Ok((0, base_item(&s, &ctx.config, res)));
    }
    ui::confirm(
        &resource,
        &format!("You are about to submit {head} for approval"),
        confirm,
        false,
    )?;
    let built = plan::build(ctx, None, opts.force, false)?;
    ui::run_stage("Submitting for approval…", |_| {
        ctx.api.persist(&built.entries, "Submit")
    })?;
    config::record(
        json!({ "action": "submit", "period": format!("{} - {}", ctx.period.start_api, ctx.period.end_api), "dates": [] }),
    );
    ui::result_line(&format!(
        "Submitted for approval · {head} · {}/{} h",
        s.recorded_hours(),
        fmt_hours(s.target_hours(ctx.config.hours_per_day))
    ));
    let res = result("submitted", 0, 1, vec![], 0.0);
    Ok((0, base_item(&s, &ctx.config, res)))
}

fn cmd_submit(args: &[String]) -> Result<i32> {
    let opts = parse_write_args(args, false)?;
    let (config, api) = load_api()?;
    let ctx = load_ctx(config.clone(), api.clone(), opts.period.as_deref())?;
    let mut items = Vec::new();
    let mut code = 0;
    if opts.period.is_some() {
        let (status, item) = submit_one(&ctx, &opts, None)?;
        code = status;
        items.push(item);
    } else {
        if !ui::can_prompt() || ui::json() {
            return Err(AppError::usage(
                "specify the period",
                "Without a TTY (or with --json) the selector cannot be shown.",
                "Example: timesheet submit 2026-11-18 --dry-run",
            ));
        }
        let periods = pending(&ctx, "submit")?;
        if periods.is_empty() {
            ui::result_line("Nothing to submit");
        } else {
            let choice = choose_period(&periods, "submit")?;
            match choice {
                None => {
                    ui::confirm(
                        "all",
                        &format!("submit {} periods for approval", periods.len()),
                        opts.confirm.as_deref(),
                        opts.dry_run,
                    )?;
                    for s in periods.iter().rev() {
                        let one = Ctx::from_summary(s.clone(), config.clone(), api.clone());
                        let (status, item) = submit_one(&one, &opts, Some("all"))?;
                        items.push(item);
                        if status != 0 {
                            code = status;
                            ui::fail(&format!("failed {}", dates::ymd(s.period.start)));
                            break;
                        }
                    }
                }
                Some(index) => {
                    let one = Ctx::from_summary(periods[index].clone(), config, api);
                    let (status, item) = submit_one(&one, &opts, None)?;
                    code = status;
                    items.push(item);
                }
            }
        }
    }
    let (status, result) = outcome(&items);
    ui::emit_envelope(
        "submit",
        items,
        status,
        result,
        json!({ "dryRun": opts.dry_run }),
    );
    Ok(code)
}

fn cmd_login(args: &[String]) -> Result<i32> {
    let mut cookie_file = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(value) = flag_value(args, &mut i, "--cookie-file")? {
            cookie_file = Some(value);
        } else if arg.starts_with('-') {
            return Err(AppError::usage(
                format!("unknown option: {arg}"),
                "Check the syntax.",
                "timesheet login --help",
            ));
        }
        i += 1;
    }
    let config = Config::load()?;

    let cookie = match cookie_file {
        Some(file) => std::fs::read_to_string(&file)
            .map_err(|e| AppError::general(format!("Could not read {file}: {e}")))?
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or_else(|| AppError::general(format!("{file} is empty")))?
            .to_string(),
        None => {
            let mut opened = false;
            for opener in ["xdg-open", "gio", "explorer.exe"] {
                let args: Vec<&str> = if opener == "gio" {
                    vec!["open", config::LOGIN_URL]
                } else {
                    vec![config::LOGIN_URL]
                };
                if Command::new(opener)
                    .args(args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
                {
                    opened = true;
                    break;
                }
            }
            ui::hint("Sign in with 2FA, then copy the Cookie header from a TimesheetHandler request");
            if !opened {
                ui::warn(&format!("Browser did not open: {}", config::LOGIN_URL));
            }
            ui::secret_prompt("→ Paste the Cookie header:")?
        }
    };

    let year = dates::today().year();
    let found = ui::run_stage("Validating the iEngage session…", |p| {
        let probe = Api::new(&config, cookie.clone());
        let found = probe.periods(year).map_err(|e| match e {
            AppError::Session(_) => AppError::Session(
                "iEngage rejected the cookie. Copy the full Cookie header value and try again."
                    .into(),
            ),
            other => other,
        })?;
        if found.is_empty() {
            return Err(AppError::Session(
                "The cookie returned no periods. Check that it is the right session.".into(),
            ));
        }
        p.label(&format!(
            "Session validated · {} available",
            ui::count(found.len(), "period")
        ));
        Ok(found)
    })?;
    config::save_cookie(&cookie)?;
    ui::result_line(&format!(
        "Session saved and verified · {} available",
        ui::count(found.len(), "period")
    ));
    ui::hint("Next step: timesheet status");
    ui::emit_envelope(
        "login",
        vec![],
        json!({ "code": "session_saved", "label": "Session saved" }),
        json!({ "sessionSaved": true, "periodsAvailable": found.len() }),
        Value::Null,
    );
    Ok(0)
}

fn cmd_init(args: &[String]) -> Result<i32> {
    let mut emp = None;
    let mut project = None;
    let mut hours = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(value) = flag_value(args, &mut i, "--emp")? {
            emp = Some(value);
        } else if let Some(value) = flag_value(args, &mut i, "--project")? {
            project = Some(value);
        } else if let Some(value) = flag_value(args, &mut i, "--hours")? {
            hours = Some(value);
        } else if arg.starts_with('-') {
            return Err(AppError::usage(
                format!("unknown option: {arg}"),
                "Check the syntax.",
                "timesheet init --help",
            ));
        }
        i += 1;
    }

    let current = if Config::exists() {
        Config::load()?
    } else {
        Config::default()
    };
    let given = emp.is_some() || project.is_some() || hours.is_some();
    if Config::exists() && !given {
        let file = config::dir()?.join("config.json");
        ui::result_line(&format!("Already configured · {}", config::pretty(&file)));
        ui::emit_envelope(
            "init",
            vec![],
            json!({ "code": "already_configured", "label": "Already configured" }),
            json!({
                "configured": true,
                "configPath": config::pretty(&file),
                "empCode": current.emp_code,
                "projectCode": current.project_code,
                "hoursPerDay": current.hours_per_day,
            }),
            Value::Null,
        );
        return Ok(0);
    }
    if !given && (!ui::can_prompt() || ui::json()) {
        return Err(AppError::usage(
            "Initial configuration missing",
            "Without an interactive terminal I cannot ask for the values.",
            "Run: timesheet init --emp CODE --project CODE [--hours N]",
        ));
    }

    let mut config = current;
    if let Some(value) = emp {
        config.emp_code = value.trim().to_string();
    }
    if let Some(value) = project {
        config.project_code = value.trim().to_string();
    }
    if let Some(value) = hours {
        config.hours_per_day = value.trim().parse().map_err(|_| {
            AppError::usage(
                "invalid hours",
                "Must be a number greater than 0.",
                "--hours 8",
            )
        })?;
    }

    if !given {
        config.emp_code = ask("employee code", &config.emp_code)?;
        config.project_code = ask("project code", &config.project_code)?;
        let value = ask("hours per day", &config.hours_per_day.to_string())?;
        config.hours_per_day = value.parse().map_err(|_| {
            AppError::usage(
                "invalid hours",
                "Must be a number greater than 0.",
                "--hours 8",
            )
        })?;
    }

    if config.emp_code.len() < 4
        || config.emp_code.len() > 12
        || !config.emp_code.chars().all(|c| c.is_ascii_digit())
    {
        return Err(AppError::usage(
            "invalid employee code",
            "Must be 4 to 12 digits.",
            "--emp 85005860",
        ));
    }
    if config.project_code.is_empty()
        || !config
            .project_code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(AppError::usage(
            "invalid project code",
            "Only letters, numbers, dots or dashes.",
            "--project 20788-7",
        ));
    }
    if !config.hours_per_day.is_finite() || config.hours_per_day <= 0.0 {
        return Err(AppError::usage(
            "invalid hours per day",
            "Must be a number greater than 0.",
            "--hours 8",
        ));
    }

    let file = ui::run_stage("Saving configuration…", |_| config.save())?;
    ui::result_line(&format!("Configuration saved · {}", config::pretty(&file)));
    ui::hint("Next step: timesheet login");
    ui::emit_envelope(
        "init",
        vec![],
        json!({ "code": "configured", "label": "Configuration saved" }),
        json!({
            "configured": true,
            "configPath": config::pretty(&file),
            "empCode": config.emp_code,
            "projectCode": config.project_code,
            "hoursPerDay": config.hours_per_day,
        }),
        Value::Null,
    );
    Ok(0)
}

fn ask(label: &str, fallback: &str) -> Result<String> {
    ui::err(&format!(
        "→ {label} [{}]:",
        if fallback.is_empty() { "—" } else { fallback }
    ));
    let answer = ui::prompt_line()?;
    Ok(if answer.is_empty() {
        fallback.to_string()
    } else {
        answer
    })
}

fn main() {
    ui::install_signals();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = extract_global(raw);
    let code = match run(args) {
        Ok(code) => code,
        Err(err) => {
            if ui::json() {
                ui::emit_error_json(&err);
            } else {
                err.report();
            }
            err.code()
        }
    };
    ui::finish();
    process::exit(code);
}
