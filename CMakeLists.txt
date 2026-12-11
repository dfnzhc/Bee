cmake_minimum_required(VERSION 3.23)

project(Bee LANGUAGES CXX)

include(CTest)
include(cmake/CompilerOptions.cmake)

add_subdirectory(source/runtime/base)
