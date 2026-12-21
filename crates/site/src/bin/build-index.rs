//! `build-index --root <repo> --out <dir>`: builds a space's static site.

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: build-index --root <repo dir> --out <output dir>";

fn parse_args(args: impl Iterator<Item = String>) -> Result<(PathBuf, PathBuf), String> {
    let (mut root, mut out) = (None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--root" => &mut root,
            "--out" => &mut out,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument: {other}")),
        };
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        *slot = Some(PathBuf::from(value));
    }
    match (root, out) {
        (Some(root), Some(out)) => Ok((root, out)),
        _ => Err("both --root and --out are required".to_string()),
    }
}

fn main() -> ExitCode {
    let (root, out) = match parse_args(std::env::args().skip(1)) {
        Ok(paths) => paths,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match site::build(&root, &out) {
        Ok(()) => {
            println!("site built in {}", out.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<(PathBuf, PathBuf), String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_both_orders() {
        let expected = (PathBuf::from("."), PathBuf::from("_site"));
        assert_eq!(parse(&["--root", ".", "--out", "_site"]).unwrap(), expected);
        assert_eq!(parse(&["--out", "_site", "--root", "."]).unwrap(), expected);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--root", "."]).is_err());
        assert!(parse(&["--root"]).is_err());
        assert!(parse(&["--root", ".", "--out", "x", "--extra"]).is_err());
    }
}
