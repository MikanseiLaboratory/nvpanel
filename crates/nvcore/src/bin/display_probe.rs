//! Display probe: lists monitors and their modes, and with `--roundtrip`
//! switches to another mode and back.
//!
//! Some environments (remote-desktop style virtual displays, for example)
//! refuse mode changes even for a no-op; this program reports that instead of
//! failing hard.

use nvcore::display::{apply, displays, make_dpi_aware};
use std::time::Duration;

fn main() {
    make_dpi_aware();

    let list = match displays() {
        Ok(list) => list,
        Err(err) => {
            eprintln!("display enumeration failed: {err}");
            std::process::exit(1);
        }
    };

    for display in &list {
        println!(
            "{}: {}  ({} modes){}",
            display.label,
            display
                .current
                .as_ref()
                .map(|mode| mode.label())
                .unwrap_or_else(|| "現在値不明".into()),
            display.modes.len(),
            if display.primary { "  [primary]" } else { "" }
        );
        for mode in display.modes.iter().take(5) {
            println!("    {}", mode.label());
        }
    }

    if std::env::args().any(|arg| arg == "--api") {
        println!("probe_reload() = {}", nvcore::display::probe_reload());
    }

    if !std::env::args().any(|arg| arg == "--roundtrip") {
        return;
    }

    let display = list
        .iter()
        .find(|display| display.primary)
        .or_else(|| list.first())
        .expect("a display");
    let current = display.current.clone().expect("current mode");
    let target = display
        .modes
        .iter()
        .find(|mode| mode.width == 1600 && mode.height == 900 && mode.refresh == 60)
        .or_else(|| display.modes.iter().find(|mode| *mode != &current))
        .expect("an alternative mode");

    println!(
        "\nswitching {} from {} to {}",
        display.device,
        current.label(),
        target.label()
    );
    match apply(&display.device, target) {
        Ok(()) => {}
        Err(err) => {
            println!("refused: {err}");
            println!("この環境ではモード変更が許可されていません。");
            return;
        }
    }

    std::thread::sleep(Duration::from_secs(2));
    let after = displays()
        .expect("re-enumerate")
        .into_iter()
        .find(|found| found.device == display.device)
        .and_then(|found| found.current);
    println!(
        "now: {}",
        after
            .as_ref()
            .map(|mode| mode.label())
            .unwrap_or_else(|| "unknown".into())
    );

    println!("switching back to {}", current.label());
    apply(&display.device, &current).expect("restore");
    std::thread::sleep(Duration::from_secs(1));
    let restored = displays()
        .expect("re-enumerate")
        .into_iter()
        .find(|found| found.device == display.device)
        .and_then(|found| found.current);
    assert_eq!(restored.as_ref(), Some(&current), "mode was not restored");
    println!("OK: display switch and restore both work.");
}

