use std::{
  io::{self, ErrorKind},
  net::SocketAddr,
  path::PathBuf,
  sync::Arc,
  time::Duration,
};

use extension::plugin::PluginManager;
use host_abi::MetricsRegistration;
use logger::{error, info};
use network::transport::{StreamTransport, Transport};
use protocol::Protocol;
use sync::{activity_tracker::ActivityTracker, handle::ShutdownHandle};
use tokio::{task::JoinSet, time::sleep};

use metrics::Monitor;

use crate::{
  BuildInfo, DatagramProvider, StreamProvider,
  config::Config,
  driver::{drive_datagram, drive_stream},
  metrics_service::MetricsService,
};

pub struct Depot {
  handles: JoinSet<()>,
  plugin_manager: PluginManager,
  shutdown_handle: ShutdownHandle,
  build_info: BuildInfo,
  monitor: Option<Arc<Monitor>>,
}

impl Depot {
  /// Creates an instance with no pods and a root shutdown token that
  /// carries `config.shutdown_timeout` as its grace period.
  ///
  /// The metrics monitor is started when `config.metrics` is enabled; it runs
  /// for the whole lifetime of the instance and is joined when the instance is
  /// dropped.
  ///
  /// # Errors
  ///
  /// Returns an error when the metrics monitor cannot be started.
  pub fn new(
    root: PathBuf, config: &Config,
  ) -> Result<Self, metrics::BuildError> {
    let shutdown_handle = ShutdownHandle::new(config.shutdown_timeout);
    let plugin_dir = root.join("plugins");
    let monitor = Monitor::from_config(&config.metrics).map_or_else(|| {
      info!("Monitor is disabled");
      None
    },|r| match r {
      Ok(m) => {
        info!("Monitor is enabled");
        info!("Metrics sample at every {} ms", m.interval().as_millis());
        Some(Arc::new(m))
      },
      Err(e) => {
        error!("Disabled Monitor feature due to failure of initializing monitor: {}", e);
        None
      }
    });

    let root_config = marquage::Generable::generate_ref(config)
      .as_object_ref()
      .cloned()
      .unwrap_or_default();
    let plugin_manager =
      PluginManager::new(plugin_dir).with_config(root_config);

    if let Err(failure) = plugin_manager.services().register(Box::new(
      MetricsRegistration::new(MetricsService::new(monitor.clone())),
    )) {
      error!(
        namespace = "plugin",
        "Unable to register the metrics interface: {}", failure
      );
    }

    Ok(Self {
      handles: JoinSet::new(),
      plugin_manager,
      shutdown_handle,
      build_info: BuildInfo { transport: "<Unknown>", protocol: "<Unknown>" },
      monitor,
    })
  }

  pub fn load_plugins(&mut self) {
    self.plugin_manager.load_all().expect("Unable to load plugins");
  }

  /// Returns the interface registry shared with every loaded plugin.
  pub fn services(&self) -> Arc<extension::ServiceRegistry> {
    self.plugin_manager.services()
  }

  pub fn run_stream<Pvd: StreamProvider>(
    &mut self, addr: SocketAddr,
  ) -> io::Result<()> {
    self.build_info.transport = Pvd::Transport::NAME;
    self.build_info.protocol = <Pvd::Protocol as Protocol>::NAME;

    let transport = <Pvd::Transport as Transport>::bind(addr)?;
    let shutdown_handle_child = self.child_handle();

    self.handles.spawn(async move {
      let connection_count = Arc::new(ActivityTracker::new());

      loop {
        let res = tokio::select! {
          result = transport.accept() => result,
          _ = shutdown_handle_child.wait() => break
        };

        match res {
          Ok(stream) => {
            let protocol = Pvd::protocol();
            let child = shutdown_handle_child.child();
            let connection_count_cloned = connection_count.clone();

            tokio::spawn(async move {
              drive_stream(protocol, child, connection_count_cloned, stream)
                .await;
            });
          },
          Err(e) => match e.kind() {
            ErrorKind::ConnectionAborted => {
              error!("A connection aborted, retrying");
            },
            ErrorKind::WouldBlock => {
              continue;
            },
            ErrorKind::NetworkDown
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable => {
              error!("A momentary mistake occurred, retrying");
              continue;
            },
            _ => {
              error!("An unrecoverable error occurred, graceful exiting");
              break;
            },
          },
        }
      }

      // Entering stopping logic
      let timeout =
        sleep(Duration::from_millis(shutdown_handle_child.timeout() as u64));

      tokio::select! {
        _ = connection_count.wait() => {},
        _ = timeout => {},
      }
    });

    Ok(())
  }

  pub fn run_datagram<Pvd: DatagramProvider>(
    &mut self, addr: SocketAddr,
  ) -> io::Result<()> {
    self.build_info.transport = Pvd::Transport::NAME;
    self.build_info.protocol = <Pvd::Protocol as Protocol>::NAME;

    let transport = <Pvd::Transport as Transport>::bind(addr)?;
    let shutdown_handle_child = self.child_handle();

    self.handles.spawn(async move {
      drive_datagram(Pvd::protocol(), shutdown_handle_child, transport).await;
    });

    Ok(())
  }

  /// Waits for the root token to be cancelled and then joins every pod.
  ///
  /// Cancelling the root token — through the handle obtained from
  /// [`shutdown_handle`](Self::shutdown_handle) — stops every pod at once.
  /// Each pod is joined afterwards, so this
  /// resolves only once every pod task has ended and the host may flush
  /// the event bus and the logger without losing records.
  pub async fn wait(&mut self) {
    while let Some(result) = self.handles.join_next().await {
      if let Err(e) = result {
        error!("An error occurred when a task exited: {}", e);
      }
    }

    if let Some(monitor) = &self.monitor {
      monitor.shutdown();
    }

    self.plugin_manager.unload_all();
  }

  /// Returns the instance-wide (root) shutdown handle.
  ///
  /// Cancelling it stops every pod of this instance; this is the handle
  /// the host drives its shutdown paths with.
  pub fn shutdown_handle(&self) -> ShutdownHandle {
    self.shutdown_handle.clone()
  }

  /// Returns a shutdown handle scoped to a single pod.
  ///
  /// Cancelling it stops that pod only, leaving its siblings serving;
  /// this is the handle a pod is created with.
  pub fn child_handle(&self) -> ShutdownHandle {
    self.shutdown_handle.child()
  }

  /// Returns the build information collected from the provider.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use depot::{Config, Depot};
  ///
  /// let depot = Depot::new("./".into(), &Config::default()).expect("depot");
  /// assert_eq!(depot.build_info().transport, "<Unknown>");
  /// ```
  pub fn build_info(&self) -> &BuildInfo {
    &self.build_info
  }

  /// Returns the metrics monitor, if it is enabled.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// use depot::{Config, Depot};
  ///
  /// let depot = Depot::new("./".into(), &Config::default()).expect("depot");
  ///
  /// if let Some(monitor) = depot.monitor() {
  ///   println!("sampling every {:?}", monitor.interval());
  /// }
  /// ```
  pub fn monitor(&self) -> Option<Arc<Monitor>> {
    self.monitor.clone()
  }
}

impl Drop for Depot {
  fn drop(&mut self) {
    if let Some(monitor) = &self.monitor {
      monitor.shutdown();
    }
  }
}
