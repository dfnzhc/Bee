use crate::reflection::stage_name;
use crate::{
    CompiledShader, EntryPoint, Optimization, ShaderCompileRequest, ShaderCompiler, ShaderError,
    ShaderFormat, ShaderReflection,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

// Slang 标准库的声明需要这些能力，字节码仅包含入口实际使用的能力。
const SPIRV_PROFILE: &str = concat!(
    "spirv_1_5+SPV_KHR_non_semantic_info+SPV_GOOGLE_user_type",
    "+spvDerivativeControl+spvImageQuery+spvImageGatherExtended",
    "+spvSparseResidency+spvMinLod+spvFragmentFullyCoveredEXT"
);

pub fn bindless_include_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/include"))
}

#[derive(Clone, Debug)]
pub struct SlangCompiler {
    executable: PathBuf,
}

impl Default for SlangCompiler {
    fn default() -> Self {
        let executable = env::var_os("BEE_SLANGC")
            .or_else(|| env::var_os("SLANGC"))
            .map_or_else(|| PathBuf::from("slangc"), PathBuf::from);
        Self { executable }
    }
}

impl SlangCompiler {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
        }
    }

    /// 供 `build.rs` 使用，写出每个入口的 `.spv` 与 `.json`，并登记 Cargo 重编依赖。
    pub fn compile_for_build(
        &self,
        request: &ShaderCompileRequest<'_>,
        output_dir: &Path,
    ) -> Result<BTreeSet<PathBuf>, ShaderError> {
        let mut names = BTreeSet::new();
        if request.entries.is_empty()
            || request.entries.iter().any(|entry| {
                entry.name.is_empty()
                    || !entry
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    || !names.insert(entry.name.to_ascii_lowercase())
            })
        {
            return Err(ShaderError::Invalid(
                "build entry names must be unique ASCII identifiers".into(),
            ));
        }
        fs::create_dir_all(output_dir).map_err(|source| ShaderError::Io {
            path: output_dir.to_owned(),
            source,
        })?;
        for key in ["BEE_SLANGC", "SLANGC", "PATH"] {
            println!("cargo:rerun-if-env-changed={key}");
        }
        if self.executable.is_file() {
            println!("cargo:rerun-if-changed={}", self.executable.display());
        }

        let mut dependencies = BTreeSet::new();
        for &entry in request.entries {
            let output = output_dir.join(format!("{}.spv", entry.name));
            let reflection = output.with_extension("json");
            let depfile = output.with_extension("d");
            let shader =
                self.compile_entry(request, entry, &output, &reflection, Some(&depfile))?;
            for line in shader.diagnostics.lines() {
                println!("cargo:warning={line}");
            }
            let contents = fs::read_to_string(&depfile).map_err(|source| ShaderError::Io {
                path: depfile.clone(),
                source,
            })?;
            dependencies.extend(dependency_paths(&contents).ok_or_else(|| {
                ShaderError::Invalid(format!("invalid Slang dependency file {depfile:?}"))
            })?);
        }
        for dependency in &dependencies {
            println!("cargo:rerun-if-changed={}", dependency.display());
        }
        Ok(dependencies)
    }

    fn compile_entry(
        &self,
        request: &ShaderCompileRequest<'_>,
        entry: EntryPoint<'_>,
        output: &Path,
        reflection: &Path,
        depfile: Option<&Path>,
    ) -> Result<CompiledShader, ShaderError> {
        let mut command = Command::new(&self.executable);
        command.arg(request.source);
        match request.target {
            ShaderFormat::SpirV => {
                command.args(["-target", "spirv", "-profile", SPIRV_PROFILE]);
                command.arg("-fvk-use-entrypoint-name");
            }
        }
        command
            .arg(match request.optimization {
                Optimization::O2 => "-O2",
                Optimization::O3 => "-O3",
            })
            .args(["-entry", entry.name, "-stage", stage_name(entry.stage)])
            .arg("-reflection-json")
            .arg(reflection)
            .arg("-o")
            .arg(output);
        if let Some(depfile) = depfile {
            command.arg("-depfile").arg(depfile);
        }
        for include in request.include_dirs {
            command.arg("-I").arg(include);
        }
        command.arg("-I").arg(bindless_include_dir());
        for (name, value) in request.defines {
            command.arg("-D").arg(format!("{name}={value}"));
        }

        let result = command
            .output()
            .map_err(|source| ShaderError::CompilerUnavailable {
                executable: self.executable.clone(),
                source,
            })?;
        let diagnostic = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        if !result.status.success() {
            return Err(ShaderError::Compile {
                path: request.source.to_owned(),
                entry: entry.name.to_owned(),
                diagnostic,
            });
        }

        let bytecode = read(output)?;
        if bytecode.len() < 20
            || bytecode.len() % 4 != 0
            || !bytecode.starts_with(&0x0723_0203_u32.to_le_bytes())
        {
            return Err(ShaderError::Invalid(format!(
                "slangc output {output:?} is not SPIR-V"
            )));
        }
        Ok(CompiledShader {
            format: request.target,
            bytecode,
            reflection: ShaderReflection::from_slang_json(&read(reflection)?, entry)?,
            diagnostics: diagnostic,
        })
    }
}

impl ShaderCompiler for SlangCompiler {
    fn compile(
        &self,
        request: &ShaderCompileRequest<'_>,
    ) -> Result<Vec<CompiledShader>, ShaderError> {
        if request.entries.is_empty() {
            return Err(ShaderError::Invalid("no entry points".into()));
        }
        let dir = tempfile::tempdir().map_err(|source| ShaderError::Io {
            path: env::temp_dir(),
            source,
        })?;
        request
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                self.compile_entry(
                    request,
                    *entry,
                    &dir.path().join(format!("{index}.spv")),
                    &dir.path().join(format!("{index}.json")),
                    None,
                )
            })
            .collect()
    }
}

// Slang 输出单条 Make 规则，盘符、反斜杠与路径空格会转义。
fn dependency_paths(contents: &str) -> Option<Vec<PathBuf>> {
    let (_, dependencies) = contents.split_once(": ")?;
    let mut chars = dependencies.chars();
    let mut paths = Vec::new();
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            path.push(chars.next()?);
        } else if ch.is_whitespace() {
            if !path.is_empty() {
                paths.push(PathBuf::from(std::mem::take(&mut path)));
            }
        } else {
            path.push(ch);
        }
    }
    if !path.is_empty() {
        paths.push(path.into());
    }
    (!paths.is_empty()).then_some(paths)
}

fn read(path: &Path) -> Result<Vec<u8>, ShaderError> {
    fs::read(path).map_err(|source| ShaderError::Io {
        path: path.to_owned(),
        source,
    })
}
