//! Compiles `schemas/plugin/heptgon.plugin.v1.proto` with protox, so no `protoc` is needed.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = "../../schemas/plugin";
    let file = "heptgon.plugin.v1.proto";
    println!("cargo:rerun-if-changed={dir}/{file}");
    tonic_prost_build::configure()
        .build_transport(false)
        .compile_fds(protox::compile([file], [dir])?)?;
    Ok(())
}
