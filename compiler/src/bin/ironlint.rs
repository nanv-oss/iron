//! The `ironlint` static analysis tool.

fn main() {
    std::process::exit(ironc::linter::run());
}
