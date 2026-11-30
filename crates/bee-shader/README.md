# Bee Shader

`bee-shader` 使用 `slangc` 将 `.slang` 入口编译为 Vulkan 1.3 可用的 SPIR-V 1.5，默认开启 `-O2` 并导出反射。

## 工具配置

安装 Slang 或使用含 `slangc` 的 Vulkan SDK。编译器依次采用 `BEE_SLANGC`、`SLANGC` 和 `PATH` 的配置。

```powershell
$env:BEE_SLANGC = "$env:VULKAN_SDK\Bin\slangc.exe"
cargo test -p bee-shader -- --ignored
```

在 `build.rs` 中调用 `SlangCompiler::compile_for_build`，并将输出目录放在 Cargo 的 `OUT_DIR` 下。每个入口生成同名 `.spv` 和反射 `.json`，源文件和包含文件通过 `cargo:rerun-if-changed` 跟踪。开发期间为同一路径再次调用 `ShaderCompiler::compile` 即可读取最新源文件与依赖，产出可通过 `CompiledShader::code` 传给 RHI。

## Bindless

着色器可直接使用 `#include "bindless.slang"`。编译器自动添加公共头文件目录。Set 0 的布局固定。

| 绑定 | 用途 |
| --- | --- |
| 0 | 字节缓冲区 |
| 1 | 采样纹理 |
| 2 | 存储图像 |
| 3 | 采样器 |
| 4 | 顶层加速结构 |

通过 Push Constants 传递 `uint` 资源索引，整个块最多 128 字节。需要写缓冲区时在包含头文件前定义 `BEE_WRITABLE_BUFFERS`。存储图像默认使用 `rgba32f`，可通过 `BEE_STORAGE_IMAGE_FORMAT` 指定与目标匹配的格式。使用加速结构的着色器应定义 `BEE_RAY_TRACING`。
