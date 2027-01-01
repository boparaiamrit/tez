//! tez: a fast, native Laravel development environment for Windows, macOS and Linux.
//!
//! One binary. Run as `tez` it is the command line and the background daemon; linked as `php`,
//! `composer` (and `exec` on Windows) it is the version-aware PHP, Composer and Horizon shims.

mod api;
mod catalog;
mod cli;
mod config;
mod daemon;
mod fetch;
mod import;
mod keeper;
mod manage;
mod metrics;
mod nginx;
mod node;
mod paths;
mod php;
mod project;
mod remove;
mod services;
mod shellpath;
mod shim;
mod sites;
mod spec;
mod stats;
mod sys;
mod tls;
mod tunnel;
mod util;
mod web;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let stem = std::path::Path::new(args.first().map(|s| s.as_str()).unwrap_or("tez"))
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    let code = match stem.as_str() {
        "php" => shim::php(rest),
        "composer" => shim::composer(rest),
        "exec" => shim::exec(rest),
        // Node.js shims: the version for the current folder.
        "node" | "npm" | "npx" | "pnpm" | "yarn" | "corepack" => node::shim(&stem, rest),
        _ => cli::run(rest),
    };
    std::process::exit(code);
}
