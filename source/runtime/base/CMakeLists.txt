add_library(bee_base STATIC private/engine_name.cpp)
add_library(bee::base ALIAS bee_base)

target_sources(bee_base
    PUBLIC
        FILE_SET HEADERS
        BASE_DIRS public
        FILES public/bee/base/engine_name.h
)

target_compile_features(bee_base PUBLIC cxx_std_23)
target_link_libraries(bee_base PRIVATE bee_build_options)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
