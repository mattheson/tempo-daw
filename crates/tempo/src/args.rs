use clap::{Parser, Subcommand};

#[derive(Subcommand, Debug)]
pub enum Subcommands {
    Test,
    Ui,
}

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Args {
    #[command(subcommand)]
    pub command: Subcommands,
}
