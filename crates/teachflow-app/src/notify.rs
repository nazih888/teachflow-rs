//! Desktop notifications when Teachflow needs the user, so a task waiting
//! for an answer is not missed while the dashboard window is in the
//! background.
//!
//! On Linux this is `notify-send` (the session notification service). When
//! the command is missing or there is no notification service, it silently
//! does nothing. `TEACHFLOW_NO_NOTIFICATIONS=1` turns it off everywhere.

/// Show a notification asking for attention. Fire and forget: spawning the
/// notifier must never slow down or break the task that needs the user.
pub fn attention(title: &str, body: &str) {
    if std::env::var_os("TEACHFLOW_NO_NOTIFICATIONS").is_some() {
        return;
    }
    let body: String = body.chars().take(220).collect();
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "Teachflow", title, body.as_str()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
