# Bee
🐝

## CPU-only 构建

需要 CMake 3.23 或更新版本、Ninja，以及支持 `std::expected` 的 C++23 工具链。

在 Windows 上，从 Visual Studio 的 x64 开发者终端运行。确认 `cmake`、`ninja` 和 `cl` 都能调用。若 Ninja 随 Visual Studio 安装但尚未加入 `PATH`，将它所在的目录加到当前终端的 `PATH`。若终端继承了自定义 `CMAKE_TOOLCHAIN_FILE`，首次配置前清除该变量即可使用默认工具链。

在仓库根目录运行以下命令。

```sh
cmake --preset cpu-debug
cmake --build --preset cpu-debug
ctest --preset cpu-debug
```

构建文件和 `compile_commands.json` 位于 `build/cpu-debug/`。测试通过时，CTest 会报告 `base-smoke` 成功。
