//! Standard LSP adapter for Iron.

fn main() {
    std::process::exit(ironc::lsp::run_lsp_server());
}
