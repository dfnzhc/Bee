# Shader build

Set `VULKAN_SDK` to the installed Vulkan SDK. The build uses its `glslc`
without pinning a compiler version. Use the same SDK version when identical
SPIR-V output across builds is required. Cargo compiles `foundation.vert`,
`tonemap.vert`, `tonemap.frag`, `raster.vert`, and `raster.frag` with `--target-env=vulkan1.0`, their matching
shader stages, and `-O` into its build output.
Compiler errors include the source location and stop the build.
The path tracing shaders target Vulkan 1.1 with SPIR-V 1.4 and `-O0` for
compatibility with this target combination.
