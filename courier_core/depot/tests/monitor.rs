use std::time::Duration;

use depot::{Config, Depot};

/// The depot owns the monitor for its whole lifetime.
#[test]
fn the_depot_owns_the_metrics_monitor() {
  let depot = Depot::new("./".into(), &Config::default()).expect("depot");
  let monitor = depot.monitor().expect("the monitor is enabled by default");

  assert_eq!(monitor.interval(), Duration::from_millis(1000));
  assert!(!monitor.is_paused());
}

/// A disabled metrics configuration starts no thread.
#[test]
fn a_disabled_metrics_config_starts_no_monitor() {
  let config = Config {
    metrics: metrics::Config { enabled: false, ..Default::default() },
    ..Config::default()
  };

  let depot = Depot::new("./".into(), &config).expect("depot");
  assert!(depot.monitor().is_none());
}
