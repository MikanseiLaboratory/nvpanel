//! Scratch: what colour format / depth does each display report?
use nvcore::{display, NvApi};

fn main() {
    let api = NvApi::open().expect("nvapi");
    let displays = display::displays().expect("displays");
    for item in &displays {
        println!("{}: {}", item.device, item.label);
        match display::color_state(&api, &item.device) {
            Ok(state) => {
                println!(
                    "  dp={} editable={} format={} ({}) range={} ({}) bpc={} ({})",
                    state.is_display_port,
                    state.editable,
                    state.color_format,
                    display::ColorState::format_label(state.color_format),
                    state.dynamic_range,
                    display::ColorState::range_label(state.dynamic_range),
                    state.bpc,
                    display::ColorState::depth_label(state.bpc),
                );
                println!("  formats={:?} depths={:?}", state.formats, state.depths);
            }
            Err(err) => println!("  colour unavailable: {err}"),
        }
    }
}
