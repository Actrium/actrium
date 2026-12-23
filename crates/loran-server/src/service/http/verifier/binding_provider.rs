//! Read deployed grants separately from the decision to disclose them.
use actr_protocol::{ActrId, app_profile::AppPackageSelection};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[async_trait::async_trait]
pub(crate) trait BindingProvider: Send + Sync {
    /// Exact package reference -> live Actr ID for this primary and Profile.
    async fn resolve(
        &self,
        primary: &ActrId,
        sequence: u64,
        selection: &AppPackageSelection,
    ) -> anyhow::Result<BTreeMap<String, String>>;
}

struct AspBindingProvider(PathBuf);

pub(crate) fn asp_provider(path: PathBuf) -> Arc<dyn BindingProvider> {
    Arc::new(AspBindingProvider(path))
}

#[async_trait::async_trait]
impl BindingProvider for AspBindingProvider {
    async fn resolve(
        &self,
        primary: &ActrId,
        sequence: u64,
        selection: &AppPackageSelection,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let path = self.0.clone();
        let realm = primary.realm.clone();
        let id = primary.to_string_repr();
        let selection = selection.clone();
        tokio::task::spawn_blocking(move || {
            loran_asp::store::discovery::bindings(&path, &realm, &id, sequence, &selection)
        })
        .await?
    }
}
