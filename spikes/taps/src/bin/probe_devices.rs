//! Owner-run. Lists input devices, channel counts and sample rates. Never opens a stream.
use cpal::traits::{DeviceTrait, HostTrait};

fn main() {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.description().ok().map(|x| x.to_string()));
    println!("host: {:?}, default input: {default:?}", host.id());
    for dev in host.input_devices().expect("input devices") {
        let name = dev.description().map(|x| x.to_string()).unwrap_or_default();
        println!("\n{name}");
        if let Ok(c) = dev.default_input_config() {
            println!("  default: {} ch, {} Hz, {:?}", c.channels(), c.sample_rate(), c.sample_format());
        }
        for r in dev.supported_input_configs().into_iter().flatten() {
            println!("  supports: {} ch, {}-{} Hz, {:?}", r.channels(), r.min_sample_rate(), r.max_sample_rate(), r.sample_format());
        }
    }
}
