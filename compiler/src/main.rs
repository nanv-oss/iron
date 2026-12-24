//! The `ironc` command-line compiler.

fn main() {
    std::process::exit(ironc::driver::run());
}
