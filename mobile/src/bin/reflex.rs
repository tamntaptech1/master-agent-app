//! Headless driver: `cargo run -q --bin reflex -- -c "ls; do Sample; ls"`
fn main() {
    rustcanvas::cli::run::<ma_mobile::Phone>()
}
