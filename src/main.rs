//! respot is a Spotify player for the terminal. It plays by itself, as a
//! Spotify Connect device, or steers a go-librespot daemon.

mod ansi;
mod api;
mod engine;
mod input;
mod logfile;
mod media;
mod term;
mod ui;
mod version;

use std::process::ExitCode;

/// No address: respot plays by itself.
const DEFAULT_ADDR: &str = "";

const USAGE: &str = "Usage of respot:
  -addr string
    \tsteer the go-librespot daemon at this API base URL instead of playing
    \tin respot itself (env LIBRESPOT_ADDR), e.g. \"http://localhost:3678\"
  -name string
    \tthe name respot shows up under in Spotify Connect (default \"respot\")
  -cover string
    \talbum cover: auto, iterm2, kitty, blocks or off (default \"auto\")
  -no-browser
    \tdo not open the browser for the Spotify login, only show the address
  -version
    \tprint the version and exit";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run {
        addr: String,
        cover: String,
        name: String,
        browser: bool,
    },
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
    let mut device = "respot".to_string();
    let mut browser = true;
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
            "name" => device = value()?,
            "no-browser" => browser = false,
            "version" => return Ok(Command::Version),
            "h" | "help" => return Ok(Command::Help),
            _ => return Err(format!("flag provided but not defined: -{name}")),
        }
    }
    Ok(Command::Run {
        addr,
        cover,
        name: device,
        browser,
    })
}

fn main() -> ExitCode {
    let default_addr = std::env::var("LIBRESPOT_ADDR")
        .ok()
        .filter(|addr| !addr.is_empty())
        .unwrap_or_else(|| DEFAULT_ADDR.to_string());

    let (addr, cover, name, browser) = match parse_args(std::env::args().skip(1), default_addr) {
        Ok(Command::Run {
            addr,
            cover,
            name,
            browser,
        }) => (addr, cover, name, browser),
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

    if !addr.is_empty() {
        let model = ui::Model::new(api::Client::new(&addr), ui::Options { cover });
        if let Err(e) = term::run(model, api::Client::new(&addr)) {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    logfile::install();
    let mut config = engine::Config::for_user();
    config.device_name = name;
    config.open_browser = browser;
    let engine = match engine::Engine::start(config) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("error: starting the player: {e}");
            return ExitCode::FAILURE;
        }
    };
    let ui_engine = engine.clone();
    let result = media::run(engine.clone(), move || {
        let model = ui::Model::new(
            api::Client::embedded(ui_engine.clone()),
            ui::Options { cover },
        );
        term::run(model, api::Client::embedded(ui_engine))
    });
    // Quitting ends the music and takes the device off Spotify Connect.
    engine.shutdown();
    if let Err(e) = result {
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
            name: "respot".into(),
            browser: true,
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
                cover: "auto".into(),
                name: "respot".into(),
                browser: true,
            })
        );
        assert_eq!(
            parse(&["-name", "den", "-no-browser"]),
            Ok(Command::Run {
                addr: DEFAULT_ADDR.into(),
                cover: "auto".into(),
                name: "den".into(),
                browser: false,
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
