#![cfg(unix)]

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("ecc2-schedule-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path)?;
        let workspace = Self(path);
        fs::write(workspace.0.join("ecc2.toml"), "db_path = 'state.db'\n")?;
        Ok(workspace)
    }

    fn schedule(&self, args: &[&str]) -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_ecc-tui"))
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", &self.0)
            .env("TZ", "Asia/Tokyo")
            .current_dir(&self.0)
            .arg("schedule")
            .args(args)
            .arg("--json")
            .output()?)
    }

    fn json(&self, args: &[&str]) -> Result<Value> {
        let output = self.schedule(args)?;
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn explicit_future_year_does_not_skip_a_leap_day_in_an_earlier_month() -> Result<()> {
    let workspace = Workspace::new()?;
    let cron = "7 8 9 29 FEB 4 2096";
    let created = workspace.json(&["add", "--cron", cron, "--task", "leap day"])?;
    assert_eq!(created["next_run_at"], "2096-02-29T09:08:07Z");
    Ok(())
}

#[test]
fn schedule_round_trips_utc_and_legacy_offset_timestamps() -> Result<()> {
    let workspace = Workspace::new()?;
    let cron = "59 59 23 31 DEC MON 2096";
    let created = workspace.json(&["add", "--cron", cron, "--task", "year end"])?;
    assert_eq!(created["next_run_at"], "2096-12-31T23:59:59Z");
    let db = Connection::open(workspace.0.join("state.db"))?;
    let next: String = db.query_row("SELECT next_run_at FROM scheduled_tasks", [], |row| {
        row.get(0)
    })?;
    assert_eq!(next, "2096-12-31T23:59:59+00:00");
    db.execute(
        "UPDATE scheduled_tasks SET last_run_at = ?1",
        ["2024-03-01T00:15:20.123456789+09:00"],
    )?;
    let listed = workspace.json(&["list"])?;
    assert_eq!(listed[0]["cron_expr"], cron);
    assert_eq!(listed[0]["next_run_at"], created["next_run_at"]);
    assert_eq!(listed[0]["last_run_at"], "2024-02-29T15:15:20.123456789Z");
    Ok(())
}

#[test]
fn schedule_accepts_five_and_six_fields_and_rejects_unrunnable_dates() -> Result<()> {
    let workspace = Workspace::new()?;
    for (cron, suffix) in [
        ("34 12 * * *", "T12:34:00Z"),
        ("7 34 12 * * *", "T12:34:07Z"),
    ] {
        let task = workspace.json(&["add", "--cron", cron, "--task", "daily"])?;
        assert!(task["next_run_at"].as_str().unwrap().ends_with(suffix));
    }

    // 2096-02-29 is Wednesday. Both the day of month and weekday must match.
    for cron in ["7 8 9 29 FEB MON 2096", "0 0 0 1 JAN * 2000", "0 0 * * 0"] {
        let result = workspace.schedule(&["add", "--cron", cron, "--task", "invalid"])?;
        assert!(!result.status.success(), "{cron} unexpectedly accepted");
        assert!(String::from_utf8_lossy(&result.stderr).contains("cron"));
    }
    assert_eq!(workspace.json(&["list"])?.as_array().unwrap().len(), 2);
    Ok(())
}
