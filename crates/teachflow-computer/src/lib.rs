//! Teachflow computer adapters — real browser (raw CDP), workspace files,
//! workspace terminal, a routing controller and a deterministic mock.

pub mod browser;
pub mod cdp;
pub mod controller;
pub mod files;
pub mod mock;
pub mod perception;
pub mod terminal;

pub use browser::{browser_health, quick_screenshot, resolve_chrome, BrowserAdapter, BrowserConfig};
pub use cdp::CdpClient;
pub use controller::ComputerController;
pub use files::FileAdapter;
pub use mock::{simple_observation, MockComputer};
pub use perception::{build_observation, parse_raw_snapshot, AxSummary, RawSnapshot, SNAPSHOT_JS};
pub use terminal::TerminalManager;
