fn main() -> Result<(), Box<dyn std::error::Error>> {
    const SCHEMA: &str = "proto/owner_control.proto";
    println!("cargo:rerun-if-changed={SCHEMA}");
    prost_build::Config::new()
        .protoc_executable(protoc_bin_vendored::protoc_bin_path()?)
        .type_attribute(
            ".meshllm.node.v1.CompactModelMetadata",
            "#[derive(serde::Deserialize, serde::Serialize)]",
        )
        .type_attribute(
            ".meshllm.node.v1.SpecialToken",
            "#[derive(serde::Deserialize, serde::Serialize)]",
        )
        .compile_protos(&[SCHEMA], &["proto"])?;
    Ok(())
}
