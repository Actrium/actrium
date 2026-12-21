//! Typed entry point for purpose-built service executables.
//!
//! An embedding binary selects the available commands before parsing any input.
//! A provider runs with the privileges of its own process and has to authorize
//! the requested operation independently. This crate never supplies credentials,
//! starts a privileged fallback or selects a provider from the command line.

use anyhow::Result;
use std::{ffi::OsString, future::Future, path::PathBuf};
use uuid::Uuid;

mod parser;

/// Operations supported by this particular process.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Capability {
    Agent,
    Broker,
    Workload,
    ManagedRelay,
}

/// Arguments that passed the selected host's command grammar.
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Version,
    Agent {
        root: PathBuf,
        config: PathBuf,
    },
    Broker {
        root: PathBuf,
        service: Uuid,
    },
    Workload {
        root: PathBuf,
        deployment: PathBuf,
    },
    ManagedRelay {
        directory: PathBuf,
        ipc: PathBuf,
        guest_uid: u32,
        deployment: PathBuf,
    },
}

/// A caller supplies the implementation at compile time. The capabilities
/// and the implementation belong to the same instance.
pub trait Host {
    fn capabilities(&self) -> &[Capability];
    fn execute(&self, command: Command) -> impl Future<Output = Result<()>>;
}

/// Parse arguments against the command grammar for `capabilities`.
pub fn parse<I, T>(
    capabilities: &[Capability],
    args: I,
) -> std::result::Result<Command, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    parser::parse(capabilities, args)
}

/// Parse `args` against `host.capabilities()` and dispatch one command in-process,
/// returning parse or help/version diagnostics as an error instead of exiting.
pub async fn run_from<I, T>(host: &impl Host, args: I) -> Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let command = parse(host.capabilities(), args)?;
    host.execute(command).await
}

/// Dispatch one command, handling help and argument diagnostics through clap.
pub async fn run(host: &impl Host) -> Result<()> {
    let command =
        parse(host.capabilities(), std::env::args_os()).unwrap_or_else(|error| error.exit());
    host.execute(command).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("test future unexpectedly yielded Pending"),
        }
    }

    struct RecordingHost {
        caps: Vec<Capability>,
        received: RefCell<Vec<Command>>,
        fail: bool,
    }

    impl Host for RecordingHost {
        fn capabilities(&self) -> &[Capability] {
            &self.caps
        }

        async fn execute(&self, command: Command) -> Result<()> {
            self.received.borrow_mut().push(command);
            if self.fail {
                anyhow::bail!("simulated host failure");
            }
            Ok(())
        }
    }

    #[test]
    fn run_from_dispatches_valid_commands_and_returns_clap_errors() {
        let host = RecordingHost {
            caps: vec![Capability::Agent],
            received: RefCell::new(Vec::new()),
            fail: false,
        };

        block_on(run_from(
            &host,
            ["actr", "asp-agent", "run", "--root", "r", "--config", "c"],
        ))
        .unwrap();
        assert_eq!(
            host.received.borrow().as_slice(),
            &[Command::Agent {
                root: "r".into(),
                config: "c".into(),
            }]
        );

        let err = block_on(run_from(&host, ["actr", "--help"])).unwrap_err();
        let clap_err = err
            .downcast_ref::<clap::Error>()
            .expect("clap error should be preserved in anyhow::Error");
        assert_eq!(clap_err.kind(), clap::error::ErrorKind::DisplayHelp);
        assert_eq!(host.received.borrow().len(), 1);

        let failing_host = RecordingHost {
            caps: vec![Capability::Agent],
            received: RefCell::new(Vec::new()),
            fail: true,
        };
        let err = block_on(run_from(&failing_host, ["actr", "-V"])).unwrap_err();
        assert!(err.to_string().contains("simulated host failure"));
        assert_eq!(
            failing_host.received.borrow().as_slice(),
            &[Command::Version]
        );
    }
}
