//! Generates the server's side of the worker protocol from `boxface-worker`'s `proto/`, with
//! protox: no `protoc` is needed.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto = "../../crates/boxface-worker/proto";
    println!("cargo:rerun-if-changed={proto}");
    let files = protox::compile(["boxface/worker/v1/worker.proto"], [proto])?;
    tonic_prost_build::configure()
        .build_client(false)
        .compile_fds(files)?;
    Ok(())
}
