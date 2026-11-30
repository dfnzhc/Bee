use bee_rhi::BindlessKind;
use bee_shader::{
    EntryPoint, ShaderCompileRequest, ShaderCompiler, ShaderError, ShaderReflection, ShaderStage,
    SlangCompiler,
};
use std::path::{Path, PathBuf};
use std::{env, fs, process::Command};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

const COMPUTE: EntryPoint<'_> = EntryPoint {
    name: "writeValue",
    stage: ShaderStage::Compute,
};

#[test]
fn explains_how_to_configure_missing_compiler() {
    let missing = fixture("compiler-that-does-not-exist");
    let error = SlangCompiler::new(&missing)
        .compile(&ShaderCompileRequest::new(
            &fixture("compute.slang"),
            &[COMPUTE],
        ))
        .unwrap_err();
    assert!(matches!(error, ShaderError::CompilerUnavailable { .. }));
    assert!(error.to_string().contains("BEE_SLANGC"));
}

#[test]
#[ignore = "requires slangc"]
fn compiles_and_reflects_compute_shader() {
    let compiled = SlangCompiler::default()
        .compile(&ShaderCompileRequest::new(
            &fixture("compute.slang"),
            &[COMPUTE],
        ))
        .unwrap();
    assert_eq!(compiled.len(), 1);
    let shader = compiled[0].code();
    assert_eq!(shader.entry, "writeValue");
    assert_eq!(shader.stage, ShaderStage::Compute);
    assert_eq!(shader.push_constant_size, 8);
    assert_eq!(shader.bindings.len(), 1);
    assert_eq!(shader.bindings[0].kind, BindlessKind::Buffer);
    assert_eq!(shader.bindings[0].count, None);
    assert_eq!(shader.bytes[0..4], 0x0723_0203_u32.to_le_bytes());
}

#[test]
#[ignore = "requires slangc"]
fn syntax_diagnostic_names_source_and_line() {
    let source = fixture("invalid.slang");
    let error = SlangCompiler::default()
        .compile(&ShaderCompileRequest::new(
            &source,
            &[EntryPoint {
                name: "invalid",
                stage: ShaderStage::Compute,
            }],
        ))
        .unwrap_err();
    let ShaderError::Compile {
        path, diagnostic, ..
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(path, source);
    assert!(diagnostic.contains("invalid.slang:5:") || diagnostic.contains("invalid.slang(5)"));
    assert!(diagnostic.contains("syntax error"));
}

#[test]
#[ignore = "requires slangc"]
fn compiles_bindless_graphics_compute_and_ray_tracing() {
    use ShaderStage::*;
    let cases: &[(&str, &[(ShaderStage, &str)], u32, usize)] = &[
        (
            "bindless_graphics.slang",
            &[(Vertex, "vertexMain"), (Fragment, "fragmentMain")],
            12,
            4,
        ),
        ("bindless_compute.slang", &[(Compute, "computeMain")], 8, 4),
        (
            "bindless_ray.slang",
            &[
                (RayGeneration, "rayMain"),
                (Miss, "missMain"),
                (ClosestHit, "hitMain"),
            ],
            8,
            5,
        ),
    ];
    let validator = env::var_os("VULKAN_SDK")
        .map(PathBuf::from)
        .map(|sdk| {
            sdk.join("Bin")
                .join(format!("spirv-val{}", env::consts::EXE_SUFFIX))
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("spirv-val"));
    let temp = tempfile::tempdir().unwrap();
    let spv = temp.path().join("shader.spv");
    for &(source, entries, push_size, count) in cases {
        let entries = entries
            .iter()
            .map(|&(stage, name)| EntryPoint { stage, name })
            .collect::<Vec<_>>();
        let shaders = SlangCompiler::default()
            .compile(&ShaderCompileRequest::new(&fixture(source), &entries))
            .unwrap();
        assert_eq!(shaders.len(), entries.len());
        for (shader, entry) in shaders.iter().zip(entries) {
            assert_eq!(shader.reflection.stage, entry.stage);
            assert_eq!(shader.reflection.entry, entry.name);
            assert_eq!(shader.reflection.push_constant_size, push_size);
            assert_eq!(shader.reflection.bindings.len(), count);
            for (slot, binding) in shader.reflection.bindings.iter().enumerate() {
                assert_eq!((binding.set, binding.slot), (0, slot as u32));
                assert_eq!(binding.count, None);
            }
            assert!(shader.diagnostics.is_empty(), "{}", shader.diagnostics);
            fs::write(&spv, &shader.bytecode).unwrap();
            match Command::new(&validator)
                .args(["--target-env", "vulkan1.3"])
                .arg(&spv)
                .output()
            {
                Ok(output) => assert!(
                    output.status.success(),
                    "{source}: {}",
                    String::from_utf8_lossy(&output.stderr)
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("{validator:?}: {error}"),
            }
        }
    }
}

#[test]
#[ignore = "requires slangc"]
fn rejects_incompatible_shader_abi() {
    for (file, name, expected) in [
        (
            "invalid_abi.slang",
            "oversized",
            "push constants use 144 bytes",
        ),
        ("invalid_binding.slang", "wrongBinding", "set 2 binding 1"),
    ] {
        let error = SlangCompiler::default()
            .compile(&ShaderCompileRequest::new(
                &fixture(file),
                &[EntryPoint {
                    name,
                    stage: ShaderStage::Compute,
                }],
            ))
            .unwrap_err();
        assert!(matches!(error, ShaderError::Reflection(_)), "{error}");
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
#[ignore = "requires slangc"]
fn build_tracks_includes_and_recompile_refreshes_both_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("shader.slang");
    let header = temp.path().join("included values.slang");
    fs::write(
        &source,
        r#"
        #include "included values.slang"
        [[vk::push_constant]] ConstantBuffer<Constants> constants;
        [[vk::binding(0, 0)]] RWByteAddressBuffer buffers[];
        [shader("compute")]
        [numthreads(1, 1, 1)]
        void writeValue()
        {
            buffers[NonUniformResourceIndex(constants.index)].Store(0, constants.value);
        }
        "#,
    )
    .unwrap();
    fs::write(&header, "struct Constants { uint index; uint value; };").unwrap();

    let compiler = SlangCompiler::default();
    let request = ShaderCompileRequest::new(&source, &[COMPUTE]);
    let out = temp.path().join("cargo output");
    let dependencies = compiler.compile_for_build(&request, &out).unwrap();
    assert!(dependencies.contains(&source), "{dependencies:?}");
    assert!(dependencies.contains(&header), "{dependencies:?}");
    let original = fs::read(out.join("writeValue.spv")).unwrap();

    fs::write(
        &header,
        "struct Constants { uint index; uint pad; uint value; };",
    )
    .unwrap();
    let shaders = compiler.compile(&request).unwrap();
    assert_ne!(shaders[0].bytecode, original);
    assert_eq!(shaders[0].reflection.push_constant_size, 12);

    compiler.compile_for_build(&request, &out).unwrap();
    assert_eq!(
        fs::read(out.join("writeValue.spv")).unwrap(),
        shaders[0].bytecode
    );
    let json = fs::read(out.join("writeValue.json")).unwrap();
    assert_eq!(
        ShaderReflection::from_slang_json(&json, COMPUTE).unwrap(),
        shaders[0].reflection
    );
}
