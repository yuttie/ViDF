mod annot;
mod app;
mod canvas;
mod cjk_coverage;
mod editor;
mod fonts;
mod geom;
mod help;
mod layout;
mod multiply;
mod pdf;
mod split;
mod text;
mod view;
mod worker;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: vidf [--clear] FILE.pdf

  --clear  remove all ViDF annotations and the canvas, restoring the
           original file

In the viewer, :help lists the keys.";

fn main() -> ExitCode {
    let mut clear = false;
    let mut path = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--clear") => clear = true,
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    if clear {
        let (n, canvas, warning) = match pdf::clear(&path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("vidf: {e}");
                return ExitCode::FAILURE;
            }
        };
        let removed = match (n, canvas) {
            (0, true) => "removed the canvas".to_owned(),
            _ => format!("removed {n} annotation{}{}", if n == 1 { "" } else { "s" }, if canvas { " and the canvas" } else { "" }),
        };
        return match warning {
            None if n == 0 && !canvas => {
                println!("{}: no ViDF annotations", path.display());
                ExitCode::SUCCESS
            }
            None => {
                println!("{removed}; {} is the original file again", path.display());
                ExitCode::SUCCESS
            }
            Some(w) => {
                if n > 0 || canvas {
                    println!("{removed}");
                }
                eprintln!("vidf: {w}; {} is not the original file", path.display());
                ExitCode::FAILURE
            }
        };
    }
    match app::run(path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vidf: {e}");
            ExitCode::FAILURE
        }
    }
}
