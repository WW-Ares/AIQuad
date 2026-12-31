pub mod accelerator;
pub mod config;
pub mod paths;
pub mod types;

pub use config::{default_config_value, normalize_config_value, ConfigStore, CONFIG_VERSION};
pub use paths::{default_user_data_dir, profiles_root};
pub use types::{AiService, AppConfig, PaneRect, PaneState, ProxyConfig, Rect, ShortcutConfig};
