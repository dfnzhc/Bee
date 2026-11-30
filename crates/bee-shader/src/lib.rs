//! Slang 着色器编译与反射。

mod reflection;
mod slang;

pub use bee_rhi::{ShaderBinding, ShaderFormat, ShaderStage};
pub use reflection::{validate_abi, ShaderReflection};
pub use slang::{bindless_include_dir, SlangCompiler};

use bee_rhi::ShaderCode;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct EntryPoint<'a> {
    pub name: &'a str,
    pub stage: ShaderStage,
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Optimization {
    #[default]
    O2,
    O3,
}

#[derive(Clone, Copy, Debug)]
pub struct ShaderCompileRequest<'a> {
    pub source: &'a Path,
    pub entries: &'a [EntryPoint<'a>],
    pub include_dirs: &'a [&'a Path],
    pub defines: &'a [(&'a str, &'a str)],
    pub optimization: Optimization,
    pub target: ShaderFormat,
}

impl<'a> ShaderCompileRequest<'a> {
    pub const fn new(source: &'a Path, entries: &'a [EntryPoint<'a>]) -> Self {
        Self {
            source,
            entries,
            include_dirs: &[],
            defines: &[],
            optimization: Optimization::O2,
            target: ShaderFormat::SpirV,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompiledShader {
    pub format: ShaderFormat,
    pub bytecode: Vec<u8>,
    pub reflection: ShaderReflection,
    pub diagnostics: String,
}

impl CompiledShader {
    pub fn code(&self) -> ShaderCode<'_> {
        ShaderCode {
            bytes: &self.bytecode,
            format: self.format,
            stage: self.reflection.stage,
            entry: &self.reflection.entry,
            bindings: &self.reflection.bindings,
            push_constant_size: self.reflection.push_constant_size,
        }
    }
}

pub trait ShaderCompiler {
    /// 每次从源文件和依赖重新编译，适用于开发期按路径重编。
    fn compile(
        &self,
        request: &ShaderCompileRequest<'_>,
    ) -> Result<Vec<CompiledShader>, ShaderError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ShaderError {
    #[error("slangc is unavailable at {executable:?}. Install Slang and set BEE_SLANGC or SLANGC, or add slangc to PATH: {source}")]
    CompilerUnavailable {
        executable: PathBuf,
        source: std::io::Error,
    },
    #[error("Slang compilation failed for {path:?}, entry {entry}: {diagnostic}")]
    Compile {
        path: PathBuf,
        entry: String,
        diagnostic: String,
    },
    #[error("Slang reflection error: {0}")]
    Reflection(String),
    #[error("invalid shader request: {0}")]
    Invalid(String),
    #[error("cannot access shader file {path:?}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
