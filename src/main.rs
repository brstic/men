mod agents;
mod asked;
mod backup;
mod bench;
mod cli;
mod cmdclass;
mod compact;
mod consolidate;
mod context;
mod daemon;
mod desk;
mod embed;
mod entities;
mod export;
mod extract;
mod review;
mod tty;
mod handoff;
mod hooks;
mod ident;
mod indexer;
mod integrate;
mod journal;
mod judge;
mod knowledge;
mod maintain;
mod mask;
mod mcp;
mod merge;
mod near;
mod objects;
mod policy;
mod recall;
mod recipe;
mod remote;
mod replay;
mod snapshot;
mod store;
mod symbols;
mod transcript;
mod trial;
mod ui;
mod util;
mod validity;
mod vault;
mod vault_title;
mod worker;

use clap::Parser;

fn main() {
    util::mark("start");
    let cli = cli::Cli::parse();
    let is_hook = matches!(cli.cmd, cli::Cmd::Hook { .. });
    match cli::run(cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("men: {e:#}");
            // Hooks must never fail the Claude turn because of MEN.
            std::process::exit(if is_hook { 0 } else { 1 });
        }
    }
}
