add_library(bee_build_options INTERFACE)

if(MSVC)
    target_compile_options(bee_build_options INTERFACE /W4 /utf-8)
elseif(CMAKE_CXX_COMPILER_ID MATCHES "^(GNU|Clang|AppleClang)$")
    target_compile_options(bee_build_options INTERFACE -Wall -Wextra -Wpedantic)
endif()
