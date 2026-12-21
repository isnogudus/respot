//! respot is a terminal UI for the go-librespot daemon.

mod ansi;
mod api;
mod input;
mod term;
mod ui;
mod version;

use std::process::ExitCode;

const DEFAULT_ADDR: &str = "http://localhost:3678";

const USAGE: &str = "Usage of respot:
  -addr string
    \tgo-librespot API base URL (env LIBRESPOT_ADDR) (default \"http://localhost:3678\")
  -cover string
    \talbum cover: auto, iterm2, kitty, blocks or off (default \"auto\")
  -version
    \tprint the version and exit";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run { addr: String, cover: String },
    Version,
    Help,
}

/// Parses the flags, with one dash or two, their value after "=" or as the
/// next argument.
fn parse_args(
    args: impl IntoIterator<Item = String>,
    default_addr: String,
) -> Result<Command, String> {
    let (mut addr, mut cover) = (default_addr, "auto".to_string());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let Some(flag) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else {
            return Err(format!("unexpected argument {arg:?}"));
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (flag, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("flag needs an argument: -{name}"))
        };
        match name {
            "addr" => addr = value()?,
            "cover" => cover = value()?,
            "version" => return Ok(Command::Version),
            "h" | "help" => return Ok(Command::Help),
            _ => return Err(format!("flag provided but not defined: -{name}")),
        }
    }
    Ok(Command::Run { addr, cover })
}

fn main() -> ExitCode {
    let default_addr = std::env::var("LIBRESPOT_ADDR")
        .ok()
        .filter(|addr| !addr.is_empty())
        .unwrap_or_else(|| DEFAULT_ADDR.to_string());

    let (addr, cover) = match parse_args(std::env::args().skip(1), default_addr) {
        Ok(Command::Run { addr, cover }) => (addr, cover),
        Ok(Command::Version) => {
            println!("respot {}", version::version());
            return ExitCode::SUCCESS;
        }
        Ok(Command::Help) => {
            eprintln!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let cover = match ui::CoverMode::parse(&cover) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let model = ui::Model::new(api::Client::new(&addr), ui::Options { cover });
    if let Err(e) = term::run(model, api::Client::new(&addr)) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(|s| s.to_string()), DEFAULT_ADDR.to_string())
    }

    #[test]
    fn flags_take_one_dash_or_two() {
        let want = Ok(Command::Run {
            addr: "http://pi:3678".into(),
            cover: "off".into(),
        });
        assert_eq!(parse(&["-addr", "http://pi:3678", "-cover=off"]), want);
        assert_eq!(parse(&["--addr=http://pi:3678", "--cover", "off"]), want);
    }

    #[test]
    fn defaults_and_version() {
        assert_eq!(
            parse(&[]),
            Ok(Command::Run {
                addr: DEFAULT_ADDR.into(),
                cover: "auto".into()
            })
        );
        assert_eq!(parse(&["-version"]), Ok(Command::Version));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
    }

    #[test]
    fn unknown_or_incomplete_flags_are_errors() {
        assert!(parse(&["-nope"]).is_err());
        assert!(parse(&["-addr"]).is_err());
        assert!(parse(&["stray"]).is_err());
    }
}
