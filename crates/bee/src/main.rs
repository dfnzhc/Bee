fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut verify = false;
    let mut profile = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--verify" => verify = true,
            "--profile" => profile = true,
            _ => return Err(format!("Unknown option: {argument}").into()),
        }
    }
    bee::editor::run_native(verify, profile)
}
