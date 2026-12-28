//! Read deployed grants separately from the decision to disclose them.
use actr_protocol::{ActrId, app_profile::AppPackageSelection};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use platform::{config::LoranConfig, realm::profile::BindingProvider};

#[derive(Debug)]
struct AspBindingProvider(PathBuf);

pub(super) fn asp_provider(config: &LoranConfig) -> Option<Arc<dyn BindingProvider>> {
    let asp = config.services.asp.as_ref()?;
    Some(Arc::new(AspBindingProvider(asp.database.clone())))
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
