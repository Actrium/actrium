//! Generate and inspect Verifier deployment inputs.
use crate::core::{Command, CommandContext, CommandResult, ComponentType};
use actr_hyper::verifier::{
    keel_android_host_manifest, keel_host_manifest, keel_windows_host_manifest, wasm_catalog,
    wasm_host_manifest,
};
use actr_protocol::verifier::{PrecheckPolicy, VerifierBinding};
use anyhow::Context as _;
use async_trait::async_trait;
use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Args)]
pub struct VerifierArgs {
    #[command(subcommand)]
    operation: VerifierCommand,
}

#[derive(Subcommand)]
enum VerifierCommand {
    /// Export the running actr's WASM Host capability catalog.
    HostCatalog,
    /// Export the precheck manifest from the running actr or a built Actrium app.
    HostManifest {
        /// Final macOS or iOS .app bundle.
        #[arg(long)]
        actrium_app: Option<PathBuf>,
        /// Final signed standalone Android APK (not an AAB or split APK).
        #[arg(long, conflicts_with_all = ["actrium_app", "actrium_windows_dir"])]
        actrium_android_apk: Option<PathBuf>,
        #[arg(long, conflicts_with = "actrium_app")]
        actrium_windows_dir: Option<PathBuf>,
    },
    /// Compute the digest of a Realm's precheck rule file.
    PolicyDigest { rules_file: PathBuf },
    /// Print the Verifier section of actr.toml from the verified Realm Profile.
    RealmConfig {
        realm: String,
        #[arg(long, default_value_t = 1)]
        minimum_sequence: u64,
    },
}

#[async_trait]
impl Command for VerifierArgs {
    async fn execute(&self, _: &CommandContext) -> anyhow::Result<CommandResult> {
        match &self.operation {
            VerifierCommand::HostCatalog => {
                println!("{}", serde_json::to_string_pretty(&wasm_catalog())?)
            }
            VerifierCommand::HostManifest {
                actrium_app,
                actrium_android_apk,
                actrium_windows_dir,
            } => {
                let manifest = match (actrium_app, actrium_android_apk, actrium_windows_dir) {
                    (Some(app), _, _) => keel_host_manifest(app)?,
                    (_, Some(apk), _) => keel_android_host_manifest(apk)?,
                    (_, _, Some(directory)) => keel_windows_host_manifest(directory)?,
                    (None, None, None) => wasm_host_manifest(&std::env::current_exe()?)?,
                };
                println!("{}", serde_json::to_string_pretty(&manifest)?);
            }
            VerifierCommand::PolicyDigest { rules_file } => {
                let policy = PrecheckPolicy::parse(&std::fs::read(rules_file)?)
                    .map_err(anyhow::Error::msg)?;
                println!("{}", hex::encode(policy.digest()));
            }
            VerifierCommand::RealmConfig {
                realm,
                minimum_sequence,
            } => {
                use super::realm_members::{discovery_client, fetch_public, realm_profile};
                let client = discovery_client()?;
                let profile = realm_profile(realm, None, |url| fetch_public(&client, url)).await?;
                anyhow::ensure!(
                    profile.sequence >= *minimum_sequence,
                    "Realm Profile is older than the configured minimum"
                );
                let binding = VerifierBinding {
                    config: profile
                        .verifier
                        .context("the verified Realm Profile does not configure a Verifier")?,
                    profile_sequence: profile.sequence,
                };
                #[derive(serde::Serialize)]
                struct Section {
                    verifier: VerifierBinding,
                }
                print!("{}", toml::to_string(&Section { verifier: binding })?);
            }
        }
        Ok(CommandResult::Success(String::new()))
    }

    fn required_components(&self) -> Vec<ComponentType> {
        vec![]
    }

    fn name(&self) -> &str {
        "verifier"
    }

    fn description(&self) -> &str {
        "Generate Realm Verifier deployment inputs"
    }
}
