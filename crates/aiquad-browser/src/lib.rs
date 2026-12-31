pub mod cdp;
pub mod detect;
pub mod launch;
pub mod profile;
pub mod proxy;

pub use detect::{detect_browsers, pick_browser, BrowserInfo};
pub use launch::{BrowserManager, InstanceStatus, InstanceSummary, ManagedInstance, PanelGeometry};
pub use profile::prepare_profile;
pub use proxy::proxy_for_ai;
