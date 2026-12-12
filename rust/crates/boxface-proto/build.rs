//! Generates the gRPC code from `proto/`, with protox: no `protoc` is needed.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let files = protox::compile(["boxface/guest/v1/guest.proto"], ["proto"])?;
    tonic_prost_build::configure()
        // A variable's value may be a secret: its Debug is written by hand, without it.
        .skip_debug([".boxface.guest.v1.Variable"])
        .compile_fds(files)?;
    Ok(())
}
