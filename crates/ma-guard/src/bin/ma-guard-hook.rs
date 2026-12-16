//! The `guard-bash` hook as its own executable: what the tests (and a curious human) run; the app's binary has the same as a subcommand.
fn main() {
    std::process::exit(ma_guard::master_guard::hook_main());
}
