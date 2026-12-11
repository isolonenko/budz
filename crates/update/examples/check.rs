//! Runs the app's update check against budz.win: cargo run -p budz-update --example check -- 0.1.2
fn main() {
    let current = std::env::args().nth(1).unwrap_or_else(|| "0.0.0".into());
    match budz_update::check(&current) {
        Ok(Some(m)) => println!(
            "update available: {} ({} assets)",
            m.version,
            m.assets.len()
        ),
        Ok(None) => println!("up to date (current {current})"),
        Err(e) => println!("ERROR: {e:#}"),
    }
}
