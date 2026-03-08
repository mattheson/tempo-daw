mod args;
mod synth;
mod terminal;

use clap::Parser;
use cpal::traits::{DeviceTrait, HostTrait};

use crate::args::Subcommands;

fn main() {
    let args = args::Args::parse();

    let host = cpal::default_host();

    let device = host.default_output_device().expect("an audio device");
    let config = device.default_output_config().expect("a config").config();

    println!(
        "device: {:#?}, channels: {}, sr: {}",
        device.description().unwrap().name(),
        config.channels,
        config.sample_rate
    );

    match args.command {
        Subcommands::Synth => synth::run(device, config),
    }
}
