mod capture;
mod cli;
mod detect;
mod filter;
mod format;
mod model;
mod platform;
mod scanner;
mod ui;
mod view;

use clap::Parser;
use std::{
    io::{self, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    match cli::Args::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(
                io::stderr(),
                "rustymon: {}",
                model::clean(&error.to_string())
            );
            ExitCode::FAILURE
        }
    }
}
