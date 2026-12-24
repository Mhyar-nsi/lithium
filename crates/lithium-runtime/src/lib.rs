//! Runtime providers for deployed applications.
//!
//! Runtime-specific code stays behind [`RuntimeProvider`]. The native systemd
//! provider is preferred; Podman and Docker are optional OCI providers that
//! shell out to their CLI with explicit argument arrays (never a shell).

pub mod container;
pub mod systemd;
pub mod types;

pub use container::{DockerProvider, PodmanProvider};
pub use systemd::{render_unit, SystemdProvider, UnitSpec};
pub use types::{
    RuntimeAvailability, RuntimeCapabilities, RuntimeConfig, RuntimeError, RuntimeMetrics,
    RuntimeProvider, RuntimeState, RuntimeStatus, RuntimeVolume,
};

use std::collections::HashMap;
use std::sync::Arc;

use lithium_core::model::RuntimeKind;
use lithium_privd::SharedOps;

/// Registry of runtime providers selectable by an application.
pub struct RuntimeRegistry {
    providers: HashMap<RuntimeKind, Arc<dyn RuntimeProvider>>,
    ops: SharedOps,
}

impl RuntimeRegistry {
    /// Build the registry with native systemd and the optional OCI providers.
    pub fn new(ops: SharedOps) -> Self {
        let mut providers: HashMap<RuntimeKind, Arc<dyn RuntimeProvider>> = HashMap::new();
        providers.insert(
            RuntimeKind::Systemd,
            Arc::new(SystemdProvider::new(ops.clone())),
        );
        providers.insert(RuntimeKind::Podman, Arc::new(PodmanProvider::new()));
        providers.insert(RuntimeKind::Docker, Arc::new(DockerProvider::new()));
        Self { providers, ops }
    }

    /// Privileged operations used by the native provider.
    pub fn ops(&self) -> SharedOps {
        self.ops.clone()
    }

    /// Get a provider for a runtime kind.
    pub fn provider(&self, kind: RuntimeKind) -> &Arc<dyn RuntimeProvider> {
        &self.providers[&kind]
    }

    /// Detect availability and capabilities of every provider.
    pub fn detect_all(&self) -> Vec<RuntimeAvailability> {
        let mut out: Vec<RuntimeAvailability> = self
            .providers
            .values()
            .map(|p| RuntimeAvailability {
                kind: p.kind(),
                name: p.name().to_string(),
                available: p.detect().available,
                version: p.detect().version,
                detail: p.detect().detail,
                capabilities: p.capabilities(),
            })
            .collect();
        out.sort_by_key(|a| match a.kind {
            RuntimeKind::Systemd => 0,
            RuntimeKind::Podman => 1,
            RuntimeKind::Docker => 2,
        });
        out
    }

    /// Iterate over all providers.
    pub fn providers(&self) -> impl Iterator<Item = &Arc<dyn RuntimeProvider>> {
        self.providers.values()
    }
}
