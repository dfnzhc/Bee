add_executable(bee_base_smoke base_smoke.cpp)
target_link_libraries(bee_base_smoke PRIVATE bee::base bee_build_options)

add_test(NAME base-smoke COMMAND bee_base_smoke)
