//! Teachflow application crate: engine orchestration, brain providers, runtime
//! setup, HTTP server + embedded UI, and the `teachflow` binary.

pub mod brain;
pub mod canvas;
pub mod kernel;
pub mod chat_brain;
pub mod desk;
pub mod embedded;
pub mod engine;
pub mod pipeline;
pub mod hub;
pub mod server;
pub mod sessions;
pub mod setup;
pub mod signin;
pub mod vault;
pub mod notify;
pub mod skills;

/// Package version (workspace `Cargo.toml`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Commit this binary was built from. CI sets `TEACHFLOW_BUILD_SHA`;
/// local builds report `dev`.
pub const BUILD_SHA: &str = match option_env!("TEACHFLOW_BUILD_SHA") {
    Some(sha) => sha,
    None => "dev",
};

/// Build tag shown next to the app's name: `v0.4.0 · 9b7a022`. The
/// commit suffix changes with every CI build, so a new download is
/// always visibly different from the one before it.
pub fn version_string() -> String {
    let short: String = BUILD_SHA.chars().take(7).collect();
    if short.is_empty() || short == "dev" {
        format!("v{VERSION}")
    } else {
        format!("v{VERSION} · {short}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_string_carries_the_package_version() {
        let text = version_string();
        assert!(text.starts_with('v'), "{text}");
        assert!(text.contains(VERSION), "{text}");
    }

    #[test]
    fn version_string_includes_the_build_when_known() {
        let short: String = BUILD_SHA.chars().take(7).collect();
        assert!(short.len() <= 7);
        if !short.is_empty() && short != "dev" {
            assert!(version_string().contains(&short), "{}", version_string());
        }
    }
}
