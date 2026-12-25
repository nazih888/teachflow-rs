//! Teachflow computer adapters — real browser (raw CDP), workspace files,
//! workspace terminal, a routing controller and a deterministic mock.

pub mod browser;
pub mod cdp;
pub mod controller;
pub mod display;
pub mod files;
pub mod mock;
pub mod perception;
pub mod screen;
pub mod terminal;
pub mod view;

pub use browser::{browser_health, quick_screenshot, resolve_chrome, BrowserAdapter, BrowserConfig};
pub use cdp::CdpClient;
pub use controller::ComputerController;
pub use files::{change_since, FileAdapter, Original};
pub use mock::{simple_observation, MockComputer};
pub use perception::{build_observation, parse_raw_snapshot, AxSummary, RawSnapshot, SNAPSHOT_JS};
pub use screen::{screen_support, ScreenDesk};
pub use terminal::TerminalManager;
pub use view::{InputEvent, LiveView, PageInfo, Picture};
