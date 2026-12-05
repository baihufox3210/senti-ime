cmake_minimum_required(VERSION 3.16)
project(fcitx5-senti-ime LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
include(GNUInstallDirs)

find_package(Fcitx5Core REQUIRED)
find_package(Fcitx5ModuleNotifications REQUIRED)
find_program(CARGO cargo REQUIRED)

get_filename_component(REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../.." ABSOLUTE)
set(RUST_PROFILE "release" CACHE STRING "cargo profile: release or debug")
set_property(CACHE RUST_PROFILE PROPERTY STRINGS release debug)
if(RUST_PROFILE STREQUAL "release")
  set(CARGO_FLAGS --release)
endif()
if(DEFINED ENV{CARGO_TARGET_DIR})
  set(CARGO_TARGET "$ENV{CARGO_TARGET_DIR}")
else()
  set(CARGO_TARGET "${REPO_ROOT}/target")
endif()
set(FFI_LIB "${CARGO_TARGET}/${RUST_PROFILE}/libime_client_ffi.a")

add_custom_target(ime_client_ffi ALL
  COMMAND "${CARGO}" build --locked -p ime-client-ffi ${CARGO_FLAGS}
  WORKING_DIRECTORY "${REPO_ROOT}"
  BYPRODUCTS "${FFI_LIB}"
  USES_TERMINAL
  COMMENT "Building ime-client-ffi")

add_library(senti-ime MODULE src/engine.cpp)
add_dependencies(senti-ime ime_client_ffi)
target_compile_options(senti-ime PRIVATE -Wall -Wextra)
target_link_libraries(senti-ime PRIVATE Fcitx5::Core Fcitx5::Module::Notifications "${FFI_LIB}" pthread dl m)
set_target_properties(senti-ime PROPERTIES PREFIX "")

install(TARGETS senti-ime DESTINATION "${CMAKE_INSTALL_LIBDIR}/fcitx5")
install(FILES conf/senti-ime-addon.conf RENAME senti-ime.conf
        DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/addon")
install(FILES conf/senti-ime.conf
        DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/inputmethod")
install(DIRECTORY icons/hicolor DESTINATION "${CMAKE_INSTALL_DATADIR}/icons")
