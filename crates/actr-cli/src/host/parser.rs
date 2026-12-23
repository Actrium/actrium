//! Compose only the command branches installed by the embedding process.
use super::{Capability, Command};
use clap::{Arg, Command as Cli, Error, value_parser};
use std::{ffi::OsString, path::PathBuf};
use uuid::Uuid;

fn group(name: &'static str, about: &'static str) -> Cli {
    Cli::new(name)
        .about(about)
        .subcommand_required(true)
        .arg_required_else_help(true)
}

fn path(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .help(help)
        .required(true)
        .value_parser(value_parser!(PathBuf))
}

fn grammar(capabilities: &[Capability]) -> Cli {
    let mut root = group("actr", "Actr service host").subcommand(
        Cli::new("version")
            .short_flag('V')
            .long_flag("version")
            .about("Show the runtime version"),
    );
    if capabilities.contains(&Capability::Agent) {
        root = root.subcommand(
            group("asp-agent", "Manage the ASP agent host").subcommand(
                Cli::new("run")
                    .about("Run the ASP agent")
                    .arg(path("root", "Root directory for host state"))
                    .arg(path("config", "Path to the agent configuration file")),
            ),
        );
    }
    if capabilities.contains(&Capability::ManagedRelay) {
        root = root.subcommand(
            group("oci", "Manage OCI runtime helpers").subcommand(
                Cli::new("managed-relay")
                    .about("Run the OCI managed relay")
                    .arg(path("directory", "Working directory for the managed relay"))
                    .arg(path("ipc", "Path to the IPC socket"))
                    .arg(
                        Arg::new("guest-uid")
                            .long("guest-uid")
                            .help("Numeric UID of the guest process")
                            .required(true)
                            .value_parser(value_parser!(u32)),
                    )
                    .arg(path("deployment", "Path to the deployment descriptor")),
            ),
        );
    }
    let mut confidential = group("confidential", "Manage confidential computing services");
    if capabilities.contains(&Capability::Broker) {
        confidential = confidential.subcommand(
            Cli::new("broker")
                .about("Run the confidential broker")
                .arg(path("root", "Root directory for host state"))
                .arg(
                    Arg::new("service")
                        .long("service")
                        .help("UUID of the service to broker")
                        .required(true)
                        .value_parser(value_parser!(Uuid)),
                ),
        );
    }
    if capabilities.contains(&Capability::Workload) {
        confidential = confidential.subcommand(
            Cli::new("workload")
                .about("Run a confidential workload")
                .arg(path("root", "Root directory for host state"))
                .arg(path("deployment", "Path to the deployment descriptor")),
        );
    }
    if confidential.has_subcommands() {
        root = root.subcommand(confidential);
    }
    root
}

pub(super) fn parse<I, T>(capabilities: &[Capability], args: I) -> Result<Command, Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let parsed = grammar(capabilities).try_get_matches_from(args)?;
    let (group, args) = parsed.subcommand().expect("required root command");
    if group == "version" {
        return Ok(Command::Version);
    }
    let (action, args) = args.subcommand().expect("required host action");
    let path = |name: &str| {
        args.get_one::<PathBuf>(name)
            .expect("required path")
            .clone()
    };
    Ok(match (group, action) {
        ("asp-agent", "run") => Command::Agent {
            root: path("root"),
            config: path("config"),
        },
        ("oci", "managed-relay") => Command::ManagedRelay {
            directory: path("directory"),
            ipc: path("ipc"),
            guest_uid: *args
                .get_one::<u32>("guest-uid")
                .expect("required Guest UID"),
            deployment: path("deployment"),
        },
        ("confidential", "broker") => Command::Broker {
            root: path("root"),
            service: *args
                .get_one::<Uuid>("service")
                .expect("required service ID"),
        },
        ("confidential", "workload") => Command::Workload {
            root: path("root"),
            deployment: path("deployment"),
        },
        _ => {
            return Err(Error::raw(
                clap::error::ErrorKind::InvalidSubcommand,
                "Unregistered host command",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    fn invoke(caps: &[Capability], tail: &str) -> Result<Command, Error> {
        parse(caps, std::iter::once("actr").chain(tail.split_whitespace()))
    }

    #[test]
    fn every_capability_combination_registers_exactly_its_own_actions() {
        use Capability::*;
        let actions = [
            (Agent, "asp-agent run --root r --config c"),
            (
                Broker,
                "confidential broker --root r --service 00000000-0000-0000-0000-000000000001",
            ),
            (Workload, "confidential workload --root r --deployment d"),
            (
                ManagedRelay,
                "oci managed-relay --directory dir --ipc socket --guest-uid 7 --deployment d",
            ),
        ];
        for mask in 0..(1 << actions.len()) {
            let caps: Vec<_> = actions
                .iter()
                .enumerate()
                .filter_map(|(i, &(c, _))| (mask & (1 << i) != 0).then_some(c))
                .collect();
            grammar(&caps).debug_assert();
            assert_eq!(invoke(&caps, "version").unwrap(), Command::Version);
            assert_eq!(invoke(&caps, "--version").unwrap(), Command::Version);
            assert_eq!(invoke(&caps, "-V").unwrap(), Command::Version);
            for (cap, line) in actions {
                assert_eq!(
                    invoke(&caps, line).is_ok(),
                    caps.contains(&cap),
                    "{caps:?} {line}"
                );
            }
        }
    }

    #[test]
    fn hidden_roles_are_absent_even_from_help() {
        use Capability::*;
        let help = |caps: &[Capability], command: &str| {
            let err = invoke(caps, command).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayHelp);
            err.to_string()
        };
        let root = help(&[Agent, Agent], "--help");
        assert!(
            root.contains("asp-agent") && !root.contains("confidential") && !root.contains("oci")
        );
        let leaf = help(&[Broker], "confidential --help");
        assert!(leaf.contains("broker") && !leaf.contains("workload") && !leaf.contains("unknown"));
    }

    #[test]
    fn typed_actions_keep_their_own_arguments() {
        use Capability::*;
        let caps = &[Agent, Broker, Workload, ManagedRelay];
        let id = Uuid::from_u128(1);
        assert_eq!(
            invoke(caps, "asp-agent run --config c --root r").unwrap(),
            Command::Agent {
                root: "r".into(),
                config: "c".into()
            }
        );
        assert_eq!(
            invoke(
                caps,
                &format!("confidential broker --root r --service {id}")
            )
            .unwrap(),
            Command::Broker {
                root: "r".into(),
                service: id
            }
        );
        assert_eq!(
            invoke(caps, "confidential workload --deployment d --root r").unwrap(),
            Command::Workload {
                root: "r".into(),
                deployment: "d".into()
            }
        );
        assert_eq!(
            invoke(
                caps,
                "oci managed-relay --directory a --guest-uid 7 --ipc b --deployment c"
            )
            .unwrap(),
            Command::ManagedRelay {
                directory: "a".into(),
                ipc: "b".into(),
                guest_uid: 7,
                deployment: "c".into()
            }
        );
        for bad in [
            "version --config foo",
            "asp-agent run --root r --config c --root r",
            "asp-agent run --root r --config c --other",
            "confidential broker --service unknown --root r",
            "confidential workload --root r",
            "confidential unknown r",
            "confidential workload --deployment d --root r --deployment d",
            "oci managed-relay --directory a --guest-uid 4294967296 --ipc b --deployment c",
        ] {
            assert!(invoke(caps, bad).is_err(), "{bad}");
        }
    }
}
