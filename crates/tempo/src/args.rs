use clap::{Parser, Subcommand};

#[derive(Subcommand, Debug)]
pub enum Subcommands {
    Synth,
}

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Args {
    #[command(subcommand)]
    pub command: Subcommands,
}
